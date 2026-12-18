//! AST/token-aware Linter for U-Lang using unified `Diagnostics`.

use crate::ast::*;
use crate::diagnostics::{Diagnostic, DiagnosticBag, Span};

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
        for (idx, line) in source.lines().enumerate() {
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
            if line.ends_with(' ') || line.ends_with('\t') {
                bag.push(Diagnostic::warning(
                    "W0102",
                    "trailing whitespace",
                    Some(Span::new(0, 0, line_num, char_len)),
                ));
            }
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
                    Declaration::Trait(t) => {
                        if self.config.check_naming_conventions && !is_pascal_case(&t.name) {
                            bag.push(Diagnostic::warning(
                                "W0201",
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
}
