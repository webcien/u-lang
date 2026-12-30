//! Static checker for `--profile embedded-no-alloc`.
//!
//! Rejects heap-allocating, dynamically dispatched, actor, and async constructs
//! with diagnostic code `E0701` so freestanding/RV32E programs stay strictly
//! zero-heap and deterministic.

use crate::ast::{
    Declaration, ExprKind, Expression, FormatPart, FunctionDecl, Program, Statement, StmtKind,
    Type,
};
use crate::diagnostics::{Diagnostic, Span};

const FORBIDDEN_BUILTINS: &[&str] = &[
    "box_new",
    "vec_new",
    "hashmap_new",
    "string_from",
    "string_concat",
    "int_to_string",
    "float_to_string",
];

/// Verifies that `program` uses no heap-allocating or OS/runtime-dependent
/// constructs forbidden under `--profile embedded-no-alloc`.
pub fn check_no_alloc(program: &Program) -> Result<(), Vec<Diagnostic>> {
    let mut checker = NoAllocChecker { errors: Vec::new() };
    checker.check_program(program);
    if checker.errors.is_empty() {
        Ok(())
    } else {
        Err(checker.errors)
    }
}

struct NoAllocChecker {
    errors: Vec<Diagnostic>,
}

impl NoAllocChecker {
    fn emit(&mut self, msg: impl Into<String>, hint: impl Into<String>, span: Span) {
        self.errors.push(
            Diagnostic::error("E0701", msg, Some(span)).with_hint(hint),
        );
    }

    fn check_program(&mut self, program: &Program) {
        for decl in &program.declarations {
            match decl {
                Declaration::Import(_) | Declaration::UiBlock(_) => {}
                Declaration::Const(c) => {
                    self.check_type(&c.ty, c.span);
                    self.check_expr(&c.value);
                }
                Declaration::Function(f) => self.check_function(f),
                Declaration::Struct(s) => {
                    for field in &s.fields {
                        self.check_type(&field.ty, field.span);
                    }
                }
                Declaration::Enum(e) => {
                    for variant in &e.variants {
                        if let Some(payload) = &variant.payload {
                            self.check_type(payload, variant.span);
                        }
                    }
                }
                Declaration::Trait(t) => {
                    for m in &t.methods {
                        for p in &m.params {
                            self.check_type(&p.ty, p.span);
                        }
                        self.check_type(&m.return_type, m.span);
                        if let Some(body) = &m.body {
                            for stmt in body {
                                self.check_stmt(stmt);
                            }
                        }
                    }
                }
                Declaration::Impl(imp) => {
                    for ty in &imp.target_type_args {
                        self.check_type(ty, imp.span);
                    }
                    for (_, ty) in &imp.assoc_types {
                        self.check_type(ty, imp.span);
                    }
                    for m in &imp.methods {
                        self.check_function(m);
                    }
                }
                Declaration::Actor(a) => {
                    self.emit(
                        format!(
                            "actor '{}' is not allowed under --profile embedded-no-alloc",
                            a.name
                        ),
                        "actors require runtime scheduling and heap allocation",
                        a.span,
                    );
                }
                Declaration::ExternBlock(eb) => {
                    for efn in &eb.functions {
                        for p in &efn.params {
                            self.check_type(&p.ty, p.span);
                        }
                        self.check_type(&efn.return_type, efn.span);
                    }
                }
            }
        }
    }

    fn check_function(&mut self, f: &FunctionDecl) {
        if f.is_async {
            self.emit(
                format!(
                    "async fn '{}' is not allowed under --profile embedded-no-alloc",
                    f.name
                ),
                "async functions require an executor and heap-allocated future state",
                f.span,
            );
        }
        for p in &f.params {
            self.check_type(&p.ty, p.span);
        }
        self.check_type(&f.return_type, f.span);
        for stmt in &f.body {
            self.check_stmt(stmt);
        }
    }

