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

        self.lint_stmts(&f.body, source, bag);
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

    fn lint_stmts(&self, stmts: &[Statement], source: &str, bag: &mut DiagnosticBag) {
        for stmt in stmts {
            match &stmt.kind {
                StmtKind::Let { value, .. } => {
                    self.lint_expr(value, source, bag);
                }
                StmtKind::LetTuple {
                    bindings, value, ..
                } => {
                    let mut seen = HashSet::new();
                    self.lint_tuple_pattern(bindings, stmt.span, &mut seen, bag);
                    self.lint_expr(value, source, bag);
                }
                StmtKind::Assign { target, value } => {
                    self.lint_expr(target, source, bag);
                    self.lint_expr(value, source, bag);
                }
                StmtKind::If {
                    condition,
                    then_branch,
                    else_branch,
                } => {
                    self.lint_expr(condition, source, bag);
                    if then_branch.is_empty() {
                        bag.push(Diagnostic::warning(
                            "W0006",
                            "empty 'if' block",
                            Some(stmt.span),
                        ));
                    } else {
                        self.lint_stmts(then_branch, source, bag);
                    }
                    if let Some(eb) = else_branch {
                        if eb.is_empty() {
                            let mut diag = Diagnostic::warning(
                                "W0006",
                                "empty 'else' block",
                                Some(stmt.span),
                            );
                            if let Some(edit) = empty_else_removal_edit(source, stmt.span) {
                                diag = diag.with_suggestion(edit);
                            }
                            bag.push(diag);
                        } else {
                            self.lint_stmts(eb, source, bag);
                        }
                    }
                }
                StmtKind::While { condition, body } => {
                    self.lint_expr(condition, source, bag);
                    if body.is_empty() {
                        bag.push(Diagnostic::warning(
                            "W0006",
                            "empty 'while' loop body",
                            Some(stmt.span),
                        ));
                    } else {
                        self.lint_stmts(body, source, bag);
                    }
                }
                StmtKind::ForRange {
                    start, end, body, ..
                } => {
                    self.lint_expr(start, source, bag);
                    self.lint_expr(end, source, bag);
                    if body.is_empty() {
                        bag.push(Diagnostic::warning(
                            "W0006",
                            "empty 'for' loop body",
                            Some(stmt.span),
                        ));
                    } else {
                        self.lint_stmts(body, source, bag);
                    }
                }
                StmtKind::ForEach { iterable, body, .. } => {
                    self.lint_expr(iterable, source, bag);
                    if body.is_empty() {
                        bag.push(Diagnostic::warning(
                            "W0006",
                            "empty 'for' loop body",
                            Some(stmt.span),
                        ));
                    } else {
                        self.lint_stmts(body, source, bag);
                    }
                }
                StmtKind::Unsafe(body) => {
                    if body.is_empty() {
                        let mut diag = Diagnostic::warning(
                            "W0006",
                            "empty 'unsafe' block",
                            Some(stmt.span),
                        );
                        if let Some(edit) = empty_unsafe_removal_edit(source, stmt.span) {
                            diag = diag.with_suggestion(edit);
                        }
                        bag.push(diag);
                    } else {
                        self.lint_stmts(body, source, bag);
                    }
                }
                StmtKind::Match { scrutinee, arms } => {
                    self.lint_expr(scrutinee, source, bag);
                    for arm in arms {
                        if let Some(g) = &arm.guard {
                            self.lint_expr(g, source, bag);
                        }
                        self.lint_stmts(&arm.body, source, bag);
                    }
                }
                StmtKind::Return(Some(expr)) | StmtKind::Expr(expr) => {
                    self.lint_expr(expr, source, bag);
                }
                StmtKind::Return(None) | StmtKind::Break | StmtKind::Continue => {}
            }
        }
    }

    fn lint_expr(&self, expr: &Expression, source: &str, bag: &mut DiagnosticBag) {
        match &expr.kind {
            ExprKind::Literal(_)
            | ExprKind::Ident(_)
            | ExprKind::SelfValue
            | ExprKind::Spawn { .. } => {}
            ExprKind::FormatString { parts } => {
                for part in parts {
                    if let FormatPart::Expr(e) = part {
                        self.lint_expr(e, source, bag);
                    }
                }
            }
            ExprKind::Tuple(elems) => {
                for elem in elems {
                    self.lint_expr(elem, source, bag);
                }
            }
            ExprKind::TupleIndex { receiver, .. } | ExprKind::FieldAccess { receiver, .. } => {
                self.lint_expr(receiver, source, bag);
            }
            ExprKind::StructInit { fields, .. } => {
                for (_, value) in fields {
                    self.lint_expr(value, source, bag);
                }
            }
            ExprKind::EnumInit { payload, .. } => {
                if let Some(p) = payload {
                    self.lint_expr(p, source, bag);
                }
            }
            ExprKind::Binary { left, right, .. } => {
                self.lint_expr(left, source, bag);
                self.lint_expr(right, source, bag);
            }
            ExprKind::Unary { operand, .. } | ExprKind::Borrow { operand, .. } => {
                self.lint_expr(operand, source, bag);
            }
            ExprKind::Call { args, .. } => {
                for arg in args {
                    self.lint_expr(arg, source, bag);
                }
            }
            ExprKind::CallExpr { callee, args } => {
                self.lint_expr(callee, source, bag);
                for arg in args {
                    self.lint_expr(arg, source, bag);
                }
            }
            ExprKind::Closure { body, .. } => {
                self.lint_expr(body, source, bag);
            }
            ExprKind::MethodCall { receiver, args, .. } => {
                self.lint_expr(receiver, source, bag);
                for arg in args {
                    self.lint_expr(arg, source, bag);
                }
            }
            ExprKind::Index { target, index } => {
                self.lint_expr(target, source, bag);
                self.lint_expr(index, source, bag);
            }
            ExprKind::Await(inner) | ExprKind::Try(inner) | ExprKind::Cast { expr: inner, .. } => {
                self.lint_expr(inner, source, bag);
            }
            ExprKind::Match { scrutinee, arms } => {
                self.lint_expr(scrutinee, source, bag);
                for arm in arms {
                    if let Some(g) = &arm.guard {
                        self.lint_expr(g, source, bag);
                    }
                    self.lint_expr(&arm.value, source, bag);
                }
            }
            ExprKind::If {
                condition,
                then_expr,
                else_expr,
            } => {
                self.lint_expr(condition, source, bag);
                self.lint_expr(then_expr, source, bag);
                self.lint_expr(else_expr, source, bag);
            }
            ExprKind::Block { stmts, tail } => {
                self.lint_stmts(stmts, source, bag);
                self.lint_expr(tail, source, bag);
            }
        }
    }
}

