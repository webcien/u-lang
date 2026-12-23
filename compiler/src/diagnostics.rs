//! Unified compiler diagnostics with byte spans, line/column info, and formatted snippets.

use serde::{Deserialize, Serialize};
use std::fmt;

/// Source span using UTF-8 byte offsets and 1-based line/column coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuggestedEdit {
    pub span: Span,
    pub replacement: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub severity: Severity,
    pub code: String,
    pub message: String,
    pub span: Option<Span>,
    pub hint: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub suggestions: Vec<SuggestedEdit>,
}

impl Diagnostic {
    pub fn error(code: impl Into<String>, message: impl Into<String>, span: Option<Span>) -> Self {
        Self {
            severity: Severity::Error,
            code: code.into(),
            message: message.into(),
            span,
            hint: None,
            suggestions: Vec::new(),
        }
    }

    pub fn warning(code: impl Into<String>, message: impl Into<String>, span: Option<Span>) -> Self {
        Self {
            severity: Severity::Warning,
            code: code.into(),
            message: message.into(),
            span,
            hint: None,
            suggestions: Vec::new(),
        }
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    pub fn with_suggestion(mut self, edit: SuggestedEdit) -> Self {
        self.suggestions.push(edit);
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

    /// Serialize this diagnostic as a compact JSON object.
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).expect("Diagnostic serialization should not fail")
    }
}

/// Serialize a slice of diagnostics as a JSON array string.
pub fn format_diagnostics_json(diagnostics: &[Diagnostic]) -> String {
    serde_json::to_string(diagnostics).expect("Diagnostic slice serialization should not fail")
}

