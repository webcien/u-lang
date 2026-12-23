//! AST/token-aware Linter for U-Lang using unified `Diagnostics`.

use crate::ast::*;
use crate::diagnostics::{Diagnostic, DiagnosticBag, Span, SuggestedEdit};
use std::collections::HashSet;

pub struct LinterConfig {
    pub check_naming_conventions: bool,
    pub max_line_length: usize,
    pub max_function_lines: usize,
}

impl Default for LinterConfig {
    fn default() -> Self {
        Self {
            check_naming_conventions: true,
            max_line_length: 100,
            max_function_lines: 80,
        }
    }
}

pub struct Linter {
    config: LinterConfig,
}

impl Linter {
    pub fn new(config: LinterConfig) -> Self {
        Self { config }
    }

    pub fn lint(&self, source: &str, program: Option<&Program>) -> DiagnosticBag {
        let mut bag = DiagnosticBag::new();

        // Line-level style checks
        let mut line_start = 0usize;
        for (idx, raw_line) in source.split_inclusive('\n').enumerate() {
            let line = raw_line.strip_suffix('\n').unwrap_or(raw_line);
            let line = line.strip_suffix('\r').unwrap_or(line);
            let line_num = idx + 1;
            let char_len = line.chars().count();
            if char_len > self.config.max_line_length {
                bag.push(Diagnostic::warning(
                    "W0101",
                    format!(
                        "line exceeds {} characters ({} chars)",
                        self.config.max_line_length, char_len
                    ),
                    Some(Span::new(0, 0, line_num, self.config.max_line_length + 1)),
                ));
            }
            let trimmed = line.trim_end_matches(|c| c == ' ' || c == '\t');
            if trimmed.len() < line.len() {
                let ws_span = Span::new(
                    line_start + trimmed.len(),
                    line_start + line.len(),
                    line_num,
                    trimmed.chars().count() + 1,
                );
                bag.push(
                    Diagnostic::warning("W0102", "trailing whitespace", Some(ws_span))
                        .with_suggestion(SuggestedEdit {
                            span: ws_span,
                            replacement: String::new(),
                            description: "remove trailing whitespace".to_string(),
                        }),
                );
            }
            line_start += raw_line.len();
        }

        // AST-level checks
        if let Some(prog) = program {
            for decl in &prog.declarations {
                match decl {
                    Declaration::Function(f) => self.lint_function(f, source, &mut bag),
                    Declaration::Struct(s) => {
                        if self.config.check_naming_conventions && !is_pascal_case(&s.name) {
                            bag.push(Diagnostic::warning(
                                "W0201",
                                format!("type '{}' should use PascalCase naming", s.name),
                                Some(s.span),
                            ));
                        }
                    }
                    Declaration::Enum(e) => {
                        if self.config.check_naming_conventions && !is_pascal_case(&e.name) {
                            bag.push(Diagnostic::warning(
                                "W0007",
                                format!("enum '{}' should use PascalCase naming", e.name),
                                Some(e.span),
                            ));
                        }
                    }
                    Declaration::Trait(t) => {
                        if self.config.check_naming_conventions && !is_pascal_case(&t.name) {
                            bag.push(Diagnostic::warning(
                                "W0007",
                                format!("trait '{}' should use PascalCase naming", t.name),
                                Some(t.span),
                            ));
                        }
                    }
                    Declaration::Impl(imp) => {
                        for m in &imp.methods {
                            self.lint_function(m, source, &mut bag);
                        }
                    }
                    Declaration::Actor(a) => {
                        if self.config.check_naming_conventions && !is_pascal_case(&a.name) {
                            bag.push(Diagnostic::warning(
                                "W0201",
                                format!("actor '{}' should use PascalCase naming", a.name),
                                Some(a.span),
                            ));
                        }
                        for m in &a.methods {
                            self.lint_function(m, source, &mut bag);
                        }
                    }
                    _ => {}
                }
            }
        }

        bag
    }

    fn lint_function(&self, f: &FunctionDecl, source: &str, bag: &mut DiagnosticBag) {
        if self.config.check_naming_conventions && !is_snake_case(&f.name) {
            bag.push(Diagnostic::warning(
                "W0202",
                format!("function '{}' should use snake_case naming", f.name),
                Some(f.span),
            ));
        }

        // Compute function line span safely
        if f.span.end <= source.len() && f.span.start <= f.span.end {
            let line_count = source[f.span.start..f.span.end].lines().count();
            if line_count > self.config.max_function_lines {
                bag.push(Diagnostic::warning(
                    "W0203",
                    format!(
                        "function '{}' is {} lines long (max {})",
                        f.name, line_count, self.config.max_function_lines
                    ),
                    Some(f.span),
                ));
            }
        }

        self.lint_stmts(&f.body, bag);
    }