    fn check_type(&mut self, ty: &Type, span: Span) {
        match ty {
            Type::OwnedStr => {
                self.emit(
                    "heap-allocated type 'String' is not allowed under --profile embedded-no-alloc",
                    "use compact integer types or static 'str' literals instead",
                    span,
                );
            }
            Type::Box(_) => {
                self.emit(
                    format!(
                        "heap-allocated type '{}' is not allowed under --profile embedded-no-alloc",
                        ty
                    ),
                    "pass values by value or by reference instead of Boxing them",
                    span,
                );
            }
            Type::Vec(_) => {
                self.emit(
                    format!(
                        "heap-allocated type '{}' is not allowed under --profile embedded-no-alloc",
                        ty
                    ),
                    "avoid growable heap vectors in embedded-no-alloc builds",
                    span,
                );
            }
            Type::HashMap(_, _) => {
                self.emit(
                    format!(
                        "heap-allocated type '{}' is not allowed under --profile embedded-no-alloc",
                        ty
                    ),
                    "avoid heap hash maps in embedded-no-alloc builds",
                    span,
                );
            }
            Type::DynTrait(_) => {
                self.emit(
                    format!(
                        "dynamic trait object '{}' is not allowed under --profile embedded-no-alloc",
                        ty
                    ),
                    "use static dispatch instead of dyn trait objects",
                    span,
                );
            }
            Type::Future(_) => {
                self.emit(
                    format!(
                        "async type '{}' is not allowed under --profile embedded-no-alloc",
                        ty
                    ),
                    "remove async/Future usage in embedded-no-alloc builds",
                    span,
                );
            }
            Type::Ref { inner, .. } => self.check_type(inner, span),
            Type::Generic { args, .. } => {
                for arg in args {
                    self.check_type(arg, span);
                }
            }
            Type::Function { params, ret } => {
                for p in params {
                    self.check_type(p, span);
                }
                self.check_type(ret, span);
            }
            Type::Tuple(elems) => {
                for elem in elems {
                    self.check_type(elem, span);
                }
            }
            _ => {}
        }
    }