/// Apply a slice of non-overlapping suggested edits to `source`.
///
/// Validates that every edit span lies within `source` on UTF-8 character
/// boundaries, rejects overlapping edits (including duplicate insertions or
/// edits sharing the same start offset), and applies replacements
/// deterministically from the end of the string toward the start.
pub fn apply_suggested_edits(source: &str, edits: &[SuggestedEdit]) -> Result<String, String> {
    if edits.is_empty() {
        return Ok(source.to_string());
    }

    let len = source.len();
    let mut sorted: Vec<&SuggestedEdit> = Vec::with_capacity(edits.len());
    for edit in edits {
        let s = edit.span.start;
        let e = edit.span.end;
        if s > e {
            return Err(format!("invalid edit span {}..{}: start exceeds end", s, e));
        }
        if e > len {
            return Err(format!(
                "edit span {}..{} is out of bounds for source length {}",
                s, e, len
            ));
        }
        if !source.is_char_boundary(s) || !source.is_char_boundary(e) {
            return Err(format!(
                "edit span {}..{} does not lie on UTF-8 character boundaries",
                s, e
            ));
        }
        sorted.push(edit);
    }

    sorted.sort_by(|a, b| (b.span.start, b.span.end).cmp(&(a.span.start, a.span.end)));

    for pair in sorted.windows(2) {
        let later = pair[0];
        let earlier = pair[1];
        if earlier.span.end > later.span.start || earlier.span.start == later.span.start {
            return Err(format!(
                "overlapping suggested edits: {}..{} and {}..{}",
                earlier.span.start, earlier.span.end, later.span.start, later.span.end
            ));
        }
    }

    let mut out = source.to_string();
    for edit in sorted {
        out.replace_range(edit.span.start..edit.span.end, &edit.replacement);
    }
    Ok(out)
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

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.items
    }

    pub fn diagnostics_mut(&mut self) -> &mut [Diagnostic] {
        &mut self.items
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

    /// Serialize all diagnostics in this bag as a JSON array string.
    pub fn to_json(&self) -> String {
        format_diagnostics_json(&self.items)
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

    #[test]
    fn test_diagnostic_json_roundtrip() {
        let diag = Diagnostic::error(
            "E0301",
            "type mismatch: expected i32, found str",
            Some(Span::new(27, 33, 2, 16)),
        )
        .with_hint("change the literal to an integer");
        let json = diag.to_json();
        let parsed: Diagnostic = serde_json::from_str(&json).expect("valid JSON diagnostic");
        assert_eq!(parsed, diag);
        assert!(json.contains("\"severity\":\"error\""));
        assert!(json.contains("\"code\":\"E0301\""));
        assert!(json.contains("\"line\":2"));

        let arr_json = format_diagnostics_json(&[diag.clone()]);
        let arr: Vec<Diagnostic> = serde_json::from_str(&arr_json).expect("valid JSON array");
        assert_eq!(arr, vec![diag]);
        assert!(!json.contains("\"suggestions\""));
    }

    #[test]
    fn test_suggested_edit_json_serialization() {
        let empty = Diagnostic::error("E0301", "mismatch", None);
        let empty_json = empty.to_json();
        assert!(!empty_json.contains("\"suggestions\""));
        let decoded: Diagnostic = serde_json::from_str(&empty_json).unwrap();
        assert!(decoded.suggestions.is_empty());

        let with_edit = Diagnostic::error("E0409", "iterate by value", Some(Span::new(10, 15, 1, 11)))
            .with_suggestion(SuggestedEdit {
                span: Span::new(10, 10, 1, 11),
                replacement: "&".to_string(),
                description: "borrow the Vec instead".to_string(),
            });
        let json = with_edit.to_json();
        assert!(json.contains("\"suggestions\""));
        assert!(json.contains("\"replacement\":\"&\""));
        let roundtrip: Diagnostic = serde_json::from_str(&json).unwrap();
        assert_eq!(roundtrip, with_edit);
    }

    #[test]
    fn test_apply_suggested_edits_multiple_and_utf8() {
        let src = "let s = \"café\";   \nfor x in items {}";
        let edits = vec![
            SuggestedEdit {
                span: Span::new(16, 19, 1, 17),
                replacement: String::new(),
                description: "remove trailing whitespace".to_string(),
            },
            SuggestedEdit {
                span: Span::new(29, 29, 2, 10),
                replacement: "&".to_string(),
                description: "borrow iterable".to_string(),
            },
        ];
        // Deliberately pass out of order to verify deterministic descending sort.
        let reversed = vec![edits[1].clone(), edits[0].clone()];
        let out = apply_suggested_edits(src, &reversed).expect("edits should apply cleanly");
        assert_eq!(out, "let s = \"café\";\nfor x in &items {}");
        assert_eq!(apply_suggested_edits(src, &[]).unwrap(), src);
    }

    #[test]
    fn test_apply_suggested_edits_rejects_overlap_and_oob() {
        let src = "abcdef";
        let overlapping = vec![
            SuggestedEdit {
                span: Span::new(1, 4, 1, 2),
                replacement: "X".into(),
                description: "first".into(),
            },
            SuggestedEdit {
                span: Span::new(3, 5, 1, 4),
                replacement: "Y".into(),
                description: "second".into(),
            },
        ];
        assert!(apply_suggested_edits(src, &overlapping).is_err());

        let same_insert = vec![
            SuggestedEdit {
                span: Span::new(2, 2, 1, 3),
                replacement: "(".into(),
                description: "ins1".into(),
            },
            SuggestedEdit {
                span: Span::new(2, 2, 1, 3),
                replacement: "[".into(),
                description: "ins2".into(),
            },
        ];
        assert!(apply_suggested_edits(src, &same_insert).is_err());

        let oob = vec![SuggestedEdit {
            span: Span::new(0, 99, 1, 1),
            replacement: "x".into(),
            description: "oob".into(),
        }];
        assert!(apply_suggested_edits(src, &oob).is_err());

        let reversed = vec![SuggestedEdit {
            span: Span::new(4, 2, 1, 5),
            replacement: "x".into(),
            description: "bad order".into(),
        }];
        assert!(apply_suggested_edits(src, &reversed).is_err());

        let utf8 = "café";
        let mid_char = vec![SuggestedEdit {
            span: Span::new(4, 5, 1, 4),
            replacement: "e".into(),
            description: "mid UTF-8".into(),
        }];
        assert!(apply_suggested_edits(utf8, &mid_char).is_err());
    }
}
