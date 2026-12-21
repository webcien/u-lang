//! Zero-dependency textual LLVM IR (`.ll`) backend for U-Lang.
//!
//! Emits clean, readable LLVM IR using opaque `ptr` types (LLVM 15+ convention)
//! and entry-block `alloca`s for parameters and locals. High-level constructs
//! that are not yet lowered (closures, actors, GUI, etc.) emit a graceful
//! `; unsupported: ...` comment and a typed zero value so codegen never panics.

use crate::ast::*;
use crate::type_checker::TypeInfo;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

struct LoopLabels {
    break_label: String,
    continue_label: String,
}

pub struct LlvmGenerator<'a> {
    type_info: &'a TypeInfo,
    globals: Vec<String>,
    string_literals: HashMap<String, (String, usize)>,
    str_counter: usize,
    tmp_counter: usize,
    label_counter: usize,
    alloca_counter: usize,
    declared_externs: HashSet<String>,
    extern_decls: Vec<String>,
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
            globals: Vec::new(),
            string_literals: HashMap::new(),
            str_counter: 0,
            tmp_counter: 0,
            label_counter: 0,
            alloca_counter: 0,
            declared_externs: HashSet::new(),
            extern_decls: Vec::new(),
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
                Declaration::Const(c) => {
                    let _ = writeln!(
                        self.fn_buf,
                        "; const {}: {} (inlined or unsupported)",
                        c.name, c.ty
                    );
                }
                Declaration::Struct(s) => {
                    let _ = writeln!(self.fn_buf, "; unsupported: struct {}", s.name);
                }
                Declaration::Enum(e) => {
                    let _ = writeln!(self.fn_buf, "; unsupported: enum {}", e.name);
                }
                Declaration::Trait(t) => {
                    let _ = writeln!(self.fn_buf, "; unsupported: trait {}", t.name);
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
        for ext in &self.extern_decls {
            out.push_str(ext);
            out.push('\n');
        }
        if !self.globals.is_empty() {
            out.push('\n');
            for g in &self.globals {
                out.push_str(g);
                out.push('\n');
            }
        }
        out.push('\n');
        out.push_str(&self.fn_buf);
        out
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
        let reg = format!("%{}.slot.{}", prefix, self.alloca_counter);
        self.alloca_counter += 1;
        let llvm_ty = Self::llvm_type(ty);
        self.entry_allocas
            .push(format!("  {} = alloca {}", reg, llvm_ty));
        reg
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
            _ => Type::I32,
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
            StmtKind::LetTuple { .. } => {
                self.emit_comment("unsupported: let tuple destructuring");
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
            StmtKind::Match { .. } => {
                self.emit_comment("unsupported: match statement");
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
                } else {
                    let ty = self.expr_type(expr);
                    self.emit_comment(format!("unsupported: ident '{}'", name));
                    (Self::zero_value(&ty).to_string(), ty)
                }
            }
            ExprKind::Binary { left, op, right } => self.gen_binary(expr.id, left, *op, right),
            ExprKind::Unary { op, operand } => self.gen_unary(expr.id, *op, operand),
            ExprKind::Call { callee, args, .. } => {
                if callee == "print" || callee == "println" {
                    self.gen_print(args)
                } else {
                    self.gen_call(expr.id, callee, args)
                }
            }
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
            ExprKind::FormatString { .. } => self.unsupported_expr(expr, "format string"),
            ExprKind::SelfValue => self.unsupported_expr(expr, "self"),
            ExprKind::StructInit { name, .. } => {
                self.unsupported_expr(expr, &format!("struct init {}", name))
            }
            ExprKind::EnumInit {
                enum_name,
                variant_name,
                ..
            } => self.unsupported_expr(expr, &format!("enum init {}::{}", enum_name, variant_name)),
            ExprKind::Borrow { .. } => self.unsupported_expr(expr, "borrow"),
            ExprKind::CallExpr { .. } => self.unsupported_expr(expr, "indirect call"),
            ExprKind::Closure { .. } => self.unsupported_expr(expr, "closure"),
            ExprKind::MethodCall { method, .. } => {
                self.unsupported_expr(expr, &format!("method call {}", method))
            }
            ExprKind::FieldAccess { field, .. } => {
                self.unsupported_expr(expr, &format!("field access {}", field))
            }
            ExprKind::Tuple(_) => self.unsupported_expr(expr, "tuple"),
            ExprKind::TupleIndex { index, .. } => {
                self.unsupported_expr(expr, &format!("tuple index {}", index))
            }
            ExprKind::Index { .. } => self.unsupported_expr(expr, "index"),
            ExprKind::Spawn { actor_name } => {
                self.unsupported_expr(expr, &format!("spawn {}", actor_name))
            }
            ExprKind::Await(_) => self.unsupported_expr(expr, "await"),
            ExprKind::Try(_) => self.unsupported_expr(expr, "try (?)"),
            ExprKind::Match { .. } => self.unsupported_expr(expr, "match expr"),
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
}
