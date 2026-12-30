//! Zero-dependency textual LLVM IR (`.ll`) backend for U-Lang.
//!
//! Emits clean, readable LLVM IR using opaque `ptr` types (LLVM 15+ convention)
//! and entry-block `alloca`s for parameters and locals. High-level constructs
//! that are not yet lowered (closures, actors, GUI, etc.) emit a graceful
//! `; unsupported: ...` comment and a typed zero value so codegen never panics.

use crate::ast::*;
use crate::type_checker::{ResolvedMethod, TypeInfo};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;

struct LoopLabels {
    break_label: String,
    continue_label: String,
}

struct SavedFnState {
    tmp_counter: usize,
    alloca_counter: usize,
    entry_allocas: Vec<String>,
    body_lines: Vec<String>,
    scopes: Vec<HashMap<String, (String, Type)>>,
    loop_stack: Vec<LoopLabels>,
    terminated: bool,
    current_ret_type: Type,
    current_is_main_void: bool,
}

#[derive(Clone)]
enum ConstVal {
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
    Null,
}

#[derive(Debug, Clone)]
pub struct TargetLayout {
    pub triple: Option<String>,
    pub datalayout: Option<String>,
    pub ptr_bits: u32, // 32 or 64
}

impl TargetLayout {
    pub fn host_default() -> Self {
        Self {
            triple: None,
            datalayout: None,
            ptr_bits: 64,
        }
    }

    pub fn riscv64_linux() -> Self {
        Self {
            triple: Some("riscv64-unknown-linux-musl".to_string()),
            datalayout: Some("e-m:e-p:64:64-i64:64-i128:128-n32:64-S128".to_string()),
            ptr_bits: 64,
        }
    }

    pub fn riscv32_linux() -> Self {
        Self {
            triple: Some("riscv32-unknown-linux-gnu".to_string()),
            datalayout: Some("e-m:e-p:32:32-i64:64-n32-S128".to_string()),
            ptr_bits: 32,
        }
    }

    pub fn riscv32_freestanding() -> Self {
        Self {
            triple: Some("riscv32-unknown-none-elf".to_string()),
            datalayout: Some("e-m:e-p:32:32-i64:64-n32-S128".to_string()),
            ptr_bits: 32,
        }
    }

    pub fn ptr_bytes(&self) -> u64 {
        if self.ptr_bits == 32 { 4 } else { 8 }
    }

    pub fn size_ty(&self) -> &'static str {
        if self.ptr_bits == 32 { "i32" } else { "i64" }
    }
}

pub struct LlvmGenerator<'a> {
    type_info: &'a TypeInfo,
    layout: TargetLayout,
    type_decls: Vec<String>,
    tuple_types: HashMap<String, String>,
    trait_method_order: HashMap<String, Vec<String>>,
    emitted_vtables: HashSet<(String, String)>,
    emitted_fn_wrappers: HashSet<String>,
    globals: Vec<String>,
    consts: HashMap<String, (String, Type)>,
    const_vals: HashMap<String, ConstVal>,
    uses_snprintf: bool,
    string_literals: HashMap<String, (String, usize)>,
    str_counter: usize,
    closure_counter: usize,
    tmp_counter: usize,
    label_counter: usize,
    alloca_counter: usize,
    declared_externs: HashSet<String>,
    extern_decls: Vec<String>,
    lifted_fns: String,
    fn_buf: String,
    /// Per-function state.
    entry_allocas: Vec<String>,
    body_lines: Vec<String>,
    scopes: Vec<HashMap<String, (String, Type)>>,
    loop_stack: Vec<LoopLabels>,
    terminated: bool,
    current_ret_type: Type,
    current_is_main_void: bool,
}

impl<'a> LlvmGenerator<'a> {
    pub fn new(type_info: &'a TypeInfo) -> Self {
        Self::with_target_layout(type_info, TargetLayout::host_default())
    }

    pub fn with_target_layout(type_info: &'a TypeInfo, layout: TargetLayout) -> Self {
        Self {
            type_info,
            layout,
            type_decls: Vec::new(),
            tuple_types: HashMap::new(),
            trait_method_order: HashMap::new(),
            emitted_vtables: HashSet::new(),
            emitted_fn_wrappers: HashSet::new(),
            globals: Vec::new(),
            consts: HashMap::new(),
            const_vals: HashMap::new(),
            uses_snprintf: false,
            string_literals: HashMap::new(),
            str_counter: 0,
            closure_counter: 0,
            tmp_counter: 0,
            label_counter: 0,
            alloca_counter: 0,
            declared_externs: HashSet::new(),
            extern_decls: Vec::new(),
            lifted_fns: String::new(),
            fn_buf: String::new(),
            entry_allocas: Vec::new(),
            body_lines: Vec::new(),
            scopes: Vec::new(),
            loop_stack: Vec::new(),
            terminated: false,
            current_ret_type: Type::Void,
            current_is_main_void: false,
        }
    }

    pub fn generate(mut self, program: &Program) -> String {
        self.collect_type_decls();

        for decl in &program.declarations {
            if let Declaration::Const(c) = decl {
                self.gen_const(c);
            }
        }

        for decl in &program.declarations {
            match decl {
                Declaration::Function(f) => {
                    if f.type_params.is_empty() {
                        self.gen_function(f, &f.name);
                    }
                }
                Declaration::Impl(imp) => {
                    if imp.type_params.is_empty() {
                        for m in &imp.methods {
                            if m.type_params.is_empty() {
                                let sym = format!("{}_{}", imp.target_type, m.name);
                                self.gen_function(m, &sym);
                            }
                        }
                    }
                }
                Declaration::ExternBlock(ext) => {
                    for efn in &ext.functions {
                        self.register_extern(efn);
                    }
                }
                Declaration::Const(_) => {
                    // Emitted as @const.<Name> global constants in the pre-pass.
                }
                Declaration::Struct(_) | Declaration::Enum(_) | Declaration::Trait(_) => {
                    // Emitted as named LLVM struct/enum/vtable types in the header.
                }
                Declaration::Actor(a) => {
                    self.gen_actor(a);
                }
                Declaration::UiBlock(ui) => {
                    let safe = Self::sanitize_ident(&ui.name);
                    let _ = writeln!(self.fn_buf, "define void @u_ui_init_{}() {{", safe);
                    self.fn_buf.push_str("entry:\n");
                    self.fn_buf.push_str("  ret void\n");
                    self.fn_buf.push_str("}\n\n");
                }
                Declaration::Import(_) => {}
            }
        }

        let mut out = String::new();
        out.push_str("; U-Lang LLVM IR output\n");
        if let Some(dl) = &self.layout.datalayout {
            let _ = writeln!(out, "target datalayout = \"{}\"", dl);
        }
        if let Some(triple) = &self.layout.triple {
            let _ = writeln!(out, "target triple = \"{}\"", triple);
        }
        out.push('\n');
        let size_ty = self.layout.size_ty();
        out.push_str("declare i32 @printf(ptr, ...)\n");
        out.push_str("declare i32 @puts(ptr)\n");
        let _ = writeln!(out, "declare ptr @malloc({})", size_ty);
        out.push_str("declare void @free(ptr)\n");
        let _ = writeln!(out, "declare {} @strlen(ptr)", size_ty);
        let _ = writeln!(out, "declare ptr @memcpy(ptr, ptr, {})", size_ty);
        if self.uses_snprintf {
            let _ = writeln!(out, "declare i32 @snprintf(ptr, {}, ptr, ...)", size_ty);
        }
        for ext in &self.extern_decls {
            out.push_str(ext);
            out.push('\n');
        }
        if !self.type_decls.is_empty() {
            out.push('\n');
            for td in &self.type_decls {
                out.push_str(td);
                out.push('\n');
            }
        }
        if !self.globals.is_empty() {
            out.push('\n');
            for g in &self.globals {
                out.push_str(g);
                out.push('\n');
            }
        }
        out.push('\n');
        if !self.lifted_fns.is_empty() {
            out.push_str(&self.lifted_fns);
        }
        out.push_str(&self.fn_buf);
        out
    }

    fn collect_type_decls(&mut self) {
        // Structs in deterministic order.
        let mut struct_names: Vec<&String> = self.type_info.structs.keys().collect();
        struct_names.sort();
        for name in struct_names {
            if let Some(info) = self.type_info.structs.get(name) {
                let safe = Self::sanitize_ident(name);
                let fields: Vec<&str> = info.fields.iter().map(|(_, t)| self.llvm_type(t)).collect();
                if fields.is_empty() {
                    self.type_decls.push(format!("%struct.{} = type {{}}", safe));
                } else {
                    self.type_decls
                        .push(format!("%struct.{} = type {{ {} }}", safe, fields.join(", ")));
                }
            }
        }

        // Enums in deterministic order: { i32 tag, ptr payload }.
        let mut enum_names: Vec<&String> = self.type_info.enums.keys().collect();
        enum_names.sort();
        for name in enum_names {
            let safe = Self::sanitize_ident(name);
            self.type_decls
                .push(format!("%enum.{} = type {{ i32, ptr }}", safe));
        }

        // Actors in deterministic order.
        let mut actor_names: Vec<&String> = self.type_info.actors.keys().collect();
        actor_names.sort();
        for name in actor_names {
            if let Some(info) = self.type_info.actors.get(name) {
                let safe = Self::sanitize_ident(name);
                let fields: Vec<&str> = info
                    .state_vars
                    .iter()
                    .map(|(_, t, _)| self.llvm_type(t))
                    .collect();
                if fields.is_empty() {
                    self.type_decls.push(format!("%actor.{} = type {{}}", safe));
                } else {
                    self.type_decls
                        .push(format!("%actor.{} = type {{ {} }}", safe, fields.join(", ")));
                }
            }
        }

        // Traits in deterministic order: vtable + dyn fat pointer.
        let mut trait_names: Vec<&String> = self.type_info.traits.keys().collect();
        trait_names.sort();
        for name in trait_names {
            if let Some(info) = self.type_info.traits.get(name) {
                let safe = Self::sanitize_ident(name);
                let mut method_names: Vec<String> = info.methods.keys().cloned().collect();
                method_names.sort();
                if method_names.is_empty() {
                    self.type_decls.push(format!("%vtbl.{} = type {{}}", safe));
                } else {
                    let slots: Vec<&str> = method_names.iter().map(|_| "ptr").collect();
                    self.type_decls
                        .push(format!("%vtbl.{} = type {{ {} }}", safe, slots.join(", ")));
                }
                self.type_decls
                    .push(format!("%dyn.{} = type {{ ptr, ptr }}", safe));
                self.trait_method_order.insert(name.clone(), method_names);
            }
        }

        // Tuples collected across type_info.
        for ty in self.type_info.expr_types.values() {
            self.register_tuples_in_type(ty);
        }
        for ty in self.type_info.var_types.values() {
            self.register_tuples_in_type(ty);
        }
        for ty in self.type_info.consts.values() {
            self.register_tuples_in_type(ty);
        }
        for info in self.type_info.structs.values() {
            for (_, ty) in &info.fields {
                self.register_tuples_in_type(ty);
            }
        }
        for info in self.type_info.enums.values() {
            for v in &info.variants {
                if let Some(ty) = &v.payload {
                    self.register_tuples_in_type(ty);
                }
            }
        }
        for sig in self.type_info.functions.values() {
            for p in &sig.params {
                self.register_tuples_in_type(p);
            }
            self.register_tuples_in_type(&sig.return_type);
        }
        for m in self.type_info.methods.values() {
            for p in &m.params {
                self.register_tuples_in_type(&p.ty);
            }
            self.register_tuples_in_type(&m.return_type);
        }
        for c in self.type_info.closure_info.values() {
            for p in &c.params {
                self.register_tuples_in_type(&p.ty);
            }
            for (_, ty) in &c.captures {
                self.register_tuples_in_type(ty);
            }
            self.register_tuples_in_type(&c.return_type);
        }

        // Emit collected tuple type definitions deterministically.
        let sorted_tuples: BTreeMap<String, String> = self
            .tuple_types
            .iter()
            .map(|(k, v)| (v.clone(), k.clone()))
            .collect();
        for (tup_name, sig) in sorted_tuples {
            if sig.is_empty() {
                self.type_decls.push(format!("{} = type {{}}", tup_name));
            } else {
                self.type_decls
                    .push(format!("{} = type {{ {} }}", tup_name, sig));
            }
        }
    }

    fn register_tuples_in_type(&mut self, ty: &Type) {
        match ty {
            Type::Tuple(elems) => {
                for e in elems {
                    self.register_tuples_in_type(e);
                }
                let _ = self.tuple_type_name(elems);
            }
            Type::Ref { inner, .. }
            | Type::Box(inner)
            | Type::Vec(inner)
            | Type::Future(inner) => {
                self.register_tuples_in_type(inner);
            }
            Type::HashMap(k, v) => {
                self.register_tuples_in_type(k);
                self.register_tuples_in_type(v);
            }
            Type::Generic { args, .. } => {
                for a in args {
                    self.register_tuples_in_type(a);
                }
            }
            Type::Function { params, ret } => {
                for p in params {
                    self.register_tuples_in_type(p);
                }
                self.register_tuples_in_type(ret);
            }
            _ => {}
        }
    }

    fn tuple_type_name(&mut self, elems: &[Type]) -> String {
        let sig = elems
            .iter()
            .map(|t| self.llvm_type(t))
            .collect::<Vec<_>>()
            .join(", ");
        if let Some(existing) = self.tuple_types.get(&sig) {
            return existing.clone();
        }
        let suffix = if elems.is_empty() {
            "empty".to_string()
        } else {
            elems
                .iter()
                .map(|t| self.llvm_type(t))
                .collect::<Vec<_>>()
                .join("_")
        };
        let name = format!("%tup.{}", suffix);
        self.tuple_types.insert(sig, name.clone());
        name
    }

    fn ensure_tuple_type(&mut self, elems: &[Type]) -> String {
        let sig = elems
            .iter()
            .map(|t| self.llvm_type(t))
            .collect::<Vec<_>>()
            .join(", ");
        let existed = self.tuple_types.contains_key(&sig);
        let name = self.tuple_type_name(elems);
        if !existed {
            if sig.is_empty() {
                self.type_decls.push(format!("{} = type {{}}", name));
            } else {
                self.type_decls
                    .push(format!("{} = type {{ {} }}", name, sig));
            }
        }
        name
    }

    fn size_ast_type(&self) -> Type {
        if self.layout.ptr_bits == 32 {
            Type::I32
        } else {
            Type::I64
        }
    }

    fn vec_header_ty(&self) -> String {
        let size_ty = self.layout.size_ty();
        format!("{{ ptr, {}, {} }}", size_ty, size_ty)
    }

    fn vec_header_bytes(&self) -> u64 {
        3 * self.layout.ptr_bytes()
    }

    fn is_unsigned_int(ty: &Type) -> bool {
        matches!(
            ty,
            Type::U8 | Type::U16 | Type::U32 | Type::U64 | Type::USize | Type::Char
        )
    }

    fn is_signed_int(ty: &Type) -> bool {
        matches!(ty, Type::I8 | Type::I16 | Type::I32 | Type::I64)
    }

    fn is_int(ty: &Type) -> bool {
        Self::is_signed_int(ty) || Self::is_unsigned_int(ty)
    }

    fn is_float(ty: &Type) -> bool {
        matches!(ty, Type::F32 | Type::F64)
    }

    fn int_bit_width(&self, ty: &Type) -> u32 {
        match ty {
            Type::Bool => 1,
            Type::I8 | Type::U8 => 8,
            Type::I16 | Type::U16 => 16,
            Type::I32 | Type::U32 | Type::Char => 32,
            Type::I64 | Type::U64 => 64,
            Type::USize => self.layout.ptr_bits,
            _ => 0,
        }
    }

    fn promote_int_type(&self, lt: &Type, rt: &Type) -> Type {
        if lt == rt && Self::is_int(lt) {
            return lt.clone();
        }
        let lw = self.int_bit_width(lt);
        let rw = self.int_bit_width(rt);
        if lw > rw && Self::is_int(lt) {
            lt.clone()
        } else if rw > lw && Self::is_int(rt) {
            rt.clone()
        } else if Self::is_unsigned_int(lt) {
            lt.clone()
        } else if Self::is_unsigned_int(rt) {
            rt.clone()
        } else if Self::is_int(lt) {
            lt.clone()
        } else if Self::is_int(rt) {
            rt.clone()
        } else {
            Type::I32
        }
    }

    fn llvm_type_size(&self, ty: &Type) -> u64 {
        match ty {
            Type::I8 | Type::U8 => 1,
            Type::I16 | Type::U16 => 2,
            Type::I32 | Type::U32 | Type::Char => 4,
            Type::I64 | Type::U64 => 8,
            Type::USize => self.layout.ptr_bytes(),
            Type::F32 => 4,
            Type::F64 => 8,
            Type::Bool => 1,
            Type::Void => 0,
            Type::Str
            | Type::OwnedStr
            | Type::Ptr
            | Type::Box(_)
            | Type::Vec(_)
            | Type::HashMap(_, _)
            | Type::Future(_)
            | Type::Ref { .. }
            | Type::Named(_)
            | Type::Generic { .. }
            | Type::ActorRef(_)
            | Type::Function { .. }
            | Type::Tuple(_)
            | Type::DynTrait(_) => self.layout.ptr_bytes(),
        }
    }

    fn llvm_type_align(&self, ty: &Type) -> u64 {
        match ty {
            Type::I8 | Type::U8 => 1,
            Type::I16 | Type::U16 => 2,
            Type::I32 | Type::U32 | Type::Char | Type::F32 => 4,
            Type::I64 | Type::U64 | Type::F64 => 8,
            Type::USize => self.layout.ptr_bytes(),
            Type::Bool | Type::Void => 1,
            Type::Str
            | Type::OwnedStr
            | Type::Ptr
            | Type::Box(_)
            | Type::Vec(_)
            | Type::HashMap(_, _)
            | Type::Future(_)
            | Type::Ref { .. }
            | Type::Named(_)
            | Type::Generic { .. }
            | Type::ActorRef(_)
            | Type::Function { .. }
            | Type::Tuple(_)
            | Type::DynTrait(_) => self.layout.ptr_bytes(),
        }
    }

    fn aligned_aggregate_size(&self, tys: &[Type]) -> u64 {
        let mut offset: u64 = 0;
        let mut max_align: u64 = 1;
        for ty in tys {
            let align = self.llvm_type_align(ty);
            let size = self.llvm_type_size(ty);
            if align > max_align {
                max_align = align;
            }
            offset = (offset + align - 1) & !(align - 1);
            offset += size;
        }
        (offset + max_align - 1) & !(max_align - 1)
    }