    fn lint_tuple_pattern(
        &self,
        bindings: &[TuplePattern],
        span: Span,
        seen: &mut HashSet<String>,
        bag: &mut DiagnosticBag,
    ) {
        for pat in bindings {
            match pat {
                TuplePattern::Wildcard => {}
                TuplePattern::Ident { name, .. } => {
                    if name == "_" {
                        continue;
                    }
                    if self.config.check_naming_conventions && !is_snake_case(name) {
                        bag.push(Diagnostic::warning(
                            "W0204",
                            format!("variable '{}' should use snake_case naming", name),
                            Some(span),
                        ));
                    }
                    if !seen.insert(name.clone()) {
                        bag.push(Diagnostic::warning(
                            "W0205",
                            format!("duplicate binding '{}' in tuple destructuring", name),
                            Some(span),
                        ));
                    }
                }
                TuplePattern::Tuple(inner) => {
                    self.lint_tuple_pattern(inner, span, seen, bag);
                }
            }
        }
    }

    fn lint_stmts(&self, stmts: &[Statement], bag: &mut DiagnosticBag) {
        for stmt in stmts {
            match &stmt.kind {
                StmtKind::Let { value, .. } => {
                    self.lint_expr(value, bag);
                }
                StmtKind::LetTuple {
                    bindings, value, ..
                } => {
                    let mut seen = HashSet::new();
                    self.lint_tuple_pattern(bindings, stmt.span, &mut seen, bag);
                    self.lint_expr(value, bag);
                }
                StmtKind::Assign { target, value } => {
                    self.lint_expr(target, bag);
                    self.lint_expr(value, bag);
                }
                StmtKind::If {
                    condition,
                    then_branch,
                    else_branch,
                } => {
                    self.lint_expr(condition, bag);
                    if then_branch.is_empty() {
                        bag.push(Diagnostic::warning(
                            "W0006",
                            "empty 'if' block",
                            Some(stmt.span),
                        ));
                    } else {
                        self.lint_stmts(then_branch, bag);
                    }
                    if let Some(eb) = else_branch {
                        if eb.is_empty() {
                            bag.push(Diagnostic::warning(
                                "W0006",
                                "empty 'else' block",
                                Some(stmt.span),
                            ));
                        } else {
                            self.lint_stmts(eb, bag);
                        }
                    }
                }
                StmtKind::While { condition, body } => {
                    self.lint_expr(condition, bag);
                    if body.is_empty() {
                        bag.push(Diagnostic::warning(
                            "W0006",
                            "empty 'while' loop body",
                            Some(stmt.span),
                        ));
                    } else {
                        self.lint_stmts(body, bag);
                    }
                }
                StmtKind::ForRange {
                    start, end, body, ..
                } => {
                    self.lint_expr(start, bag);
                    self.lint_expr(end, bag);
                    if body.is_empty() {
                        bag.push(Diagnostic::warning(
                            "W0006",
                            "empty 'for' loop body",
                            Some(stmt.span),
                        ));
                    } else {
                        self.lint_stmts(body, bag);
                    }
                }
                StmtKind::ForEach { iterable, body, .. } => {
                    self.lint_expr(iterable, bag);
                    if body.is_empty() {
                        bag.push(Diagnostic::warning(
                            "W0006",
                            "empty 'for' loop body",
                            Some(stmt.span),
                        ));
                    } else {
                        self.lint_stmts(body, bag);
                    }
                }
                StmtKind::Unsafe(body) => {
                    if body.is_empty() {
                        bag.push(Diagnostic::warning(
                            "W0006",
                            "empty 'unsafe' block",
                            Some(stmt.span),
                        ));
                    } else {
                        self.lint_stmts(body, bag);
                    }
                }
                StmtKind::Match { scrutinee, arms } => {
                    self.lint_expr(scrutinee, bag);
                    for arm in arms {
                        self.lint_stmts(&arm.body, bag);
                    }
                }
                StmtKind::Return(Some(expr)) | StmtKind::Expr(expr) => {
                    self.lint_expr(expr, bag);
                }
                StmtKind::Return(None) | StmtKind::Break | StmtKind::Continue => {}
            }
        }
    }