fn line_col_at(source: &str, byte_offset: usize) -> (usize, usize) {
    let prefix = &source[..byte_offset];
    let line = prefix.bytes().filter(|&b| b == b'\n').count() + 1;
    let line_start = prefix.rfind('\n').map(|i| i + 1).unwrap_or(0);
    let col = byte_offset - line_start + 1;
    (line, col)
}

fn empty_unsafe_removal_edit(source: &str, span: Span) -> Option<SuggestedEdit> {
    if span.start > span.end
        || span.end > source.len()
        || !source.is_char_boundary(span.start)
        || !source.is_char_boundary(span.end)
    {
        return None;
    }
    let text = &source[span.start..span.end];
    if !text.starts_with("unsafe") || !text.ends_with('}') {
        return None;
    }
    let open = text.find('{')?;
    // Ensure only whitespace appears between `unsafe` and `{`, and inside `{ ... }` (no comments).
    if !text[6..open].bytes().all(|b| b.is_ascii_whitespace()) {
        return None;
    }
    if !text[open + 1..text.len() - 1]
        .bytes()
        .all(|b| b.is_ascii_whitespace())
    {
        return None;
    }

    let mut del_start = span.start;
    let mut del_end = span.end;

    // Expand over indentation and trailing newline when the empty `unsafe {}` owns its line(s).
    let line_start = source[..span.start].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let only_ws_before = source[line_start..span.start]
        .bytes()
        .all(|b| b == b' ' || b == b'\t');
    let after = source[span.end..].as_bytes();
    let mut trail = 0;
    while trail < after.len() && (after[trail] == b' ' || after[trail] == b'\t') {
        trail += 1;
    }
    let has_crlf = trail + 1 < after.len() && after[trail] == b'\r' && after[trail + 1] == b'\n';
    let has_lf = trail < after.len() && after[trail] == b'\n';
    if only_ws_before && (has_crlf || has_lf) {
        del_start = line_start;
        del_end = span.end + trail + if has_crlf { 2 } else { 1 };
    }

    let (line, col) = line_col_at(source, del_start);
    Some(SuggestedEdit {
        span: Span::new(del_start, del_end, line, col),
        replacement: String::new(),
        description: "remove empty 'unsafe' block".to_string(),
    })
}

