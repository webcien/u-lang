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

pub struct LlvmGenerator<'a> {
    type_info: &'a TypeInfo,
    type_decls: Vec<String>,
    tuple_types: HashMap<String, String>,
    trait_method_order: HashMap<String, Vec<String>>,
    emitted_vtables: HashSet<(String, String)>,
    globals: Vec<String>,
    consts: HashMap<String, (String, Type)>,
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
        Self {
            type_info,
            type_decls: Vec::new(),
            tuple_types: HashMap::new(),
            trait_method_order: HashMap::new(),
            emitted_vtables: HashSet::new(),
            globals: Vec::new(),
            consts: HashMap::new(),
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
                    let _ = writeln!(self.fn_buf, "; unsupported: actor {}", a.name);
                }
                Declaration::UiBlock(ui) => {
                    let _ = writeln!(self.fn_buf, "; unsupported: ui {}", ui.name);
                }
                Declaration::Import(_) => {}
            }
        }

        let mut out = String::new();
        out.push_str("; U-Lang LLVM IR output\n\n");
        out.push_str("declare i32 @printf(ptr, ...)\n");
        out.push_str("declare i32 @puts(ptr)\n");
        out.push_str("declare ptr @malloc(i64)\n");
        out.push_str("declare void @free(ptr)\n");
        out.push_str("declare i64 @strlen(ptr)\n");
        out.push_str("declare ptr @memcpy(ptr, ptr, i64)\n");
        if self.uses_snprintf {
            out.push_str("declare i32 @snprintf(ptr, i64, ptr, ...)\n");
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
                let fields: Vec<&str> = info.fields.iter().map(|(_, t)| Self::llvm_type(t)).collect();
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
            .map(Self::llvm_type)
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
                .map(Self::llvm_type)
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
            .map(Self::llvm_type)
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

    fn llvm_type_size(ty: &Type) -> u64 {
        match ty {
            Type::I32 => 4,
            Type::I64 => 8,
            Type::F64 => 8,
            Type::Bool => 1,
            Type::Void => 0,
            _ => 8,
        }
    }

    fn llvm_type(ty: &Type) -> &'static str {
        match ty {
            Type::I32 => "i32",
            Type::I64 => "i64",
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
            Type::I32 | Type::I64 => "0",
            Type::F64 => "0.0",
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
        let mut params: Vec<&str> = efn.params.iter().map(|p| Self::llvm_type(&p.ty)).collect();
        if efn.is_variadic {
            params.push("...");
        }
        let ret = Self::llvm_type(&efn.return_type);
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
        let llvm_ty = Self::llvm_type(ty);
        self.entry_allocas
            .push(format!("  {} = alloca {}", reg, llvm_ty));
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name.to_string(), (reg.clone(), ty.clone()));
        }
        reg
    }

    fn alloc_temp_slot(&mut self, prefix: &str, ty: &Type) -> String {
        let llvm_ty = Self::llvm_type(ty);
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

    fn gen_const(&mut self, c: &ConstDecl) {
        let safe = Self::sanitize_ident(&c.name);
        let sym = format!("@const.{}", safe);
        let emitted = match &c.value.kind {
            ExprKind::Literal(Literal::Int(v)) => {
                let ty = Self::llvm_type(&c.ty);
                self.globals
                    .push(format!("{} = private constant {} {}", sym, ty, v));
                true
            }
            ExprKind::Literal(Literal::Float(v)) => {
                let ty = Self::llvm_type(&c.ty);
                let lit_val = Self::format_float(*v);
                self.globals
                    .push(format!("{} = private constant {} {}", sym, ty, lit_val));
                true
            }
            ExprKind::Literal(Literal::Bool(b)) => {
                let lit_val = if *b { "true" } else { "false" };
                self.globals
                    .push(format!("{} = private constant i1 {}", sym, lit_val));
                true
            }
            ExprKind::Literal(Literal::Str(s)) => {
                let (str_sym, _) = self.intern_string(s);
                self.globals
                    .push(format!("{} = private constant ptr {}", sym, str_sym));
                true
            }
            _ => false,
        };
        if emitted {
            self.consts.insert(c.name.clone(), (sym, c.ty.clone()));
        } else {
            let _ = writeln!(self.fn_buf, "; unsupported: const {}: {}", c.name, c.ty);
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

        let ret_ty = Self::llvm_type(&self.current_ret_type);
        let mut sig_params = Vec::with_capacity(f.params.len());
        let mut param_stores = Vec::with_capacity(f.params.len());

        for p in &f.params {
            let p_ty = Self::llvm_type(&p.ty);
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
                    let llvm_ty = Self::llvm_type(&var_ty);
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
                            let llvm_ty = Self::llvm_type(&target_ty);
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
                    if let Some(struct_name) =
                        Self::extract_named_type(&recv_ty).map(|s| s.to_string())
                    {
                        let field_entry = self.type_info.structs.get(&struct_name).and_then(|s| {
                            s.fields
                                .iter()
                                .position(|(n, _)| n == field)
                                .map(|i| (i, s.fields[i].1.clone()))
                        });
                        if let Some((idx, field_ty)) = field_entry {
                            if field_ty != Type::Void {
                                let struct_llvm =
                                    format!("%struct.{}", Self::sanitize_ident(&struct_name));
                                let gep = self.next_tmp();
                                self.emit_line(format!(
                                    "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 {}",
                                    gep, struct_llvm, recv_val, idx
                                ));
                                let coerced = self.coerce_value(&val, &val_ty, &field_ty);
                                self.emit_line(format!(
                                    "store {} {}, ptr {}",
                                    Self::llvm_type(&field_ty),
                                    coerced,
                                    gep
                                ));
                            }
                        } else {
                            self.emit_comment(format!(
                                "unsupported: assign to unknown field '{}'",
                                field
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
                                Self::llvm_type(&elem_ty),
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
                let llvm_ty = Self::llvm_type(&loop_ty);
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
                self.emit_line(format!("{} = icmp slt {} {}, {}", cmp, llvm_ty, cur, end_c));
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
            StmtKind::ForEach { .. } => {
                self.emit_comment("unsupported: for-each loop");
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
                        self.emit_line(format!("ret {} {}", Self::llvm_type(&ret_ty), coerced));
                    }
                } else if self.current_ret_type == Type::Void {
                    self.emit_line("ret void");
                } else {
                    let ret_ty = self.current_ret_type.clone();
                    self.emit_line(format!(
                        "ret {} {}",
                        Self::llvm_type(&ret_ty),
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
                Literal::Float(v) => (Self::format_float(*v), Type::F64),
                Literal::Bool(b) => (if *b { "true" } else { "false" }.to_string(), Type::Bool),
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
                        Self::llvm_type(&ty),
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
                        Self::llvm_type(&ty),
                        sym
                    ));
                    (tmp, ty)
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
                let llvm_res_ty = Self::llvm_type(&res_ty);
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
                        Self::llvm_type(&ty),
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
                        if Self::llvm_type(&ty) == "ptr" {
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
                if Self::llvm_type(&ty) == "ptr" {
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
                        Self::llvm_type(&ty),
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
                self.unsupported_expr(expr, &format!("spawn {}", actor_name))
            }
            ExprKind::Await(_) => self.unsupported_expr(expr, "await"),
            ExprKind::Try(_) => self.unsupported_expr(expr, "try (?)"),
            ExprKind::Match { scrutinee, arms } => self.gen_match_expr(expr, scrutinee, arms),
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
        let is_float = matches!(lt, Type::F64) || matches!(rt, Type::F64);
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
                        Type::F64
                    } else if matches!(lt, Type::I64) || matches!(rt, Type::I64) {
                        Type::I64
                    } else {
                        Type::I32
                    }
                }
            });

        let tmp = self.next_tmp();
        match op {
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod => {
                if is_float {
                    let lc = self.coerce_value(&lv, &lt, &Type::F64);
                    let rc = self.coerce_value(&rv, &rt, &Type::F64);
                    let inst = match op {
                        BinaryOp::Add => "fadd",
                        BinaryOp::Sub => "fsub",
                        BinaryOp::Mul => "fmul",
                        BinaryOp::Div => "fdiv",
                        BinaryOp::Mod => "frem",
                        _ => unreachable!(),
                    };
                    self.emit_line(format!("{} = {} double {}, {}", tmp, inst, lc, rc));
                    (tmp, Type::F64)
                } else {
                    let op_ty = if matches!(lt, Type::I64) || matches!(rt, Type::I64) {
                        Type::I64
                    } else {
                        Type::I32
                    };
                    let lc = self.coerce_value(&lv, &lt, &op_ty);
                    let rc = self.coerce_value(&rv, &rt, &op_ty);
                    let inst = match op {
                        BinaryOp::Add => "add",
                        BinaryOp::Sub => "sub",
                        BinaryOp::Mul => "mul",
                        BinaryOp::Div => "sdiv",
                        BinaryOp::Mod => "srem",
                        _ => unreachable!(),
                    };
                    self.emit_line(format!(
                        "{} = {} {} {}, {}",
                        tmp,
                        inst,
                        Self::llvm_type(&op_ty),
                        lc,
                        rc
                    ));
                    (tmp, out_ty)
                }
            }
            BinaryOp::Eq
            | BinaryOp::Ne
            | BinaryOp::Lt
            | BinaryOp::Le
            | BinaryOp::Gt
            | BinaryOp::Ge => {
                if is_float {
                    let lc = self.coerce_value(&lv, &lt, &Type::F64);
                    let rc = self.coerce_value(&rv, &rt, &Type::F64);
                    let pred = match op {
                        BinaryOp::Eq => "oeq",
                        BinaryOp::Ne => "one",
                        BinaryOp::Lt => "olt",
                        BinaryOp::Le => "ole",
                        BinaryOp::Gt => "ogt",
                        BinaryOp::Ge => "oge",
                        _ => unreachable!(),
                    };
                    self.emit_line(format!("{} = fcmp {} double {}, {}", tmp, pred, lc, rc));
                } else {
                    let cmp_ty = if matches!(lt, Type::I64) || matches!(rt, Type::I64) {
                        Type::I64
                    } else if matches!(lt, Type::Bool) && matches!(rt, Type::Bool) {
                        Type::Bool
                    } else if matches!(Self::llvm_type(&lt), "ptr") {
                        Type::Ptr
                    } else {
                        Type::I32
                    };
                    let lc = self.coerce_value(&lv, &lt, &cmp_ty);
                    let rc = self.coerce_value(&rv, &rt, &cmp_ty);
                    let pred = match op {
                        BinaryOp::Eq => "eq",
                        BinaryOp::Ne => "ne",
                        BinaryOp::Lt => "slt",
                        BinaryOp::Le => "sle",
                        BinaryOp::Gt => "sgt",
                        BinaryOp::Ge => "sge",
                        _ => unreachable!(),
                    };
                    self.emit_line(format!(
                        "{} = icmp {} {} {}, {}",
                        tmp,
                        pred,
                        Self::llvm_type(&cmp_ty),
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
                let op_ty = if matches!(lt, Type::I64) || matches!(rt, Type::I64) {
                    Type::I64
                } else {
                    Type::I32
                };
                let lc = self.coerce_value(&lv, &lt, &op_ty);
                let rc = self.coerce_value(&rv, &rt, &op_ty);
                let inst = match op {
                    BinaryOp::BitAnd => "and",
                    BinaryOp::BitOr => "or",
                    BinaryOp::BitXor => "xor",
                    BinaryOp::Shl => "shl",
                    BinaryOp::Shr => "ashr",
                    _ => unreachable!(),
                };
                self.emit_line(format!(
                    "{} = {} {} {}, {}",
                    tmp,
                    inst,
                    Self::llvm_type(&op_ty),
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
                if ty == Type::F64 {
                    self.emit_line(format!("{} = fneg double {}", tmp, val));
                    (tmp, Type::F64)
                } else {
                    let int_ty = if ty == Type::I64 {
                        Type::I64
                    } else {
                        Type::I32
                    };
                    let coerced = self.coerce_value(&val, &ty, &int_ty);
                    self.emit_line(format!(
                        "{} = sub {} 0, {}",
                        tmp,
                        Self::llvm_type(&int_ty),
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
                let int_ty = if ty == Type::I64 {
                    Type::I64
                } else {
                    Type::I32
                };
                let coerced = self.coerce_value(&val, &ty, &int_ty);
                self.emit_line(format!(
                    "{} = xor {} {}, -1",
                    tmp,
                    Self::llvm_type(&int_ty),
                    coerced
                ));
                (tmp, int_ty)
            }
            UnaryOp::Deref => {
                let out_ty = self
                    .type_info
                    .expr_types
                    .get(&node_id)
                    .cloned()
                    .unwrap_or(Type::Ptr);
                self.emit_comment("unsupported: raw deref");
                (Self::zero_value(&out_ty).to_string(), out_ty)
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
                Type::I32 => {
                    let (fmt, _) = self.intern_string("%d\n");
                    self.emit_line(format!("call i32 (ptr, ...) @printf(ptr {}, i32 {})", fmt, val));
                }
                Type::I64 => {
                    let (fmt, _) = self.intern_string("%lld\n");
                    self.emit_line(format!("call i32 (ptr, ...) @printf(ptr {}, i64 {})", fmt, val));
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
                Type::I32 => {
                    fmt_str.push_str("%d");
                    printf_args.push(format!("i32 {}", val));
                }
                Type::I64 => {
                    fmt_str.push_str("%lld");
                    printf_args.push(format!("i64 {}", val));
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
            typed_args.push(format!("{} {}", Self::llvm_type(&target_ty), coerced));
        }

        let sym = Self::sanitize_ident(callee);
        let ret_llvm = Self::llvm_type(&ret_ty);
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
                    Self::llvm_type(&target_ty),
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
        let struct_name = match Self::extract_named_type(&recv_ty) {
            Some(n) => n.to_string(),
            None => {
                return self.unsupported_expr(expr, &format!("field access {}", field));
            }
        };
        let field_entry = self.type_info.structs.get(&struct_name).and_then(|s| {
            s.fields
                .iter()
                .position(|(n, _)| n == field)
                .map(|i| (i, s.fields[i].1.clone()))
        });
        let (idx, field_ty) = match field_entry {
            Some(entry) => entry,
            None => {
                return self.unsupported_expr(expr, &format!("field access {}", field));
            }
        };
        let struct_llvm = format!("%struct.{}", Self::sanitize_ident(&struct_name));
        let gep = self.next_tmp();
        self.emit_line(format!(
            "{} = getelementptr inbounds {}, ptr {}, i32 0, i32 {}",
            gep, struct_llvm, recv_val, idx
        ));
        if field_ty == Type::Void {
            ("".to_string(), Type::Void)
        } else {
            let tmp = self.next_tmp();
            self.emit_line(format!(
                "{} = load {}, ptr {}",
                tmp,
                Self::llvm_type(&field_ty),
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
                self.emit_line(format!("store {} {}, ptr {}", Self::llvm_type(t), v, gep));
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
                Self::llvm_type(&elem_ty),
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
                        let llvm_ty = Self::llvm_type(&elem_ty);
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
            let size = Self::llvm_type_size(&target_ty).max(1);
            let heap_ptr = self.next_tmp();
            self.emit_line(format!("{} = call ptr @malloc(i64 {})", heap_ptr, size));
            if target_ty != Type::Void {
                let coerced = self.coerce_value(&pval, &pval_ty, &target_ty);
                self.emit_line(format!(
                    "store {} {}, ptr {}",
                    Self::llvm_type(&target_ty),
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
                    let cmp_ty = if matches!(scrut_ty, Type::I64) {
                        Type::I64
                    } else {
                        Type::I32
                    };
                    let sc = self.coerce_value(scrut_val, scrut_ty, &cmp_ty);
                    let tmp = self.next_tmp();
                    self.emit_line(format!(
                        "{} = icmp eq {} {}, {}",
                        tmp,
                        Self::llvm_type(&cmp_ty),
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
                    let sc = self.coerce_value(scrut_val, scrut_ty, &Type::F64);
                    let tmp = self.next_tmp();
                    self.emit_line(format!(
                        "{} = fcmp oeq double {}, {}",
                        tmp,
                        sc,
                        Self::format_float(*v)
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
                        Self::llvm_type(&elem_ty),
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
                        Self::llvm_type(scrut_ty),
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
                        let llvm_ty = Self::llvm_type(&bind_ty);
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
                            Self::llvm_type(&elem_ty),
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
            for s in &arm.body {
                self.gen_stmt(s);
            }
            self.scopes.pop();
            if !self.terminated {
                self.emit_line(format!("br label %{}", merge_lbl));
            }

            if cond == "true" {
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
        let llvm_res_ty = Self::llvm_type(&res_ty);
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

            if cond == "true" {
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
        let idx_i64 = self.coerce_value(&idx_val, &idx_ty, &Type::I64);
        let elem_ty = match Self::unwrap_ref_type(&target_ty) {
            Type::Vec(inner) => (**inner).clone(),
            _ => self.expr_type(expr),
        };
        let elem_llvm = Self::llvm_type(&elem_ty);
        let gep = self.next_tmp();
        self.emit_line(format!(
            "{} = getelementptr inbounds {}, ptr {}, i64 {}",
            gep, elem_llvm, target_val, idx_i64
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
            let buf = self.next_tmp();
            self.emit_line(format!("{} = call ptr @malloc(i64 {})", buf, len));
            self.emit_line(format!(
                "call ptr @memcpy(ptr {}, ptr {}, i64 {})",
                buf, sym, len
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
                        Type::I32 => {
                            fmt_str.push_str("%d");
                            fmt_args.push(format!("i32 {}", val));
                        }
                        Type::I64 => {
                            fmt_str.push_str("%lld");
                            fmt_args.push(format!("i64 {}", val));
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
        let needed_i32 = self.next_tmp();
        self.emit_line(format!(
            "{} = call i32 (ptr, i64, ptr, ...) @snprintf(ptr null, i64 0, {})",
            needed_i32, call_args
        ));
        let needed_i64 = self.next_tmp();
        self.emit_line(format!("{} = sext i32 {} to i64", needed_i64, needed_i32));
        let buf_size = self.next_tmp();
        self.emit_line(format!("{} = add i64 {}, 1", buf_size, needed_i64));
        let buf = self.next_tmp();
        self.emit_line(format!("{} = call ptr @malloc(i64 {})", buf, buf_size));
        let written = self.next_tmp();
        self.emit_line(format!(
            "{} = call i32 (ptr, i64, ptr, ...) @snprintf(ptr {}, i64 {}, {})",
            written, buf, buf_size, call_args
        ));
        (buf, Type::OwnedStr)
    }

    fn gen_string_from(&mut self, args: &[Expression]) -> (String, Type) {
        if let Some(arg) = args.first() {
            let (s_val, _) = self.gen_expr(arg);
            let len = self.next_tmp();
            self.emit_line(format!("{} = call i64 @strlen(ptr {})", len, s_val));
            let len1 = self.next_tmp();
            self.emit_line(format!("{} = add i64 {}, 1", len1, len));
            let buf = self.next_tmp();
            self.emit_line(format!("{} = call ptr @malloc(i64 {})", buf, len1));
            self.emit_line(format!(
                "call ptr @memcpy(ptr {}, ptr {}, i64 {})",
                buf, s_val, len1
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
            let (s_val, _) = self.gen_expr(arg);
            let len = self.next_tmp();
            self.emit_line(format!("{} = call i64 @strlen(ptr {})", len, s_val));
            if target_ty == Type::I32 {
                let res = self.next_tmp();
                self.emit_line(format!("{} = trunc i64 {} to i32", res, len));
                (res, Type::I32)
            } else {
                (len, Type::I64)
            }
        } else {
            ("0".to_string(), target_ty)
        }
    }

    fn gen_string_concat(&mut self, args: &[Expression]) -> (String, Type) {
        if args.len() >= 2 {
            let (a_val, _) = self.gen_expr(&args[0]);
            let (b_val, _) = self.gen_expr(&args[1]);
            let la = self.next_tmp();
            self.emit_line(format!("{} = call i64 @strlen(ptr {})", la, a_val));
            let lb = self.next_tmp();
            self.emit_line(format!("{} = call i64 @strlen(ptr {})", lb, b_val));
            let sum = self.next_tmp();
            self.emit_line(format!("{} = add i64 {}, {}", sum, la, lb));
            let total = self.next_tmp();
            self.emit_line(format!("{} = add i64 {}, 1", total, sum));
            let buf = self.next_tmp();
            self.emit_line(format!("{} = call ptr @malloc(i64 {})", buf, total));
            self.emit_line(format!(
                "call ptr @memcpy(ptr {}, ptr {}, i64 {})",
                buf, a_val, la
            ));
            let dst2 = self.next_tmp();
            self.emit_line(format!(
                "{} = getelementptr inbounds i8, ptr {}, i64 {}",
                dst2, buf, la
            ));
            let lb1 = self.next_tmp();
            self.emit_line(format!("{} = add i64 {}, 1", lb1, lb));
            self.emit_line(format!(
                "call ptr @memcpy(ptr {}, ptr {}, i64 {})",
                dst2, b_val, lb1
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
            let cap_fields: Vec<&str> = captures.iter().map(|(_, t)| Self::llvm_type(t)).collect();
            self.type_decls
                .push(format!("{} = type {{ {} }}", env_ty_name, cap_fields.join(", ")));
        }

        // Capture outer values BEFORE saving function state.
        let env_ptr = if !captures.is_empty() {
            let mut env_size: u64 = 0;
            for (_, t) in &captures {
                env_size += Self::llvm_type_size(t);
            }
            let ptr = self.next_tmp();
            self.emit_line(format!(
                "{} = call ptr @malloc(i64 {})",
                ptr,
                env_size.max(8)
            ));
            for (i, (cname, cty)) in captures.iter().enumerate() {
                let cval = if let Some((addr, local_ty)) = self.lookup_local(cname) {
                    let loaded = self.next_tmp();
                    self.emit_line(format!(
                        "{} = load {}, ptr {}",
                        loaded,
                        Self::llvm_type(&local_ty),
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
                        Self::llvm_type(cty),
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
                let llvm_ty = Self::llvm_type(cty);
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
            let p_ty = Self::llvm_type(&p.ty);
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
                    Self::llvm_type(&resolved_ret),
                    coerced
                ));
            }
            self.terminated = true;
        }

        let ret_llvm = Self::llvm_type(&resolved_ret);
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
            typed_args.push(format!("{} {}", Self::llvm_type(&target_ty), coerced));
        }

        let ret_llvm = Self::llvm_type(&ret_ty);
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
                let p_ty = Self::llvm_type(&p.ty);
                let p_name = Self::sanitize_ident(&p.name);
                sig_params.push(format!("{} %{}", p_ty, p_name));
                call_args.push(format!("{} %{}", p_ty, p_name));
            }
            let ret_llvm = Self::llvm_type(&ret_ty);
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
                    typed_args.push(format!("{} {}", Self::llvm_type(&target_ty), coerced));
                }

                let ret_llvm = Self::llvm_type(&ret_ty);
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
                    typed_args.push(format!("{} {}", Self::llvm_type(&rt), rv));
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
                    typed_args.push(format!("{} {}", Self::llvm_type(&target_ty), coerced));
                }
                let ret_llvm = Self::llvm_type(&ret_ty);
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
        let from_llvm = Self::llvm_type(from_ty);
        let to_llvm = Self::llvm_type(to_ty);
        if from_llvm == to_llvm {
            return val.to_string();
        }
        let tmp = self.next_tmp();
        match (from_llvm, to_llvm) {
            ("i32", "i64") => self.emit_line(format!("{} = sext i32 {} to i64", tmp, val)),
            ("i64", "i32") => self.emit_line(format!("{} = trunc i64 {} to i32", tmp, val)),
            ("i32", "double") => self.emit_line(format!("{} = sitofp i32 {} to double", tmp, val)),
            ("i64", "double") => self.emit_line(format!("{} = sitofp i64 {} to double", tmp, val)),
            ("double", "i32") => self.emit_line(format!("{} = fptosi double {} to i32", tmp, val)),
            ("double", "i64") => self.emit_line(format!("{} = fptosi double {} to i64", tmp, val)),
            ("i1", "i32") => self.emit_line(format!("{} = zext i1 {} to i32", tmp, val)),
            ("i1", "i64") => self.emit_line(format!("{} = zext i1 {} to i64", tmp, val)),
            ("i32", "i1") => self.emit_line(format!("{} = icmp ne i32 {}, 0", tmp, val)),
            ("i64", "i1") => self.emit_line(format!("{} = icmp ne i64 {}, 0", tmp, val)),
            ("double", "i1") => self.emit_line(format!("{} = fcmp one double {}, 0.0", tmp, val)),
            ("ptr", "i64") => self.emit_line(format!("{} = ptrtoint ptr {} to i64", tmp, val)),
            ("ptr", "i32") => self.emit_line(format!("{} = ptrtoint ptr {} to i32", tmp, val)),
            ("i64", "ptr") => self.emit_line(format!("{} = inttoptr i64 {} to ptr", tmp, val)),
            ("i32", "ptr") => self.emit_line(format!("{} = inttoptr i32 {} to ptr", tmp, val)),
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
}
