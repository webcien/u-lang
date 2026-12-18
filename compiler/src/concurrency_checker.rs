//! Real Actor Concurrency & Isolation Checker for U-Lang.
//!
//! Verifies:
//! - Actor state variables (`actor.state_vars`) do not store borrowed references (`&T`/`&mut T`)
//!   or raw pointers (`ptr`) unless explicitly initialized inside an unsafe context.
//! - Actor methods cannot return raw references to internal actor state (`&self.field`).
//! - Actor state is strictly isolated to its owning actor.

use crate::ast::*;
use crate::diagnostics::{Diagnostic, DiagnosticBag};
use crate::type_checker::TypeInfo;
use std::collections::HashSet;

pub struct ConcurrencyChecker<'a> {
    type_info: &'a TypeInfo,
    diagnostics: DiagnosticBag,
}

impl<'a> ConcurrencyChecker<'a> {
    pub fn new(type_info: &'a TypeInfo) -> Self {
        Self {
            type_info,
            diagnostics: DiagnosticBag::new(),
        }
    }

    pub fn check(mut self, program: &Program) -> Result<(), Vec<Diagnostic>> {
        for decl in &program.declarations {
            if let Declaration::Actor(actor) = decl {
                self.check_actor(actor);
            }
        }
        if self.diagnostics.has_errors() {
            Err(self.diagnostics.into_vec())
        } else {
            Ok(())
        }
    }

    fn check_actor(&mut self, actor: &ActorDecl) {
        let mut state_names = HashSet::new();

        // 1. Inspect actual `actor.state_vars` for non-Send types (references / raw pointers)
        for sv in &actor.state_vars {
            state_names.insert(sv.name.clone());
            if let Some(ty) = self.type_info.var_types.get(&sv.id) {
                if !is_actor_safe_state_type(ty) {
                    self.diagnostics.push(
                        Diagnostic::error(
                            "E0501",
                            format!(
                                "actor '{}' state variable '{}' has non-isolated type '{}'",
                                actor.name, sv.name, ty
                            ),
                            Some(sv.span),
                        )
                        .with_hint(
                            "actor state must own its data (references and raw pointers cannot be stored in actor state)",
                        ),
                    );
                }
            }
        }

        // 2. Inspect actor methods: ensure internal state references never escape via return
        for method in &actor.methods {
            if matches!(method.return_type, Type::Ref { .. }) {
                self.diagnostics.push(
                    Diagnostic::error(
                        "E0502",
                        format!(
                            "actor method '{}.{}' cannot return a reference ('{}') to actor state",
                            actor.name, method.name, method.return_type
                        ),
                        Some(method.span),
                    )
                    .with_hint("return an owned value or Copy primitive instead"),
                );
            }
            for p in &method.params {
                if !p.is_self && matches!(p.ty, Type::Ref { mutable: true, .. }) {
                    self.diagnostics.push(
                        Diagnostic::error(
                            "E0503",
                            format!(
                                "actor method '{}.{}' cannot accept mutable reference parameter '{}: {}'",
                                actor.name, method.name, p.name, p.ty
                            ),
                            Some(p.span),
                        )
                        .with_hint("pass values by ownership to preserve actor isolation"),
                    );
                }
            }
            self.check_method_stmts(&actor.name, &state_names, &method.body);
        }
    }

    fn check_method_stmts(
        &mut self,
        actor_name: &str,
        state_names: &HashSet<String>,
        stmts: &[Statement],
    ) {
        for stmt in stmts {
            match &stmt.kind {
                StmtKind::Return(Some(expr)) => {
                    if let ExprKind::Borrow { operand, .. } = &expr.kind {
                        if references_actor_state(operand, state_names) {
                            self.diagnostics.push(Diagnostic::error(
                                "E0502",
                                format!(
                                    "cannot return reference to state of actor '{}'",
                                    actor_name
                                ),
                                Some(expr.span),
                            ));
                        }
                    }
                }
                StmtKind::If {
                    then_branch,
                    else_branch,
                    ..
                } => {
                    self.check_method_stmts(actor_name, state_names, then_branch);
                    if let Some(eb) = else_branch {
                        self.check_method_stmts(actor_name, state_names, eb);
                    }
                }
                StmtKind::Match { arms, .. } => {
                    for arm in arms {
                        self.check_method_stmts(actor_name, state_names, &arm.body);
                    }
                }
                StmtKind::While { body, .. }
                | StmtKind::ForRange { body, .. }
                | StmtKind::ForEach { body, .. }
                | StmtKind::Unsafe(body) => {
                    self.check_method_stmts(actor_name, state_names, body);
                }
                _ => {}
            }
        }
    }
}

fn is_actor_safe_state_type(ty: &Type) -> bool {
    match ty {
        Type::Ref { .. } | Type::Ptr => false,
        Type::Box(inner) => is_actor_safe_state_type(inner),
        _ => true,
    }
}

fn references_actor_state(expr: &Expression, state_names: &HashSet<String>) -> bool {
    match &expr.kind {
        ExprKind::SelfValue => true,
        ExprKind::Ident(n) => state_names.contains(n),
        ExprKind::FieldAccess { receiver, .. } => references_actor_state(receiver, state_names),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::Lexer;
    use crate::parser::Parser;
    use crate::type_checker::TypeChecker;

    fn run_concurrency(src: &str) -> Result<(), Vec<Diagnostic>> {
        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        let tinfo = TypeChecker::new().check(&prog).expect("type check failed");
        ConcurrencyChecker::new(&tinfo).check(&prog)
    }

    #[test]
    fn test_concurrency_basic_actor() {
        let src = r#"
            actor Counter {
                var count: i32 = 0;
                fn increment(self) {
                    self.count = self.count + 1;
                }
                fn get(self) -> i32 {
                    return self.count;
                }
            }
            fn main() {
                let c = spawn Counter;
                c.increment();
                print(c.get());
            }
        "#;
        assert!(run_concurrency(src).is_ok());
    }

    #[test]
    fn test_concurrency_rejects_ptr_in_actor_state() {
        let src = r#"
            actor Bad {
                var raw: ptr = null;
                fn noop(self) {}
            }
            fn main() {}
        "#;
        let err = run_concurrency(src).unwrap_err();
        assert!(err.iter().any(|d| d.code == "E0501"));
    }

    #[test]
    fn test_concurrency_rejects_mut_ref_param_in_actor() {
        let src = r#"
            actor Worker {
                var n: i32 = 0;
                fn mutate(self, x: &mut i32) {
                    *x = 1;
                }
            }
            fn main() {}
        "#;
        let err = run_concurrency(src).unwrap_err();
        assert!(err.iter().any(|d| d.code == "E0503"));
    }
}