    fn llvm_type(&self, ty: &Type) -> &'static str {
        match ty {
            Type::I8 | Type::U8 => "i8",
            Type::I16 | Type::U16 => "i16",
            Type::I32 | Type::U32 | Type::Char => "i32",
            Type::I64 | Type::U64 => "i64",
            Type::USize => self.layout.size_ty(),
            Type::F32 => "float",
            Type::F64 => "double",
            Type::Bool => "i1",
            Type::Void => "void",
            Type::Str
            | Type::OwnedStr
            | Type::Ptr
            | Type::Box(_)
            | Type::Vec(_)
            | Type::HashMap(_, _)
            | Type::Future(_)
            | Type::Ref { .. }
            | Type::Named(_)
            | Type::Generic { .. }
            | Type::ActorRef(_)
            | Type::Function { .. }
            | Type::Tuple(_)
            | Type::DynTrait(_) => "ptr",
        }
    }

    fn zero_value(ty: &Type) -> &'static str {
        match ty {
            Type::I8
            | Type::I16
            | Type::I32
            | Type::I64
            | Type::U8
            | Type::U16
            | Type::U32
            | Type::U64
            | Type::USize
            | Type::Char => "0",
            Type::F32 | Type::F64 => "0.0",
            Type::Bool => "false",
            Type::Void => "",
            _ => "null",
        }
    }

    fn format_float(v: f64) -> String {
        if v.is_finite() {
            let s = format!("{}", v);
            if s.contains('.') || s.contains('e') || s.contains('E') {
                s
            } else {
                format!("{}.0", s)
            }
        } else {
            format!("0x{:016X}", v.to_bits())
        }
    }

    fn format_float_f32(v: f64) -> String {
        Self::format_float((v as f32) as f64)
    }

    fn sanitize_ident(name: &str) -> String {
        let mut out = String::with_capacity(name.len());
        for ch in name.chars() {
            if ch.is_ascii_alphanumeric() || ch == '_' || ch == '.' {
                out.push(ch);
            } else {
                out.push('_');
            }
        }
        if out.is_empty() {
            "tmp".to_string()
        } else {
            out
        }
    }

    fn next_tmp(&mut self) -> String {
        let id = self.tmp_counter;
        self.tmp_counter += 1;
        format!("%t{}", id)
    }

    fn next_label(&mut self, prefix: &str) -> String {
        let id = self.label_counter;
        self.label_counter += 1;
        format!("{}.{}", prefix, id)
    }

    fn intern_string(&mut self, s: &str) -> (String, usize) {
        if let Some(existing) = self.string_literals.get(s) {
            return existing.clone();
        }
        let name = format!("@.str.{}", self.str_counter);
        self.str_counter += 1;
        let bytes = s.as_bytes();
        let len = bytes.len() + 1; // +1 for trailing NUL byte
        let mut escaped = String::with_capacity(bytes.len() * 2);
        for &b in bytes {
            match b {
                b'\\' => escaped.push_str("\\5C"),
                b'"' => escaped.push_str("\\22"),
                b'\n' => escaped.push_str("\\0A"),
                b'\r' => escaped.push_str("\\0D"),
                b'\t' => escaped.push_str("\\09"),
                b'\0' => escaped.push_str("\\00"),
                0x20..=0x7E => escaped.push(b as char),
                _ => {
                    let _ = write!(escaped, "\\{:02X}", b);
                }
            }
        }
        escaped.push_str("\\00");
        self.globals.push(format!(
            "{} = private unnamed_addr constant [{} x i8] c\"{}\", align 1",
            name, len, escaped
        ));
        let entry = (name, len);
        self.string_literals.insert(s.to_string(), entry.clone());
        entry
    }

    fn register_extern(&mut self, efn: &ExternFn) {
        if efn.name == "printf" || efn.name == "puts" {
            return;
        }
        if !self.declared_externs.insert(efn.name.clone()) {
            return;
        }
        let mut params: Vec<&str> = efn.params.iter().map(|p| self.llvm_type(&p.ty)).collect();
        if efn.is_variadic {
            params.push("...");
        }
        let ret = self.llvm_type(&efn.return_type);
        self.extern_decls.push(format!(
            "declare {} @{}({})",
            ret,
            Self::sanitize_ident(&efn.name),
            params.join(", ")
        ));
    }

    fn emit_line(&mut self, line: impl AsRef<str>) {
        if !self.terminated {
            self.body_lines.push(format!("  {}", line.as_ref()));
        }
    }

    fn emit_comment(&mut self, msg: impl AsRef<str>) {
        self.body_lines.push(format!("  ; {}", msg.as_ref()));
    }

    fn emit_label(&mut self, label: &str) {
        self.body_lines.push(format!("{}:", label));
        self.terminated = false;
    }

    fn alloc_local(&mut self, name: &str, ty: &Type) -> String {
        let safe = Self::sanitize_ident(name);
        let reg = if self.alloca_counter == 0 {
            format!("%{}.addr", safe)
        } else {
            format!("%{}.addr.{}", safe, self.alloca_counter)
        };
        self.alloca_counter += 1;
        let llvm_ty = self.llvm_type(ty);
        self.entry_allocas
            .push(format!("  {} = alloca {}", reg, llvm_ty));
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name.to_string(), (reg.clone(), ty.clone()));
        }
        reg
    }

    fn alloc_temp_slot(&mut self, prefix: &str, ty: &Type) -> String {
        let llvm_ty = self.llvm_type(ty);
        self.alloc_typed_slot(prefix, llvm_ty)
    }

    fn alloc_typed_slot(&mut self, prefix: &str, llvm_ty: &str) -> String {
        let reg = format!("%{}.slot.{}", prefix, self.alloca_counter);
        self.alloca_counter += 1;
        self.entry_allocas
            .push(format!("  {} = alloca {}", reg, llvm_ty));
        reg
    }

    fn save_fn_state(&mut self) -> SavedFnState {
        SavedFnState {
            tmp_counter: self.tmp_counter,
            alloca_counter: self.alloca_counter,
            entry_allocas: std::mem::take(&mut self.entry_allocas),
            body_lines: std::mem::take(&mut self.body_lines),
            scopes: std::mem::take(&mut self.scopes),
            loop_stack: std::mem::take(&mut self.loop_stack),
            terminated: self.terminated,
            current_ret_type: std::mem::replace(&mut self.current_ret_type, Type::Void),
            current_is_main_void: self.current_is_main_void,
        }
    }

    fn restore_fn_state(&mut self, state: SavedFnState) {
        self.tmp_counter = state.tmp_counter;
        self.alloca_counter = state.alloca_counter;
        self.entry_allocas = state.entry_allocas;
        self.body_lines = state.body_lines;
        self.scopes = state.scopes;
        self.loop_stack = state.loop_stack;
        self.terminated = state.terminated;
        self.current_ret_type = state.current_ret_type;
        self.current_is_main_void = state.current_is_main_void;
    }

    fn unwrap_ref_type(ty: &Type) -> &Type {
        match ty {
            Type::Ref { inner, .. } => Self::unwrap_ref_type(inner),
            other => other,
        }
    }

    fn extract_named_type(ty: &Type) -> Option<&str> {
        match Self::unwrap_ref_type(ty) {
            Type::Named(n) => Some(n.as_str()),
            Type::Generic { name, .. } => Some(name.as_str()),
            _ => None,
        }
    }

    fn resolve_field_info(&self, recv_ty: &Type, field: &str) -> Option<(String, usize, Type)> {
        match Self::unwrap_ref_type(recv_ty) {
            Type::Named(name) | Type::Generic { name, .. } => {
                if let Some(s) = self.type_info.structs.get(name) {
                    let idx = s.fields.iter().position(|(n, _)| n == field)?;
                    return Some((
                        format!("%struct.{}", Self::sanitize_ident(name)),
                        idx,
                        s.fields[idx].1.clone(),
                    ));
                }
                if let Some(a) = self.type_info.actors.get(name) {
                    let idx = a.state_vars.iter().position(|(n, _, _)| n == field)?;
                    return Some((
                        format!("%actor.{}", Self::sanitize_ident(name)),
                        idx,
                        a.state_vars[idx].1.clone(),
                    ));
                }
                None
            }
            Type::ActorRef(name) => {
                let a = self.type_info.actors.get(name)?;
                let idx = a.state_vars.iter().position(|(n, _, _)| n == field)?;
                Some((
                    format!("%actor.{}", Self::sanitize_ident(name)),
                    idx,
                    a.state_vars[idx].1.clone(),
                ))
            }
            _ => None,
        }
    }

    fn lookup_local(&self, name: &str) -> Option<(String, Type)> {
        for scope in self.scopes.iter().rev() {
            if let Some(entry) = scope.get(name) {
                return Some(entry.clone());
            }
        }
        None
    }

    fn expr_type(&self, expr: &Expression) -> Type {
        if let Some(ty) = self.type_info.expr_types.get(&expr.id) {
            return ty.clone();
        }
        match &expr.kind {
            ExprKind::Literal(Literal::Int(_)) => Type::I32,
            ExprKind::Literal(Literal::Float(_)) => Type::F64,
            ExprKind::Literal(Literal::Bool(_)) => Type::Bool,
            ExprKind::Literal(Literal::Char(_)) => Type::Char,
            ExprKind::Literal(Literal::Str(_)) => Type::Str,
            ExprKind::Literal(Literal::Null) => Type::Ptr,
            ExprKind::Cast { ty, .. } => ty.clone(),
            ExprKind::StructInit { name, .. } => Type::Named(name.clone()),
            ExprKind::EnumInit { enum_name, .. } => Type::Named(enum_name.clone()),
            ExprKind::Tuple(elems) => Type::Tuple(elems.iter().map(|e| self.expr_type(e)).collect()),
            ExprKind::Borrow { mutable, operand } => Type::Ref {
                mutable: *mutable,
                inner: Box::new(self.expr_type(operand)),
            },
            ExprKind::Closure {
                params,
                return_type,
                body,
            } => Type::Function {
                params: params.iter().map(|p| p.ty.clone()).collect(),
                ret: Box::new(
                    return_type
                        .clone()
                        .unwrap_or_else(|| self.expr_type(body)),
                ),
            },
            ExprKind::Call { callee, .. } => match callee.as_str() {
                "string_from" | "string_concat" => Type::OwnedStr,
                "string_len" => Type::I64,
                _ => self
                    .type_info
                    .functions
                    .get(callee)
                    .map(|s| s.return_type.clone())
                    .unwrap_or(Type::I32),
            },
            _ => Type::I32,
        }
    }

    fn eval_const_expr(&self, expr: &Expression) -> Option<ConstVal> {
        match &expr.kind {
            ExprKind::Literal(Literal::Int(v)) => Some(ConstVal::Int(*v)),
            ExprKind::Literal(Literal::Float(v)) => Some(ConstVal::Float(*v)),
            ExprKind::Literal(Literal::Bool(b)) => Some(ConstVal::Bool(*b)),
            ExprKind::Literal(Literal::Char(c)) => Some(ConstVal::Int(*c as u32 as i64)),
            ExprKind::Literal(Literal::Str(s)) => Some(ConstVal::Str(s.clone())),
            ExprKind::Literal(Literal::Null) => Some(ConstVal::Null),
            ExprKind::Ident(name) => self.const_vals.get(name).cloned(),
            ExprKind::Unary { op, operand } => {
                let val = self.eval_const_expr(operand)?;
                match (op, val) {
                    (UnaryOp::Neg, ConstVal::Int(v)) => Some(ConstVal::Int(v.wrapping_neg())),
                    (UnaryOp::Neg, ConstVal::Float(v)) => Some(ConstVal::Float(-v)),
                    (UnaryOp::Not, ConstVal::Bool(b)) => Some(ConstVal::Bool(!b)),
                    (UnaryOp::BitNot, ConstVal::Int(v)) => Some(ConstVal::Int(!v)),
                    _ => None,
                }
            }
            ExprKind::Binary { left, op, right } => {
                let lv = self.eval_const_expr(left)?;
                let rv = self.eval_const_expr(right)?;
                match (lv, rv) {
                    (ConstVal::Int(a), ConstVal::Int(b)) => match op {
                        BinaryOp::Add => Some(ConstVal::Int(a.wrapping_add(b))),
                        BinaryOp::Sub => Some(ConstVal::Int(a.wrapping_sub(b))),
                        BinaryOp::Mul => Some(ConstVal::Int(a.wrapping_mul(b))),
                        BinaryOp::Div => (b != 0).then(|| ConstVal::Int(a.wrapping_div(b))),
                        BinaryOp::Mod => (b != 0).then(|| ConstVal::Int(a.wrapping_rem(b))),
                        BinaryOp::BitAnd => Some(ConstVal::Int(a & b)),
                        BinaryOp::BitOr => Some(ConstVal::Int(a | b)),
                        BinaryOp::BitXor => Some(ConstVal::Int(a ^ b)),
                        BinaryOp::Shl => Some(ConstVal::Int(a.wrapping_shl(b as u32))),
                        BinaryOp::Shr => Some(ConstVal::Int(a.wrapping_shr(b as u32))),
                        BinaryOp::Eq => Some(ConstVal::Bool(a == b)),
                        BinaryOp::Ne => Some(ConstVal::Bool(a != b)),
                        BinaryOp::Lt => Some(ConstVal::Bool(a < b)),
                        BinaryOp::Le => Some(ConstVal::Bool(a <= b)),
                        BinaryOp::Gt => Some(ConstVal::Bool(a > b)),
                        BinaryOp::Ge => Some(ConstVal::Bool(a >= b)),
                        _ => None,
                    },
                    (ConstVal::Float(a), ConstVal::Float(b)) => match op {
                        BinaryOp::Add => Some(ConstVal::Float(a + b)),
                        BinaryOp::Sub => Some(ConstVal::Float(a - b)),
                        BinaryOp::Mul => Some(ConstVal::Float(a * b)),
                        BinaryOp::Div => Some(ConstVal::Float(a / b)),
                        BinaryOp::Mod => Some(ConstVal::Float(a % b)),
                        BinaryOp::Eq => Some(ConstVal::Bool(a == b)),
                        BinaryOp::Ne => Some(ConstVal::Bool(a != b)),
                        BinaryOp::Lt => Some(ConstVal::Bool(a < b)),
                        BinaryOp::Le => Some(ConstVal::Bool(a <= b)),
                        BinaryOp::Gt => Some(ConstVal::Bool(a > b)),
                        BinaryOp::Ge => Some(ConstVal::Bool(a >= b)),
                        _ => None,
                    },
                    (ConstVal::Int(a), ConstVal::Float(b)) => {
                        let a = a as f64;
                        match op {
                            BinaryOp::Add => Some(ConstVal::Float(a + b)),
                            BinaryOp::Sub => Some(ConstVal::Float(a - b)),
                            BinaryOp::Mul => Some(ConstVal::Float(a * b)),
                            BinaryOp::Div => Some(ConstVal::Float(a / b)),
                            BinaryOp::Mod => Some(ConstVal::Float(a % b)),
                            BinaryOp::Eq => Some(ConstVal::Bool(a == b)),
                            BinaryOp::Ne => Some(ConstVal::Bool(a != b)),
                            BinaryOp::Lt => Some(ConstVal::Bool(a < b)),
                            BinaryOp::Le => Some(ConstVal::Bool(a <= b)),
                            BinaryOp::Gt => Some(ConstVal::Bool(a > b)),
                            BinaryOp::Ge => Some(ConstVal::Bool(a >= b)),
                            _ => None,
                        }
                    }
                    (ConstVal::Float(a), ConstVal::Int(b)) => {
                        let b = b as f64;
                        match op {
                            BinaryOp::Add => Some(ConstVal::Float(a + b)),
                            BinaryOp::Sub => Some(ConstVal::Float(a - b)),
                            BinaryOp::Mul => Some(ConstVal::Float(a * b)),
                            BinaryOp::Div => Some(ConstVal::Float(a / b)),
                            BinaryOp::Mod => Some(ConstVal::Float(a % b)),
                            BinaryOp::Eq => Some(ConstVal::Bool(a == b)),
                            BinaryOp::Ne => Some(ConstVal::Bool(a != b)),
                            BinaryOp::Lt => Some(ConstVal::Bool(a < b)),
                            BinaryOp::Le => Some(ConstVal::Bool(a <= b)),
                            BinaryOp::Gt => Some(ConstVal::Bool(a > b)),
                            BinaryOp::Ge => Some(ConstVal::Bool(a >= b)),
                            _ => None,
                        }
                    }
                    (ConstVal::Bool(a), ConstVal::Bool(b)) => match op {
                        BinaryOp::And => Some(ConstVal::Bool(a && b)),
                        BinaryOp::Or => Some(ConstVal::Bool(a || b)),
                        BinaryOp::Eq => Some(ConstVal::Bool(a == b)),
                        BinaryOp::Ne => Some(ConstVal::Bool(a != b)),
                        _ => None,
                    },
                    _ => None,
                }
            }
            ExprKind::Cast { expr: inner, ty } => {
                let val = self.eval_const_expr(inner)?;
                match (val, ty) {
                    (
                        ConstVal::Int(v),
                        Type::I8
                        | Type::I16
                        | Type::I32
                        | Type::I64
                        | Type::U8
                        | Type::U16
                        | Type::U32
                        | Type::U64
                        | Type::USize
                        | Type::Char,
                    ) => Some(ConstVal::Int(v)),
                    (ConstVal::Int(v), Type::F32 | Type::F64) => Some(ConstVal::Float(v as f64)),
                    (ConstVal::Int(v), Type::Bool) => Some(ConstVal::Bool(v != 0)),
                    (ConstVal::Float(v), Type::F32 | Type::F64) => Some(ConstVal::Float(v)),
                    (
                        ConstVal::Float(v),
                        Type::I8
                        | Type::I16
                        | Type::I32
                        | Type::I64
                        | Type::U8
                        | Type::U16
                        | Type::U32
                        | Type::U64
                        | Type::USize
                        | Type::Char,
                    ) => Some(ConstVal::Int(v as i64)),
                    (ConstVal::Float(v), Type::Bool) => Some(ConstVal::Bool(v != 0.0)),
                    (ConstVal::Bool(b), Type::Bool) => Some(ConstVal::Bool(b)),
                    (
                        ConstVal::Bool(b),
                        Type::I8
                        | Type::I16
                        | Type::I32
                        | Type::I64
                        | Type::U8
                        | Type::U16
                        | Type::U32
                        | Type::U64
                        | Type::USize
                        | Type::Char,
                    ) => Some(ConstVal::Int(if b { 1 } else { 0 })),
                    (ConstVal::Bool(b), Type::F32 | Type::F64) => {
                        Some(ConstVal::Float(if b { 1.0 } else { 0.0 }))
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn gen_const(&mut self, c: &ConstDecl) {
        let safe = Self::sanitize_ident(&c.name);
        let sym = format!("@const.{}", safe);
        let evaluated = self.eval_const_expr(&c.value);
        let emitted = match evaluated.as_ref() {
            Some(ConstVal::Int(v)) => {
                let ty = self.llvm_type(&c.ty);
                self.globals
                    .push(format!("{} = private constant {} {}", sym, ty, v));
                true
            }
            Some(ConstVal::Float(v)) => {
                let ty = self.llvm_type(&c.ty);
                let lit_val = if c.ty == Type::F32 {
                    Self::format_float_f32(*v)
                } else {
                    Self::format_float(*v)
                };
                self.globals
                    .push(format!("{} = private constant {} {}", sym, ty, lit_val));
                true
            }
            Some(ConstVal::Bool(b)) => {
                let lit_val = if *b { "true" } else { "false" };
                self.globals
                    .push(format!("{} = private constant i1 {}", sym, lit_val));
                true
            }
            Some(ConstVal::Str(s)) => {
                let (str_sym, _) = self.intern_string(s);
                self.globals
                    .push(format!("{} = private constant ptr {}", sym, str_sym));
                true
            }
            Some(ConstVal::Null) => {
                self.globals
                    .push(format!("{} = private constant ptr null", sym));
                true
            }
            None => false,
        };
        if emitted {
            self.consts.insert(c.name.clone(), (sym, c.ty.clone()));
            if let Some(cv) = evaluated {
                self.const_vals.insert(c.name.clone(), cv);
            }
        } else {
            let _ = writeln!(self.fn_buf, "; unsupported: const {}: {}", c.name, c.ty);
        }
    }

    fn gen_actor(&mut self, a: &ActorDecl) {
        let safe = Self::sanitize_ident(&a.name);
        let actor_llvm = format!("%actor.{}", safe);
        let actor_info = self.type_info.actors.get(&a.name).cloned();

        // Emit constructor: define ptr @u_spawn_<Name>()
        self.tmp_counter = 0;
        self.alloca_counter = 0;
        self.entry_allocas.clear();
        self.body_lines.clear();
        self.scopes.clear();
        self.scopes.push(HashMap::new());
        self.loop_stack.clear();
        self.terminated = false;
        self.current_ret_type = Type::ActorRef(a.name.clone());
        self.current_is_main_void = false;

        let mut field_tys: Vec<Type> = Vec::with_capacity(a.state_vars.len());
        for (i, sv) in a.state_vars.iter().enumerate() {
            let sv_ty = actor_info
                .as_ref()
                .and_then(|ai| ai.state_vars.get(i).map(|(_, t, _)| t.clone()))
                .or_else(|| sv.ty.clone())
                .unwrap_or_else(|| self.expr_type(&sv.initializer));
            field_tys.push(sv_ty);
        }
        let total_size = self.aligned_aggregate_size(&field_tys);
        let size_ty = self.layout.size_ty();
        let self_ptr = self.next_tmp();
        self.emit_line(format!(
            "{} = call ptr @malloc({} {})",
            self_ptr,
            size_ty,
            total_size.max(self.layout.ptr_bytes())
        ));

        for (i, sv) in a.state_vars.iter().enumerate() {
            let (val, val_ty) = self.gen_expr(&sv.initializer);
            let target_ty = actor_info
                .as_ref()
                .and_then(|ai| ai.state_vars.get(i).map(|(_, t, _)| t.clone()))
                .or_else(|| sv.ty.clone())
                .unwrap_or_else(|| val_ty.clone());
            if target_ty != Type::Void {
                let coerced = self.coerce_value(&val, &val_ty, &target_ty);
                let gep = self.next_tmp();
                self.emit_line(format!(
                    "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 {}",
                    gep, actor_llvm, self_ptr, i
                ));
                self.emit_line(format!(
                    "store {} {}, ptr {}",
                    self.llvm_type(&target_ty),
                    coerced,
                    gep
                ));
            }
        }
        self.emit_line(format!("ret ptr {}", self_ptr));

        let _ = writeln!(self.fn_buf, "define ptr @u_spawn_{}() {{", safe);
        self.fn_buf.push_str("entry:\n");
        for alloca in &self.entry_allocas {
            self.fn_buf.push_str(alloca);
            self.fn_buf.push('\n');
        }
        for line in &self.body_lines {
            self.fn_buf.push_str(line);
            self.fn_buf.push('\n');
        }
        self.fn_buf.push_str("}\n\n");

        // Emit actor methods: define <ret> @<Name>_<method>(ptr %self, ...)
        for m in &a.methods {
            let sym = format!("{}_{}", a.name, m.name);
            let has_self = m.params.first().map(|p| p.is_self).unwrap_or(false);
            if has_self {
                self.gen_function(m, &sym);
            } else {
                let mut m_clone = m.clone();
                m_clone.params.insert(
                    0,
                    Param {
                        name: "self".to_string(),
                        ty: Type::ActorRef(a.name.clone()),
                        is_self: true,
                        span: m.span,
                    },
                );
                self.gen_function(&m_clone, &sym);
            }
        }
    }

    fn gen_function(&mut self, f: &FunctionDecl, symbol_name: &str) {
        self.tmp_counter = 0;
        self.alloca_counter = 0;
        self.entry_allocas.clear();
        self.body_lines.clear();
        self.scopes.clear();
        self.scopes.push(HashMap::new());
        self.loop_stack.clear();
        self.terminated = false;

        let is_main_void = symbol_name == "main" && f.return_type == Type::Void;
        self.current_is_main_void = is_main_void;
        self.current_ret_type = if is_main_void {
            Type::I32
        } else {
            f.return_type.clone()
        };

        let ret_ty = self.llvm_type(&self.current_ret_type);
        let mut sig_params = Vec::with_capacity(f.params.len());
        let mut param_stores = Vec::with_capacity(f.params.len());

        for p in &f.params {
            let p_ty = self.llvm_type(&p.ty);
            let p_name = Self::sanitize_ident(&p.name);
            sig_params.push(format!("{} %{}", p_ty, p_name));
            let addr = format!("%{}.addr", p_name);
            self.entry_allocas
                .push(format!("  {} = alloca {}", addr, p_ty));
            param_stores.push(format!("  store {} %{}, ptr {}", p_ty, p_name, addr));
            if let Some(scope) = self.scopes.last_mut() {
                scope.insert(p.name.clone(), (addr, p.ty.clone()));
            }
        }

        self.body_lines.extend(param_stores);

        for stmt in &f.body {
            self.gen_stmt(stmt);
        }

        if !self.terminated {
            if is_main_void {
                self.emit_line("ret i32 0");
            } else if f.return_type == Type::Void {
                self.emit_line("ret void");
            } else {
                let z = Self::zero_value(&f.return_type);
                self.emit_line(format!("ret {} {}", ret_ty, z));
            }
            self.terminated = true;
        }

        let _ = writeln!(
            self.fn_buf,
            "define {} @{}({}) {{",
            ret_ty,
            Self::sanitize_ident(symbol_name),
            sig_params.join(", ")
        );
        self.fn_buf.push_str("entry:\n");
        for alloca in &self.entry_allocas {
            self.fn_buf.push_str(alloca);
            self.fn_buf.push('\n');
        }
        for line in &self.body_lines {
            self.fn_buf.push_str(line);
            self.fn_buf.push('\n');
        }
        self.fn_buf.push_str("}\n\n");
    }

    fn gen_stmt(&mut self, stmt: &Statement) {
        if self.terminated {
            return;
        }
        match &stmt.kind {
            StmtKind::Let {
                name, ty, value, ..
            } => {
                let (val, inferred_ty) = self.gen_expr(value);
                let var_ty = self
                    .type_info
                    .var_types
                    .get(&stmt.id)
                    .cloned()
                    .or_else(|| ty.clone())
                    .unwrap_or_else(|| inferred_ty.clone());
                let addr = self.alloc_local(name, &var_ty);
                if var_ty != Type::Void {
                    let llvm_ty = self.llvm_type(&var_ty);
                    let coerced = self.coerce_value(&val, &inferred_ty, &var_ty);
                    self.emit_line(format!("store {} {}, ptr {}", llvm_ty, coerced, addr));
                }
            }
            StmtKind::LetTuple {
                bindings,
                ty,
                value,
            } => {
                let (val, val_ty) = self.gen_expr(value);
                let tup_ty = self
                    .type_info
                    .var_types
                    .get(&stmt.id)
                    .cloned()
                    .or_else(|| ty.clone())
                    .unwrap_or(val_ty);
                self.bind_tuple_patterns(&val, &tup_ty, bindings);
            }
            StmtKind::Assign { target, value } => match &target.kind {
                ExprKind::Ident(name) => {
                    let (val, val_ty) = self.gen_expr(value);
                    if let Some((addr, target_ty)) = self.lookup_local(name) {
                        if target_ty != Type::Void {
                            let llvm_ty = self.llvm_type(&target_ty);
                            let coerced = self.coerce_value(&val, &val_ty, &target_ty);
                            self.emit_line(format!("store {} {}, ptr {}", llvm_ty, coerced, addr));
                        }
                    } else {
                        self.emit_comment(format!("unsupported: assign to unknown '{}'", name));
                    }
                }
                ExprKind::FieldAccess { receiver, field } => {
                    let (val, val_ty) = self.gen_expr(value);
                    let (recv_val, recv_ty) = self.gen_expr(receiver);
                    if let Some((agg_llvm, idx, field_ty)) =
                        self.resolve_field_info(&recv_ty, field)
                    {
                        if field_ty != Type::Void {
                            let gep = self.next_tmp();
                            self.emit_line(format!(
                                "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 {}",
                                gep, agg_llvm, recv_val, idx
                            ));
                            let coerced = self.coerce_value(&val, &val_ty, &field_ty);
                            self.emit_line(format!(
                                "store {} {}, ptr {}",
                                self.llvm_type(&field_ty),
                                coerced,
                                gep
                            ));
                        }
                    } else {
                        self.emit_comment(format!("unsupported: assign to field '{}'", field));
                    }
                }
                ExprKind::TupleIndex { receiver, index } => {
                    let (val, val_ty) = self.gen_expr(value);
                    let (recv_val, recv_ty) = self.gen_expr(receiver);
                    let elem_tys = match Self::unwrap_ref_type(&recv_ty) {
                        Type::Tuple(tys) => Some(tys.clone()),
                        _ => None,
                    };
                    if let Some(elem_tys) = elem_tys {
                        let tup_llvm = self.ensure_tuple_type(&elem_tys);
                        let elem_ty = elem_tys.get(*index).cloned().unwrap_or(Type::I32);
                        if elem_ty != Type::Void {
                            let gep = self.next_tmp();
                            self.emit_line(format!(
                                "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 {}",
                                gep, tup_llvm, recv_val, index
                            ));
                            let coerced = self.coerce_value(&val, &val_ty, &elem_ty);
                            self.emit_line(format!(
                                "store {} {}, ptr {}",
                                self.llvm_type(&elem_ty),
                                coerced,
                                gep
                            ));
                        }
                    } else {
                        self.emit_comment(format!(
                            "unsupported: assign to tuple index {}",
                            index
                        ));
                    }
                }
                ExprKind::Index {
                    target: idx_target,
                    index,
                } => {
                    let (val, val_ty) = self.gen_expr(value);
                    let (target_val, target_ty) = self.gen_expr(idx_target);
                    let (idx_val, idx_ty) = self.gen_expr(index);
                    let size_ty = self.layout.size_ty();
                    let size_ast = self.size_ast_type();
                    let idx_sz = self.coerce_value(&idx_val, &idx_ty, &size_ast);
                    let elem_ty = match Self::unwrap_ref_type(&target_ty) {
                        Type::Vec(inner) => (**inner).clone(),
                        _ => self.expr_type(target),
                    };
                    if elem_ty != Type::Void {
                        let elem_llvm = self.llvm_type(&elem_ty);
                        let gep = self.next_tmp();
                        self.emit_line(format!(
                            "{} = getelementptr inbounds {}, ptr {}, {} {}",
                            gep, elem_llvm, target_val, size_ty, idx_sz
                        ));
                        let coerced = self.coerce_value(&val, &val_ty, &elem_ty);
                        self.emit_line(format!("store {} {}, ptr {}", elem_llvm, coerced, gep));
                    }
                }
                ExprKind::Unary {
                    op: UnaryOp::Deref,
                    operand,
                } => {
                    let (val, val_ty) = self.gen_expr(value);
                    let (ptr_val, ptr_ty) = self.gen_expr(operand);
                    let elem_ty = match &ptr_ty {
                        Type::Ref { inner, .. } | Type::Box(inner) => (**inner).clone(),
                        _ => self.expr_type(target),
                    };
                    if elem_ty != Type::Void {
                        let ptr_llvm = self.coerce_value(&ptr_val, &ptr_ty, &Type::Ptr);
                        let coerced = self.coerce_value(&val, &val_ty, &elem_ty);
                        self.emit_line(format!(
                            "store {} {}, ptr {}",
                            self.llvm_type(&elem_ty),
                            coerced,
                            ptr_llvm
                        ));
                    }
                }
                _ => {
                    self.emit_comment("unsupported: non-identifier assignment target");
                }
            },
            StmtKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                let (cond_val, cond_ty) = self.gen_expr(condition);
                let cond_i1 = self.coerce_to_bool(&cond_val, &cond_ty);
                let then_lbl = self.next_label("then");
                let merge_lbl = self.next_label("merge");

                if let Some(else_stmts) = else_branch {
                    let else_lbl = self.next_label("else");
                    self.emit_line(format!(
                        "br i1 {}, label %{}, label %{}",
                        cond_i1, then_lbl, else_lbl
                    ));

                    self.emit_label(&then_lbl);
                    self.scopes.push(HashMap::new());
                    for s in then_branch {
                        self.gen_stmt(s);
                    }
                    self.scopes.pop();
                    if !self.terminated {
                        self.emit_line(format!("br label %{}", merge_lbl));
                    }

                    self.emit_label(&else_lbl);
                    self.scopes.push(HashMap::new());
                    for s in else_stmts {
                        self.gen_stmt(s);
                    }
                    self.scopes.pop();
                    if !self.terminated {
                        self.emit_line(format!("br label %{}", merge_lbl));
                    }

                    self.emit_label(&merge_lbl);
                } else {
                    self.emit_line(format!(
                        "br i1 {}, label %{}, label %{}",
                        cond_i1, then_lbl, merge_lbl
                    ));

                    self.emit_label(&then_lbl);
                    self.scopes.push(HashMap::new());
                    for s in then_branch {
                        self.gen_stmt(s);
                    }
                    self.scopes.pop();
                    if !self.terminated {
                        self.emit_line(format!("br label %{}", merge_lbl));
                    }

                    self.emit_label(&merge_lbl);
                }
            }
            StmtKind::While { condition, body } => {
                let cond_lbl = self.next_label("while.cond");
                let body_lbl = self.next_label("while.body");
                let after_lbl = self.next_label("while.after");

                self.emit_line(format!("br label %{}", cond_lbl));

                self.emit_label(&cond_lbl);
                let (cond_val, cond_ty) = self.gen_expr(condition);
                let cond_i1 = self.coerce_to_bool(&cond_val, &cond_ty);
                self.emit_line(format!(
                    "br i1 {}, label %{}, label %{}",
                    cond_i1, body_lbl, after_lbl
                ));

                self.emit_label(&body_lbl);
                self.loop_stack.push(LoopLabels {
                    break_label: after_lbl.clone(),
                    continue_label: cond_lbl.clone(),
                });
                self.scopes.push(HashMap::new());
                for s in body {
                    self.gen_stmt(s);
                }
                self.scopes.pop();
                self.loop_stack.pop();
                if !self.terminated {
                    self.emit_line(format!("br label %{}", cond_lbl));
                }

                self.emit_label(&after_lbl);
            }
            StmtKind::ForRange {
                variable,
                start,
                end,
                body,
            } => {
                let (start_val, start_ty) = self.gen_expr(start);
                let (end_val, end_ty) = self.gen_expr(end);
                let loop_ty = self
                    .type_info
                    .var_types
                    .get(&stmt.id)
                    .cloned()
                    .unwrap_or(Type::I32);
                let llvm_ty = self.llvm_type(&loop_ty);
                let start_c = self.coerce_value(&start_val, &start_ty, &loop_ty);
                let end_c = self.coerce_value(&end_val, &end_ty, &loop_ty);

                self.scopes.push(HashMap::new());
                let idx_addr = self.alloc_local(variable, &loop_ty);
                self.emit_line(format!("store {} {}, ptr {}", llvm_ty, start_c, idx_addr));

                let cond_lbl = self.next_label("for.cond");
                let body_lbl = self.next_label("for.body");
                let step_lbl = self.next_label("for.step");
                let after_lbl = self.next_label("for.after");

                self.emit_line(format!("br label %{}", cond_lbl));

                self.emit_label(&cond_lbl);
                let cur = self.next_tmp();
                self.emit_line(format!("{} = load {}, ptr {}", cur, llvm_ty, idx_addr));
                let cmp = self.next_tmp();
                let pred = if Self::is_unsigned_int(&loop_ty) {
                    "ult"
                } else {
                    "slt"
                };
                self.emit_line(format!(
                    "{} = icmp {} {} {}, {}",
                    cmp, pred, llvm_ty, cur, end_c
                ));
                self.emit_line(format!(
                    "br i1 {}, label %{}, label %{}",
                    cmp, body_lbl, after_lbl
                ));

                self.emit_label(&body_lbl);
                self.loop_stack.push(LoopLabels {
                    break_label: after_lbl.clone(),
                    continue_label: step_lbl.clone(),
                });
                self.scopes.push(HashMap::new());
                for s in body {
                    self.gen_stmt(s);
                }
                self.scopes.pop();
                self.loop_stack.pop();
                if !self.terminated {
                    self.emit_line(format!("br label %{}", step_lbl));
                }

                self.emit_label(&step_lbl);
                let cur2 = self.next_tmp();
                self.emit_line(format!("{} = load {}, ptr {}", cur2, llvm_ty, idx_addr));
                let next_val = self.next_tmp();
                self.emit_line(format!("{} = add {} {}, 1", next_val, llvm_ty, cur2));
                self.emit_line(format!("store {} {}, ptr {}", llvm_ty, next_val, idx_addr));
                self.emit_line(format!("br label %{}", cond_lbl));

                self.emit_label(&after_lbl);
                self.scopes.pop();
            }
            StmtKind::ForEach {
                variable,
                iterable,
                body,
            } => {
                let (iter_val, iter_ty) = self.gen_expr(iterable);
                let elem_ty = self
                    .type_info
                    .var_types
                    .get(&stmt.id)
                    .cloned()
                    .or_else(|| match Self::unwrap_ref_type(&iter_ty) {
                        Type::Vec(inner) => Some((**inner).clone()),
                        _ => None,
                    })
                    .unwrap_or(Type::I32);
                let elem_llvm = self.llvm_type(&elem_ty);

                let size_ty = self.layout.size_ty();
                let vec_hdr = self.vec_header_ty();
                // Vec header layout: { ptr data, <size_ty> len, <size_ty> cap }
                let data_gep = self.next_tmp();
                self.emit_line(format!(
                    "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 0",
                    data_gep, vec_hdr, iter_val
                ));
                let data_ptr = self.next_tmp();
                self.emit_line(format!("{} = load ptr, ptr {}", data_ptr, data_gep));

                let len_gep = self.next_tmp();
                self.emit_line(format!(
                    "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 1",
                    len_gep, vec_hdr, iter_val
                ));
                let len_val = self.next_tmp();
                self.emit_line(format!("{} = load {}, ptr {}", len_val, size_ty, len_gep));

                self.scopes.push(HashMap::new());
                let idx_addr = self.alloc_typed_slot("foreach.idx", size_ty);
                self.emit_line(format!("store {} 0, ptr {}", size_ty, idx_addr));
                let elem_addr = self.alloc_local(variable, &elem_ty);

                let cond_lbl = self.next_label("foreach.cond");
                let body_lbl = self.next_label("foreach.body");
                let step_lbl = self.next_label("foreach.step");
                let after_lbl = self.next_label("foreach.after");

                self.emit_line(format!("br label %{}", cond_lbl));

                self.emit_label(&cond_lbl);
                let cur = self.next_tmp();
                self.emit_line(format!("{} = load {}, ptr {}", cur, size_ty, idx_addr));
                let cmp = self.next_tmp();
                self.emit_line(format!("{} = icmp slt {} {}, {}", cmp, size_ty, cur, len_val));
                self.emit_line(format!(
                    "br i1 {}, label %{}, label %{}",
                    cmp, body_lbl, after_lbl
                ));

                self.emit_label(&body_lbl);
                if elem_ty != Type::Void {
                    let elem_gep = self.next_tmp();
                    self.emit_line(format!(
                        "{} = getelementptr inbounds {}, ptr {}, {} {}",
                        elem_gep, elem_llvm, data_ptr, size_ty, cur
                    ));
                    let elem_val = self.next_tmp();
                    self.emit_line(format!(
                        "{} = load {}, ptr {}",
                        elem_val, elem_llvm, elem_gep
                    ));
                    self.emit_line(format!(
                        "store {} {}, ptr {}",
                        elem_llvm, elem_val, elem_addr
                    ));
                }
                self.loop_stack.push(LoopLabels {
                    break_label: after_lbl.clone(),
                    continue_label: step_lbl.clone(),
                });
                self.scopes.push(HashMap::new());
                for s in body {
                    self.gen_stmt(s);
                }
                self.scopes.pop();
                self.loop_stack.pop();
                if !self.terminated {
                    self.emit_line(format!("br label %{}", step_lbl));
                }

                self.emit_label(&step_lbl);
                let cur2 = self.next_tmp();
                self.emit_line(format!("{} = load {}, ptr {}", cur2, size_ty, idx_addr));
                let next_val = self.next_tmp();
                self.emit_line(format!("{} = add {} {}, 1", next_val, size_ty, cur2));
                self.emit_line(format!("store {} {}, ptr {}", size_ty, next_val, idx_addr));
                self.emit_line(format!("br label %{}", cond_lbl));

                self.emit_label(&after_lbl);
                self.scopes.pop();
            }
            StmtKind::Match { scrutinee, arms } => {
                self.gen_match_stmt(scrutinee, arms);
            }
            StmtKind::Return(expr_opt) => {
                if self.current_is_main_void {
                    self.emit_line("ret i32 0");
                } else if let Some(expr) = expr_opt {
                    let (val, val_ty) = self.gen_expr(expr);
                    let ret_ty = self.current_ret_type.clone();
                    if ret_ty == Type::Void {
                        self.emit_line("ret void");
                    } else {
                        let coerced = self.coerce_value(&val, &val_ty, &ret_ty);
                        self.emit_line(format!("ret {} {}", self.llvm_type(&ret_ty), coerced));
                    }
                } else if self.current_ret_type == Type::Void {
                    self.emit_line("ret void");
                } else {
                    let ret_ty = self.current_ret_type.clone();
                    self.emit_line(format!(
                        "ret {} {}",
                        self.llvm_type(&ret_ty),
                        Self::zero_value(&ret_ty)
                    ));
                }
                self.terminated = true;
            }
            StmtKind::Break => {
                if let Some(lbl) = self.loop_stack.last().map(|l| l.break_label.clone()) {
                    self.emit_line(format!("br label %{}", lbl));
                    self.terminated = true;
                } else {
                    self.emit_comment("unsupported: break outside loop");
                }
            }
            StmtKind::Continue => {
                if let Some(lbl) = self.loop_stack.last().map(|l| l.continue_label.clone()) {
                    self.emit_line(format!("br label %{}", lbl));
                    self.terminated = true;
                } else {
                    self.emit_comment("unsupported: continue outside loop");
                }
            }
            StmtKind::Unsafe(stmts) => {
                for s in stmts {
                    self.gen_stmt(s);
                }
            }
            StmtKind::Expr(expr) => {
                let _ = self.gen_expr(expr);
            }
        }
    }

    fn gen_expr(&mut self, expr: &Expression) -> (String, Type) {
        let (val, ty) = self.gen_expr_inner(expr);
        if let Some((concrete, trait_name, _is_mut)) =
            self.type_info.dyn_coercions.get(&expr.id).cloned()
        {
            return self.emit_dyn_coerce(&val, &concrete, &trait_name);
        }
        (val, ty)
    }

    fn gen_expr_inner(&mut self, expr: &Expression) -> (String, Type) {
        if self.terminated {
            let ty = self.expr_type(expr);
            return (Self::zero_value(&ty).to_string(), ty);
        }
        match &expr.kind {
            ExprKind::Literal(lit) => match lit {
                Literal::Int(v) => {
                    let ty = self
                        .type_info
                        .expr_types
                        .get(&expr.id)
                        .cloned()
                        .unwrap_or(Type::I32);
                    (v.to_string(), ty)
                }
                Literal::Float(v) => {
                    let ty = self
                        .type_info
                        .expr_types
                        .get(&expr.id)
                        .cloned()
                        .unwrap_or(Type::F64);
                    if ty == Type::F32 {
                        (Self::format_float_f32(*v), Type::F32)
                    } else {
                        (Self::format_float(*v), Type::F64)
                    }
                }
                Literal::Bool(b) => (if *b { "true" } else { "false" }.to_string(), Type::Bool),
                Literal::Char(c) => ((*c as u32).to_string(), Type::Char),
                Literal::Str(s) => {
                    let (sym, _len) = self.intern_string(s);
                    (sym, Type::Str)
                }
                Literal::Null => ("null".to_string(), Type::Ptr),
            },
            ExprKind::Ident(name) => {
                if let Some((addr, ty)) = self.lookup_local(name) {
                    if ty == Type::Void {
                        return ("".to_string(), Type::Void);
                    }
                    let tmp = self.next_tmp();
                    self.emit_line(format!(
                        "{} = load {}, ptr {}",
                        tmp,
                        self.llvm_type(&ty),
                        addr
                    ));
                    (tmp, ty)
                } else if let Some((sym, ty)) = self.consts.get(name).cloned() {
                    if ty == Type::Void {
                        return ("".to_string(), Type::Void);
                    }
                    let tmp = self.next_tmp();
                    self.emit_line(format!(
                        "{} = load {}, ptr {}",
                        tmp,
                        self.llvm_type(&ty),
                        sym
                    ));
                    (tmp, ty)
                } else if let Some((fn_name, sig)) = self
                    .type_info
                    .fn_value_idents
                    .get(&expr.id)
                    .cloned()
                    .or_else(|| {
                        self.type_info
                            .functions
                            .contains_key(name)
                            .then(|| name.clone())
                    })
                    .and_then(|fn_name| {
                        self.type_info
                            .functions
                            .get(&fn_name)
                            .cloned()
                            .map(|sig| (fn_name, sig))
                    })
                {
                    self.gen_fn_value(&fn_name, &sig)
                } else {
                    let ty = self.expr_type(expr);
                    self.emit_comment(format!("unsupported: ident '{}'", name));
                    (Self::zero_value(&ty).to_string(), ty)
                }
            }
            ExprKind::Binary { left, op, right } => self.gen_binary(expr.id, left, *op, right),
            ExprKind::Unary { op, operand } => self.gen_unary(expr.id, *op, operand),
            ExprKind::Call { callee, args, .. } => match callee.as_str() {
                "print" | "println" => self.gen_print(args),
                "string_from" => self.gen_string_from(args),
                "string_len" => self.gen_string_len(expr.id, args),
                "string_concat" => self.gen_string_concat(args),
                _ => self.gen_call(expr.id, callee, args),
            },
            ExprKind::Cast { expr: inner, ty } => {
                let (val, from_ty) = self.gen_expr(inner);
                let res = self.coerce_value(&val, &from_ty, ty);
                (res, ty.clone())
            }
            ExprKind::Block { stmts, tail } => {
                self.scopes.push(HashMap::new());
                for s in stmts {
                    self.gen_stmt(s);
                }
                let res = self.gen_expr(tail);
                self.scopes.pop();
                res
            }
            ExprKind::If {
                condition,
                then_expr,
                else_expr,
            } => {
                let res_ty = self.expr_type(expr);
                let llvm_res_ty = self.llvm_type(&res_ty);
                let (cond_val, cond_ty) = self.gen_expr(condition);
                let cond_i1 = self.coerce_to_bool(&cond_val, &cond_ty);

                let slot = if res_ty != Type::Void {
                    Some(self.alloc_temp_slot("if", &res_ty))
                } else {
                    None
                };

                let then_lbl = self.next_label("if.then");
                let else_lbl = self.next_label("if.else");
                let merge_lbl = self.next_label("if.merge");

                self.emit_line(format!(
                    "br i1 {}, label %{}, label %{}",
                    cond_i1, then_lbl, else_lbl
                ));

                self.emit_label(&then_lbl);
                let (tv, tt) = self.gen_expr(then_expr);
                if let Some(ref s) = slot {
                    if !self.terminated {
                        let tc = self.coerce_value(&tv, &tt, &res_ty);
                        self.emit_line(format!("store {} {}, ptr {}", llvm_res_ty, tc, s));
                    }
                }
                if !self.terminated {
                    self.emit_line(format!("br label %{}", merge_lbl));
                }

                self.emit_label(&else_lbl);
                let (ev, et) = self.gen_expr(else_expr);
                if let Some(ref s) = slot {
                    if !self.terminated {
                        let ec = self.coerce_value(&ev, &et, &res_ty);
                        self.emit_line(format!("store {} {}, ptr {}", llvm_res_ty, ec, s));
                    }
                }
                if !self.terminated {
                    self.emit_line(format!("br label %{}", merge_lbl));
                }

                self.emit_label(&merge_lbl);
                if let Some(s) = slot {
                    let out = self.next_tmp();
                    self.emit_line(format!("{} = load {}, ptr {}", out, llvm_res_ty, s));
                    (out, res_ty)
                } else {
                    ("".to_string(), Type::Void)
                }
            }
            ExprKind::FormatString { parts } => self.gen_format_string(parts),
            ExprKind::SelfValue => {
                if let Some((addr, ty)) = self.lookup_local("self") {
                    let tmp = self.next_tmp();
                    self.emit_line(format!(
                        "{} = load {}, ptr {}",
                        tmp,
                        self.llvm_type(&ty),
                        addr
                    ));
                    (tmp, ty)
                } else {
                    self.unsupported_expr(expr, "self")
                }
            }
            ExprKind::StructInit { name, fields, .. } => self.gen_struct_init(name, fields),
            ExprKind::EnumInit {
                enum_name,
                variant_name,
                payload,
                ..
            } => self.gen_enum_init(enum_name, variant_name, payload.as_deref()),
            ExprKind::Borrow { operand, mutable } => {
                if let ExprKind::Ident(name) = &operand.kind {
                    if let Some((addr, ty)) = self.lookup_local(name) {
                        if self.llvm_type(&ty) == "ptr" {
                            let tmp = self.next_tmp();
                            self.emit_line(format!("{} = load ptr, ptr {}", tmp, addr));
                            return (
                                tmp,
                                Type::Ref {
                                    mutable: *mutable,
                                    inner: Box::new(ty),
                                },
                            );
                        } else {
                            return (
                                addr,
                                Type::Ref {
                                    mutable: *mutable,
                                    inner: Box::new(ty),
                                },
                            );
                        }
                    }
                }
                let (val, ty) = self.gen_expr(operand);
                if self.llvm_type(&ty) == "ptr" {
                    (
                        val,
                        Type::Ref {
                            mutable: *mutable,
                            inner: Box::new(ty),
                        },
                    )
                } else {
                    let slot = self.alloc_temp_slot("borrow", &ty);
                    self.emit_line(format!(
                        "store {} {}, ptr {}",
                        self.llvm_type(&ty),
                        val,
                        slot
                    ));
                    (
                        slot,
                        Type::Ref {
                            mutable: *mutable,
                            inner: Box::new(ty),
                        },
                    )
                }
            }
            ExprKind::CallExpr { callee, args } => self.gen_call_expr(expr.id, callee, args),
            ExprKind::Closure {
                params,
                return_type,
                body,
            } => self.gen_closure(expr.id, params, return_type.as_ref(), body),
            ExprKind::MethodCall {
                receiver,
                method,
                args,
            } => self.gen_method_call(expr.id, receiver, method, args),
            ExprKind::FieldAccess { receiver, field } => {
                self.gen_field_access(expr, receiver, field)
            }
            ExprKind::Tuple(elems) => self.gen_tuple(elems),
            ExprKind::TupleIndex { receiver, index } => self.gen_tuple_index(expr, receiver, *index),
            ExprKind::Index { target, index } => self.gen_index(expr, target, index),
            ExprKind::Spawn { actor_name } => {
                let tmp = self.next_tmp();
                let safe = Self::sanitize_ident(actor_name);
                self.emit_line(format!("{} = call ptr @u_spawn_{}()", tmp, safe));
                (tmp, Type::ActorRef(actor_name.clone()))
            }
            ExprKind::Await(inner) => {
                let (val, ty) = self.gen_expr(inner);
                let inner_ty = match ty {
                    Type::Future(t) => *t,
                    other => other,
                };
                (val, inner_ty)
            }
            ExprKind::Try(inner) => self.gen_try(expr, inner),
            ExprKind::Match { scrutinee, arms } => self.gen_match_expr(expr, scrutinee, arms),
        }
    }

    fn gen_try(&mut self, expr: &Expression, inner: &Expression) -> (String, Type) {
        let (op_val, op_ty) = self.gen_expr(inner);
        let ok_ty = self.expr_type(expr);
        let (enum_name, ok_tag) = match self.type_info.try_info.get(&expr.id) {
            Some(crate::type_checker::TryKind::Result {
                expr_enum, ok_tag, ..
            }) => (expr_enum.clone(), *ok_tag),
            Some(crate::type_checker::TryKind::Option {
                expr_enum,
                some_tag,
                ..
            }) => (expr_enum.clone(), *some_tag),
            None => (
                Self::extract_named_type(&op_ty)
                    .unwrap_or("Result")
                    .to_string(),
                0,
            ),
        };
        let enum_llvm = format!("%enum.{}", Self::sanitize_ident(&enum_name));

        let tag_gep = self.next_tmp();
        self.emit_line(format!(
            "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 0",
            tag_gep, enum_llvm, op_val
        ));
        let tag_val = self.next_tmp();
        self.emit_line(format!("{} = load i32, ptr {}", tag_val, tag_gep));
        let is_ok = self.next_tmp();
        self.emit_line(format!("{} = icmp eq i32 {}, {}", is_ok, tag_val, ok_tag));

        let ok_lbl = self.next_label("try.ok");
        let err_lbl = self.next_label("try.err");
        self.emit_line(format!(
            "br i1 {}, label %{}, label %{}",
            is_ok, ok_lbl, err_lbl
        ));

        self.emit_label(&err_lbl);
        let ret_ty = self.current_ret_type.clone();
        if ret_ty == Type::Void {
            self.emit_line("ret void");
        } else {
            let coerced = self.coerce_value(&op_val, &op_ty, &ret_ty);
            self.emit_line(format!("ret {} {}", self.llvm_type(&ret_ty), coerced));
        }
        self.terminated = true;

        self.emit_label(&ok_lbl);
        if ok_ty == Type::Void {
            ("".to_string(), Type::Void)
        } else {
            let pay_gep = self.next_tmp();
            self.emit_line(format!(
                "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 1",
                pay_gep, enum_llvm, op_val
            ));
            let pay_ptr = self.next_tmp();
            self.emit_line(format!("{} = load ptr, ptr {}", pay_ptr, pay_gep));
            let out = self.next_tmp();
            self.emit_line(format!(
                "{} = load {}, ptr {}",
                out,
                self.llvm_type(&ok_ty),
                pay_ptr
            ));
            (out, ok_ty)
        }
    }

    fn unsupported_expr(&mut self, expr: &Expression, what: &str) -> (String, Type) {
        let ty = self.expr_type(expr);
        self.emit_comment(format!("unsupported: {}", what));
        (Self::zero_value(&ty).to_string(), ty)
    }

    fn gen_binary(
        &mut self,
        node_id: NodeId,
        left: &Expression,
        op: BinaryOp,
        right: &Expression,
    ) -> (String, Type) {
        let (lv, lt) = self.gen_expr(left);
        let (rv, rt) = self.gen_expr(right);
        let is_float = Self::is_float(&lt) || Self::is_float(&rt);
        let float_ty = if matches!(lt, Type::F64) || matches!(rt, Type::F64) {
            Type::F64
        } else {
            Type::F32
        };
        let out_ty = self
            .type_info
            .expr_types
            .get(&node_id)
            .cloned()
            .unwrap_or_else(|| match op {
                BinaryOp::Eq
                | BinaryOp::Ne
                | BinaryOp::Lt
                | BinaryOp::Le
                | BinaryOp::Gt
                | BinaryOp::Ge
                | BinaryOp::And
                | BinaryOp::Or => Type::Bool,
                _ => {
                    if is_float {
                        float_ty.clone()
                    } else {
                        self.promote_int_type(&lt, &rt)
                    }
                }
            });

        let tmp = self.next_tmp();
        match op {
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod => {
                if is_float {
                    let lc = self.coerce_value(&lv, &lt, &float_ty);
                    let rc = self.coerce_value(&rv, &rt, &float_ty);
                    let float_llvm = self.llvm_type(&float_ty);
                    let inst = match op {
                        BinaryOp::Add => "fadd",
                        BinaryOp::Sub => "fsub",
                        BinaryOp::Mul => "fmul",
                        BinaryOp::Div => "fdiv",
                        BinaryOp::Mod => "frem",
                        _ => unreachable!(),
                    };
                    self.emit_line(format!("{} = {} {} {}, {}", tmp, inst, float_llvm, lc, rc));
                    (tmp, float_ty)
                } else {
                    let op_ty = self.promote_int_type(&lt, &rt);
                    let lc = self.coerce_value(&lv, &lt, &op_ty);
                    let rc = self.coerce_value(&rv, &rt, &op_ty);
                    let unsigned = Self::is_unsigned_int(&op_ty);
                    let inst = match op {
                        BinaryOp::Add => "add",
                        BinaryOp::Sub => "sub",
                        BinaryOp::Mul => "mul",
                        BinaryOp::Div => if unsigned { "udiv" } else { "sdiv" },
                        BinaryOp::Mod => if unsigned { "urem" } else { "srem" },
                        _ => unreachable!(),
                    };
                    self.emit_line(format!(
                        "{} = {} {} {}, {}",
                        tmp,
                        inst,
                        self.llvm_type(&op_ty),
                        lc,
                        rc
                    ));
                    if Self::is_int(&out_ty) && self.llvm_type(&op_ty) != self.llvm_type(&out_ty) {
                        let res = self.coerce_value(&tmp, &op_ty, &out_ty);
                        (res, out_ty)
                    } else {
                        (tmp, out_ty)
                    }
                }
            }
            BinaryOp::Eq
            | BinaryOp::Ne
            | BinaryOp::Lt
            | BinaryOp::Le
            | BinaryOp::Gt
            | BinaryOp::Ge => {
                if is_float {
                    let lc = self.coerce_value(&lv, &lt, &float_ty);
                    let rc = self.coerce_value(&rv, &rt, &float_ty);
                    let float_llvm = self.llvm_type(&float_ty);
                    let pred = match op {
                        BinaryOp::Eq => "oeq",
                        BinaryOp::Ne => "one",
                        BinaryOp::Lt => "olt",
                        BinaryOp::Le => "ole",
                        BinaryOp::Gt => "ogt",
                        BinaryOp::Ge => "oge",
                        _ => unreachable!(),
                    };
                    self.emit_line(format!(
                        "{} = fcmp {} {} {}, {}",
                        tmp, pred, float_llvm, lc, rc
                    ));
                } else {
                    let cmp_ty = if matches!(lt, Type::Bool) && matches!(rt, Type::Bool) {
                        Type::Bool
                    } else if matches!(self.llvm_type(&lt), "ptr") {
                        Type::Ptr
                    } else {
                        self.promote_int_type(&lt, &rt)
                    };
                    let lc = self.coerce_value(&lv, &lt, &cmp_ty);
                    let rc = self.coerce_value(&rv, &rt, &cmp_ty);
                    let unsigned = Self::is_unsigned_int(&cmp_ty);
                    let pred = match op {
                        BinaryOp::Eq => "eq",
                        BinaryOp::Ne => "ne",
                        BinaryOp::Lt => if unsigned { "ult" } else { "slt" },
                        BinaryOp::Le => if unsigned { "ule" } else { "sle" },
                        BinaryOp::Gt => if unsigned { "ugt" } else { "sgt" },
                        BinaryOp::Ge => if unsigned { "uge" } else { "sge" },
                        _ => unreachable!(),
                    };
                    self.emit_line(format!(
                        "{} = icmp {} {} {}, {}",
                        tmp,
                        pred,
                        self.llvm_type(&cmp_ty),
                        lc,
                        rc
                    ));
                }
                (tmp, Type::Bool)
            }
            BinaryOp::And | BinaryOp::Or => {
                let lc = self.coerce_to_bool(&lv, &lt);
                let rc = self.coerce_to_bool(&rv, &rt);
                let inst = if op == BinaryOp::And { "and" } else { "or" };
                self.emit_line(format!("{} = {} i1 {}, {}", tmp, inst, lc, rc));
                (tmp, Type::Bool)
            }
            BinaryOp::BitAnd
            | BinaryOp::BitOr
            | BinaryOp::BitXor
            | BinaryOp::Shl
            | BinaryOp::Shr => {
                let op_ty = self.promote_int_type(&lt, &rt);
                let lc = self.coerce_value(&lv, &lt, &op_ty);
                let rc = self.coerce_value(&rv, &rt, &op_ty);
                let unsigned = Self::is_unsigned_int(&op_ty);
                let inst = match op {
                    BinaryOp::BitAnd => "and",
                    BinaryOp::BitOr => "or",
                    BinaryOp::BitXor => "xor",
                    BinaryOp::Shl => "shl",
                    BinaryOp::Shr => if unsigned { "lshr" } else { "ashr" },
                    _ => unreachable!(),
                };
                self.emit_line(format!(
                    "{} = {} {} {}, {}",
                    tmp,
                    inst,
                    self.llvm_type(&op_ty),
                    lc,
                    rc
                ));
                (tmp, op_ty)
            }
        }
    }

    fn gen_unary(
        &mut self,
        node_id: NodeId,
        op: UnaryOp,
        operand: &Expression,
    ) -> (String, Type) {
        let (val, ty) = self.gen_expr(operand);
        let tmp = self.next_tmp();
        match op {
            UnaryOp::Neg => {
                if ty == Type::F32 {
                    self.emit_line(format!("{} = fneg float {}", tmp, val));
                    (tmp, Type::F32)
                } else if ty == Type::F64 {
                    self.emit_line(format!("{} = fneg double {}", tmp, val));
                    (tmp, Type::F64)
                } else {
                    let int_ty = if Self::is_int(&ty) {
                        ty.clone()
                    } else {
                        Type::I32
                    };
                    let coerced = self.coerce_value(&val, &ty, &int_ty);
                    self.emit_line(format!(
                        "{} = sub {} 0, {}",
                        tmp,
                        self.llvm_type(&int_ty),
                        coerced
                    ));
                    (tmp, int_ty)
                }
            }
            UnaryOp::Not => {
                let b = self.coerce_to_bool(&val, &ty);
                self.emit_line(format!("{} = xor i1 {}, true", tmp, b));
                (tmp, Type::Bool)
            }
            UnaryOp::BitNot => {
                let int_ty = if Self::is_int(&ty) {
                    ty.clone()
                } else {
                    Type::I32
                };
                let coerced = self.coerce_value(&val, &ty, &int_ty);
                self.emit_line(format!(
                    "{} = xor {} {}, -1",
                    tmp,
                    self.llvm_type(&int_ty),
                    coerced
                ));
                (tmp, int_ty)
            }
            UnaryOp::Deref => {
                let out_ty = match &ty {
                    Type::Ref { inner, .. } | Type::Box(inner) => (**inner).clone(),
                    _ => self
                        .type_info
                        .expr_types
                        .get(&node_id)
                        .cloned()
                        .unwrap_or(Type::Ptr),
                };
                if out_ty == Type::Void {
                    ("".to_string(), Type::Void)
                } else {
                    self.emit_line(format!(
                        "{} = load {}, ptr {}",
                        tmp,
                        self.llvm_type(&out_ty),
                        val
                    ));
                    (tmp, out_ty)
                }
            }
        }
    }

    fn gen_print(&mut self, args: &[Expression]) -> (String, Type) {
        if args.is_empty() {
            let (empty, _) = self.intern_string("");
            self.emit_line(format!("call i32 @puts(ptr {})", empty));
            return ("".to_string(), Type::Void);
        }

        if args.len() == 1 {
            let (val, ty) = self.gen_expr(&args[0]);
            match ty {
                Type::Str | Type::OwnedStr => {
                    self.emit_line(format!("call i32 @puts(ptr {})", val));
                }
                Type::I8 | Type::I16 => {
                    let promoted = self.coerce_value(&val, &ty, &Type::I32);
                    let (fmt, _) = self.intern_string("%d\n");
                    self.emit_line(format!(
                        "call i32 (ptr, ...) @printf(ptr {}, i32 {})",
                        fmt, promoted
                    ));
                }
                Type::U8 | Type::U16 => {
                    let promoted = self.coerce_value(&val, &ty, &Type::U32);
                    let (fmt, _) = self.intern_string("%u\n");
                    self.emit_line(format!(
                        "call i32 (ptr, ...) @printf(ptr {}, i32 {})",
                        fmt, promoted
                    ));
                }
                Type::I32 => {
                    let (fmt, _) = self.intern_string("%d\n");
                    self.emit_line(format!("call i32 (ptr, ...) @printf(ptr {}, i32 {})", fmt, val));
                }
                Type::U32 => {
                    let (fmt, _) = self.intern_string("%u\n");
                    self.emit_line(format!("call i32 (ptr, ...) @printf(ptr {}, i32 {})", fmt, val));
                }
                Type::I64 => {
                    let (fmt, _) = self.intern_string("%lld\n");
                    self.emit_line(format!("call i32 (ptr, ...) @printf(ptr {}, i64 {})", fmt, val));
                }
                Type::U64 => {
                    let (fmt, _) = self.intern_string("%llu\n");
                    self.emit_line(format!("call i32 (ptr, ...) @printf(ptr {}, i64 {})", fmt, val));
                }
                Type::Char => {
                    let (fmt, _) = self.intern_string("%c\n");
                    self.emit_line(format!("call i32 (ptr, ...) @printf(ptr {}, i32 {})", fmt, val));
                }
                Type::USize => {
                    let size_ty = self.layout.size_ty();
                    let fmt_lit = if self.layout.ptr_bits == 32 {
                        "%u\n"
                    } else {
                        "%llu\n"
                    };
                    let (fmt, _) = self.intern_string(fmt_lit);
                    self.emit_line(format!(
                        "call i32 (ptr, ...) @printf(ptr {}, {} {})",
                        fmt, size_ty, val
                    ));
                }
                Type::F32 => {
                    let promoted = self.coerce_value(&val, &ty, &Type::F64);
                    let (fmt, _) = self.intern_string("%g\n");
                    self.emit_line(format!(
                        "call i32 (ptr, ...) @printf(ptr {}, double {})",
                        fmt, promoted
                    ));
                }
                Type::F64 => {
                    let (fmt, _) = self.intern_string("%g\n");
                    self.emit_line(format!(
                        "call i32 (ptr, ...) @printf(ptr {}, double {})",
                        fmt, val
                    ));
                }
                Type::Bool => {
                    let (t_str, _) = self.intern_string("true");
                    let (f_str, _) = self.intern_string("false");
                    let (fmt, _) = self.intern_string("%s\n");
                    let sel = self.next_tmp();
                    self.emit_line(format!(
                        "{} = select i1 {}, ptr {}, ptr {}",
                        sel, val, t_str, f_str
                    ));
                    self.emit_line(format!("call i32 (ptr, ...) @printf(ptr {}, ptr {})", fmt, sel));
                }
                _ => {
                    let (fmt, _) = self.intern_string("%p\n");
                    self.emit_line(format!("call i32 (ptr, ...) @printf(ptr {}, ptr {})", fmt, val));
                }
            }
            return ("".to_string(), Type::Void);
        }

        // Multiple arguments: build a space-separated printf format string.
        let mut fmt_str = String::new();
        let mut printf_args = Vec::with_capacity(args.len());
        for (i, arg) in args.iter().enumerate() {
            if i > 0 {
                fmt_str.push(' ');
            }
            let (val, ty) = self.gen_expr(arg);
            match ty {
                Type::Str | Type::OwnedStr => {
                    fmt_str.push_str("%s");
                    printf_args.push(format!("ptr {}", val));
                }
                Type::I8 | Type::I16 => {
                    let promoted = self.coerce_value(&val, &ty, &Type::I32);
                    fmt_str.push_str("%d");
                    printf_args.push(format!("i32 {}", promoted));
                }
                Type::U8 | Type::U16 => {
                    let promoted = self.coerce_value(&val, &ty, &Type::U32);
                    fmt_str.push_str("%u");
                    printf_args.push(format!("i32 {}", promoted));
                }
                Type::I32 => {
                    fmt_str.push_str("%d");
                    printf_args.push(format!("i32 {}", val));
                }
                Type::U32 => {
                    fmt_str.push_str("%u");
                    printf_args.push(format!("i32 {}", val));
                }
                Type::I64 => {
                    fmt_str.push_str("%lld");
                    printf_args.push(format!("i64 {}", val));
                }
                Type::U64 => {
                    fmt_str.push_str("%llu");
                    printf_args.push(format!("i64 {}", val));
                }
                Type::Char => {
                    fmt_str.push_str("%c");
                    printf_args.push(format!("i32 {}", val));
                }
                Type::USize => {
                    let size_ty = self.layout.size_ty();
                    fmt_str.push_str(if self.layout.ptr_bits == 32 {
                        "%u"
                    } else {
                        "%llu"
                    });
                    printf_args.push(format!("{} {}", size_ty, val));
                }
                Type::F32 => {
                    let promoted = self.coerce_value(&val, &ty, &Type::F64);
                    fmt_str.push_str("%g");
                    printf_args.push(format!("double {}", promoted));
                }
                Type::F64 => {
                    fmt_str.push_str("%g");
                    printf_args.push(format!("double {}", val));
                }
                Type::Bool => {
                    let (t_str, _) = self.intern_string("true");
                    let (f_str, _) = self.intern_string("false");
                    let sel = self.next_tmp();
                    self.emit_line(format!(
                        "{} = select i1 {}, ptr {}, ptr {}",
                        sel, val, t_str, f_str
                    ));
                    fmt_str.push_str("%s");
                    printf_args.push(format!("ptr {}", sel));
                }
                _ => {
                    fmt_str.push_str("%p");
                    printf_args.push(format!("ptr {}", val));
                }
            }
        }
        fmt_str.push('\n');
        let (fmt, _) = self.intern_string(&fmt_str);
        self.emit_line(format!(
            "call i32 (ptr, ...) @printf(ptr {}, {})",
            fmt,
            printf_args.join(", ")
        ));
        ("".to_string(), Type::Void)
    }

    fn gen_call(&mut self, node_id: NodeId, callee: &str, args: &[Expression]) -> (String, Type) {
        // Indirect call when `callee` refers to a local/param function/closure value.
        if let Some((slot, Type::Function { params, ret })) = self.lookup_local(callee) {
            let closure_ptr = self.next_tmp();
            self.emit_line(format!("{} = load ptr, ptr {}", closure_ptr, slot));
            let fn_slot = self.next_tmp();
            self.emit_line(format!(
                "{} = getelementptr inbounds {{ ptr, ptr }}, ptr {}, i32 0, i32 0",
                fn_slot, closure_ptr
            ));
            let fn_ptr = self.next_tmp();
            self.emit_line(format!("{} = load ptr, ptr {}", fn_ptr, fn_slot));
            let env_slot = self.next_tmp();
            self.emit_line(format!(
                "{} = getelementptr inbounds {{ ptr, ptr }}, ptr {}, i32 0, i32 1",
                env_slot, closure_ptr
            ));
            let env_ptr = self.next_tmp();
            self.emit_line(format!("{} = load ptr, ptr {}", env_ptr, env_slot));

            let mut typed_args = Vec::with_capacity(args.len() + 1);
            typed_args.push(format!("ptr {}", env_ptr));
            for (i, arg) in args.iter().enumerate() {
                let (val, arg_ty) = self.gen_expr(arg);
                let target_ty = params.get(i).cloned().unwrap_or_else(|| arg_ty.clone());
                let coerced = self.coerce_value(&val, &arg_ty, &target_ty);
                typed_args.push(format!("{} {}", self.llvm_type(&target_ty), coerced));
            }
            let ret_ty = *ret;
            if ret_ty == Type::Void {
                self.emit_line(format!("call void {}({})", fn_ptr, typed_args.join(", ")));
                return ("".to_string(), Type::Void);
            }
            let ret_llvm = self.llvm_type(&ret_ty);
            let tmp = self.next_tmp();
            self.emit_line(format!(
                "{} = call {} {}({})",
                tmp,
                ret_llvm,
                fn_ptr,
                typed_args.join(", ")
            ));
            return (tmp, ret_ty);
        }

        // Common heap/collection builtins so LLVM IR stays self-contained for clang/llc.
        match callee {
            "box_new" => {
                let ret_ty = self
                    .type_info
                    .expr_types
                    .get(&node_id)
                    .cloned()
                    .unwrap_or(Type::Ptr);
                let ptr_tmp = self.next_tmp();
                self.emit_line(format!(
                    "{} = call ptr @malloc({} 8)",
                    ptr_tmp,
                    self.layout.size_ty()
                ));
                if let Some(arg) = args.first() {
                    let (val, arg_ty) = self.gen_expr(arg);
                    if arg_ty != Type::Void {
                        self.emit_line(format!(
                            "store {} {}, ptr {}",
                            self.llvm_type(&arg_ty),
                            val,
                            ptr_tmp
                        ));
                    }
                }
                return (ptr_tmp, ret_ty);
            }
            "vec_new" | "hashmap_new" => {
                let ret_ty = self
                    .type_info
                    .expr_types
                    .get(&node_id)
                    .cloned()
                    .unwrap_or(Type::Ptr);
                let size_ty = self.layout.size_ty();
                let vec_hdr = self.vec_header_ty();
                let hdr_bytes = self.vec_header_bytes();
                let ptr_tmp = self.next_tmp();
                self.emit_line(format!(
                    "{} = call ptr @malloc({} {})",
                    ptr_tmp, size_ty, hdr_bytes
                ));
                self.emit_line(format!("store {} zeroinitializer, ptr {}", vec_hdr, ptr_tmp));
                return (ptr_tmp, ret_ty);
            }
            "drop" => {
                return ("".to_string(), Type::Void);
            }
            "actor_send_timeout" | "actor_call_timeout" => {
                for arg in args {
                    let _ = self.gen_expr(arg);
                }
                self.emit_line(format!("; unsupported: {}", callee));
                return ("false".to_string(), Type::Bool);
            }
            "int_to_string" | "float_to_string" => {
                self.uses_snprintf = true;
                let (val, arg_ty) = if let Some(arg) = args.first() {
                    self.gen_expr(arg)
                } else {
                    ("0".to_string(), Type::I64)
                };
                let (fmt, coerced, llvm_ty) = if callee == "int_to_string" {
                    if arg_ty == Type::U64 {
                        ("%llu", val, "i64")
                    } else {
                        let c = self.coerce_value(&val, &arg_ty, &Type::I64);
                        ("%lld", c, "i64")
                    }
                } else {
                    let c = self.coerce_value(&val, &arg_ty, &Type::F64);
                    ("%g", c, "double")
                };
                let (fmt_ptr, _) = self.intern_string(fmt);
                let size_ty = self.layout.size_ty();
                let len_tmp = self.next_tmp();
                self.emit_line(format!(
                    "{} = call i32 (ptr, {}, ptr, ...) @snprintf(ptr null, {} 0, ptr {}, {} {})",
                    len_tmp, size_ty, size_ty, fmt_ptr, llvm_ty, coerced
                ));
                let len_sz = if size_ty == "i64" {
                    let tmp = self.next_tmp();
                    self.emit_line(format!("{} = sext i32 {} to i64", tmp, len_tmp));
                    tmp
                } else {
                    len_tmp
                };
                let sz = self.next_tmp();
                self.emit_line(format!("{} = add {} {}, 1", sz, size_ty, len_sz));
                let buf = self.next_tmp();
                self.emit_line(format!("{} = call ptr @malloc({} {})", buf, size_ty, sz));
                let _w = self.next_tmp();
                self.emit_line(format!(
                    "{} = call i32 (ptr, {}, ptr, ...) @snprintf(ptr {}, {} {}, ptr {}, {} {})",
                    _w, size_ty, buf, size_ty, sz, fmt_ptr, llvm_ty, coerced
                ));
                return (buf, Type::OwnedStr);
            }
            _ => {}
        }

        let sig = self.type_info.functions.get(callee).cloned();
        let ret_ty = sig
            .as_ref()
            .map(|s| s.return_type.clone())
            .or_else(|| self.type_info.expr_types.get(&node_id).cloned())
            .unwrap_or(Type::Void);

        let mut typed_args = Vec::with_capacity(args.len());
        for (i, arg) in args.iter().enumerate() {
            let (val, arg_ty) = self.gen_expr(arg);
            let target_ty = sig
                .as_ref()
                .and_then(|s| s.params.get(i))
                .cloned()
                .unwrap_or(arg_ty.clone());
            let coerced = self.coerce_value(&val, &arg_ty, &target_ty);
            typed_args.push(format!("{} {}", self.llvm_type(&target_ty), coerced));
        }

        let sym = Self::sanitize_ident(callee);
        let ret_llvm = self.llvm_type(&ret_ty);
        if ret_ty == Type::Void {
            self.emit_line(format!("call void @{}({})", sym, typed_args.join(", ")));
            ("".to_string(), Type::Void)
        } else {
            let tmp = self.next_tmp();
            self.emit_line(format!(
                "{} = call {} @{}({})",
                tmp,
                ret_llvm,
                sym,
                typed_args.join(", ")
            ));
            (tmp, ret_ty)
        }
    }

    fn gen_struct_init(
        &mut self,
        name: &str,
        fields: &[(String, Expression)],
    ) -> (String, Type) {
        let safe = Self::sanitize_ident(name);
        let struct_llvm = format!("%struct.{}", safe);
        let struct_info = self.type_info.structs.get(name).cloned();
        let slot = self.alloc_typed_slot("struct", &struct_llvm);

        for (pos, (fname, fexpr)) in fields.iter().enumerate() {
            let (val, val_ty) = self.gen_expr(fexpr);
            let (idx, target_ty) = struct_info
                .as_ref()
                .and_then(|s| {
                    s.fields
                        .iter()
                        .position(|(n, _)| n == fname)
                        .map(|i| (i, s.fields[i].1.clone()))
                })
                .unwrap_or((pos, val_ty.clone()));
            if target_ty != Type::Void {
                let coerced = self.coerce_value(&val, &val_ty, &target_ty);
                let gep = self.next_tmp();
                self.emit_line(format!(
                    "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 {}",
                    gep, struct_llvm, slot, idx
                ));
                self.emit_line(format!(
                    "store {} {}, ptr {}",
                    self.llvm_type(&target_ty),
                    coerced,
                    gep
                ));
            }
        }
        (slot, Type::Named(name.to_string()))
    }

    fn gen_field_access(
        &mut self,
        expr: &Expression,
        receiver: &Expression,
        field: &str,
    ) -> (String, Type) {
        let (recv_val, recv_ty) = self.gen_expr(receiver);
        let (agg_llvm, idx, field_ty) = match self.resolve_field_info(&recv_ty, field) {
            Some(entry) => entry,
            None => {
                return self.unsupported_expr(expr, &format!("field access {}", field));
            }
        };
        if field_ty == Type::Void {
            ("".to_string(), Type::Void)
        } else {
            let gep = self.next_tmp();
            self.emit_line(format!(
                "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 {}",
                gep, agg_llvm, recv_val, idx
            ));
            let tmp = self.next_tmp();
            self.emit_line(format!(
                "{} = load {}, ptr {}",
                tmp,
                self.llvm_type(&field_ty),
                gep
            ));
            (tmp, field_ty)
        }
    }

    fn gen_tuple(&mut self, elems: &[Expression]) -> (String, Type) {
        let mut vals = Vec::with_capacity(elems.len());
        let mut elem_tys = Vec::with_capacity(elems.len());
        for e in elems {
            let (v, t) = self.gen_expr(e);
            elem_tys.push(t.clone());
            vals.push((v, t));
        }
        let tup_llvm = self.ensure_tuple_type(&elem_tys);
        let slot = self.alloc_typed_slot("tup", &tup_llvm);
        for (i, (v, t)) in vals.iter().enumerate() {
            if *t != Type::Void {
                let gep = self.next_tmp();
                self.emit_line(format!(
                    "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 {}",
                    gep, tup_llvm, slot, i
                ));
                self.emit_line(format!("store {} {}, ptr {}", self.llvm_type(t), v, gep));
            }
        }
        (slot, Type::Tuple(elem_tys))
    }

    fn gen_tuple_index(
        &mut self,
        expr: &Expression,
        receiver: &Expression,
        index: usize,
    ) -> (String, Type) {
        let (recv_val, recv_ty) = self.gen_expr(receiver);
        let elem_tys = match Self::unwrap_ref_type(&recv_ty) {
            Type::Tuple(tys) => tys.clone(),
            _ => {
                return self.unsupported_expr(expr, &format!("tuple index {}", index));
            }
        };
        let tup_llvm = self.ensure_tuple_type(&elem_tys);
        let elem_ty = elem_tys.get(index).cloned().unwrap_or(Type::I32);
        let gep = self.next_tmp();
        self.emit_line(format!(
            "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 {}",
            gep, tup_llvm, recv_val, index
        ));
        if elem_ty == Type::Void {
            ("".to_string(), Type::Void)
        } else {
            let tmp = self.next_tmp();
            self.emit_line(format!(
                "{} = load {}, ptr {}",
                tmp,
                self.llvm_type(&elem_ty),
                gep
            ));
            (tmp, elem_ty)
        }
    }

    fn bind_tuple_patterns(&mut self, tup_ptr: &str, tup_ty: &Type, bindings: &[TuplePattern]) {
        let elem_tys = match Self::unwrap_ref_type(tup_ty) {
            Type::Tuple(tys) => tys.clone(),
            _ => {
                self.emit_comment("unsupported: non-tuple destructuring target");
                return;
            }
        };
        let tup_llvm = self.ensure_tuple_type(&elem_tys);
        for (i, pat) in bindings.iter().enumerate() {
            let elem_ty = elem_tys.get(i).cloned().unwrap_or(Type::I32);
            match pat {
                TuplePattern::Wildcard => {}
                TuplePattern::Ident { name, .. } => {
                    let addr = self.alloc_local(name, &elem_ty);
                    if elem_ty != Type::Void {
                        let gep = self.next_tmp();
                        self.emit_line(format!(
                            "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 {}",
                            gep, tup_llvm, tup_ptr, i
                        ));
                        let loaded = self.next_tmp();
                        let llvm_ty = self.llvm_type(&elem_ty);
                        self.emit_line(format!("{} = load {}, ptr {}", loaded, llvm_ty, gep));
                        self.emit_line(format!("store {} {}, ptr {}", llvm_ty, loaded, addr));
                    }
                }
                TuplePattern::Tuple(sub_pats) => {
                    let gep = self.next_tmp();
                    self.emit_line(format!(
                        "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 {}",
                        gep, tup_llvm, tup_ptr, i
                    ));
                    let sub_ptr = self.next_tmp();
                    self.emit_line(format!("{} = load ptr, ptr {}", sub_ptr, gep));
                    self.bind_tuple_patterns(&sub_ptr, &elem_ty, sub_pats);
                }
            }
        }
    }

    fn gen_enum_init(
        &mut self,
        enum_name: &str,
        variant_name: &str,
        payload: Option<&Expression>,
    ) -> (String, Type) {
        let safe = Self::sanitize_ident(enum_name);
        let enum_llvm = format!("%enum.{}", safe);
        let variant_info = self
            .type_info
            .enums
            .get(enum_name)
            .and_then(|e| e.variants.iter().find(|v| v.name == variant_name).cloned());
        let (tag, expected_payload) = match variant_info {
            Some(v) => (v.tag, v.payload),
            None => (0, None),
        };
        let slot = self.alloc_typed_slot("enum", &enum_llvm);

        let tag_gep = self.next_tmp();
        self.emit_line(format!(
            "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 0",
            tag_gep, enum_llvm, slot
        ));
        self.emit_line(format!("store i32 {}, ptr {}", tag, tag_gep));

        let pay_gep = self.next_tmp();
        self.emit_line(format!(
            "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 1",
            pay_gep, enum_llvm, slot
        ));

        if let Some(p_expr) = payload {
            let (pval, pval_ty) = self.gen_expr(p_expr);
            let target_ty = expected_payload.unwrap_or_else(|| pval_ty.clone());
            let size = self.llvm_type_size(&target_ty).max(1);
            let heap_ptr = self.next_tmp();
            self.emit_line(format!(
                "{} = call ptr @malloc({} {})",
                heap_ptr,
                self.layout.size_ty(),
                size
            ));
            if target_ty != Type::Void {
                let coerced = self.coerce_value(&pval, &pval_ty, &target_ty);
                self.emit_line(format!(
                    "store {} {}, ptr {}",
                    self.llvm_type(&target_ty),
                    coerced,
                    heap_ptr
                ));
            }
            self.emit_line(format!("store ptr {}, ptr {}", heap_ptr, pay_gep));
        } else {
            self.emit_line(format!("store ptr null, ptr {}", pay_gep));
        }

        (slot, Type::Named(enum_name.to_string()))
    }

    fn resolve_enum_arm_info(
        &self,
        scrut_ty: &Type,
        pattern: &MatchPattern,
        arm_id: Option<NodeId>,
    ) -> Option<(String, usize, Option<Type>)> {
        if let Some(id) = arm_id {
            if let Some((ename, Some(tag), bind_ty)) = self.type_info.match_arm_info.get(&id) {
                return Some((ename.clone(), *tag, bind_ty.clone()));
            }
        }
        if let MatchPattern::Variant {
            enum_name,
            variant_name,
            ..
        } = pattern
        {
            let ename = enum_name
                .as_deref()
                .or_else(|| Self::extract_named_type(scrut_ty))?;
            let einfo = self.type_info.enums.get(ename)?;
            let vinfo = einfo.variants.iter().find(|v| v.name == *variant_name)?;
            return Some((ename.to_string(), vinfo.tag, vinfo.payload.clone()));
        }
        None
    }

    fn gen_pattern_match_cond(
        &mut self,
        scrut_val: &str,
        scrut_ty: &Type,
        pattern: &MatchPattern,
        arm_id: Option<NodeId>,
    ) -> String {
        match pattern {
            MatchPattern::Wildcard | MatchPattern::Ident(_) => "true".to_string(),
            MatchPattern::Literal(lit) => match lit {
                Literal::Int(v) => {
                    let cmp_ty = if Self::is_int(scrut_ty) {
                        scrut_ty.clone()
                    } else {
                        Type::I32
                    };
                    let sc = self.coerce_value(scrut_val, scrut_ty, &cmp_ty);
                    let tmp = self.next_tmp();
                    self.emit_line(format!(
                        "{} = icmp eq {} {}, {}",
                        tmp,
                        self.llvm_type(&cmp_ty),
                        sc,
                        v
                    ));
                    tmp
                }
                Literal::Bool(b) => {
                    let sb = self.coerce_to_bool(scrut_val, scrut_ty);
                    let tmp = self.next_tmp();
                    self.emit_line(format!(
                        "{} = icmp eq i1 {}, {}",
                        tmp,
                        sb,
                        if *b { "true" } else { "false" }
                    ));
                    tmp
                }
                Literal::Char(c) => {
                    let sc = self.coerce_value(scrut_val, scrut_ty, &Type::Char);
                    let tmp = self.next_tmp();
                    self.emit_line(format!(
                        "{} = icmp eq i32 {}, {}",
                        tmp,
                        sc,
                        *c as u32
                    ));
                    tmp
                }
                Literal::Str(s) => {
                    let (sym, _) = self.intern_string(s);
                    let tmp = self.next_tmp();
                    self.emit_line(format!("{} = icmp eq ptr {}, {}", tmp, scrut_val, sym));
                    tmp
                }
                Literal::Null => {
                    let tmp = self.next_tmp();
                    self.emit_line(format!("{} = icmp eq ptr {}, null", tmp, scrut_val));
                    tmp
                }
                Literal::Float(v) => {
                    let cmp_ty = if *scrut_ty == Type::F32 {
                        Type::F32
                    } else {
                        Type::F64
                    };
                    let sc = self.coerce_value(scrut_val, scrut_ty, &cmp_ty);
                    let lit_val = if cmp_ty == Type::F32 {
                        Self::format_float_f32(*v)
                    } else {
                        Self::format_float(*v)
                    };
                    let tmp = self.next_tmp();
                    self.emit_line(format!(
                        "{} = fcmp oeq {} {}, {}",
                        tmp,
                        self.llvm_type(&cmp_ty),
                        sc,
                        lit_val
                    ));
                    tmp
                }
            },
            MatchPattern::Variant { .. } => {
                if let Some((ename, tag, _)) =
                    self.resolve_enum_arm_info(scrut_ty, pattern, arm_id)
                {
                    let enum_llvm = format!("%enum.{}", Self::sanitize_ident(&ename));
                    let tag_gep = self.next_tmp();
                    self.emit_line(format!(
                        "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 0",
                        tag_gep, enum_llvm, scrut_val
                    ));
                    let tag_val = self.next_tmp();
                    self.emit_line(format!("{} = load i32, ptr {}", tag_val, tag_gep));
                    let cmp = self.next_tmp();
                    self.emit_line(format!("{} = icmp eq i32 {}, {}", cmp, tag_val, tag));
                    cmp
                } else {
                    self.emit_comment("unsupported: unresolved enum variant pattern");
                    "false".to_string()
                }
            }
            MatchPattern::Tuple(sub_pats) => {
                let elem_tys = match Self::unwrap_ref_type(scrut_ty) {
                    Type::Tuple(tys) => tys.clone(),
                    _ => {
                        self.emit_comment("unsupported: tuple pattern on non-tuple");
                        return "false".to_string();
                    }
                };
                let tup_llvm = self.ensure_tuple_type(&elem_tys);
                let mut acc: Option<String> = None;
                for (i, sub_pat) in sub_pats.iter().enumerate() {
                    if matches!(sub_pat, MatchPattern::Wildcard | MatchPattern::Ident(_)) {
                        continue;
                    }
                    let elem_ty = elem_tys.get(i).cloned().unwrap_or(Type::I32);
                    let gep = self.next_tmp();
                    self.emit_line(format!(
                        "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 {}",
                        gep, tup_llvm, scrut_val, i
                    ));
                    let ev = self.next_tmp();
                    self.emit_line(format!(
                        "{} = load {}, ptr {}",
                        ev,
                        self.llvm_type(&elem_ty),
                        gep
                    ));
                    let sub_cond = self.gen_pattern_match_cond(&ev, &elem_ty, sub_pat, None);
                    acc = Some(match acc {
                        None => sub_cond,
                        Some(prev) => {
                            let combined = self.next_tmp();
                            self.emit_line(format!(
                                "{} = and i1 {}, {}",
                                combined, prev, sub_cond
                            ));
                            combined
                        }
                    });
                }
                acc.unwrap_or_else(|| "true".to_string())
            }
        }
    }

    fn bind_match_pattern(
        &mut self,
        scrut_val: &str,
        scrut_ty: &Type,
        pattern: &MatchPattern,
        arm_id: Option<NodeId>,
    ) {
        match pattern {
            MatchPattern::Wildcard | MatchPattern::Literal(_) => {}
            MatchPattern::Ident(name) => {
                let addr = self.alloc_local(name, scrut_ty);
                if *scrut_ty != Type::Void {
                    self.emit_line(format!(
                        "store {} {}, ptr {}",
                        self.llvm_type(scrut_ty),
                        scrut_val,
                        addr
                    ));
                }
            }
            MatchPattern::Variant {
                binding: Some(bname),
                ..
            } => {
                if let Some((ename, _, Some(bind_ty))) =
                    self.resolve_enum_arm_info(scrut_ty, pattern, arm_id)
                {
                    let enum_llvm = format!("%enum.{}", Self::sanitize_ident(&ename));
                    let pay_gep = self.next_tmp();
                    self.emit_line(format!(
                        "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 1",
                        pay_gep, enum_llvm, scrut_val
                    ));
                    let pay_ptr = self.next_tmp();
                    self.emit_line(format!("{} = load ptr, ptr {}", pay_ptr, pay_gep));
                    let addr = self.alloc_local(bname, &bind_ty);
                    if bind_ty != Type::Void {
                        let llvm_ty = self.llvm_type(&bind_ty);
                        let loaded = self.next_tmp();
                        self.emit_line(format!("{} = load {}, ptr {}", loaded, llvm_ty, pay_ptr));
                        self.emit_line(format!("store {} {}, ptr {}", llvm_ty, loaded, addr));
                    }
                }
            }
            MatchPattern::Variant { binding: None, .. } => {}
            MatchPattern::Tuple(sub_pats) => {
                if let Type::Tuple(elem_tys) = Self::unwrap_ref_type(scrut_ty) {
                    let elem_tys = elem_tys.clone();
                    let tup_llvm = self.ensure_tuple_type(&elem_tys);
                    for (i, sub_pat) in sub_pats.iter().enumerate() {
                        if matches!(sub_pat, MatchPattern::Wildcard | MatchPattern::Literal(_)) {
                            continue;
                        }
                        let elem_ty = elem_tys.get(i).cloned().unwrap_or(Type::I32);
                        let gep = self.next_tmp();
                        self.emit_line(format!(
                            "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 {}",
                            gep, tup_llvm, scrut_val, i
                        ));
                        let ev = self.next_tmp();
                        self.emit_line(format!(
                            "{} = load {}, ptr {}",
                            ev,
                            self.llvm_type(&elem_ty),
                            gep
                        ));
                        self.bind_match_pattern(&ev, &elem_ty, sub_pat, None);
                    }
                }
            }
        }
    }

    fn gen_match_stmt(&mut self, scrutinee: &Expression, arms: &[MatchArm]) {
        let (scrut_val, scrut_ty) = self.gen_expr(scrutinee);
        let merge_lbl = self.next_label("match.end");

        for arm in arms {
            if self.terminated {
                break;
            }
            let arm_lbl = self.next_label("match.arm");
            let next_lbl = self.next_label("match.next");
            let cond =
                self.gen_pattern_match_cond(&scrut_val, &scrut_ty, &arm.pattern, Some(arm.id));
            if cond == "true" {
                self.emit_line(format!("br label %{}", arm_lbl));
                self.terminated = true;
            } else {
                self.emit_line(format!(
                    "br i1 {}, label %{}, label %{}",
                    cond, arm_lbl, next_lbl
                ));
            }

            self.emit_label(&arm_lbl);
            self.scopes.push(HashMap::new());
            self.bind_match_pattern(&scrut_val, &scrut_ty, &arm.pattern, Some(arm.id));
            if let Some(guard) = &arm.guard {
                let guard_body_lbl = self.next_label("match.guard.body");
                let (gv, gt) = self.gen_expr(guard);
                let gi1 = self.coerce_to_bool(&gv, &gt);
                self.emit_line(format!(
                    "br i1 {}, label %{}, label %{}",
                    gi1, guard_body_lbl, next_lbl
                ));
                self.emit_label(&guard_body_lbl);
            }
            for s in &arm.body {
                self.gen_stmt(s);
            }
            self.scopes.pop();
            if !self.terminated {
                self.emit_line(format!("br label %{}", merge_lbl));
            }

            if cond == "true" && arm.guard.is_none() {
                self.terminated = true;
                break;
            }
            self.emit_label(&next_lbl);
        }

        if !self.terminated {
            self.emit_line(format!("br label %{}", merge_lbl));
        }
        self.emit_label(&merge_lbl);
    }

    fn gen_match_expr(
        &mut self,
        expr: &Expression,
        scrutinee: &Expression,
        arms: &[MatchExprArm],
    ) -> (String, Type) {
        let res_ty = self.expr_type(expr);
        let llvm_res_ty = self.llvm_type(&res_ty);
        let (scrut_val, scrut_ty) = self.gen_expr(scrutinee);
        let slot = if res_ty != Type::Void {
            Some(self.alloc_temp_slot("match", &res_ty))
        } else {
            None
        };
        let merge_lbl = self.next_label("match.end");

        for arm in arms {
            if self.terminated {
                break;
            }
            let arm_lbl = self.next_label("match.arm");
            let next_lbl = self.next_label("match.next");
            let cond =
                self.gen_pattern_match_cond(&scrut_val, &scrut_ty, &arm.pattern, Some(arm.id));
            if cond == "true" {
                self.emit_line(format!("br label %{}", arm_lbl));
                self.terminated = true;
            } else {
                self.emit_line(format!(
                    "br i1 {}, label %{}, label %{}",
                    cond, arm_lbl, next_lbl
                ));
            }

            self.emit_label(&arm_lbl);
            self.scopes.push(HashMap::new());
            self.bind_match_pattern(&scrut_val, &scrut_ty, &arm.pattern, Some(arm.id));
            if let Some(guard) = &arm.guard {
                let guard_body_lbl = self.next_label("match.guard.body");
                let (gv, gt) = self.gen_expr(guard);
                let gi1 = self.coerce_to_bool(&gv, &gt);
                self.emit_line(format!(
                    "br i1 {}, label %{}, label %{}",
                    gi1, guard_body_lbl, next_lbl
                ));
                self.emit_label(&guard_body_lbl);
            }
            let (av, at) = self.gen_expr(&arm.value);
            if let Some(ref s) = slot {
                if !self.terminated {
                    let coerced = self.coerce_value(&av, &at, &res_ty);
                    self.emit_line(format!("store {} {}, ptr {}", llvm_res_ty, coerced, s));
                }
            }
            self.scopes.pop();
            if !self.terminated {
                self.emit_line(format!("br label %{}", merge_lbl));
            }

            if cond == "true" && arm.guard.is_none() {
                self.terminated = true;
                break;
            }
            self.emit_label(&next_lbl);
        }

        if !self.terminated {
            self.emit_line(format!("br label %{}", merge_lbl));
        }
        self.emit_label(&merge_lbl);
        if let Some(s) = slot {
            let out = self.next_tmp();
            self.emit_line(format!("{} = load {}, ptr {}", out, llvm_res_ty, s));
            (out, res_ty)
        } else {
            ("".to_string(), Type::Void)
        }
    }

    fn gen_index(
        &mut self,
        expr: &Expression,
        target: &Expression,
        index: &Expression,
    ) -> (String, Type) {
        let (target_val, target_ty) = self.gen_expr(target);
        let (idx_val, idx_ty) = self.gen_expr(index);
        let size_ty = self.layout.size_ty();
        let size_ast = self.size_ast_type();
        let idx_sz = self.coerce_value(&idx_val, &idx_ty, &size_ast);
        let elem_ty = match Self::unwrap_ref_type(&target_ty) {
            Type::Vec(inner) => (**inner).clone(),
            _ => self.expr_type(expr),
        };
        let elem_llvm = self.llvm_type(&elem_ty);
        let gep = self.next_tmp();
        self.emit_line(format!(
            "{} = getelementptr inbounds {}, ptr {}, {} {}",
            gep, elem_llvm, target_val, size_ty, idx_sz
        ));
        if elem_ty == Type::Void {
            ("".to_string(), Type::Void)
        } else {
            let tmp = self.next_tmp();
            self.emit_line(format!("{} = load {}, ptr {}", tmp, elem_llvm, gep));
            (tmp, elem_ty)
        }
    }

    fn gen_format_string(&mut self, parts: &[FormatPart]) -> (String, Type) {
        let has_expr = parts.iter().any(|p| matches!(p, FormatPart::Expr(_)));
        if !has_expr {
            let mut lit = String::new();
            for p in parts {
                if let FormatPart::Literal(s) = p {
                    lit.push_str(s);
                }
            }
            let (sym, len) = self.intern_string(&lit);
            let size_ty = self.layout.size_ty();
            let buf = self.next_tmp();
            self.emit_line(format!("{} = call ptr @malloc({} {})", buf, size_ty, len));
            self.emit_line(format!(
                "call ptr @memcpy(ptr {}, ptr {}, {} {})",
                buf, sym, size_ty, len
            ));
            return (buf, Type::OwnedStr);
        }

        let mut fmt_str = String::new();
        let mut fmt_args = Vec::new();
        for p in parts {
            match p {
                FormatPart::Literal(s) => {
                    for ch in s.chars() {
                        if ch == '%' {
                            fmt_str.push_str("%%");
                        } else {
                            fmt_str.push(ch);
                        }
                    }
                }
                FormatPart::Expr(e) => {
                    let (val, ty) = self.gen_expr(e);
                    match ty {
                        Type::Str | Type::OwnedStr => {
                            fmt_str.push_str("%s");
                            fmt_args.push(format!("ptr {}", val));
                        }
                        Type::I8 | Type::I16 => {
                            let promoted = self.coerce_value(&val, &ty, &Type::I32);
                            fmt_str.push_str("%d");
                            fmt_args.push(format!("i32 {}", promoted));
                        }
                        Type::U8 | Type::U16 => {
                            let promoted = self.coerce_value(&val, &ty, &Type::U32);
                            fmt_str.push_str("%u");
                            fmt_args.push(format!("i32 {}", promoted));
                        }
                        Type::I32 => {
                            fmt_str.push_str("%d");
                            fmt_args.push(format!("i32 {}", val));
                        }
                        Type::U32 => {
                            fmt_str.push_str("%u");
                            fmt_args.push(format!("i32 {}", val));
                        }
                        Type::I64 => {
                            fmt_str.push_str("%lld");
                            fmt_args.push(format!("i64 {}", val));
                        }
                        Type::U64 => {
                            fmt_str.push_str("%llu");
                            fmt_args.push(format!("i64 {}", val));
                        }
                        Type::Char => {
                            fmt_str.push_str("%c");
                            fmt_args.push(format!("i32 {}", val));
                        }
                        Type::USize => {
                            let size_ty = self.layout.size_ty();
                            fmt_str.push_str(if self.layout.ptr_bits == 32 {
                                "%u"
                            } else {
                                "%llu"
                            });
                            fmt_args.push(format!("{} {}", size_ty, val));
                        }
                        Type::F32 => {
                            let promoted = self.coerce_value(&val, &ty, &Type::F64);
                            fmt_str.push_str("%g");
                            fmt_args.push(format!("double {}", promoted));
                        }
                        Type::F64 => {
                            fmt_str.push_str("%g");
                            fmt_args.push(format!("double {}", val));
                        }
                        Type::Bool => {
                            let (t_str, _) = self.intern_string("true");
                            let (f_str, _) = self.intern_string("false");
                            let sel = self.next_tmp();
                            self.emit_line(format!(
                                "{} = select i1 {}, ptr {}, ptr {}",
                                sel, val, t_str, f_str
                            ));
                            fmt_str.push_str("%s");
                            fmt_args.push(format!("ptr {}", sel));
                        }
                        _ => {
                            fmt_str.push_str("%p");
                            fmt_args.push(format!("ptr {}", val));
                        }
                    }
                }
            }
        }

        self.uses_snprintf = true;
        let (fmt_sym, _) = self.intern_string(&fmt_str);
        let call_args = if fmt_args.is_empty() {
            format!("ptr {}", fmt_sym)
        } else {
            format!("ptr {}, {}", fmt_sym, fmt_args.join(", "))
        };
        let size_ty = self.layout.size_ty();
        let needed_i32 = self.next_tmp();
        self.emit_line(format!(
            "{} = call i32 (ptr, {}, ptr, ...) @snprintf(ptr null, {} 0, {})",
            needed_i32, size_ty, size_ty, call_args
        ));
        let needed_sz = if size_ty == "i64" {
            let tmp = self.next_tmp();
            self.emit_line(format!("{} = sext i32 {} to i64", tmp, needed_i32));
            tmp
        } else {
            needed_i32
        };
        let buf_size = self.next_tmp();
        self.emit_line(format!("{} = add {} {}, 1", buf_size, size_ty, needed_sz));
        let buf = self.next_tmp();
        self.emit_line(format!(
            "{} = call ptr @malloc({} {})",
            buf, size_ty, buf_size
        ));
        let written = self.next_tmp();
        self.emit_line(format!(
            "{} = call i32 (ptr, {}, ptr, ...) @snprintf(ptr {}, {} {}, {})",
            written, size_ty, buf, size_ty, buf_size, call_args
        ));
        (buf, Type::OwnedStr)
    }

    fn gen_string_from(&mut self, args: &[Expression]) -> (String, Type) {
        if let Some(arg) = args.first() {
            let size_ty = self.layout.size_ty();
            let (s_val, _) = self.gen_expr(arg);
            let len = self.next_tmp();
            self.emit_line(format!("{} = call {} @strlen(ptr {})", len, size_ty, s_val));
            let len1 = self.next_tmp();
            self.emit_line(format!("{} = add {} {}, 1", len1, size_ty, len));
            let buf = self.next_tmp();
            self.emit_line(format!("{} = call ptr @malloc({} {})", buf, size_ty, len1));
            self.emit_line(format!(
                "call ptr @memcpy(ptr {}, ptr {}, {} {})",
                buf, s_val, size_ty, len1
            ));
            (buf, Type::OwnedStr)
        } else {
            let (sym, _) = self.intern_string("");
            (sym, Type::OwnedStr)
        }
    }

    fn gen_string_len(&mut self, node_id: NodeId, args: &[Expression]) -> (String, Type) {
        let target_ty = self
            .type_info
            .expr_types
            .get(&node_id)
            .cloned()
            .unwrap_or(Type::I64);
        if let Some(arg) = args.first() {
            let size_ty = self.layout.size_ty();
            let (s_val, _) = self.gen_expr(arg);
            let len = self.next_tmp();
            self.emit_line(format!("{} = call {} @strlen(ptr {})", len, size_ty, s_val));
            if target_ty == Type::USize {
                (len, Type::USize)
            } else if target_ty == Type::I32 || target_ty == Type::U32 {
                if size_ty == "i64" {
                    let res = self.next_tmp();
                    self.emit_line(format!("{} = trunc i64 {} to i32", res, len));
                    (res, target_ty)
                } else {
                    (len, target_ty)
                }
            } else if target_ty == Type::U64 {
                if size_ty == "i32" {
                    let res = self.next_tmp();
                    self.emit_line(format!("{} = zext i32 {} to i64", res, len));
                    (res, Type::U64)
                } else {
                    (len, Type::U64)
                }
            } else if size_ty == "i32" {
                let res = self.next_tmp();
                self.emit_line(format!("{} = zext i32 {} to i64", res, len));
                (res, Type::I64)
            } else {
                (len, Type::I64)
            }
        } else {
            ("0".to_string(), target_ty)
        }
    }

    fn gen_string_concat(&mut self, args: &[Expression]) -> (String, Type) {
        if args.len() >= 2 {
            let size_ty = self.layout.size_ty();
            let (a_val, _) = self.gen_expr(&args[0]);
            let (b_val, _) = self.gen_expr(&args[1]);
            let la = self.next_tmp();
            self.emit_line(format!("{} = call {} @strlen(ptr {})", la, size_ty, a_val));
            let lb = self.next_tmp();
            self.emit_line(format!("{} = call {} @strlen(ptr {})", lb, size_ty, b_val));
            let sum = self.next_tmp();
            self.emit_line(format!("{} = add {} {}, {}", sum, size_ty, la, lb));
            let total = self.next_tmp();
            self.emit_line(format!("{} = add {} {}, 1", total, size_ty, sum));
            let buf = self.next_tmp();
            self.emit_line(format!("{} = call ptr @malloc({} {})", buf, size_ty, total));
            self.emit_line(format!(
                "call ptr @memcpy(ptr {}, ptr {}, {} {})",
                buf, a_val, size_ty, la
            ));
            let dst2 = self.next_tmp();
            self.emit_line(format!(
                "{} = getelementptr inbounds i8, ptr {}, {} {}",
                dst2, buf, size_ty, la
            ));
            let lb1 = self.next_tmp();
            self.emit_line(format!("{} = add {} {}, 1", lb1, size_ty, lb));
            self.emit_line(format!(
                "call ptr @memcpy(ptr {}, ptr {}, {} {})",
                dst2, b_val, size_ty, lb1
            ));
            (buf, Type::OwnedStr)
        } else {
            let (sym, _) = self.intern_string("");
            (sym, Type::OwnedStr)
        }
    }

    fn gen_closure(
        &mut self,
        node_id: NodeId,
        params: &[Param],
        return_type: Option<&Type>,
        body: &Expression,
    ) -> (String, Type) {
        let id = self.closure_counter;
        self.closure_counter += 1;
        let sym = format!("__closure_{}", id);

        let (resolved_params, resolved_ret, captures) =
            if let Some(info) = self.type_info.closure_info.get(&node_id) {
                (
                    info.params.clone(),
                    info.return_type.clone(),
                    info.captures.clone(),
                )
            } else {
                (
                    params.to_vec(),
                    return_type
                        .cloned()
                        .unwrap_or_else(|| self.expr_type(body)),
                    Vec::new(),
                )
            };

        let env_ty_name = format!("%env.{}", sym);
        if !captures.is_empty() {
            let cap_fields: Vec<&str> = captures.iter().map(|(_, t)| self.llvm_type(t)).collect();
            self.type_decls
                .push(format!("{} = type {{ {} }}", env_ty_name, cap_fields.join(", ")));
        }

        // Capture outer values BEFORE saving function state.
        let env_ptr = if !captures.is_empty() {
            let cap_tys: Vec<Type> = captures.iter().map(|(_, t)| t.clone()).collect();
            let env_size = self.aligned_aggregate_size(&cap_tys);
            let ptr = self.next_tmp();
            self.emit_line(format!(
                "{} = call ptr @malloc({} {})",
                ptr,
                self.layout.size_ty(),
                env_size.max(self.layout.ptr_bytes())
            ));
            for (i, (cname, cty)) in captures.iter().enumerate() {
                let cval = if let Some((addr, local_ty)) = self.lookup_local(cname) {
                    let loaded = self.next_tmp();
                    self.emit_line(format!(
                        "{} = load {}, ptr {}",
                        loaded,
                        self.llvm_type(&local_ty),
                        addr
                    ));
                    self.coerce_value(&loaded, &local_ty, cty)
                } else {
                    Self::zero_value(cty).to_string()
                };
                if *cty != Type::Void {
                    let gep = self.next_tmp();
                    self.emit_line(format!(
                        "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 {}",
                        gep, env_ty_name, ptr, i
                    ));
                    self.emit_line(format!(
                        "store {} {}, ptr {}",
                        self.llvm_type(cty),
                        cval,
                        gep
                    ));
                }
            }
            ptr
        } else {
            "null".to_string()
        };

        // Emit lifted closure helper into self.lifted_fns.
        let saved = self.save_fn_state();
        self.tmp_counter = 0;
        self.alloca_counter = 0;
        self.scopes.push(HashMap::new());
        self.current_ret_type = resolved_ret.clone();
        self.current_is_main_void = false;
        self.terminated = false;

        let mut sig_params = vec!["ptr %env".to_string()];
        let mut preamble = Vec::new();
        for (i, (cname, cty)) in captures.iter().enumerate() {
            let addr = self.alloc_local(cname, cty);
            if *cty != Type::Void {
                let llvm_ty = self.llvm_type(cty);
                let gep = self.next_tmp();
                let loaded = self.next_tmp();
                preamble.push(format!(
                    "  {} = getelementptr inbounds {}, ptr %env, i32 0, i32 {}",
                    gep, env_ty_name, i
                ));
                preamble.push(format!("  {} = load {}, ptr {}", loaded, llvm_ty, gep));
                preamble.push(format!("  store {} {}, ptr {}", llvm_ty, loaded, addr));
            }
        }
        for p in &resolved_params {
            let p_ty = self.llvm_type(&p.ty);
            let p_name = Self::sanitize_ident(&p.name);
            sig_params.push(format!("{} %{}", p_ty, p_name));
            let addr = self.alloc_local(&p.name, &p.ty);
            preamble.push(format!("  store {} %{}, ptr {}", p_ty, p_name, addr));
        }
        self.body_lines.extend(preamble);

        let (bval, bty) = self.gen_expr(body);
        if !self.terminated {
            if resolved_ret == Type::Void {
                self.emit_line("ret void");
            } else {
                let coerced = self.coerce_value(&bval, &bty, &resolved_ret);
                self.emit_line(format!(
                    "ret {} {}",
                    self.llvm_type(&resolved_ret),
                    coerced
                ));
            }
            self.terminated = true;
        }

        let ret_llvm = self.llvm_type(&resolved_ret);
        let _ = writeln!(
            self.lifted_fns,
            "define {} @{}({}) {{",
            ret_llvm,
            sym,
            sig_params.join(", ")
        );
        self.lifted_fns.push_str("entry:\n");
        for alloca in &self.entry_allocas {
            self.lifted_fns.push_str(alloca);
            self.lifted_fns.push('\n');
        }
        for line in &self.body_lines {
            self.lifted_fns.push_str(line);
            self.lifted_fns.push('\n');
        }
        self.lifted_fns.push_str("}\n\n");

        self.restore_fn_state(saved);

        // Construct fat-pointer pair { ptr fn, ptr env }.
        let pair_slot = self.alloc_typed_slot("closure", "{ ptr, ptr }");
        let fn_gep = self.next_tmp();
        self.emit_line(format!(
            "{} = getelementptr inbounds {{ ptr, ptr }}, ptr {}, i32 0, i32 0",
            fn_gep, pair_slot
        ));
        self.emit_line(format!("store ptr @{}, ptr {}", sym, fn_gep));
        let env_gep = self.next_tmp();
        self.emit_line(format!(
            "{} = getelementptr inbounds {{ ptr, ptr }}, ptr {}, i32 0, i32 1",
            env_gep, pair_slot
        ));
        self.emit_line(format!("store ptr {}, ptr {}", env_ptr, env_gep));

        let fn_ty = Type::Function {
            params: resolved_params.iter().map(|p| p.ty.clone()).collect(),
            ret: Box::new(resolved_ret),
        };
        (pair_slot, fn_ty)
    }

    fn gen_fn_value(
        &mut self,
        fn_name: &str,
        sig: &crate::type_checker::FunctionSig,
    ) -> (String, Type) {
        let safe = Self::sanitize_ident(fn_name);
        let wrap_sym = format!("__fn_wrap_{}", safe);

        if self.emitted_fn_wrappers.insert(fn_name.to_string()) {
            let ret_llvm = self.llvm_type(&sig.return_type);
            let mut wrap_params = vec!["ptr %env".to_string()];
            let mut call_args = Vec::with_capacity(sig.params.len());
            for (i, pty) in sig.params.iter().enumerate() {
                let p_llvm = self.llvm_type(pty);
                let pname = format!("%a{}", i);
                wrap_params.push(format!("{} {}", p_llvm, pname));
                call_args.push(format!("{} {}", p_llvm, pname));
            }
            let _ = writeln!(
                self.lifted_fns,
                "define {} @{}({}) {{",
                ret_llvm,
                wrap_sym,
                wrap_params.join(", ")
            );
            self.lifted_fns.push_str("entry:\n");
            if sig.return_type == Type::Void {
                let _ = writeln!(
                    self.lifted_fns,
                    "  call void @{}({})",
                    safe,
                    call_args.join(", ")
                );
                self.lifted_fns.push_str("  ret void\n");
            } else {
                let _ = writeln!(
                    self.lifted_fns,
                    "  %r = call {} @{}({})",
                    ret_llvm,
                    safe,
                    call_args.join(", ")
                );
                let _ = writeln!(self.lifted_fns, "  ret {} %r", ret_llvm);
            }
            self.lifted_fns.push_str("}\n\n");
        }

        let pair_slot = self.alloc_typed_slot("fnval", "{ ptr, ptr }");
        let fn_gep = self.next_tmp();
        self.emit_line(format!(
            "{} = getelementptr inbounds {{ ptr, ptr }}, ptr {}, i32 0, i32 0",
            fn_gep, pair_slot
        ));
        self.emit_line(format!("store ptr @{}, ptr {}", wrap_sym, fn_gep));
        let env_gep = self.next_tmp();
        self.emit_line(format!(
            "{} = getelementptr inbounds {{ ptr, ptr }}, ptr {}, i32 0, i32 1",
            env_gep, pair_slot
        ));
        self.emit_line(format!("store ptr null, ptr {}", env_gep));

        let fn_ty = Type::Function {
            params: sig.params.clone(),
            ret: Box::new(sig.return_type.clone()),
        };
        (pair_slot, fn_ty)
    }

    fn gen_indirect_call(
        &mut self,
        callee_val: &str,
        param_tys: &[Type],
        ret_ty: Type,
        args: &[Expression],
    ) -> (String, Type) {
        let fn_gep = self.next_tmp();
        self.emit_line(format!(
            "{} = getelementptr inbounds {{ ptr, ptr }}, ptr {}, i32 0, i32 0",
            fn_gep, callee_val
        ));
        let fn_ptr = self.next_tmp();
        self.emit_line(format!("{} = load ptr, ptr {}", fn_ptr, fn_gep));

        let env_gep = self.next_tmp();
        self.emit_line(format!(
            "{} = getelementptr inbounds {{ ptr, ptr }}, ptr {}, i32 0, i32 1",
            env_gep, callee_val
        ));
        let env_ptr = self.next_tmp();
        self.emit_line(format!("{} = load ptr, ptr {}", env_ptr, env_gep));

        let mut typed_args = vec![format!("ptr {}", env_ptr)];
        for (i, arg) in args.iter().enumerate() {
            let (av, at) = self.gen_expr(arg);
            let target_ty = param_tys.get(i).cloned().unwrap_or_else(|| at.clone());
            let coerced = self.coerce_value(&av, &at, &target_ty);
            typed_args.push(format!("{} {}", self.llvm_type(&target_ty), coerced));
        }

        let ret_llvm = self.llvm_type(&ret_ty);
        if ret_ty == Type::Void {
            self.emit_line(format!("call void {}({})", fn_ptr, typed_args.join(", ")));
            ("".to_string(), Type::Void)
        } else {
            let tmp = self.next_tmp();
            self.emit_line(format!(
                "{} = call {} {}({})",
                tmp,
                ret_llvm,
                fn_ptr,
                typed_args.join(", ")
            ));
            (tmp, ret_ty)
        }
    }

    fn gen_call_expr(
        &mut self,
        node_id: NodeId,
        callee: &Expression,
        args: &[Expression],
    ) -> (String, Type) {
        let (callee_val, callee_ty) = self.gen_expr(callee);
        let (param_tys, ret_ty) = match callee_ty {
            Type::Function { params, ret } => (params, *ret),
            _ => (
                Vec::new(),
                self.type_info
                    .expr_types
                    .get(&node_id)
                    .cloned()
                    .unwrap_or(Type::Void),
            ),
        };
        self.gen_indirect_call(&callee_val, &param_tys, ret_ty, args)
    }

    fn ensure_dyn_vtable(&mut self, concrete: &str, trait_name: &str) -> String {
        let safe_trait = Self::sanitize_ident(trait_name);
        let safe_concrete = Self::sanitize_ident(concrete);
        let vtbl_sym = format!("@__vtbl_{}_{}", safe_trait, safe_concrete);
        let key = (concrete.to_string(), trait_name.to_string());
        if !self.emitted_vtables.insert(key) {
            return vtbl_sym;
        }

        let methods = self
            .trait_method_order
            .get(trait_name)
            .cloned()
            .unwrap_or_default();
        let mut entries = Vec::with_capacity(methods.len());

        for m in &methods {
            let safe_m = Self::sanitize_ident(m);
            let thunk_sym = format!("__vthunk_{}_{}_{}", safe_trait, safe_concrete, safe_m);
            let target_sym = format!("{}_{}", safe_concrete, safe_m);

            let (non_self_params, ret_ty) = self
                .type_info
                .traits
                .get(trait_name)
                .and_then(|t| t.methods.get(m))
                .map(|sig| {
                    let ps: Vec<Param> = sig
                        .params
                        .iter()
                        .filter(|p| !p.is_self)
                        .cloned()
                        .collect();
                    (ps, sig.return_type.clone())
                })
                .or_else(|| {
                    self.type_info
                        .methods
                        .get(&(concrete.to_string(), m.clone()))
                        .map(|mi| (mi.non_self_params().to_vec(), mi.return_type.clone()))
                })
                .unwrap_or_else(|| (Vec::new(), Type::Void));

            let mut sig_params = vec!["ptr %self".to_string()];
            let mut call_args = vec!["ptr %self".to_string()];
            for p in &non_self_params {
                let p_ty = self.llvm_type(&p.ty);
                let p_name = Self::sanitize_ident(&p.name);
                sig_params.push(format!("{} %{}", p_ty, p_name));
                call_args.push(format!("{} %{}", p_ty, p_name));
            }
            let ret_llvm = self.llvm_type(&ret_ty);
            let _ = writeln!(
                self.lifted_fns,
                "define {} @{}({}) {{",
                ret_llvm,
                thunk_sym,
                sig_params.join(", ")
            );
            self.lifted_fns.push_str("entry:\n");
            if ret_ty == Type::Void {
                let _ = writeln!(
                    self.lifted_fns,
                    "  call void @{}({})",
                    target_sym,
                    call_args.join(", ")
                );
                self.lifted_fns.push_str("  ret void\n");
            } else {
                let _ = writeln!(
                    self.lifted_fns,
                    "  %res = call {} @{}({})",
                    ret_llvm,
                    target_sym,
                    call_args.join(", ")
                );
                let _ = writeln!(self.lifted_fns, "  ret {} %res", ret_llvm);
            }
            self.lifted_fns.push_str("}\n\n");

            entries.push(format!("ptr @{}", thunk_sym));
        }

        let vtbl_ty = format!("%vtbl.{}", safe_trait);
        if entries.is_empty() {
            self.globals.push(format!(
                "{} = private unnamed_addr constant {} {{}}",
                vtbl_sym, vtbl_ty
            ));
        } else {
            self.globals.push(format!(
                "{} = private unnamed_addr constant {} {{ {} }}",
                vtbl_sym,
                vtbl_ty,
                entries.join(", ")
            ));
        }
        vtbl_sym
    }

    fn emit_dyn_coerce(
        &mut self,
        data_val: &str,
        concrete: &str,
        trait_name: &str,
    ) -> (String, Type) {
        let vtbl_sym = self.ensure_dyn_vtable(concrete, trait_name);
        let dyn_ty = format!("%dyn.{}", Self::sanitize_ident(trait_name));
        let slot = self.alloc_typed_slot("dyn", &dyn_ty);
        let data_gep = self.next_tmp();
        self.emit_line(format!(
            "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 0",
            data_gep, dyn_ty, slot
        ));
        self.emit_line(format!("store ptr {}, ptr {}", data_val, data_gep));
        let vtbl_gep = self.next_tmp();
        self.emit_line(format!(
            "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 1",
            vtbl_gep, dyn_ty, slot
        ));
        self.emit_line(format!("store ptr {}, ptr {}", vtbl_sym, vtbl_gep));
        (
            slot,
            Type::Ref {
                mutable: false,
                inner: Box::new(Type::DynTrait(trait_name.to_string())),
            },
        )
    }

    fn gen_method_call(
        &mut self,
        node_id: NodeId,
        receiver: &Expression,
        method: &str,
        args: &[Expression],
    ) -> (String, Type) {
        match self.type_info.method_resolutions.get(&node_id).cloned() {
            Some(ResolvedMethod::DynTraitMethod {
                trait_name,
                method_name,
                ..
            }) => {
                let (recv_val, _) = self.gen_expr(receiver);
                let safe_trait = Self::sanitize_ident(&trait_name);
                let dyn_ty = format!("%dyn.{}", safe_trait);
                let vtbl_ty = format!("%vtbl.{}", safe_trait);
                let slot_idx = self
                    .trait_method_order
                    .get(&trait_name)
                    .and_then(|ms| ms.iter().position(|m| m == &method_name))
                    .unwrap_or(0);

                let (param_tys, ret_ty) = self
                    .type_info
                    .traits
                    .get(&trait_name)
                    .and_then(|t| t.methods.get(&method_name))
                    .map(|sig| {
                        let ps: Vec<Type> = sig
                            .params
                            .iter()
                            .filter(|p| !p.is_self)
                            .map(|p| p.ty.clone())
                            .collect();
                        (ps, sig.return_type.clone())
                    })
                    .unwrap_or_else(|| {
                        (
                            Vec::new(),
                            self.type_info
                                .expr_types
                                .get(&node_id)
                                .cloned()
                                .unwrap_or(Type::Void),
                        )
                    });

                let data_gep = self.next_tmp();
                self.emit_line(format!(
                    "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 0",
                    data_gep, dyn_ty, recv_val
                ));
                let data_ptr = self.next_tmp();
                self.emit_line(format!("{} = load ptr, ptr {}", data_ptr, data_gep));

                let vtbl_gep = self.next_tmp();
                self.emit_line(format!(
                    "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 1",
                    vtbl_gep, dyn_ty, recv_val
                ));
                let vtbl_ptr = self.next_tmp();
                self.emit_line(format!("{} = load ptr, ptr {}", vtbl_ptr, vtbl_gep));

                let fn_gep = self.next_tmp();
                self.emit_line(format!(
                    "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 {}",
                    fn_gep, vtbl_ty, vtbl_ptr, slot_idx
                ));
                let fn_ptr = self.next_tmp();
                self.emit_line(format!("{} = load ptr, ptr {}", fn_ptr, fn_gep));

                let mut typed_args = vec![format!("ptr {}", data_ptr)];
                for (i, arg) in args.iter().enumerate() {
                    let (av, at) = self.gen_expr(arg);
                    let target_ty = param_tys.get(i).cloned().unwrap_or_else(|| at.clone());
                    let coerced = self.coerce_value(&av, &at, &target_ty);
                    typed_args.push(format!("{} {}", self.llvm_type(&target_ty), coerced));
                }

                let ret_llvm = self.llvm_type(&ret_ty);
                if ret_ty == Type::Void {
                    self.emit_line(format!("call void {}({})", fn_ptr, typed_args.join(", ")));
                    ("".to_string(), Type::Void)
                } else {
                    let tmp = self.next_tmp();
                    self.emit_line(format!(
                        "{} = call {} {}({})",
                        tmp,
                        ret_llvm,
                        fn_ptr,
                        typed_args.join(", ")
                    ));
                    (tmp, ret_ty)
                }
            }
            Some(ResolvedMethod::StructMethod {
                type_name,
                method_name,
                has_self,
                ..
            }) => {
                let sym = format!(
                    "{}_{}",
                    Self::sanitize_ident(&type_name),
                    Self::sanitize_ident(&method_name)
                );
                let mi = self
                    .type_info
                    .methods
                    .get(&(type_name, method_name))
                    .cloned();
                let ret_ty = mi
                    .as_ref()
                    .map(|m| m.return_type.clone())
                    .or_else(|| self.type_info.expr_types.get(&node_id).cloned())
                    .unwrap_or(Type::Void);
                let mut typed_args = Vec::new();
                if has_self {
                    let (rv, rt) = self.gen_expr(receiver);
                    typed_args.push(format!("{} {}", self.llvm_type(&rt), rv));
                }
                let non_self = mi
                    .as_ref()
                    .map(|m| m.non_self_params().to_vec())
                    .unwrap_or_default();
                for (i, arg) in args.iter().enumerate() {
                    let (av, at) = self.gen_expr(arg);
                    let target_ty = non_self
                        .get(i)
                        .map(|p| p.ty.clone())
                        .unwrap_or_else(|| at.clone());
                    let coerced = self.coerce_value(&av, &at, &target_ty);
                    typed_args.push(format!("{} {}", self.llvm_type(&target_ty), coerced));
                }
                let ret_llvm = self.llvm_type(&ret_ty);
                if ret_ty == Type::Void {
                    self.emit_line(format!("call void @{}({})", sym, typed_args.join(", ")));
                    ("".to_string(), Type::Void)
                } else {
                    let tmp = self.next_tmp();
                    self.emit_line(format!(
                        "{} = call {} @{}({})",
                        tmp,
                        ret_llvm,
                        sym,
                        typed_args.join(", ")
                    ));
                    (tmp, ret_ty)
                }
            }
            Some(ResolvedMethod::ActorMethod {
                actor_name,
                method_name,
            }) => {
                let sym = format!(
                    "{}_{}",
                    Self::sanitize_ident(&actor_name),
                    Self::sanitize_ident(&method_name)
                );
                let mi = self
                    .type_info
                    .methods
                    .get(&(actor_name, method_name))
                    .cloned();
                let ret_ty = mi
                    .as_ref()
                    .map(|m| m.return_type.clone())
                    .or_else(|| self.type_info.expr_types.get(&node_id).cloned())
                    .unwrap_or(Type::Void);
                let (rv, rt) = self.gen_expr(receiver);
                let recv_ptr = self.coerce_value(&rv, &rt, &Type::Ptr);
                let mut typed_args = vec![format!("ptr {}", recv_ptr)];
                let non_self = mi
                    .as_ref()
                    .map(|m| m.non_self_params().to_vec())
                    .unwrap_or_default();
                for (i, arg) in args.iter().enumerate() {
                    let (av, at) = self.gen_expr(arg);
                    let target_ty = non_self
                        .get(i)
                        .map(|p| p.ty.clone())
                        .unwrap_or_else(|| at.clone());
                    let coerced = self.coerce_value(&av, &at, &target_ty);
                    typed_args.push(format!("{} {}", self.llvm_type(&target_ty), coerced));
                }
                let ret_llvm = self.llvm_type(&ret_ty);
                if ret_ty == Type::Void {
                    self.emit_line(format!("call void @{}({})", sym, typed_args.join(", ")));
                    ("".to_string(), Type::Void)
                } else {
                    let tmp = self.next_tmp();
                    self.emit_line(format!(
                        "{} = call {} @{}({})",
                        tmp,
                        ret_llvm,
                        sym,
                        typed_args.join(", ")
                    ));
                    (tmp, ret_ty)
                }
            }
            Some(ResolvedMethod::FieldCall {
                field_name,
                fn_type,
            }) => {
                let (recv_val, recv_ty) = self.gen_expr(receiver);
                let (agg_llvm, idx, field_ty) = match self.resolve_field_info(&recv_ty, &field_name)
                {
                    Some(entry) => entry,
                    None => {
                        let ty = self
                            .type_info
                            .expr_types
                            .get(&node_id)
                            .cloned()
                            .unwrap_or(Type::Void);
                        self.emit_comment(format!("unsupported: field call {}", field_name));
                        return (Self::zero_value(&ty).to_string(), ty);
                    }
                };
                if field_ty == Type::Void {
                    return ("".to_string(), Type::Void);
                }
                let gep = self.next_tmp();
                self.emit_line(format!(
                    "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 {}",
                    gep, agg_llvm, recv_val, idx
                ));
                let callee_val = self.next_tmp();
                self.emit_line(format!("{} = load ptr, ptr {}", callee_val, gep));
                let (param_tys, ret_ty) = match fn_type {
                    Type::Function { params, ret } => (params, *ret),
                    _ => match field_ty {
                        Type::Function { params, ret } => (params, *ret),
                        _ => (
                            Vec::new(),
                            self.type_info
                                .expr_types
                                .get(&node_id)
                                .cloned()
                                .unwrap_or(Type::Void),
                        ),
                    },
                };
                self.gen_indirect_call(&callee_val, &param_tys, ret_ty, args)
            }
            Some(ResolvedMethod::Clone { inner_type }) => {
                let (recv_val, recv_ty) = self.gen_expr(receiver);
                match inner_type {
                    Type::Void => ("".to_string(), Type::Void),
                    Type::Str | Type::OwnedStr => {
                        let size_ty = self.layout.size_ty();
                        let len = self.next_tmp();
                        self.emit_line(format!(
                            "{} = call {} @strlen(ptr {})",
                            len, size_ty, recv_val
                        ));
                        let len1 = self.next_tmp();
                        self.emit_line(format!("{} = add {} {}, 1", len1, size_ty, len));
                        let buf = self.next_tmp();
                        self.emit_line(format!("{} = call ptr @malloc({} {})", buf, size_ty, len1));
                        self.emit_line(format!(
                            "call ptr @memcpy(ptr {}, ptr {}, {} {})",
                            buf, recv_val, size_ty, len1
                        ));
                        (buf, inner_type)
                    }
                    _ => {
                        if matches!(recv_ty, Type::Ref { .. })
                            && self.llvm_type(&inner_type) != "ptr"
                        {
                            let tmp = self.next_tmp();
                            self.emit_line(format!(
                                "{} = load {}, ptr {}",
                                tmp,
                                self.llvm_type(&inner_type),
                                recv_val
                            ));
                            (tmp, inner_type)
                        } else {
                            (recv_val, inner_type)
                        }
                    }
                }
            }
            _ => {
                let ty = self
                    .type_info
                    .expr_types
                    .get(&node_id)
                    .cloned()
                    .unwrap_or(Type::Void);
                self.emit_comment(format!("unsupported: method call {}", method));
                (Self::zero_value(&ty).to_string(), ty)
            }
        }
    }

    fn coerce_to_bool(&mut self, val: &str, from_ty: &Type) -> String {
        if *from_ty == Type::Bool {
            return val.to_string();
        }
        self.coerce_value(val, from_ty, &Type::Bool)
    }

    fn coerce_value(&mut self, val: &str, from_ty: &Type, to_ty: &Type) -> String {
        let from_llvm = self.llvm_type(from_ty);
        let to_llvm = self.llvm_type(to_ty);
        if from_llvm == to_llvm {
            return val.to_string();
        }
        let is_int_llvm = |t: &str| matches!(t, "i1" | "i8" | "i16" | "i32" | "i64");
        let is_float_llvm = |t: &str| matches!(t, "float" | "double");
        let tmp = self.next_tmp();
        match (from_llvm, to_llvm) {
            ("float", "double") => {
                self.emit_line(format!("{} = fpext float {} to double", tmp, val))
            }
            ("double", "float") => {
                self.emit_line(format!("{} = fptrunc double {} to float", tmp, val))
            }
            ("i1", to) if is_int_llvm(to) => {
                self.emit_line(format!("{} = zext i1 {} to {}", tmp, val, to))
            }
            (from, "i1") if is_int_llvm(from) => {
                self.emit_line(format!("{} = icmp ne {} {}, 0", tmp, from, val))
            }
            (from, "i1") if is_float_llvm(from) => {
                self.emit_line(format!("{} = fcmp one {} {}, 0.0", tmp, from, val))
            }
            ("i1", to) if is_float_llvm(to) => {
                self.emit_line(format!("{} = uitofp i1 {} to {}", tmp, val, to))
            }
            (from, to) if is_int_llvm(from) && is_int_llvm(to) => {
                let from_bits = self.int_bit_width(from_ty);
                let to_bits = self.int_bit_width(to_ty);
                if from_bits < to_bits {
                    let op = if Self::is_unsigned_int(from_ty) {
                        "zext"
                    } else {
                        "sext"
                    };
                    self.emit_line(format!("{} = {} {} {} to {}", tmp, op, from, val, to));
                } else {
                    self.emit_line(format!("{} = trunc {} {} to {}", tmp, from, val, to));
                }
            }
            (from, to) if is_int_llvm(from) && is_float_llvm(to) => {
                let op = if Self::is_unsigned_int(from_ty) {
                    "uitofp"
                } else {
                    "sitofp"
                };
                self.emit_line(format!("{} = {} {} {} to {}", tmp, op, from, val, to));
            }
            (from, to) if is_float_llvm(from) && is_int_llvm(to) => {
                let op = if Self::is_unsigned_int(to_ty) {
                    "fptoui"
                } else {
                    "fptosi"
                };
                self.emit_line(format!("{} = {} {} {} to {}", tmp, op, from, val, to));
            }
            ("ptr", to) if is_int_llvm(to) => {
                self.emit_line(format!("{} = ptrtoint ptr {} to {}", tmp, val, to))
            }
            (from, "ptr") if is_int_llvm(from) => {
                self.emit_line(format!("{} = inttoptr {} {} to ptr", tmp, from, val))
            }
            _ => {
                self.emit_comment(format!(
                    "unsupported: cast {} to {}",
                    from_llvm, to_llvm
                ));
                return Self::zero_value(to_ty).to_string();
            }
        }
        tmp
    }
}

#[cfg(test)]
mod tests {
    use crate::compile_to_llvm_ir;

    #[test]
    fn emits_basic_arithmetic_function() {
        let src = r#"
fn add(a: i32, b: i32) -> i32 {
    return a + b;
}
"#;
        let ir = compile_to_llvm_ir(src, false).expect("compile_to_llvm_ir failed");
        assert!(ir.contains("; U-Lang LLVM IR output"), "missing header:\n{}", ir);
        assert!(
            ir.contains("define i32 @add(i32 %a, i32 %b)"),
            "missing add signature:\n{}",
            ir
        );
        assert!(ir.contains("alloca i32"), "missing alloca:\n{}", ir);
        assert!(ir.contains("add i32"), "missing add instruction:\n{}", ir);
        assert!(ir.contains("ret i32"), "missing ret i32:\n{}", ir);
    }

    #[test]
    fn emits_control_flow_if_else_and_while() {
        let src = r#"
fn count_to(n: i32) -> i32 {
    var i: i32 = 0;
    while i < n {
        if i == 5 {
            return i;
        } else {
            i = i + 1;
        }
    }
    return i;
}
"#;
        let ir = compile_to_llvm_ir(src, false).expect("compile_to_llvm_ir failed");
        assert!(ir.contains("while.cond."), "missing while.cond label:\n{}", ir);
        assert!(ir.contains("while.body."), "missing while.body label:\n{}", ir);
        assert!(ir.contains("while.after."), "missing while.after label:\n{}", ir);
        assert!(ir.contains("icmp slt i32"), "missing icmp slt:\n{}", ir);
        assert!(ir.contains("icmp eq i32"), "missing icmp eq:\n{}", ir);
        assert!(ir.contains("br label %"), "missing br label:\n{}", ir);
        assert!(ir.contains("then."), "missing then label:\n{}", ir);
        assert!(ir.contains("else."), "missing else label:\n{}", ir);
        assert!(ir.contains("merge."), "missing merge label:\n{}", ir);
    }

    #[test]
    fn emits_print_string_and_int() {
        let src = r#"
fn main() {
    print("hello llvm");
    print(42);
}
"#;
        let ir = compile_to_llvm_ir(src, false).expect("compile_to_llvm_ir failed");
        assert!(ir.contains("@.str.0"), "missing @.str.0 global:\n{}", ir);
        assert!(ir.contains("hello llvm\\00"), "missing string content:\n{}", ir);
        assert!(ir.contains("call i32 @puts(ptr @.str.0)"), "missing puts call:\n{}", ir);
        assert!(
            ir.contains("@printf"),
            "missing printf call for int:\n{}",
            ir
        );
        assert!(ir.contains("define i32 @main()"), "missing main:\n{}", ir);
        assert!(ir.contains("ret i32 0"), "missing ret i32 0:\n{}", ir);
    }

    #[test]
    fn emits_structs_and_tuples() {
        let src = r#"
struct Point {
    x: i32,
    y: i32,
}

fn sum_point(p: Point) -> i32 {
    return p.x + p.y;
}

fn make_and_read() -> i32 {
    let p = Point { x: 10, y: 20 };
    let pair = (p.x, p.y);
    let (a, b) = pair;
    return a + b + pair.0 + sum_point(p);
}
"#;
        let ir = compile_to_llvm_ir(src, false).expect("compile_to_llvm_ir failed");
        assert!(ir.contains("%struct.Point = type { i32, i32 }"), "missing %struct.Point:\n{}", ir);
        assert!(ir.contains("%tup."), "missing %tup. type decl:\n{}", ir);
        assert!(ir.contains("getelementptr inbounds"), "missing getelementptr inbounds:\n{}", ir);
        assert!(ir.contains("alloca %struct.Point"), "missing struct alloca:\n{}", ir);
        assert!(ir.contains("alloca %tup."), "missing tuple alloca:\n{}", ir);
    }

    #[test]
    fn emits_enums_match_and_string_helpers() {
        let src = r#"
enum Maybe {
    Some(i32),
    None,
}

fn unwrap_or_zero(m: Maybe) -> i32 {
    match m {
        Maybe::Some(v) => { return v; }
        Maybe::None => { return 0; }
    }
}

fn main() {
    let m = Maybe::Some(7);
    let s = string_from("abc");
    let _len = string_len(&s);
    let _x = unwrap_or_zero(m);
}
"#;
        let ir = compile_to_llvm_ir(src, false).expect("compile_to_llvm_ir failed");
        assert!(ir.contains("%enum.Maybe = type { i32, ptr }"), "missing %enum.Maybe:\n{}", ir);
        assert!(ir.contains("match.arm."), "missing match.arm label:\n{}", ir);
        assert!(ir.contains("match.end."), "missing match.end label:\n{}", ir);
        assert!(ir.contains("declare ptr @malloc(i64)"), "missing malloc decl:\n{}", ir);
        assert!(ir.contains("declare i64 @strlen(ptr)"), "missing strlen decl:\n{}", ir);
        assert!(ir.contains("call ptr @malloc("), "missing malloc call:\n{}", ir);
        assert!(ir.contains("call i64 @strlen("), "missing strlen call:\n{}", ir);
    }

    #[test]
    fn emits_dyn_trait_vtable_and_thunk() {
        let src = r#"
trait Greeter {
    fn greet(&self) -> i32;
}

struct Person {
    id: i32,
}

impl Greeter for Person {
    fn greet(&self) -> i32 {
        return self.id;
    }
}

fn call_greeter(g: &dyn Greeter) -> i32 {
    return g.greet();
}

fn main() {
    let p = Person { id: 42 };
    let _r = call_greeter(&p);
}
"#;
        let ir = compile_to_llvm_ir(src, false).expect("compile_to_llvm_ir failed");
        assert!(ir.contains("%vtbl.Greeter = type"), "missing %vtbl.Greeter:\n{}", ir);
        assert!(ir.contains("%dyn.Greeter = type { ptr, ptr }"), "missing %dyn.Greeter:\n{}", ir);
        assert!(ir.contains("__vthunk_Greeter_Person_greet"), "missing thunk:\n{}", ir);
        assert!(ir.contains("@__vtbl_Greeter_Person"), "missing vtable global:\n{}", ir);
    }

    #[test]
    fn emits_const_field_assign_and_format_string() {
        let src = r#"
const ANSWER: i32 = 42;
const PI: f64 = 3.14;
const OK: bool = true;
const LABEL: str = "score";

struct Counter {
    value: i32,
}

fn main() {
    var c = Counter { value: 0 };
    c.value = ANSWER;
    var t = (1, 2);
    t.0 = c.value;
    let msg = f"{LABEL}={t.0} ok={OK} pi={PI}";
    print(msg);
}
"#;
        let ir = compile_to_llvm_ir(src, false).expect("compile_to_llvm_ir failed");
        assert!(
            ir.contains("@const.ANSWER = private constant i32 42"),
            "missing const ANSWER:\n{}",
            ir
        );
        assert!(
            ir.contains("@const.PI = private constant double 3.14"),
            "missing const PI:\n{}",
            ir
        );
        assert!(
            ir.contains("@const.OK = private constant i1 true"),
            "missing const OK:\n{}",
            ir
        );
        assert!(
            ir.contains("@const.LABEL = private constant ptr @.str."),
            "missing const LABEL:\n{}",
            ir
        );
        assert!(
            ir.contains("getelementptr inbounds %struct.Counter"),
            "missing struct field GEP:\n{}",
            ir
        );
        assert!(
            ir.contains("getelementptr inbounds %tup."),
            "missing tuple index GEP:\n{}",
            ir
        );
        assert!(ir.contains("store i32"), "missing store i32:\n{}", ir);
        assert!(
            ir.contains("declare i32 @snprintf(ptr, i64, ptr, ...)"),
            "missing snprintf decl:\n{}",
            ir
        );
        assert!(ir.contains("@snprintf("), "missing snprintf call:\n{}", ir);
    }

    #[test]
    fn emits_foreach_deref_and_index_assign() {
        let src = r#"
fn read_ref(r: &i32) -> i32 {
    return *r;
}

fn sum_and_update(v: &mut Vec<i32>) -> i32 {
    v[0] = 99;
    var total: i32 = 0;
    for x in v {
        total = total + *x;
    }
    return total;
}
"#;
        let ir = compile_to_llvm_ir(src, false).expect("compile_to_llvm_ir failed");
        assert!(ir.contains("load i32, ptr"), "missing deref load:\n{}", ir);
        assert!(
            ir.contains("getelementptr inbounds i32, ptr"),
            "missing index GEP:\n{}",
            ir
        );
        assert!(ir.contains("store i32"), "missing index store:\n{}", ir);
        assert!(
            ir.contains("foreach.cond."),
            "missing foreach.cond label:\n{}",
            ir
        );
        assert!(
            ir.contains("foreach.body."),
            "missing foreach.body label:\n{}",
            ir
        );
        assert!(
            ir.contains("foreach.after."),
            "missing foreach.after label:\n{}",
            ir
        );
        assert!(
            !ir.contains("; unsupported: for-each loop"),
            "unexpected unsupported foreach:\n{}",
            ir
        );
        assert!(
            !ir.contains("; unsupported: raw deref"),
            "unexpected unsupported deref:\n{}",
            ir
        );
    }

    #[test]
    fn emits_try_operator_and_const_folding() {
        let src = r#"
const BASE: i32 = 10 + 32;
const NEG: i32 = -(5 * 2);
const FLAG: bool = 3 < 5;
const CASTED: f64 = 7 as f64;

enum Result {
    Ok(i32),
    Err(i32),
}

fn inc_result(r: Result) -> Result {
    let v = r?;
    return Result::Ok(v + BASE);
}
"#;
        let ir = compile_to_llvm_ir(src, false).expect("compile_to_llvm_ir failed");
        assert!(
            ir.contains("@const.BASE = private constant i32 42"),
            "missing folded const BASE:\n{}",
            ir
        );
        assert!(
            ir.contains("@const.NEG = private constant i32 -10"),
            "missing folded const NEG:\n{}",
            ir
        );
        assert!(
            ir.contains("@const.FLAG = private constant i1 true"),
            "missing folded const FLAG:\n{}",
            ir
        );
        assert!(
            ir.contains("@const.CASTED = private constant double 7.0"),
            "missing folded const CASTED:\n{}",
            ir
        );
        assert!(ir.contains("try.ok."), "missing try.ok label:\n{}", ir);
        assert!(ir.contains("try.err."), "missing try.err label:\n{}", ir);
        assert!(
            !ir.contains("; unsupported: try (?)"),
            "unexpected unsupported try:\n{}",
            ir
        );
    }

    #[test]
    fn emits_actor_spawn_and_await() {
        let src = r#"
actor Counter {
    var count: i32 = 0;

    fn get(&self) -> i32 {
        return self.count;
    }
}

async fn fetch_val() -> i32 {
    return 7;
}

async fn main_async() -> i32 {
    let c = spawn Counter;
    let v = await fetch_val();
    return v;
}
"#;
        let ir = compile_to_llvm_ir(src, false).expect("compile_to_llvm_ir failed");
        assert!(
            ir.contains("%actor.Counter = type { i32 }"),
            "missing %actor.Counter type:\n{}",
            ir
        );
        assert!(
            ir.contains("define ptr @u_spawn_Counter()"),
            "missing @u_spawn_Counter:\n{}",
            ir
        );
        assert!(
            ir.contains("define i32 @Counter_get(ptr %self)"),
            "missing @Counter_get:\n{}",
            ir
        );
        assert!(
            ir.contains("call ptr @u_spawn_Counter()"),
            "missing spawn call:\n{}",
            ir
        );
        assert!(
            !ir.contains("; unsupported: actor"),
            "unexpected unsupported actor:\n{}",
            ir
        );
        assert!(
            !ir.contains("; unsupported: spawn"),
            "unexpected unsupported spawn:\n{}",
            ir
        );
        assert!(
            !ir.contains("; unsupported: await"),
            "unexpected unsupported await:\n{}",
            ir
        );
    }

    fn compile_with_layout(src: &str, layout: super::TargetLayout) -> String {
        let mut lexer = crate::lexer::Lexer::new(src);
        let tokens = lexer.tokenize().expect("tokenize failed");
        let mut parser = crate::parser::Parser::new(tokens);
        let program = parser.parse().expect("parse failed");
        let type_info = crate::type_checker::TypeChecker::new()
            .check(&program)
            .expect("type check failed");
        super::LlvmGenerator::with_target_layout(&type_info, layout).generate(&program)
    }

    #[test]
    fn emits_riscv32_freestanding_layout_and_sizes() {
        let src = r#"
fn make_and_sum() -> i32 {
    let v = vec_new<i32>();
    var total: i32 = 0;
    for x in v {
        total = total + x;
    }
    let s = string_from("rv32");
    let _len = string_len(&s);
    let _msg = f"sum={total}";
    return total;
}
"#;
        let ir = compile_with_layout(src, super::TargetLayout::riscv32_freestanding());
        assert!(
            ir.contains("target triple = \"riscv32-unknown-none-elf\""),
            "missing rv32 triple:\n{}",
            ir
        );
        assert!(
            ir.contains("target datalayout = \"e-m:e-p:32:32-i64:64-n32-S128\""),
            "missing rv32 datalayout:\n{}",
            ir
        );
        assert!(
            ir.contains("declare ptr @malloc(i32)"),
            "missing i32 malloc decl:\n{}",
            ir
        );
        assert!(
            ir.contains("declare i32 @strlen(ptr)"),
            "missing i32 strlen decl:\n{}",
            ir
        );
        assert!(
            ir.contains("declare ptr @memcpy(ptr, ptr, i32)"),
            "missing i32 memcpy decl:\n{}",
            ir
        );
        assert!(
            ir.contains("declare i32 @snprintf(ptr, i32, ptr, ...)"),
            "missing i32 snprintf decl:\n{}",
            ir
        );
        assert!(
            ir.contains("call ptr @malloc(i32 12)"),
            "missing 12-byte Vec allocation:\n{}",
            ir
        );
        assert!(
            ir.contains("store { ptr, i32, i32 } zeroinitializer, ptr"),
            "missing {{ ptr, i32, i32 }} Vec header init:\n{}",
            ir
        );
        assert!(
            ir.contains("getelementptr inbounds { ptr, i32, i32 }, ptr"),
            "missing {{ ptr, i32, i32 }} foreach header GEP:\n{}",
            ir
        );
        assert!(
            ir.contains("alloca i32"),
            "missing i32 foreach index alloca:\n{}",
            ir
        );
        assert!(
            !ir.contains("@malloc(i64"),
            "unexpected i64 malloc in rv32 IR:\n{}",
            ir
        );
        assert!(
            !ir.contains("call i64 @strlen("),
            "unexpected i64 strlen call in rv32 IR:\n{}",
            ir
        );
        assert!(
            !ir.contains("sext i32"),
            "unexpected sext i32 in rv32 IR:\n{}",
            ir
        );
    }

    #[test]
    fn emits_riscv64_linux_layout_and_sizes() {
        let src = r#"
fn make_and_sum() -> i32 {
    let v = vec_new<i32>();
    var total: i32 = 0;
    for x in v {
        total = total + x;
    }
    let s = string_from("rv64");
    let _len = string_len(&s);
    return total;
}
"#;
        let ir = compile_with_layout(src, super::TargetLayout::riscv64_linux());
        assert!(
            ir.contains("target triple = \"riscv64-unknown-linux-musl\""),
            "missing rv64 triple:\n{}",
            ir
        );
        assert!(
            ir.contains("target datalayout = \"e-m:e-p:64:64-i64:64-i128:128-n32:64-S128\""),
            "missing rv64 datalayout:\n{}",
            ir
        );
        assert!(
            ir.contains("declare ptr @malloc(i64)"),
            "missing i64 malloc decl:\n{}",
            ir
        );
        assert!(
            ir.contains("declare i64 @strlen(ptr)"),
            "missing i64 strlen decl:\n{}",
            ir
        );
        assert!(
            ir.contains("declare ptr @memcpy(ptr, ptr, i64)"),
            "missing i64 memcpy decl:\n{}",
            ir
        );
        assert!(
            ir.contains("call ptr @malloc(i64 24)"),
            "missing 24-byte Vec allocation:\n{}",
            ir
        );
        assert!(
            ir.contains("store { ptr, i64, i64 } zeroinitializer, ptr"),
            "missing {{ ptr, i64, i64 }} Vec header init:\n{}",
            ir
        );
    }

    #[test]
    fn host_default_omits_target_headers_and_preserves_64bit_decls() {
        let src = r#"
fn main() {
    let v = vec_new<i32>();
    let _v = v;
}
"#;
        let ir = compile_with_layout(src, super::TargetLayout::host_default());
        assert!(
            !ir.contains("target triple ="),
            "host_default should omit target triple:\n{}",
            ir
        );
        assert!(
            !ir.contains("target datalayout ="),
            "host_default should omit target datalayout:\n{}",
            ir
        );
        assert!(
            ir.contains("declare ptr @malloc(i64)"),
            "missing i64 malloc decl:\n{}",
            ir
        );
        assert!(
            ir.contains("call ptr @malloc(i64 24)"),
            "missing 24-byte Vec allocation:\n{}",
            ir
        );
    }

    #[test]
    fn emits_compact_primitives_under_riscv32_freestanding() {
        let src = r#"
fn compact(a: i8, b: i16, c: u8, d: u16, e: u32, f: usize, g: f32) -> u32 {
    let widen_s: i32 = a as i32;
    let widen_u: u32 = c as u32;
    let sum16: i16 = b + (a as i16);
    let q: u16 = d / (2 as u16);
    let sh: u8 = c >> (1 as u8);
    let cmp: bool = c < (10 as u8);
    let dbl: f64 = g as f64;
    let _back: f32 = dbl as f32;
    let _g2: f32 = g + (1.0 as f32);
    let _sz: usize = f + (1 as usize);
    let _x: i32 = widen_s + (sum16 as i32);
    if cmp {
        return e + widen_u + (q as u32) + (sh as u32);
    }
    return e;
}
"#;
        let ir = compile_with_layout(src, super::TargetLayout::riscv32_freestanding());
        assert!(
            ir.contains("define i32 @compact(i8 %a, i16 %b, i8 %c, i16 %d, i32 %e, i32 %f, float %g)"),
            "unexpected signature for compact primitives:\n{}",
            ir
        );
        assert!(ir.contains("sext i8 "), "missing sext i8:\n{}", ir);
        assert!(ir.contains("zext i8 "), "missing zext i8:\n{}", ir);
        assert!(ir.contains("udiv i16 "), "missing udiv i16:\n{}", ir);
        assert!(ir.contains("lshr i8 "), "missing lshr i8:\n{}", ir);
        assert!(ir.contains("icmp ult i8 "), "missing icmp ult i8:\n{}", ir);
        assert!(ir.contains("fpext float "), "missing fpext float:\n{}", ir);
        assert!(ir.contains("fptrunc double "), "missing fptrunc double:\n{}", ir);
        assert!(ir.contains("fadd float "), "missing fadd float:\n{}", ir);
    }

    #[test]
    fn emits_actor_field_access_and_assign() {
        let src = r#"
actor Counter {
    var count: i32 = 0;

    fn inc(&mut self) -> i32 {
        self.count = self.count + 1;
        return self.count;
    }
}

fn main() {
    let c = spawn Counter;
    let _v = c.inc();
}
"#;
        let ir = compile_to_llvm_ir(src, false).expect("compile_to_llvm_ir failed");
        assert!(
            ir.contains("%actor.Counter = type { i32 }"),
            "missing %actor.Counter type:\n{}",
            ir
        );
        assert!(
            ir.contains("getelementptr inbounds %actor.Counter, ptr"),
            "missing actor field GEP:\n{}",
            ir
        );
        assert!(
            ir.contains("store i32"),
            "missing actor field store:\n{}",
            ir
        );
        assert!(
            ir.contains("call i32 @Counter_inc(ptr"),
            "missing actor method call:\n{}",
            ir
        );
        assert!(
            !ir.contains("; unsupported:"),
            "unexpected unsupported comment:\n{}",
            ir
        );
    }

    #[test]
    fn emits_deref_assign() {
        let src = r#"
fn set_val(p: &mut i32) {
    *p = 42;
}

fn main() {
    var x: i32 = 0;
    set_val(&mut x);
}
"#;
        let ir = compile_to_llvm_ir(src, false).expect("compile_to_llvm_ir failed");
        assert!(
            ir.contains("store i32 42, ptr"),
            "missing deref assign store:\n{}",
            ir
        );
        assert!(
            !ir.contains("; unsupported:"),
            "unexpected unsupported comment:\n{}",
            ir
        );
    }

    #[test]
    fn emits_const_to_const_reference() {
        let src = r#"
const A: i32 = 10;
const B: i32 = A + 5;

fn main() -> i32 {
    return B;
}
"#;
        let ir = compile_to_llvm_ir(src, false).expect("compile_to_llvm_ir failed");
        assert!(
            ir.contains("@const.A = private constant i32 10"),
            "missing const A:\n{}",
            ir
        );
        assert!(
            ir.contains("@const.B = private constant i32 15"),
            "missing const B:\n{}",
            ir
        );
        assert!(
            !ir.contains("; unsupported:"),
            "unexpected unsupported comment:\n{}",
            ir
        );
    }

    #[test]
    fn emits_actor_method_field_call_and_clone() {
        let src = r#"
actor Worker {
    var value: i32 = 7;

    fn add(&mut self, delta: i32) -> i32 {
        self.value = self.value + delta;
        return self.value;
    }
}

struct Handler {
    cb: fn(i32) -> i32,
}

fn apply_handler(h: &Handler, x: i32) -> i32 {
    return h.cb(x);
}

fn clone_items(s: &String, s2: str, n: i32, r: &i32) -> i32 {
    let _sc = s.clone();
    let _s2c = s2.clone();
    let a = n.clone();
    let b = r.clone();
    return a + b;
}

fn main() {
    let w = spawn Worker;
    let _v = w.add(5);
    let h = Handler { cb: |x: i32| x * 2 };
    let _r = apply_handler(&h, 10);
    let s = string_from("hi");
    let _c = clone_items(&s, "ok", 3, &4);
}
"#;
        let ir = compile_to_llvm_ir(src, false).expect("compile_to_llvm_ir failed");
        assert!(
            ir.contains("call i32 @Worker_add(ptr"),
            "missing Worker_add call:\n{}",
            ir
        );
        assert!(
            ir.contains("getelementptr inbounds %struct.Handler, ptr"),
            "missing Handler field GEP:\n{}",
            ir
        );
        assert!(
            ir.contains("getelementptr inbounds { ptr, ptr }, ptr"),
            "missing fat-pointer dispatch for FieldCall:\n{}",
            ir
        );
        assert!(
            ir.contains("call i64 @strlen(ptr") && ir.contains("call ptr @memcpy(ptr"),
            "missing strlen/memcpy for str clone:\n{}",
            ir
        );
        assert!(
            !ir.contains("; unsupported:"),
            "unexpected unsupported comment:\n{}",
            ir
        );
    }

    #[test]
    fn emits_first_class_fn_value_thunk() {
        let src = r#"
fn double(x: i32) -> i32 {
    return x * 2;
}

fn apply(f: fn(i32) -> i32, x: i32) -> i32 {
    return f(x);
}

fn main() -> i32 {
    let a = apply(double, 10);
    let b = apply(double, 11);
    return a + b;
}
"#;
        let ir = compile_to_llvm_ir(src, false).expect("compile_to_llvm_ir failed");
        assert_eq!(
            ir.matches("define i32 @__fn_wrap_double(ptr %env, i32 %a0)").count(),
            1,
            "thunk wrapper should be emitted exactly once:\n{}",
            ir
        );
        assert!(
            ir.contains("call i32 @double(i32 %a0)"),
            "missing wrapped call to @double:\n{}",
            ir
        );
        assert!(
            ir.contains("store ptr @__fn_wrap_double, ptr"),
            "missing fat-pointer fn store:\n{}",
            ir
        );
        assert!(
            ir.contains("store ptr null, ptr"),
            "missing fat-pointer null env store:\n{}",
            ir
        );
        assert!(
            !ir.contains("; unsupported:"),
            "unexpected unsupported comment:\n{}",
            ir
        );
    }

    #[test]
    fn emits_u64_unsigned_ops_and_format() {
        let src = r#"
fn u64_ops(a: u64, b: u64, small: u32) -> u64 {
    let widened: u64 = small as u64;
    let q: u64 = a / b;
    let r: u64 = a % b;
    let s: u64 = a >> (2 as u64);
    let _f: f64 = a as f64;
    let lt: bool = a < b;
    print(a);
    let _msg: String = f"v={a}";
    if lt {
        return q + r + s + widened;
    }
    return a;
}
"#;
        let ir = compile_to_llvm_ir(src, false).expect("compile_to_llvm_ir failed");
        assert!(
            ir.contains("define i64 @u64_ops(i64 %a, i64 %b, i32 %small)"),
            "missing u64_ops signature:\n{}",
            ir
        );
        assert!(ir.contains("zext i32 "), "missing zext i32 to i64:\n{}", ir);
        assert!(ir.contains("udiv i64 "), "missing udiv i64:\n{}", ir);
        assert!(ir.contains("urem i64 "), "missing urem i64:\n{}", ir);
        assert!(ir.contains("lshr i64 "), "missing lshr i64:\n{}", ir);
        assert!(ir.contains("uitofp i64 "), "missing uitofp i64:\n{}", ir);
        assert!(ir.contains("icmp ult i64 "), "missing icmp ult i64:\n{}", ir);
        assert!(ir.contains("%llu"), "missing %llu format:\n{}", ir);
        assert!(
            !ir.contains("; unsupported:"),
            "unexpected unsupported comment:\n{}",
            ir
        );
    }

    #[test]
    fn emits_char_literals_comparisons_and_casts() {
        let src = r#"
const LETTER_A: char = 'A';

fn char_ops(c: char, b: u8) -> i32 {
    let a: char = 'a';
    let from_b: char = b as char;
    let lt: bool = c < a;
    let wide: i64 = c as i64;
    let code: i32 = from_b as i32;
    let _acc: i32 = code + (wide as i32);
    print(LETTER_A);
    if lt {
        return 1;
    }
    return match c {
        'A' => 65,
        'Z' => 90,
        _ => 0,
    };
}
"#;
        let ir = compile_to_llvm_ir(src, false).expect("compile_to_llvm_ir failed");
        assert!(
            ir.contains("@const.LETTER_A = private constant i32 65"),
            "missing char const global:\n{}",
            ir
        );
        assert!(
            ir.contains("define i32 @char_ops(i32 %c, i8 %b)"),
            "missing char_ops signature:\n{}",
            ir
        );
        assert!(ir.contains("zext i8 "), "missing u8 -> char zext:\n{}", ir);
        assert!(ir.contains("zext i32 "), "missing char -> i64 zext:\n{}", ir);
        assert!(ir.contains("icmp ult i32 "), "missing icmp ult i32 for char:\n{}", ir);
        assert!(ir.contains("icmp eq i32 "), "missing char match icmp eq:\n{}", ir);
        assert!(ir.contains(", 65"), "missing 'A' codepoint 65:\n{}", ir);
        assert!(ir.contains(", 90"), "missing 'Z' codepoint 90:\n{}", ir);
        assert!(ir.contains("%c"), "missing %c print format:\n{}", ir);
        assert!(
            !ir.contains("; unsupported:"),
            "unexpected unsupported comment:\n{}",
            ir
        );
    }

    #[test]
    fn emits_match_guards_branching_to_next_arm() {
        let src = r#"
enum Opt {
    Some(i32),
    None,
}

fn stmt_guard(o: Opt, flag: bool) -> i32 {
    match o {
        Opt::Some(v) if v > 0 => { return v; },
        _ if flag => { return 1; },
        _ => { return 0; },
    }
}

fn expr_guard(x: i32, flag: bool) -> i32 {
    return match x {
        _ if x > 10 => x,
        1 if flag => 100,
        _ => 0,
    };
}
"#;
        let ir = compile_to_llvm_ir(src, false).expect("compile_to_llvm_ir failed");
        // Verify guard body labels exist and guard branches fall through to match.next.* on false.
        let guard_body_count = ir.matches("match.guard.body.").count();
        assert!(
            guard_body_count >= 4,
            "expected at least 4 match.guard.body. occurrences (def + branch) per guard:\n{}",
            ir
        );
        assert!(
            ir.contains("br i1 ") && ir.contains(", label %match.guard.body.") && ir.contains(", label %match.next."),
            "missing guard conditional branch to match.guard.body.* / match.next.*:\n{}",
            ir
        );
        // Wildcard arm with guard must NOT suppress the subsequent fallback arm returning 0.
        assert!(
            ir.contains("ret i32 0"),
            "fallback arm after guarded wildcard must still be emitted:\n{}",
            ir
        );
        assert!(
            ir.contains("icmp sgt i32 "),
            "missing guard comparison icmp sgt i32:\n{}",
            ir
        );
        assert!(
            !ir.contains("; unsupported:"),
            "unexpected unsupported comment:\n{}",
            ir
        );
    }
}
