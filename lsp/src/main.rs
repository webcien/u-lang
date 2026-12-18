//! U Language Server Protocol (LSP) implementation built directly on `u_compiler`.
//!
//! Features:
//! - Single spec-compliant `initialize` handshake
//! - In-memory diagnostics via `u_compiler` (lex, parse, type, ownership, concurrency)
//! - UTF-8 <-> LSP UTF-16 safe position conversion (never panics on non-ASCII)
//! - AST-backed document symbols, hover, go-to-definition, completion, and formatting

use lsp_server::{Connection, ErrorCode, Message, Notification, Request, Response};
use lsp_types::{
    CompletionItem, CompletionItemKind, CompletionOptions, CompletionParams, CompletionResponse,
    Diagnostic as LspDiagnostic, DiagnosticSeverity, DidChangeTextDocumentParams,
    DidCloseTextDocumentParams, DidOpenTextDocumentParams, DidSaveTextDocumentParams,
    DocumentFormattingParams, DocumentSymbol, DocumentSymbolParams, DocumentSymbolResponse,
    GotoDefinitionParams, GotoDefinitionResponse, Hover, HoverContents, HoverParams,
    HoverProviderCapability, Location, MarkupContent, MarkupKind, NumberOrString, OneOf, Position,
    PublishDiagnosticsParams, Range, ServerCapabilities, SymbolKind, TextDocumentSyncCapability,
    TextDocumentSyncKind, TextEdit, Url,
};
use std::collections::HashMap;
use std::error::Error;
use std::path::PathBuf;
use u_compiler::ast::{Declaration, Program};
use u_compiler::diagnostics::{Diagnostic as CompilerDiag, Severity, Span};
use u_compiler::formatter::{Formatter, FormatterConfig};
use u_compiler::lexer::Lexer;
use u_compiler::parser::Parser;

struct ULanguageServer {
    documents: HashMap<Url, String>,
}

impl ULanguageServer {
    fn new() -> Self {
        Self {
            documents: HashMap::new(),
        }
    }

    fn run(mut self, connection: &Connection) -> Result<(), Box<dyn Error>> {
        for msg in &connection.receiver {
            match msg {
                Message::Request(req) => {
                    if connection.handle_shutdown(&req)? {
                        return Ok(());
                    }
                    let resp = self.handle_request(req);
                    connection.sender.send(Message::Response(resp))?;
                }
                Message::Notification(notif) => {
                    self.handle_notification(connection, notif)?;
                }
                Message::Response(_) => {}
            }
        }
        Ok(())
    }

