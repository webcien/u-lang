//! Unified compiler diagnostics with byte spans, line/column info, and formatted snippets.

use std::fmt;

/// Source span using UTF-8 byte offsets and 1-based line/column coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub line: usize,
    pub column: usize,
}

impl Span {
    pub fn new(start: usize, end: usize, line: usize, column: usize) -> Self {
        Self {
            start,
            end,
            line,
            column,
        }
    }

    pub fn merge(self, other: Span) -> Span {
        let start = self.start.min(other.start);
        let end = self.end.max(other.end);
        let (line, column) = if self.start <= other.start {
            (self.line, self.column)
        } else {
            (other.line, other.column)
        };
        Span {
            start,
            end,
            line,
            column,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
    Info,
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Severity::Error => write!(f, "error"),
            Severity::Warning => write!(f, "warning"),
            Severity::Info => write!(f, "info"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub severity: Severity,
    pub code: String,
    pub message: String,
    pub span: Option<Span>,
    pub hint: Option<String>,
}

impl Diagnostic {
    pub fn error(code: impl Into<String>, message: impl Into<String>, span: Option<Span>) -> Self {
        Self {
            severity: Severity::Error,
            code: code.into(),
            message: message.into(),
            span,
            hint: None,
        }
    }

    pub fn warning(code: impl Into<String>, message: impl Into<String>, span: Option<Span>) -> Self {
        Self {
            severity: Severity::Warning,
            code: code.into(),
            message: message.into(),
            span,
            hint: None,
        }
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    /// Format this diagnostic with optional file name and source text snippet.
    pub fn format_with_source(&self, filename: &str, source: Option<&str>) -> String {
        let mut out = String::new();
        if let Some(span) = self.span {
            out.push_str(&format!(
                "{}:{}:{}: {}[{}]: {}\n",
                filename, span.line, span.column, self.severity, self.code, self.message
            ));
            if let Some(src) = source {
                if span.line > 0 {
                    if let Some(line_text) = src.lines().nth(span.line - 1) {
                        let line_num = span.line.to_string();
                        let pad = " ".repeat(line_num.len());
                        let col_idx = span.column.saturating_sub(1);
                        let width = span.end.saturating_sub(span.start).max(1);
                        let max_width = line_text.len().saturating_sub(col_idx).max(1);
                        let carets = "^".repeat(width.min(max_width));
                        out.push_str(&format!("{} |\n", pad));
                        out.push_str(&format!("{} | {}\n", line_num, line_text));
                        out.push_str(&format!("{} | {}{}\n", pad, " ".repeat(col_idx), carets));
                    }
                }
            }
        } else {
            out.push_str(&format!(
                "{}: {}[{}]: {}\n",
                filename, self.severity, self.code, self.message
            ));
        }

        if let Some(hint) = &self.hint {
            out.push_str(&format!("help: {}\n", hint));
        }
        out
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(span) = self.span {
            write!(
                f,
                "{}[{}] at line {}, col {}: {}",
                self.severity, self.code, span.line, span.column, self.message
            )
        } else {
            write!(f, "{}[{}]: {}", self.severity, self.code, self.message)
        }
    }
}

impl std::error::Error for Diagnostic {}

#[derive(Debug, Default, Clone)]
pub struct DiagnosticBag {
    items: Vec<Diagnostic>,
}

impl DiagnosticBag {
    pub fn new() -> Self {
        Self { items: Vec::new() }
    }

    pub fn push(&mut self, diag: Diagnostic) {
        self.items.push(diag);
    }

    pub fn extend(&mut self, other: impl IntoIterator<Item = Diagnostic>) {
        self.items.extend(other);
    }

    pub fn has_errors(&self) -> bool {
        self.items.iter().any(|d| d.severity == Severity::Error)
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.items
    }

    pub fn into_vec(self) -> Vec<Diagnostic> {
        self.items
    }

    pub fn format_all(&self, filename: &str, source: Option<&str>) -> String {
        self.items
            .iter()
            .map(|d| d.format_with_source(filename, source))
            .collect::<Vec<_>>()
            .join("")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_diagnostic_formatting() {
        let src = "fn main() {\n    let x: i32 = \"oops\";\n}\n";
        let diag = Diagnostic::error("E0301", "type mismatch: expected i32, found str", Some(Span::new(27, 33, 2, 16)))
            .with_hint("change the literal to an integer");
        let rendered = diag.format_with_source("test.ul", Some(src));
        assert!(rendered.contains("test.ul:2:16: error[E0301]"));
        assert!(rendered.contains("^^^^^^"));
        assert!(rendered.contains("help: change the literal"));
    }
}