    fn check_stmt(&mut self, stmt: &Statement) {
        match &stmt.kind {
            StmtKind::Let { ty, value, .. } | StmtKind::LetTuple { ty, value, .. } => {
                if let Some(t) = ty {
                    self.check_type(t, stmt.span);
                }
                self.check_expr(value);
            }
            StmtKind::Assign { target, value } => {
                self.check_expr(target);
                self.check_expr(value);
            }
            StmtKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                self.check_expr(condition);
                for s in then_branch {
                    self.check_stmt(s);
                }
                if let Some(eb) = else_branch {
                    for s in eb {
                        self.check_stmt(s);
                    }
                }
            }
            StmtKind::Match { scrutinee, arms } => {
                self.check_expr(scrutinee);
                for arm in arms {
                    if let Some(g) = &arm.guard {
                        self.check_expr(g);
                    }
                    for s in &arm.body {
                        self.check_stmt(s);
                    }
                }
            }
            StmtKind::While { condition, body } => {
                self.check_expr(condition);
                for s in body {
                    self.check_stmt(s);
                }
            }
            StmtKind::ForRange {
                start, end, body, ..
            } => {
                self.check_expr(start);
                self.check_expr(end);
                for s in body {
                    self.check_stmt(s);
                }
            }
            StmtKind::ForEach { iterable, body, .. } => {
                self.check_expr(iterable);
                for s in body {
                    self.check_stmt(s);
                }
            }
            StmtKind::Return(opt) => {
                if let Some(expr) = opt {
                    self.check_expr(expr);
                }
            }
            StmtKind::Break | StmtKind::Continue => {}
            StmtKind::Unsafe(stmts) => {
                for s in stmts {
                    self.check_stmt(s);
                }
            }
            StmtKind::Expr(expr) => self.check_expr(expr),
        }
    }

    fn check_expr(&mut self, expr: &Expression) {
        match &expr.kind {
            ExprKind::Literal(_) | ExprKind::Ident(_) | ExprKind::SelfValue => {}
            ExprKind::FormatString { parts } => {
                self.emit(
                    "format strings allocate on the heap and are not allowed under --profile embedded-no-alloc",
                    "print primitive values directly instead of using f\"...\"",
                    expr.span,
                );
                for part in parts {
                    if let FormatPart::Expr(inner) = part {
                        self.check_expr(inner);
                    }
                }
            }
            ExprKind::Spawn { actor_name } => {
                self.emit(
                    format!(
                        "'spawn {}' is not allowed under --profile embedded-no-alloc",
                        actor_name
                    ),
                    "actor spawning requires heap allocation and runtime scheduling",
                    expr.span,
                );
            }
            ExprKind::Await(inner) => {
                self.emit(
                    "'await' is not allowed under --profile embedded-no-alloc",
                    "async/await requires a runtime executor",
                    expr.span,
                );
                self.check_expr(inner);
            }
            ExprKind::Call {
                callee,
                type_args,
                args,
            } => {
                if FORBIDDEN_BUILTINS.contains(&callee.as_str()) {
                    self.emit(
                        format!(
                            "heap-allocating builtin '{}' is not allowed under --profile embedded-no-alloc",
                            callee
                        ),
                        "remove dynamic heap allocation for freestanding targets",
                        expr.span,
                    );
                }
                for ty in type_args {
                    self.check_type(ty, expr.span);
                }
                for arg in args {
                    self.check_expr(arg);
                }
            }
            ExprKind::CallExpr { callee, args } => {
                self.check_expr(callee);
                for arg in args {
                    self.check_expr(arg);
                }
            }
            ExprKind::StructInit {
                type_args, fields, ..
            } => {
                for ty in type_args {
                    self.check_type(ty, expr.span);
                }
                for (_, val) in fields {
                    self.check_expr(val);
                }
            }
            ExprKind::EnumInit {
                type_args, payload, ..
            } => {
                for ty in type_args {
                    self.check_type(ty, expr.span);
                }
                if let Some(p) = payload {
                    self.check_expr(p);
                }
            }
            ExprKind::Binary { left, right, .. } => {
                self.check_expr(left);
                self.check_expr(right);
            }
            ExprKind::Unary { operand, .. }
            | ExprKind::Borrow { operand, .. }
            | ExprKind::Try(operand) => {
                self.check_expr(operand);
            }
            ExprKind::Closure {
                params,
                return_type,
                body,
            } => {
                for p in params {
                    self.check_type(&p.ty, p.span);
                }
                if let Some(ret) = return_type {
                    self.check_type(ret, expr.span);
                }
                self.check_expr(body);
            }
            ExprKind::MethodCall { receiver, args, .. } => {
                self.check_expr(receiver);
                for arg in args {
                    self.check_expr(arg);
                }
            }
            ExprKind::FieldAccess { receiver, .. }
            | ExprKind::TupleIndex { receiver, .. } => {
                self.check_expr(receiver);
            }
            ExprKind::Tuple(elems) => {
                for elem in elems {
                    self.check_expr(elem);
                }
            }
            ExprKind::Index { target, index } => {
                self.check_expr(target);
                self.check_expr(index);
            }
            ExprKind::Cast { expr: inner, ty } => {
                self.check_expr(inner);
                self.check_type(ty, expr.span);
            }
            ExprKind::Match { scrutinee, arms } => {
                self.check_expr(scrutinee);
                for arm in arms {
                    if let Some(g) = &arm.guard {
                        self.check_expr(g);
                    }
                    self.check_expr(&arm.value);
                }
            }
            ExprKind::If {
                condition,
                then_expr,
                else_expr,
            } => {
                self.check_expr(condition);
                self.check_expr(then_expr);
                self.check_expr(else_expr);
            }
            ExprKind::Block { stmts, tail } => {
                for s in stmts {
                    self.check_stmt(s);
                }
                self.check_expr(tail);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::check_no_alloc;
    use crate::lexer::Lexer;
    use crate::parser::Parser;

    fn parse(src: &str) -> crate::ast::Program {
        let tokens = Lexer::new(src).tokenize().expect("lex failed");
        Parser::new(tokens).parse().expect("parse failed")
    }

    #[test]
    fn allows_compact_integer_zero_heap_program() {
        let src = r#"
fn step(a: u8, b: u16, c: u32, idx: usize) -> u32 {
    let x: u32 = (a as u32) + (b as u32) + c + (idx as u32);
    return x;
}

fn main() {
    let out = step(1 as u8, 2 as u16, 3 as u32, 4 as usize);
    print(out as i32);
}
"#;
        let prog = parse(src);
        assert!(check_no_alloc(&prog).is_ok());
    }

    #[test]
    fn rejects_vec_type() {
        let src = r#"
fn f(v: Vec<u8>) -> i32 {
    return 0;
}
"#;
        let errs = check_no_alloc(&parse(src)).expect_err("expected E0701");
        assert!(errs.iter().any(|d| d.code == "E0701"));
    }

    #[test]
    fn rejects_box_new_builtin() {
        let src = r#"
fn main() {
    let _p = box_new(42);
}
"#;
        let errs = check_no_alloc(&parse(src)).expect_err("expected E0701");
        assert!(errs.iter().any(|d| d.code == "E0701"));
    }

    #[test]
    fn rejects_owned_string_type() {
        let src = r#"
fn greet(s: String) -> i32 {
    return 0;
}
"#;
        let errs = check_no_alloc(&parse(src)).expect_err("expected E0701");
        assert!(errs.iter().any(|d| d.code == "E0701"));
    }

    #[test]
    fn rejects_format_string() {
        let src = r#"
fn main() {
    let x = 7;
    let _s = f"val={x}";
}
"#;
        let errs = check_no_alloc(&parse(src)).expect_err("expected E0701");
        assert!(errs.iter().any(|d| d.code == "E0701"));
    }

    #[test]
    fn rejects_async_fn() {
        let src = r#"
async fn task() -> i32 {
    return 1;
}
"#;
        let errs = check_no_alloc(&parse(src)).expect_err("expected E0701");
        assert!(errs.iter().any(|d| d.code == "E0701"));
    }

    #[test]
    fn rejects_actor_decl() {
        let src = r#"
actor Counter {
    var count: i32 = 0;
}
"#;
        let errs = check_no_alloc(&parse(src)).expect_err("expected E0701");
        assert!(errs.iter().any(|d| d.code == "E0701"));
    }
}