    fn handle_notification(
        &mut self,
        connection: &Connection,
        notif: Notification,
    ) -> Result<(), Box<dyn Error>> {
        match notif.method.as_str() {
            "textDocument/didOpen" => {
                if let Ok(params) =
                    serde_json::from_value::<DidOpenTextDocumentParams>(notif.params)
                {
                    let uri = params.text_document.uri;
                    let text = params.text_document.text;
                    self.documents.insert(uri.clone(), text.clone());
                    self.publish_diagnostics(connection, &uri, &text)?;
                }
            }
            "textDocument/didChange" => {
                if let Ok(params) =
                    serde_json::from_value::<DidChangeTextDocumentParams>(notif.params)
                {
                    if let Some(change) = params.content_changes.into_iter().last() {
                        let uri = params.text_document.uri;
                        self.documents.insert(uri.clone(), change.text.clone());
                        self.publish_diagnostics(connection, &uri, &change.text)?;
                    }
                }
            }
            "textDocument/didSave" => {
                if let Ok(params) =
                    serde_json::from_value::<DidSaveTextDocumentParams>(notif.params)
                {
                    let uri = params.text_document.uri;
                    if let Some(text) = self.documents.get(&uri).cloned() {
                        self.publish_diagnostics(connection, &uri, &text)?;
                    }
                }
            }
            "textDocument/didClose" => {
                if let Ok(params) =
                    serde_json::from_value::<DidCloseTextDocumentParams>(notif.params)
                {
                    let uri = params.text_document.uri;
                    self.documents.remove(&uri);
                    self.send_diagnostics(connection, uri, Vec::new())?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn handle_request(&self, req: Request) -> Response {
        let id = req.id.clone();
        let result: Result<serde_json::Value, (ErrorCode, String)> = match req.method.as_str() {
            "textDocument/completion" => serde_json::from_value::<CompletionParams>(req.params)
                .map_err(|e| (ErrorCode::InvalidParams, e.to_string()))
                .and_then(|p| {
                    let items = self.compute_completions(&p);
                    serde_json::to_value(CompletionResponse::Array(items))
                        .map_err(|e| (ErrorCode::InternalError, e.to_string()))
                }),
            "textDocument/hover" => serde_json::from_value::<HoverParams>(req.params)
                .map_err(|e| (ErrorCode::InvalidParams, e.to_string()))
                .and_then(|p| {
                    let hover = self.compute_hover(&p);
                    serde_json::to_value(hover)
                        .map_err(|e| (ErrorCode::InternalError, e.to_string()))
                }),
            "textDocument/definition" => serde_json::from_value::<GotoDefinitionParams>(req.params)
                .map_err(|e| (ErrorCode::InvalidParams, e.to_string()))
                .and_then(|p| {
                    let def = self.compute_definition(&p);
                    serde_json::to_value(def)
                        .map_err(|e| (ErrorCode::InternalError, e.to_string()))
                }),
            "textDocument/documentSymbol" => {
                serde_json::from_value::<DocumentSymbolParams>(req.params)
                    .map_err(|e| (ErrorCode::InvalidParams, e.to_string()))
                    .and_then(|p| {
                        let syms = self.compute_document_symbols(&p);
                        serde_json::to_value(DocumentSymbolResponse::Nested(syms))
                            .map_err(|e| (ErrorCode::InternalError, e.to_string()))
                    })
            }
            "textDocument/formatting" => {
                serde_json::from_value::<DocumentFormattingParams>(req.params)
                    .map_err(|e| (ErrorCode::InvalidParams, e.to_string()))
                    .and_then(|p| {
                        let edits = self.compute_formatting(&p);
                        serde_json::to_value(edits)
                            .map_err(|e| (ErrorCode::InternalError, e.to_string()))
                    })
            }
            other => Err((
                ErrorCode::MethodNotFound,
                format!("unsupported LSP method '{}'", other),
            )),
        };

        match result {
            Ok(val) => Response::new_ok(id, val),
            Err((code, msg)) => Response::new_err(id, code as i32, msg),
        }
    }

    fn publish_diagnostics(
        &self,
        connection: &Connection,
        uri: &Url,
        text: &str,
    ) -> Result<(), Box<dyn Error>> {
        let base_dir = uri
            .to_file_path()
            .ok()
            .and_then(|p| p.parent().map(PathBuf::from));
        let diags = analyze_source(text, base_dir.as_deref());
        self.send_diagnostics(connection, uri.clone(), diags)
    }

    fn send_diagnostics(
        &self,
        connection: &Connection,
        uri: Url,
        diagnostics: Vec<LspDiagnostic>,
    ) -> Result<(), Box<dyn Error>> {
        let params = PublishDiagnosticsParams {
            uri,
            diagnostics,
            version: None,
        };
        let notif = Notification::new(
            "textDocument/publishDiagnostics".to_string(),
            serde_json::to_value(params)?,
        );
        connection.sender.send(Message::Notification(notif))?;
        Ok(())
    }

    fn compute_completions(&self, params: &CompletionParams) -> Vec<CompletionItem> {
        let mut items = Vec::new();
        for kw in [
            "fn", "async", "await", "let", "var", "mut", "if", "else", "match", "while", "for",
            "in", "return", "break", "continue", "true", "false", "type", "struct", "enum",
            "trait", "impl", "actor", "spawn", "extern", "unsafe", "import", "self",
        ] {
            items.push(CompletionItem {
                label: kw.to_string(),
                kind: Some(CompletionItemKind::KEYWORD),
                ..Default::default()
            });
        }
        for ty in [
            "i32", "i64", "f64", "bool", "str", "String", "Box", "Vec", "HashMap", "Future",
            "Option", "Result", "ptr", "void",
        ] {
            items.push(CompletionItem {
                label: ty.to_string(),
                kind: Some(CompletionItemKind::TYPE_PARAMETER),
                ..Default::default()
            });
        }
        for (name, detail) in [
            ("print", "fn print(value)"),
            ("string_from", "fn string_from(s: str) -> String"),
            ("string_concat", "fn string_concat(a: &String, b: &String) -> String"),
            ("string_len", "fn string_len(s: &String) -> i64"),
            ("string_eq", "fn string_eq(a: &String, b: &String) -> bool"),
            ("box_new", "fn box_new(value: T) -> Box<T>"),
            ("vec_new", "fn vec_new<T>() -> Vec<T>"),
            ("hashmap_new", "fn hashmap_new<K, V>() -> HashMap<K, V>"),
            ("drop", "fn drop(value: T)"),
            ("int_to_string", "fn int_to_string(n: i64) -> String"),
            ("str_slice", "fn str_slice(s: &String, start: i64, end: i64) -> String"),
            ("str_contains", "fn str_contains(haystack: &String, needle: &String) -> bool"),
            ("str_starts_with", "fn str_starts_with(s: &String, prefix: &String) -> bool"),
            ("str_ends_with", "fn str_ends_with(s: &String, suffix: &String) -> bool"),
            ("time_now_ms", "fn time_now_ms() -> i64"),
            ("time_sleep_ms", "fn time_sleep_ms(ms: i64)"),
        ] {
            items.push(CompletionItem {
                label: name.to_string(),
                kind: Some(CompletionItemKind::FUNCTION),
                detail: Some(detail.to_string()),
                ..Default::default()
            });
        }

        if let Some(text) = self.documents.get(&params.text_document_position.text_document.uri) {
            if let Some(prog) = parse_lenient(text) {
                for decl in &prog.declarations {
                    match decl {
                        Declaration::Function(f) => items.push(CompletionItem {
                            label: f.name.clone(),
                            kind: Some(CompletionItemKind::FUNCTION),
                            detail: Some(format_fn_sig(f)),
                            ..Default::default()
                        }),
                        Declaration::Struct(s) => items.push(CompletionItem {
                            label: s.name.clone(),
                            kind: Some(CompletionItemKind::STRUCT),
                            ..Default::default()
                        }),
                        Declaration::Enum(e) => items.push(CompletionItem {
                            label: e.name.clone(),
                            kind: Some(CompletionItemKind::ENUM),
                            ..Default::default()
                        }),
                        Declaration::Trait(t) => items.push(CompletionItem {
                            label: t.name.clone(),
                            kind: Some(CompletionItemKind::INTERFACE),
                            ..Default::default()
                        }),
                        Declaration::Actor(a) => items.push(CompletionItem {
                            label: a.name.clone(),
                            kind: Some(CompletionItemKind::CLASS),
                            ..Default::default()
                        }),
                        _ => {}
                    }
                }
            }
        }
        items
    }

    fn compute_hover(&self, params: &HoverParams) -> Option<Hover> {
        let uri = &params.text_document_position_params.text_document.uri;
        let pos = params.text_document_position_params.position;
        let text = self.documents.get(uri)?;
        let word = word_at_utf16_position(text, pos)?;

        let doc = hover_for_word(text, &word)?;
        Some(Hover {
            contents: HoverContents::Markup(MarkupContent {
                kind: MarkupKind::Markdown,
                value: doc,
            }),
            range: None,
        })
    }

    fn compute_definition(&self, params: &GotoDefinitionParams) -> Option<GotoDefinitionResponse> {
        let uri = &params.text_document_position_params.text_document.uri;
        let pos = params.text_document_position_params.position;
        let text = self.documents.get(uri)?;
        let word = word_at_utf16_position(text, pos)?;
        let prog = parse_lenient(text)?;

        for decl in &prog.declarations {
            let matched_span = match decl {
                Declaration::Function(f) if f.name == word => Some(f.span),
                Declaration::Struct(s) if s.name == word => Some(s.span),
                Declaration::Enum(e) if e.name == word => Some(e.span),
                Declaration::Trait(t) if t.name == word => Some(t.span),
                Declaration::Actor(a) if a.name == word => Some(a.span),
                _ => None,
            };
            if let Some(span) = matched_span {
                return Some(GotoDefinitionResponse::Scalar(Location {
                    uri: uri.clone(),
                    range: span_to_lsp_range(text, span),
                }));
            }
        }
        None
    }

    fn compute_document_symbols(&self, params: &DocumentSymbolParams) -> Vec<DocumentSymbol> {
        let text = match self.documents.get(&params.text_document.uri) {
            Some(t) => t,
            None => return Vec::new(),
        };
        let prog = match parse_lenient(text) {
            Some(p) => p,
            None => return Vec::new(),
        };
        collect_document_symbols(text, &prog)
    }

    fn compute_formatting(&self, params: &DocumentFormattingParams) -> Vec<TextEdit> {
        let text = match self.documents.get(&params.text_document.uri) {
            Some(t) => t,
            None => return Vec::new(),
        };
        let formatted = Formatter::new(FormatterConfig {
            indent_size: params.options.tab_size as usize,
            use_tabs: !params.options.insert_spaces,
        })
        .format(text);
        if formatted == *text {
            return Vec::new();
        }
        let end_pos = byte_offset_to_utf16_pos(text, text.len());
        vec![TextEdit {
            range: Range {
                start: Position::new(0, 0),
                end: end_pos,
            },
            new_text: formatted,
        }]
    }
}

fn server_capabilities() -> ServerCapabilities {
    ServerCapabilities {
        text_document_sync: Some(TextDocumentSyncCapability::Kind(TextDocumentSyncKind::FULL)),
        completion_provider: Some(CompletionOptions {
            trigger_characters: Some(vec![".".to_string()]),
            ..Default::default()
        }),
        hover_provider: Some(HoverProviderCapability::Simple(true)),
        definition_provider: Some(OneOf::Left(true)),
        document_symbol_provider: Some(OneOf::Left(true)),
        document_formatting_provider: Some(OneOf::Left(true)),
        ..Default::default()
    }
}

fn analyze_source(text: &str, base_dir: Option<&std::path::Path>) -> Vec<LspDiagnostic> {
    match u_compiler::check_source_with_dir(text, base_dir) {
        Ok(()) => Vec::new(),
        Err(diags) => diags
            .into_iter()
            .map(|d| compiler_diag_to_lsp(text, &d))
            .collect(),
    }
}

fn compiler_diag_to_lsp(text: &str, d: &CompilerDiag) -> LspDiagnostic {
    let range = d
        .span
        .map(|s| span_to_lsp_range(text, s))
        .unwrap_or_else(|| Range::new(Position::new(0, 0), Position::new(0, 0)));
    let severity = match d.severity {
        Severity::Error => DiagnosticSeverity::ERROR,
        Severity::Warning => DiagnosticSeverity::WARNING,
        Severity::Info => DiagnosticSeverity::INFORMATION,
    };
    let mut message = d.message.clone();
    if let Some(hint) = &d.hint {
        message.push_str("\nhelp: ");
        message.push_str(hint);
    }
    LspDiagnostic {
        range,
        severity: Some(severity),
        code: Some(NumberOrString::String(d.code.clone())),
        source: Some("u-compiler".to_string()),
        message,
        ..Default::default()
    }
}

fn parse_lenient(text: &str) -> Option<Program> {
    let tokens = Lexer::new(text).tokenize().ok()?;
    Parser::new(tokens).parse().ok()
}

fn format_fn_sig(f: &u_compiler::ast::FunctionDecl) -> String {
    let params: Vec<String> = f
        .params
        .iter()
        .map(|p| {
            if p.is_self {
                p.ty.to_string()
            } else {
                format!("{}: {}", p.name, p.ty)
            }
        })
        .collect();
    format!("fn {}({}) -> {}", f.name, params.join(", "), f.return_type)
}

fn hover_for_word(text: &str, word: &str) -> Option<String> {
    if let Some(prog) = parse_lenient(text) {
        for decl in &prog.declarations {
            match decl {
                Declaration::Function(f) if f.name == word => {
                    return Some(format!("```u\n{}\n```", format_fn_sig(f)));
                }
                Declaration::Struct(s) if s.name == word => {
                    let fields: Vec<String> = s
                        .fields
                        .iter()
                        .map(|f| format!("    {}: {},", f.name, f.ty))
                        .collect();
                    return Some(format!(
                        "```u\ntype {} {{\n{}\n}}\n```",
                        s.name,
                        fields.join("\n")
                    ));
                }
                Declaration::Enum(e) if e.name == word => {
                    let variants: Vec<String> = e
                        .variants
                        .iter()
                        .map(|v| match &v.payload {
                            Some(p) => format!("    {}({}),", v.name, p),
                            None => format!("    {},", v.name),
                        })
                        .collect();
                    return Some(format!(
                        "```u\nenum {} {{\n{}\n}}\n```",
                        e.name,
                        variants.join("\n")
                    ));
                }
                Declaration::Trait(t) if t.name == word => {
                    return Some(format!("```u\ntrait {}\n```", t.name));
                }
                Declaration::Actor(a) if a.name == word => {
                    return Some(format!("```u\nactor {}\n```", a.name));
                }
                _ => {}
            }
        }
    }

    let builtin = match word {
        "String" => "Owned UTF-8 heap string (`Move`, automatically dropped at scope exit).",
        "Box" => "Owned heap allocation `Box<T>` (`Move`, automatically dropped).",
        "Vec" => "Owned growable array `Vec<T>` (`Move`, bounds-checked indexing `v[i]`).",
        "HashMap" => "Owned hash map `HashMap<K, V>` (`Move`, automatically drops keys & values).",
        "i32" => "32-bit signed integer (`Copy`).",
        "i64" => "64-bit signed integer (`Copy`).",
        "f64" => "64-bit IEEE-754 floating-point number (`Copy`).",
        "bool" => "Boolean `true` / `false` (`Copy`).",
        "str" => "Borrowed string slice (`Copy`).",
        "ptr" => "Raw C pointer for `unsafe` FFI (`Copy`).",
        "drop" => "`fn drop(value: T)` — explicitly consumes and frees an owned value.",
        _ => return None,
    };
    Some(builtin.to_string())
}

#[allow(deprecated)]
fn collect_document_symbols(text: &str, prog: &Program) -> Vec<DocumentSymbol> {
    let mut syms = Vec::new();
    for decl in &prog.declarations {
        match decl {
            Declaration::Function(f) => {
                let range = span_to_lsp_range(text, f.span);
                syms.push(DocumentSymbol {
                    name: f.name.clone(),
                    detail: Some(format_fn_sig(f)),
                    kind: SymbolKind::FUNCTION,
                    tags: None,
                    deprecated: None,
                    range,
                    selection_range: range,
                    children: None,
                });
            }
            Declaration::Struct(s) => {
                let range = span_to_lsp_range(text, s.span);
                syms.push(DocumentSymbol {
                    name: s.name.clone(),
                    detail: None,
                    kind: SymbolKind::STRUCT,
                    tags: None,
                    deprecated: None,
                    range,
                    selection_range: range,
                    children: None,
                });
            }
            Declaration::Enum(e) => {
                let range = span_to_lsp_range(text, e.span);
                syms.push(DocumentSymbol {
                    name: e.name.clone(),
                    detail: None,
                    kind: SymbolKind::ENUM,
                    tags: None,
                    deprecated: None,
                    range,
                    selection_range: range,
                    children: None,
                });
            }
            Declaration::Trait(t) => {
                let range = span_to_lsp_range(text, t.span);
                syms.push(DocumentSymbol {
                    name: t.name.clone(),
                    detail: None,
                    kind: SymbolKind::INTERFACE,
                    tags: None,
                    deprecated: None,
                    range,
                    selection_range: range,
                    children: None,
                });
            }
            Declaration::Actor(a) => {
                let range = span_to_lsp_range(text, a.span);
                syms.push(DocumentSymbol {
                    name: a.name.clone(),
                    detail: None,
                    kind: SymbolKind::CLASS,
                    tags: None,
                    deprecated: None,
                    range,
                    selection_range: range,
                    children: None,
                });
            }
            _ => {}
        }
    }
    syms
}

// ==================== UTF-8 <-> UTF-16 Safe Position Helpers ====================

fn byte_offset_to_utf16_pos(text: &str, byte_offset: usize) -> Position {
    let clamped = byte_offset.min(text.len());
    let mut line = 0u32;
    let mut utf16_col = 0u32;

    for (idx, ch) in text.char_indices() {
        if idx >= clamped {
            break;
        }
        if ch == '\n' {
            line += 1;
            utf16_col = 0;
        } else {
            utf16_col += ch.len_utf16() as u32;
        }
    }
    Position::new(line, utf16_col)
}

fn span_to_lsp_range(text: &str, span: Span) -> Range {
    let start = byte_offset_to_utf16_pos(text, span.start);
    let end_byte = if span.end > span.start {
        span.end
    } else {
        (span.start + 1).min(text.len())
    };
    let end = byte_offset_to_utf16_pos(text, end_byte);
    Range::new(start, end)
}

fn word_at_utf16_position(text: &str, pos: Position) -> Option<String> {
    let line_str = text.lines().nth(pos.line as usize)?;
    let target_utf16 = pos.character as usize;

    let mut cur_utf16 = 0usize;
    let mut byte_idx = line_str.len();
    for (idx, ch) in line_str.char_indices() {
        if cur_utf16 >= target_utf16 {
            byte_idx = idx;
            break;
        }
        cur_utf16 += ch.len_utf16();
    }

    let is_ident = |c: char| c.is_ascii_alphanumeric() || c == '_';

    // Find start of identifier (walking backwards by char safely)
    let mut start = byte_idx;
    for (idx, ch) in line_str[..byte_idx].char_indices().rev() {
        if is_ident(ch) {
            start = idx;
        } else {
            break;
        }
    }

    // Find end of identifier
    let mut end = byte_idx;
    for (rel_idx, ch) in line_str[byte_idx..].char_indices() {
        if is_ident(ch) {
            end = byte_idx + rel_idx + ch.len_utf8();
        } else {
            break;
        }
    }

    if start < end {
        Some(line_str[start..end].to_string())
    } else {
        None
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    env_logger::init();
    log::info!("Starting U Language Server v{}", env!("CARGO_PKG_VERSION"));

    let (connection, io_threads) = Connection::stdio();
    let caps = serde_json::to_value(server_capabilities())?;
    let _init_params = connection.initialize(caps)?;

    let server = ULanguageServer::new();
    server.run(&connection)?;
    io_threads.join()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_utf16_conversion_with_multibyte_and_emoji() {
        // '🚀' is 4 UTF-8 bytes and 2 UTF-16 code units; 'é' is 2 UTF-8 bytes and 1 UTF-16 unit
        let text = "// 🚀 café\nfn hello() {}\n";
        let fn_offset = text.find("hello").unwrap();
        let pos = byte_offset_to_utf16_pos(text, fn_offset);
        assert_eq!(pos, Position::new(1, 3));

        // Never panics on emoji line
        assert_eq!(word_at_utf16_position(text, Position::new(0, 4)), None);
        assert_eq!(
            word_at_utf16_position(text, Position::new(1, 5)).as_deref(),
            Some("hello")
        );
    }

    #[test]
    fn test_diagnostics_from_real_compiler() {
        let good = "fn main() { let x = 42; print(x); }\n";
        assert!(analyze_source(good, None).is_empty());

        let bad_move = "fn main() { let s = string_from(\"a\"); let t = s; print(s); }\n";
        let diags = analyze_source(bad_move, None);
        assert!(!diags.is_empty());
        assert_eq!(
            diags[0].code,
            Some(NumberOrString::String("E0401".to_string()))
        );
    }

    #[test]
    fn test_document_symbols_and_hover() {
        let src = "type Point { x: i32, y: i32 }\nfn add(a: i32, b: i32) -> i32 { return a + b; }\n";
        let prog = parse_lenient(src).unwrap();
        let syms = collect_document_symbols(src, &prog);
        assert_eq!(syms.len(), 2);
        assert_eq!(syms[0].name, "Point");
        assert_eq!(syms[1].name, "add");

        let hover = hover_for_word(src, "add").unwrap();
        assert!(hover.contains("fn add(a: i32, b: i32) -> i32"));
    }
}