fn empty_else_removal_edit(source: &str, stmt_span: Span) -> Option<SuggestedEdit> {
    if stmt_span.start > stmt_span.end
        || stmt_span.end > source.len()
        || !source.is_char_boundary(stmt_span.start)
        || !source.is_char_boundary(stmt_span.end)
    {
        return None;
    }
    let text = &source[stmt_span.start..stmt_span.end];
    if !text.ends_with('}') {
        return None;
    }
    let bytes = text.as_bytes();
    let mut idx = bytes.len() - 1;
    // Walk backwards from closing `}` skipping whitespace inside `{ ... }` (no comments).
    while idx > 0 && bytes[idx - 1].is_ascii_whitespace() {
        idx -= 1;
    }
    if idx == 0 || bytes[idx - 1] != b'{' {
        return None;
    }
    let mut pos = idx - 1;
    while pos > 0 && bytes[pos - 1].is_ascii_whitespace() {
        pos -= 1;
    }
    if pos < 4 || &bytes[pos - 4..pos] != b"else" {
        return None;
    }
    let else_rel = pos - 4;
    if else_rel > 0 {
        let prev = bytes[else_rel - 1];
        if prev.is_ascii_alphanumeric() || prev == b'_' {
            return None;
        }
    }

    let mut del_start = stmt_span.start + else_rel;
    // Consume horizontal whitespace right before `else`, and if `else` starts its own line,
    // consume the preceding line break as well.
    let line_start = source[..del_start].rfind('\n').map(|i| i + 1).unwrap_or(0);
    if source[line_start..del_start]
        .bytes()
        .all(|b| b == b' ' || b == b'\t')
        && line_start > stmt_span.start
    {
        let mut break_start = line_start - 1;
        if break_start > stmt_span.start && source.as_bytes()[break_start - 1] == b'\r' {
            break_start -= 1;
        }
        del_start = break_start;
    } else {
        while del_start > stmt_span.start {
            let b = source.as_bytes()[del_start - 1];
            if b == b' ' || b == b'\t' {
                del_start -= 1;
            } else {
                break;
            }
        }
    }

    let (line, col) = line_col_at(source, del_start);
    Some(SuggestedEdit {
        span: Span::new(del_start, stmt_span.end, line, col),
        replacement: String::new(),
        description: "remove empty 'else' block".to_string(),
    })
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

    #[test]
    fn test_linter_empty_unsafe_suggested_edit() {
        let src = "fn demo() {\n    unsafe {}\n    unsafe { }\n    unsafe { /* keep */ }\n}\n";
        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        let bag = Linter::new(LinterConfig::default()).lint(src, Some(&prog));
        let edits: Vec<SuggestedEdit> = bag
            .diagnostics()
            .iter()
            .filter(|d| d.code == "W0006" && d.message.contains("unsafe"))
            .flat_map(|d| d.suggestions.iter().cloned())
            .collect();
        // Commented `unsafe { /* keep */ }` must NOT receive a destructive edit.
        assert_eq!(edits.len(), 2, "expected 2 edits, got: {:?}", edits);
        let fixed = crate::diagnostics::apply_suggested_edits(src, &edits).unwrap();
        assert_eq!(fixed, "fn demo() {\n    unsafe { /* keep */ }\n}\n");
    }

    #[test]
    fn test_linter_empty_else_suggested_edit() {
        let src = "fn demo() {\n    if true {\n        let a = 1;\n    } else {}\n    if false {\n        let b = 2;\n    }\n    else {\n    }\n    if true {\n        let c = 3;\n    } else {\n        /* keep */\n    }\n    if true {}\n}\n";
        let tokens = Lexer::new(src).tokenize().unwrap();
        let prog = Parser::new(tokens).parse().unwrap();
        let bag = Linter::new(LinterConfig::default()).lint(src, Some(&prog));
        let edits: Vec<SuggestedEdit> = bag
            .diagnostics()
            .iter()
            .filter(|d| d.code == "W0006")
            .flat_map(|d| d.suggestions.iter().cloned())
            .collect();
        // Only the two pure-whitespace `else {}` blocks should be auto-removed.
        assert_eq!(edits.len(), 2, "expected 2 edits, got: {:?}", edits);
        let fixed = crate::diagnostics::apply_suggested_edits(src, &edits).unwrap();
        assert_eq!(
            fixed,
            "fn demo() {\n    if true {\n        let a = 1;\n    }\n    if false {\n        let b = 2;\n    }\n    if true {\n        let c = 3;\n    } else {\n        /* keep */\n    }\n    if true {}\n}\n"
        );
    }
}