    fn lint_expr(&self, expr: &Expression, bag: &mut DiagnosticBag) {
        match &expr.kind {
            ExprKind::Literal(_)
            | ExprKind::Ident(_)
            | ExprKind::SelfValue
            | ExprKind::Spawn { .. } => {}
            ExprKind::FormatString { parts } => {
                for part in parts {
                    if let FormatPart::Expr(e) = part {
                        self.lint_expr(e, bag);
                    }
                }
            }
            ExprKind::Tuple(elems) => {
                for elem in elems {
                    self.lint_expr(elem, bag);
                }
            }
            ExprKind::TupleIndex { receiver, .. } | ExprKind::FieldAccess { receiver, .. } => {
                self.lint_expr(receiver, bag);
            }
            ExprKind::StructInit { fields, .. } => {
                for (_, value) in fields {
                    self.lint_expr(value, bag);
                }
            }
            ExprKind::EnumInit { payload, .. } => {
                if let Some(p) = payload {
                    self.lint_expr(p, bag);
                }
            }
            ExprKind::Binary { left, right, .. } => {
                self.lint_expr(left, bag);
                self.lint_expr(right, bag);
            }
            ExprKind::Unary { operand, .. } | ExprKind::Borrow { operand, .. } => {
                self.lint_expr(operand, bag);
            }
            ExprKind::Call { args, .. } => {
                for arg in args {
                    self.lint_expr(arg, bag);
                }
            }
            ExprKind::CallExpr { callee, args } => {
                self.lint_expr(callee, bag);
                for arg in args {
                    self.lint_expr(arg, bag);
                }
            }
            ExprKind::Closure { body, .. } => {
                self.lint_expr(body, bag);
            }
            ExprKind::MethodCall { receiver, args, .. } => {
                self.lint_expr(receiver, bag);
                for arg in args {
                    self.lint_expr(arg, bag);
                }
            }
            ExprKind::Index { target, index } => {
                self.lint_expr(target, bag);
                self.lint_expr(index, bag);
            }
            ExprKind::Await(inner) | ExprKind::Try(inner) | ExprKind::Cast { expr: inner, .. } => {
                self.lint_expr(inner, bag);
            }
            ExprKind::Match { scrutinee, arms } => {
                self.lint_expr(scrutinee, bag);
                for arm in arms {
                    self.lint_expr(&arm.value, bag);
                }
            }
            ExprKind::If {
                condition,
                then_expr,
                else_expr,
            } => {
                self.lint_expr(condition, bag);
                self.lint_expr(then_expr, bag);
                self.lint_expr(else_expr, bag);
            }
            ExprKind::Block { stmts, tail } => {
                self.lint_stmts(stmts, bag);
                self.lint_expr(tail, bag);
            }
        }
    }
}

fn is_snake_case(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

fn is_pascal_case(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) if first.is_ascii_uppercase() => {
            chars.all(|c| c.is_ascii_alphanumeric())
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::Lexer;
    use crate::parser::Parser;

    #[test]
    fn test_linter_checks_naming_and_line_length() {
        let src = "fn BadName() {\n    let x = 1;\n}\n";
        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        let bag = Linter::new(LinterConfig::default()).lint(src, Some(&prog));
        assert!(bag.diagnostics().iter().any(|d| d.code == "W0202"));
    }

    #[test]
    fn test_linter_detects_empty_blocks_and_enum_trait_naming() {
        let src = "enum bad_enum { A }\ntrait bad_trait { fn f(&self); }\nfn ok_fn() {\n    if true {}\n    unsafe {}\n}\n";
        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        let bag = Linter::new(LinterConfig::default()).lint(src, Some(&prog));
        assert!(bag.diagnostics().iter().any(|d| d.code == "W0006"));
        assert!(bag.diagnostics().iter().any(|d| d.code == "W0007"));
    }

    #[test]
    fn test_linter_fstrings_and_tuples_clean() {
        let src = "fn demo(name: str, a: i32, b: i32) -> i32 {\n    let nested = ((a, b), a + b);\n    let deep = nested.0.1;\n    let (x, _) = (a, b);\n    let (_, _) = (1, 2);\n    let msg = f\"hello {name}, sum = {x + deep}\";\n    let _ = msg;\n    return deep;\n}\n";
        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        let bag = Linter::new(LinterConfig::default()).lint(src, Some(&prog));
        assert!(
            bag.diagnostics().is_empty(),
            "expected no warnings on clean f-string and tuple code, got: {:?}",
            bag.diagnostics()
        );
    }

    #[test]
    fn test_linter_tuple_destructuring_bad_name_and_duplicate() {
        let src = "fn demo() {\n    let (BadName, _) = (1, 2);\n    let (dup, dup) = (3, 4);\n}\n";
        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        let bag = Linter::new(LinterConfig::default()).lint(src, Some(&prog));
        assert!(
            bag.diagnostics()
                .iter()
                .any(|d| d.code == "W0204" && d.message.contains("BadName")),
            "expected W0204 for BadName, got: {:?}",
            bag.diagnostics()
        );
        assert!(
            !bag.diagnostics()
                .iter()
                .any(|d| d.message.contains("'_'")),
            "discard '_' must not trigger warnings, got: {:?}",
            bag.diagnostics()
        );
        assert!(
            bag.diagnostics()
                .iter()
                .any(|d| d.code == "W0205" && d.message.contains("dup")),
            "expected W0205 for duplicate binding 'dup', got: {:?}",
            bag.diagnostics()
        );
    }

    #[test]
    fn test_linter_trailing_whitespace_suggested_edit() {
        let src = "fn demo() {   \n    let s = \"café\";\t \r\n}\n";
        let bag = Linter::new(LinterConfig::default()).lint(src, None);
        let edits: Vec<SuggestedEdit> = bag
            .diagnostics()
            .iter()
            .filter(|d| d.code == "W0102")
            .flat_map(|d| d.suggestions.iter().cloned())
            .collect();
        assert_eq!(edits.len(), 2);
        let fixed = crate::diagnostics::apply_suggested_edits(src, &edits).unwrap();
        assert_eq!(fixed, "fn demo() {\n    let s = \"café\";\r\n}\n");
    }
}
