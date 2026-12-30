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
use std::collections::{HashMap, HashSet};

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
        let mut structs: HashMap<&str, &StructDecl> = HashMap::new();
        let mut enums: HashMap<&str, &EnumDecl> = HashMap::new();
        for decl in &program.declarations {
            match decl {
                Declaration::Struct(s) => {
                    structs.insert(s.name.as_str(), s);
                }
                Declaration::Enum(e) => {
                    enums.insert(e.name.as_str(), e);
                }
                _ => {}
            }
        }
        for decl in &program.declarations {
            if let Declaration::Actor(actor) = decl {
                self.check_actor(actor, &structs, &enums);
            }
        }
        if self.diagnostics.has_errors() {
            Err(self.diagnostics.into_vec())
        } else {
            Ok(())
        }
    }

    fn check_actor(
        &mut self,
        actor: &ActorDecl,
        structs: &HashMap<&str, &StructDecl>,
        enums: &HashMap<&str, &EnumDecl>,
    ) {
        let mut state_names = HashSet::new();

        // 1. Inspect actual `actor.state_vars` recursively for non-Send types (references / raw pointers)
        for sv in &actor.state_vars {
            state_names.insert(sv.name.clone());
            if let Some(ty) = self.type_info.var_types.get(&sv.id) {
                let mut visited = HashSet::new();
                if !is_actor_safe_state_type(ty, structs, enums, &mut visited) {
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
                if p.is_self {
                    continue;
                }
                match &p.ty {
                    Type::Ref { mutable: true, .. } => {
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
                    // Allow top-level immutable borrows (e.g., &String) per E0503 contract
                    // as long as the inner type itself contains no raw pointers or refs.
                    Type::Ref {
                        mutable: false,
                        inner,
                    } => {
                        let mut visited = HashSet::new();
                        if !is_actor_safe_state_type(inner, structs, enums, &mut visited) {
                            self.diagnostics.push(
                                Diagnostic::error(
                                    "E0503",
                                    format!(
                                        "actor method '{}.{}' cannot accept non-isolated parameter '{}: {}'",
                                        actor.name, method.name, p.name, p.ty
                                    ),
                                    Some(p.span),
                                )
                                .with_hint(
                                    "pass owned values without raw pointers or nested references",
                                ),
                            );
                        }
                    }
                    other => {
                        let mut visited = HashSet::new();
                        if !is_actor_safe_state_type(other, structs, enums, &mut visited) {
                            self.diagnostics.push(
                                Diagnostic::error(
                                    "E0503",
                                    format!(
                                        "actor method '{}.{}' cannot accept non-isolated parameter '{}: {}'",
                                        actor.name, method.name, p.name, p.ty
                                    ),
                                    Some(p.span),
                                )
                                .with_hint(
                                    "pass owned values without raw pointers or nested references",
                                ),
                            );
                        }
                    }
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

fn is_actor_safe_state_type(
    ty: &Type,
    structs: &HashMap<&str, &StructDecl>,
    enums: &HashMap<&str, &EnumDecl>,
    visited: &mut HashSet<String>,
) -> bool {
    match ty {
        Type::Ref { .. } | Type::Ptr | Type::DynTrait(_) => false,
        Type::Box(inner) | Type::Vec(inner) | Type::Future(inner) => {
            is_actor_safe_state_type(inner, structs, enums, visited)
        }
        Type::HashMap(k, v) => {
            is_actor_safe_state_type(k, structs, enums, visited)
                && is_actor_safe_state_type(v, structs, enums, visited)
        }
        Type::Tuple(elems) => elems
            .iter()
            .all(|e| is_actor_safe_state_type(e, structs, enums, visited)),
        Type::Named(name) => {
            if !visited.insert(name.clone()) {
                return true;
            }
            if let Some(s) = structs.get(name.as_str()) {
                return s
                    .fields
                    .iter()
                    .all(|f| is_actor_safe_state_type(&f.ty, structs, enums, visited));
            }
            if let Some(e) = enums.get(name.as_str()) {
                return e.variants.iter().all(|v| match &v.payload {
                    Some(p) => is_actor_safe_state_type(p, structs, enums, visited),
                    None => true,
                });
            }
            true
        }
        Type::Generic { name, args } => {
            if !args
                .iter()
                .all(|a| is_actor_safe_state_type(a, structs, enums, visited))
            {
                return false;
            }
            if !visited.insert(name.clone()) {
                return true;
            }
            if let Some(s) = structs.get(name.as_str()) {
                return s
                    .fields
                    .iter()
                    .all(|f| is_actor_safe_state_type(&f.ty, structs, enums, visited));
            }
            if let Some(e) = enums.get(name.as_str()) {
                return e.variants.iter().all(|v| match &v.payload {
                    Some(p) => is_actor_safe_state_type(p, structs, enums, visited),
                    None => true,
                });
            }
            true
        }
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

    #[test]
    fn test_concurrency_rejects_vec_ptr_in_actor_state() {
        let src = r#"
            actor Bad {
                var ptrs: Vec<ptr> = vec_new<ptr>();
                fn noop(self) {}
            }
            fn main() {}
        "#;
        let err = run_concurrency(src).unwrap_err();
        assert!(err.iter().any(|d| d.code == "E0501"));
    }

    #[test]
    fn test_concurrency_rejects_hashmap_ptr_in_actor_state() {
        let src = r#"
            actor Bad {
                var map: HashMap<String, ptr> = hashmap_new<String, ptr>();
                fn noop(self) {}
            }
            fn main() {}
        "#;
        let err = run_concurrency(src).unwrap_err();
        assert!(err.iter().any(|d| d.code == "E0501"));
    }

    #[test]
    fn test_concurrency_rejects_tuple_and_struct_with_ptr_in_actor_state() {
        let tuple_src = r#"
            actor Bad {
                var pair: (i32, ptr) = (0, null);
                fn noop(self) {}
            }
            fn main() {}
        "#;
        let err = run_concurrency(tuple_src).unwrap_err();
        assert!(err.iter().any(|d| d.code == "E0501"));

        let struct_src = r#"
            type Wrapper {
                handle: ptr,
            }
            actor Bad {
                var w: Wrapper = Wrapper { handle: null };
                fn noop(self) {}
            }
            fn main() {}
        "#;
        let err = run_concurrency(struct_src).unwrap_err();
        assert!(err.iter().any(|d| d.code == "E0501"));
    }

    #[test]
    fn test_concurrency_recursive_struct_cycle_terminates() {
        let safe_src = r#"
            type Node {
                val: i32,
                next: Box<Node>,
            }
            fn main() {}
        "#;
        // Direct unit check on is_actor_safe_state_type for cycle termination
        let tokens = Lexer::new(safe_src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        let mut structs = HashMap::new();
        let enums = HashMap::new();
        for d in &prog.declarations {
            if let Declaration::Struct(s) = d {
                structs.insert(s.name.as_str(), s);
            }
        }
        let mut visited = HashSet::new();
        assert!(is_actor_safe_state_type(
            &Type::Named("Node".to_string()),
            &structs,
            &enums,
            &mut visited
        ));

        let unsafe_src = r#"
            type BadNode {
                next: Box<BadNode>,
                raw: ptr,
            }
            fn main() {}
        "#;
        let tokens = Lexer::new(unsafe_src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        let mut structs = HashMap::new();
        for d in &prog.declarations {
            if let Declaration::Struct(s) = d {
                structs.insert(s.name.as_str(), s);
            }
        }
        let mut visited = HashSet::new();
        assert!(!is_actor_safe_state_type(
            &Type::Named("BadNode".to_string()),
            &structs,
            &enums,
            &mut visited
        ));
    }

    #[test]
    fn test_concurrency_rejects_enum_payload_with_ptr_in_actor_state() {
        let src = r#"
            enum Handle {
                None,
                Raw(ptr),
            }
            actor Bad {
                var h: Handle = Handle::None;
                fn noop(self) {}
            }
            fn main() {}
        "#;
        let err = run_concurrency(src).unwrap_err();
        assert!(err.iter().any(|d| d.code == "E0501"));
    }

    #[test]
    fn test_concurrency_actor_method_allows_immut_str_ref_rejects_ptr() {
        let ok_src = r#"
            actor Logger {
                var count: i32 = 0;
                fn note(self, msg: &String) {
                    self.count = self.count + 1;
                    print(string_len(msg));
                }
            }
            fn main() {}
        "#;
        assert!(run_concurrency(ok_src).is_ok());

        let bad_ptr_src = r#"
            actor Worker {
                var n: i32 = 0;
                fn take(self, p: ptr) {
                    self.n = self.n + 1;
                }
            }
            fn main() {}
        "#;
        let err = run_concurrency(bad_ptr_src).unwrap_err();
        assert!(err.iter().any(|d| d.code == "E0503"));

        let bad_vec_ptr_src = r#"
            actor Worker {
                var n: i32 = 0;
                fn take(self, ps: Vec<ptr>) {
                    self.n = self.n + 1;
                }
            }
            fn main() {}
        "#;
        let err = run_concurrency(bad_vec_ptr_src).unwrap_err();
        assert!(err.iter().any(|d| d.code == "E0503"));
    }
}
