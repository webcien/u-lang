//! U Language Server Protocol (LSP) implementation built directly on `u_compiler`.
//!
//! Features:
//! - Single spec-compliant `initialize` handshake
//! - In-memory diagnostics via `u_compiler` (lex, parse, type, ownership, concurrency)
//! - UTF-8 <-> LSP UTF-16 safe position conversion (never panics on non-ASCII)
//! - AST-backed document symbols, hover, go-to-definition, completion, and formatting
//! - Multi-file import-aware indexing across local, `std.*`, and `ul.toml` package modules
//! - Safe lexer-backed `textDocument/prepareRename` and `textDocument/rename`
//! - References, workspace symbols, signature help, inlay hints, and semantic tokens

use lsp_server::{Connection, ErrorCode, Message, Notification, Request, Response};
use lsp_types::{
    CodeAction, CodeActionKind, CodeActionOptions, CodeActionOrCommand,
    CodeActionProviderCapability, CompletionItem, CompletionItemKind, CompletionOptions,
    CompletionParams, CompletionResponse, Diagnostic as LspDiagnostic, DiagnosticSeverity,
    DidChangeTextDocumentParams, DidCloseTextDocumentParams, DidOpenTextDocumentParams,
    DidSaveTextDocumentParams, DocumentFormattingParams, DocumentSymbol, DocumentSymbolParams,
    DocumentSymbolResponse, GotoDefinitionParams, GotoDefinitionResponse, Hover, HoverContents,
    HoverParams, HoverProviderCapability, InlayHint, InlayHintKind, InlayHintLabel,
    InlayHintParams, Location, MarkupContent, MarkupKind, NumberOrString, OneOf,
    ParameterInformation, ParameterLabel, Position, PrepareRenameResponse,
    PublishDiagnosticsParams, Range, ReferenceParams, RenameOptions, RenameParams, SemanticToken,
    SemanticTokenType, SemanticTokens, SemanticTokensFullOptions, SemanticTokensLegend,
    SemanticTokensOptions, SemanticTokensParams, SemanticTokensResult,
    SemanticTokensServerCapabilities, ServerCapabilities, SignatureHelp, SignatureHelpOptions,
    SignatureHelpParams, SignatureInformation, SymbolInformation, SymbolKind,
    TextDocumentIdentifier, TextDocumentPositionParams, TextDocumentSyncCapability,
    TextDocumentSyncKind, TextEdit, Url, WorkspaceEdit, WorkspaceSymbolParams,
};
use std::collections::{HashMap, HashSet};
use std::error::Error;
use std::path::{Path, PathBuf};
use u_compiler::ast::{
    Declaration, ExprKind, Expression, FormatPart, ImportDecl, Literal, MatchPattern, Program,
    Statement, StmtKind, TuplePattern, Type,
};
use u_compiler::diagnostics::{Diagnostic as CompilerDiag, Severity, Span};
use u_compiler::formatter::{Formatter, FormatterConfig};
use u_compiler::lexer::{Lexer, TokenKind};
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
            "textDocument/prepareRename" => {
                serde_json::from_value::<TextDocumentPositionParams>(req.params)
                    .map_err(|e| (ErrorCode::InvalidParams, e.to_string()))
                    .and_then(|p| {
                        let prep = self.compute_prepare_rename(&p);
                        serde_json::to_value(prep)
                            .map_err(|e| (ErrorCode::InternalError, e.to_string()))
                    })
            }
            "textDocument/rename" => serde_json::from_value::<RenameParams>(req.params)
                .map_err(|e| (ErrorCode::InvalidParams, e.to_string()))
                .and_then(|p| {
                    let edit = self.compute_rename(&p)?;
                    serde_json::to_value(edit)
                        .map_err(|e| (ErrorCode::InternalError, e.to_string()))
                }),
            "textDocument/codeAction" => {
                serde_json::from_value::<CodeActionRequestParams>(req.params)
                    .map_err(|e| (ErrorCode::InvalidParams, e.to_string()))
                    .and_then(|p| {
                        let actions = self.compute_code_actions(&p);
                        serde_json::to_value(actions)
                            .map_err(|e| (ErrorCode::InternalError, e.to_string()))
                    })
            }
            "textDocument/references" => serde_json::from_value::<ReferenceParams>(req.params)
                .map_err(|e| (ErrorCode::InvalidParams, e.to_string()))
                .and_then(|p| {
                    let refs = self.compute_references(&p);
                    serde_json::to_value(refs)
                        .map_err(|e| (ErrorCode::InternalError, e.to_string()))
                }),
            "workspace/symbol" => serde_json::from_value::<WorkspaceSymbolParams>(req.params)
                .map_err(|e| (ErrorCode::InvalidParams, e.to_string()))
                .and_then(|p| {
                    let syms = self.compute_workspace_symbols(&p);
                    serde_json::to_value(syms)
                        .map_err(|e| (ErrorCode::InternalError, e.to_string()))
                }),
            "textDocument/signatureHelp" => {
                serde_json::from_value::<SignatureHelpParams>(req.params)
                    .map_err(|e| (ErrorCode::InvalidParams, e.to_string()))
                    .and_then(|p| {
                        let help = self.compute_signature_help(&p);
                        serde_json::to_value(help)
                            .map_err(|e| (ErrorCode::InternalError, e.to_string()))
                    })
            }
            "textDocument/inlayHint" => serde_json::from_value::<InlayHintParams>(req.params)
                .map_err(|e| (ErrorCode::InvalidParams, e.to_string()))
                .and_then(|p| {
                    let hints = self.compute_inlay_hints(&p);
                    serde_json::to_value(hints)
                        .map_err(|e| (ErrorCode::InternalError, e.to_string()))
                }),
            "textDocument/semanticTokens/full" => {
                serde_json::from_value::<SemanticTokensParams>(req.params)
                    .map_err(|e| (ErrorCode::InvalidParams, e.to_string()))
                    .and_then(|p| {
                        let tokens = self.compute_semantic_tokens_full(&p);
                        serde_json::to_value(tokens)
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
        let uri = &params.text_document_position.text_document.uri;
        let pos = params.text_document_position.position;
        if let Some(text) = self.documents.get(uri) {
            if let Some(prefix) = line_prefix_at_utf16_position(text, pos) {
                if is_stdlib_import_context(prefix) {
                    return stdlib_import_completions();
                }
                if let Some(tuple_items) = tuple_index_completions(text, pos, prefix) {
                    return tuple_items;
                }
            }
        }

        let mut items = Vec::new();
        let mut seen = HashSet::new();
        for kw in [
            "fn", "async", "await", "let", "var", "const", "pub", "mut", "if", "else", "match",
            "while", "for", "in", "return", "break", "continue", "true", "false", "type", "struct",
            "enum", "trait", "impl", "dyn", "macro_rules", "actor", "spawn", "extern", "unsafe",
            "import", "self",
        ] {
            if seen.insert(kw.to_string()) {
                items.push(CompletionItem {
                    label: kw.to_string(),
                    kind: Some(CompletionItemKind::KEYWORD),
                    ..Default::default()
                });
            }
        }
        for ty in [
            "i8", "i16", "i32", "i64", "u8", "u16", "u32", "usize", "f32", "f64", "bool", "str",
            "String", "Box", "Vec", "HashMap", "Future", "Option", "Result", "ptr", "void",
        ] {
            if seen.insert(ty.to_string()) {
                items.push(CompletionItem {
                    label: ty.to_string(),
                    kind: Some(CompletionItemKind::TYPE_PARAMETER),
                    ..Default::default()
                });
            }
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
            ("float_to_string", "fn float_to_string(v: f64) -> String"),
            ("str_parse_f64", "fn str_parse_f64(s: &String) -> f64"),
            ("str_parse_float", "fn str_parse_float(s: &String) -> Result<f64, String>"),
            ("str_replace", "fn str_replace(s: &String, from: &String, to: &String) -> String"),
            ("str_replace_all", "fn str_replace_all(s: &String, from: &String, to: &String) -> String"),
            ("str_to_upper", "fn str_to_upper(s: &String) -> String"),
            ("str_to_uppercase", "fn str_to_uppercase(s: &String) -> String"),
            ("str_to_lower", "fn str_to_lower(s: &String) -> String"),
            ("str_to_lowercase", "fn str_to_lowercase(s: &String) -> String"),
            ("str_slice", "fn str_slice(s: &String, start: i64, end: i64) -> String"),
            ("str_contains", "fn str_contains(haystack: &String, needle: &String) -> bool"),
            ("str_starts_with", "fn str_starts_with(s: &String, prefix: &String) -> bool"),
            ("str_ends_with", "fn str_ends_with(s: &String, suffix: &String) -> bool"),
            ("str_byte_at", "fn str_byte_at(s: &String, idx: i64) -> i64"),
            ("str_utf8_len", "fn str_utf8_len(s: &String) -> i64"),
            ("time_now_ms", "fn time_now_ms() -> i64"),
            ("time_sleep_ms", "fn time_sleep_ms(ms: i64)"),
        ] {
            if seen.insert(name.to_string()) {
                items.push(CompletionItem {
                    label: name.to_string(),
                    kind: Some(CompletionItemKind::FUNCTION),
                    detail: Some(detail.to_string()),
                    ..Default::default()
                });
            }
        }

        if let Some(text) = self.documents.get(uri) {
            if let Some(prog) = parse_lenient(text) {
                push_program_completions(&prog, None, &mut items, &mut seen);
            }
            let base_dir = uri
                .to_file_path()
                .ok()
                .and_then(|p| p.parent().map(PathBuf::from));
            for (mod_path, _mod_text, mod_prog) in collect_imported_modules(text, base_dir.as_deref())
            {
                let file_label = mod_path.file_name().and_then(|n| n.to_str());
                push_program_completions(&mod_prog, file_label, &mut items, &mut seen);
            }
        }
        items
    }

    fn compute_hover(&self, params: &HoverParams) -> Option<Hover> {
        let uri = &params.text_document_position_params.text_document.uri;
        let pos = params.text_document_position_params.position;
        let text = self.documents.get(uri)?;
        let word = word_at_utf16_position(text, pos)?;

        if let Some(doc) = hover_for_word(text, &word) {
            return Some(Hover {
                contents: HoverContents::Markup(MarkupContent {
                    kind: MarkupKind::Markdown,
                    value: doc,
                }),
                range: None,
            });
        }

        let base_dir = uri
            .to_file_path()
            .ok()
            .and_then(|p| p.parent().map(PathBuf::from));
        for (mod_path, _mod_text, mod_prog) in collect_imported_modules(text, base_dir.as_deref()) {
            if let Some(sig) = hover_in_program(&mod_prog, &word) {
                let file_label = mod_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("module");
                return Some(Hover {
                    contents: HoverContents::Markup(MarkupContent {
                        kind: MarkupKind::Markdown,
                        value: format!("{}\n*from `{}`*", sig, file_label),
                    }),
                    range: None,
                });
            }
        }
        None
    }

    fn compute_definition(&self, params: &GotoDefinitionParams) -> Option<GotoDefinitionResponse> {
        let uri = &params.text_document_position_params.text_document.uri;
        let pos = params.text_document_position_params.position;
        let text = self.documents.get(uri)?;
        let word = word_at_utf16_position(text, pos)?;

        if let Some(prog) = parse_lenient(text) {
            if let Some(span) = find_decl_span(&prog, &word) {
                return Some(GotoDefinitionResponse::Scalar(Location {
                    uri: uri.clone(),
                    range: span_to_lsp_range(text, span),
                }));
            }
        }

        let base_dir = uri
            .to_file_path()
            .ok()
            .and_then(|p| p.parent().map(PathBuf::from));
        for (mod_path, mod_text, mod_prog) in collect_imported_modules(text, base_dir.as_deref()) {
            if let Some(span) = find_decl_span(&mod_prog, &word) {
                if let Ok(mod_uri) = Url::from_file_path(&mod_path) {
                    return Some(GotoDefinitionResponse::Scalar(Location {
                        uri: mod_uri,
                        range: span_to_lsp_range(&mod_text, span),
                    }));
                }
            }
        }
        None
    }

    fn compute_prepare_rename(
        &self,
        params: &TextDocumentPositionParams,
    ) -> Option<PrepareRenameResponse> {
        let text = self.documents.get(&params.text_document.uri)?;
        let (_name, span) = ident_token_at_position(text, params.position)?;
        Some(PrepareRenameResponse::Range(span_to_lsp_range(text, span)))
    }

    fn compute_rename(
        &self,
        params: &RenameParams,
    ) -> Result<Option<WorkspaceEdit>, (ErrorCode, String)> {
        if !is_valid_u_identifier(&params.new_name) {
            return Err((
                ErrorCode::InvalidParams,
                format!("'{}' is not a valid U identifier", params.new_name),
            ));
        }

        let uri = &params.text_document_position.text_document.uri;
        let Some(text) = self.documents.get(uri) else {
            return Ok(None);
        };
        let Some((target_name, _)) =
            ident_token_at_position(text, params.text_document_position.position)
        else {
            return Ok(None);
        };
        if target_name == "_" {
            return Ok(None);
        }
        let Some(idents) = collect_renameable_ident_tokens(text) else {
            return Ok(None);
        };

        let edits: Vec<TextEdit> = idents
            .into_iter()
            .filter_map(|(name, span)| {
                if name == target_name {
                    Some(TextEdit {
                        range: span_to_lsp_range(text, span),
                        new_text: params.new_name.clone(),
                    })
                } else {
                    None
                }
            })
            .collect();

        if edits.is_empty() {
            return Ok(None);
        }

        let mut changes = HashMap::new();
        changes.insert(uri.clone(), edits);
        Ok(Some(WorkspaceEdit {
            changes: Some(changes),
            ..Default::default()
        }))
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

    fn compute_code_actions(&self, params: &CodeActionRequestParams) -> Vec<CodeActionOrCommand> {
        let uri = &params.text_document.uri;
        let Some(text) = self.documents.get(uri) else {
            return Vec::new();
        };
        let base_dir = uri
            .to_file_path()
            .ok()
            .and_then(|p| p.parent().map(PathBuf::from));
        let diags = collect_compiler_and_lint_diagnostics(text, base_dir.as_deref());
        let mut actions = Vec::new();

        for d in diags {
            if d.suggestions.is_empty() {
                continue;
            }
            let lsp_diag = compiler_diag_to_lsp(text, &d);
            if let Some(req_range) = params.range {
                let diag_hits = ranges_intersect(lsp_diag.range, req_range);
                let any_edit_hits = d
                    .suggestions
                    .iter()
                    .any(|s| ranges_intersect(edit_span_to_lsp_range(text, s.span), req_range));
                if !diag_hits && !any_edit_hits {
                    continue;
                }
            }

            let text_edits: Vec<TextEdit> = d
                .suggestions
                .iter()
                .map(|edit| TextEdit {
                    range: edit_span_to_lsp_range(text, edit.span),
                    new_text: edit.replacement.clone(),
                })
                .collect();

            let mut changes = HashMap::new();
            changes.insert(uri.clone(), text_edits);

            let action = CodeAction {
                title: d.suggestions[0].description.clone(),
                kind: Some(CodeActionKind::QUICKFIX),
                diagnostics: Some(vec![lsp_diag]),
                edit: Some(WorkspaceEdit {
                    changes: Some(changes),
                    ..Default::default()
                }),
                is_preferred: Some(true),
                ..Default::default()
            };
            actions.push(CodeActionOrCommand::CodeAction(action));
        }

        actions
    }

    fn compute_references(&self, params: &ReferenceParams) -> Vec<Location> {
        let uri = &params.text_document_position.text_document.uri;
        let pos = params.text_document_position.position;
        let Some(current_text) = self.documents.get(uri) else {
            return Vec::new();
        };
        let Some((target_name, _)) = ident_token_at_position(current_text, pos) else {
            return Vec::new();
        };
        if target_name == "_" {
            return Vec::new();
        }

        let docs = self.collect_searchable_documents(Some(uri));
        let include_decl = params.context.include_declaration;
        let mut locations = Vec::new();

        for (doc_uri, doc_text) in docs {
            let Ok(tokens) = Lexer::new(&doc_text).tokenize() else {
                continue;
            };
            let decl_spans: HashSet<(usize, usize)> = if include_decl {
                HashSet::new()
            } else {
                collect_decl_ident_spans(&tokens, &target_name)
            };

            for tok in &tokens {
                match &tok.kind {
                    TokenKind::Ident(name) if name == &target_name => {
                        if !include_decl && decl_spans.contains(&(tok.span.start, tok.span.end)) {
                            continue;
                        }
                        locations.push(Location {
                            uri: doc_uri.clone(),
                            range: span_to_lsp_range(&doc_text, tok.span),
                        });
                    }
                    TokenKind::FStr(_) => {
                        for (name, span) in extract_fstr_ident_tokens(&doc_text, tok.span) {
                            if name == target_name {
                                locations.push(Location {
                                    uri: doc_uri.clone(),
                                    range: span_to_lsp_range(&doc_text, span),
                                });
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        locations
    }

    fn compute_workspace_symbols(&self, params: &WorkspaceSymbolParams) -> Vec<SymbolInformation> {
        let query_lower = params.query.to_lowercase();
        let docs = self.collect_searchable_documents(None);
        let mut results = Vec::new();

        for (doc_uri, doc_text) in docs {
            if results.len() >= MAX_WORKSPACE_SYMBOLS {
                break;
            }
            let Some(prog) = parse_lenient(&doc_text) else {
                continue;
            };
            collect_workspace_symbols_in_program(
                &doc_uri,
                &doc_text,
                &prog,
                &query_lower,
                &mut results,
            );
        }

        results
    }

    fn compute_signature_help(&self, params: &SignatureHelpParams) -> Option<SignatureHelp> {
        let uri = &params.text_document_position_params.text_document.uri;
        let pos = params.text_document_position_params.position;
        let text = self.documents.get(uri)?;
        let cursor_offset = utf16_pos_to_byte_offset(text, pos)?;
        let call_ctx = find_enclosing_call(text, cursor_offset)?;

        let base_dir = uri
            .to_file_path()
            .ok()
            .and_then(|p| p.parent().map(PathBuf::from));
        let sig = lookup_callable_signature(
            text,
            pos,
            base_dir.as_deref(),
            &call_ctx.callee_name,
            call_ctx.is_method_call,
        )?;

        let param_count = sig.params.len();
        let active_parameter = if param_count == 0 {
            None
        } else {
            Some(call_ctx.comma_count.min((param_count - 1) as u32))
        };

        Some(SignatureHelp {
            signatures: vec![sig.info],
            active_signature: Some(0),
            active_parameter,
        })
    }

    fn compute_inlay_hints(&self, params: &InlayHintParams) -> Vec<InlayHint> {
        let uri = &params.text_document.uri;
        let Some(text) = self.documents.get(uri) else {
            return Vec::new();
        };
        let Some(prog) = parse_lenient(text) else {
            return Vec::new();
        };
        let type_info = u_compiler::type_checker::TypeChecker::new()
            .check(&prog)
            .ok();
        let mut hints = Vec::new();

        for (fn_params, body, _span) in iter_functions_with_params(&prog) {
            let mut env = HashMap::new();
            for p in fn_params {
                env.insert(p.name.clone(), p.ty.clone());
            }
            collect_inlay_hints_in_stmts(
                text,
                body,
                params.range,
                type_info.as_ref(),
                &mut env,
                &mut hints,
            );
        }

        hints
    }

    fn compute_semantic_tokens_full(
        &self,
        params: &SemanticTokensParams,
    ) -> Option<SemanticTokensResult> {
        let text = self.documents.get(&params.text_document.uri)?;
        let data = compute_semantic_tokens(text)?;
        Some(SemanticTokensResult::Tokens(SemanticTokens {
            result_id: None,
            data,
        }))
    }

    /// Collects open documents (in-memory versions take precedence) plus imported modules
    /// discovered from `focus_uri` (or all open documents when `focus_uri` is `None`),
    /// deduplicated by canonical path / URI and sorted deterministically by URI.
    fn collect_searchable_documents(&self, focus_uri: Option<&Url>) -> Vec<(Url, String)> {
        let mut by_key: HashMap<String, (Url, String)> = HashMap::new();
        let mut seen_paths: HashSet<PathBuf> = HashSet::new();

        let mut open_uris: Vec<&Url> = self.documents.keys().collect();
        open_uris.sort_by(|a, b| a.as_str().cmp(b.as_str()));

        for uri in open_uris {
            if let Some(text) = self.documents.get(uri) {
                if let Ok(path) = uri.to_file_path() {
                    let canonical = std::fs::canonicalize(&path).unwrap_or(path);
                    seen_paths.insert(canonical);
                }
                by_key.insert(uri.as_str().to_string(), (uri.clone(), text.clone()));
            }
        }

        let import_sources: Vec<(Url, String)> = match focus_uri {
            Some(uri) => self
                .documents
                .get(uri)
                .map(|t| vec![(uri.clone(), t.clone())])
                .unwrap_or_default(),
            None => by_key.values().cloned().collect(),
        };

        for (src_uri, src_text) in import_sources {
            let base_dir = src_uri
                .to_file_path()
                .ok()
                .and_then(|p| p.parent().map(PathBuf::from));
            for (mod_path, mod_text, _mod_prog) in
                collect_imported_modules(&src_text, base_dir.as_deref())
            {
                let canonical = std::fs::canonicalize(&mod_path).unwrap_or(mod_path.clone());
                if !seen_paths.insert(canonical) {
                    continue;
                }
                if let Ok(mod_uri) = Url::from_file_path(&mod_path) {
                    by_key
                        .entry(mod_uri.as_str().to_string())
                        .or_insert((mod_uri, mod_text));
                }
            }
        }

        let mut entries: Vec<(String, (Url, String))> = by_key.into_iter().collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        entries.into_iter().map(|(_, pair)| pair).collect()
    }
}

#[derive(serde::Deserialize)]
struct CodeActionRequestParams {
    #[serde(rename = "textDocument")]
    text_document: TextDocumentIdentifier,
    #[serde(default)]
    range: Option<Range>,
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
        references_provider: Some(OneOf::Left(true)),
        document_symbol_provider: Some(OneOf::Left(true)),
        workspace_symbol_provider: Some(OneOf::Left(true)),
        document_formatting_provider: Some(OneOf::Left(true)),
        signature_help_provider: Some(SignatureHelpOptions {
            trigger_characters: Some(vec!["(".to_string(), ",".to_string()]),
            retrigger_characters: None,
            work_done_progress_options: Default::default(),
        }),
        inlay_hint_provider: Some(OneOf::Left(true)),
        semantic_tokens_provider: Some(
            SemanticTokensServerCapabilities::SemanticTokensOptions(SemanticTokensOptions {
                work_done_progress_options: Default::default(),
                legend: SemanticTokensLegend {
                    token_types: SEMANTIC_TOKEN_TYPES.to_vec(),
                    token_modifiers: Vec::new(),
                },
                range: Some(false),
                full: Some(SemanticTokensFullOptions::Bool(true)),
            }),
        ),
        code_action_provider: Some(CodeActionProviderCapability::Options(CodeActionOptions {
            code_action_kinds: Some(vec![CodeActionKind::QUICKFIX]),
            ..Default::default()
        })),
        rename_provider: Some(OneOf::Right(RenameOptions {
            prepare_provider: Some(true),
            work_done_progress_options: Default::default(),
        })),
        ..Default::default()
    }
}

fn collect_compiler_and_lint_diagnostics(
    text: &str,
    base_dir: Option<&Path>,
) -> Vec<CompilerDiag> {
    let mut diags = match u_compiler::check_source_with_dir(text, base_dir) {
        Ok(()) => Vec::new(),
        Err(errs) => errs,
    };
    let prog = parse_lenient(text);
    let lint_bag = u_compiler::linter::Linter::new(u_compiler::linter::LinterConfig::default())
        .lint(text, prog.as_ref());
    diags.extend(lint_bag.into_vec());
    diags
}

fn analyze_source(text: &str, base_dir: Option<&Path>) -> Vec<LspDiagnostic> {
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

fn collect_imported_modules(
    source: &str,
    base_dir: Option<&Path>,
) -> Vec<(PathBuf, String, Program)> {
    let Some(root_prog) = parse_lenient(source) else {
        return Vec::new();
    };
    let root_imports: Vec<ImportDecl> = root_prog
        .declarations
        .iter()
        .filter_map(|d| match d {
            Declaration::Import(imp) => Some(imp.clone()),
            _ => None,
        })
        .collect();
    if root_imports.is_empty() {
        return Vec::new();
    }

    let stdlib_dir = u_compiler::module_loader::discover_stdlib_dir();
    let package_roots = discover_package_roots(base_dir);
    let mut visited = HashSet::new();
    let mut out = Vec::new();
    collect_imports_list(
        &root_imports,
        base_dir,
        stdlib_dir.as_deref(),
        &package_roots,
        &mut visited,
        &mut out,
    );
    out
}

fn collect_imports_list(
    imports: &[ImportDecl],
    base_dir: Option<&Path>,
    stdlib_dir: Option<&Path>,
    package_roots: &HashMap<String, PathBuf>,
    visited: &mut HashSet<PathBuf>,
    out: &mut Vec<(PathBuf, String, Program)>,
) {
    for imp in imports {
        let Some(resolved) = resolve_import_for_lsp(imp, base_dir, stdlib_dir, package_roots)
        else {
            continue;
        };
        let canonical = std::fs::canonicalize(&resolved).unwrap_or(resolved);
        if !visited.insert(canonical.clone()) {
            continue;
        }
        let Ok(mod_text) = std::fs::read_to_string(&canonical) else {
            continue;
        };
        let Some(mod_prog) = parse_lenient(&mod_text) else {
            continue;
        };
        let nested_imports: Vec<ImportDecl> = mod_prog
            .declarations
            .iter()
            .filter_map(|d| match d {
                Declaration::Import(i) => Some(i.clone()),
                _ => None,
            })
            .collect();
        let nested_base = canonical.parent().map(PathBuf::from);
        out.push((canonical, mod_text, mod_prog));
        if !nested_imports.is_empty() {
            collect_imports_list(
                &nested_imports,
                nested_base.as_deref(),
                stdlib_dir,
                package_roots,
                visited,
                out,
            );
        }
    }
}

fn discover_package_roots(base_dir: Option<&Path>) -> HashMap<String, PathBuf> {
    let Some(dir) = base_dir else {
        return HashMap::new();
    };
    let Some(manifest_path) = u_compiler::package_manager::discover_manifest(dir) else {
        return HashMap::new();
    };
    let Ok(pkg) = u_compiler::package_manager::PackageManager::new().read_manifest(&manifest_path)
    else {
        return HashMap::new();
    };
    let manifest_dir = manifest_path.parent().unwrap_or_else(|| Path::new("."));
    let cache_dir = u_compiler::package_manager::default_cache_dir();
    pkg.resolve_dependency_roots(manifest_dir, &cache_dir, None)
}

fn lookup_package_root<'a>(
    package_roots: &'a HashMap<String, PathBuf>,
    pkg_name: &str,
) -> Option<&'a PathBuf> {
    if let Some(root) = package_roots.get(pkg_name) {
        return Some(root);
    }
    let hyphenated = pkg_name.replace('_', "-");
    if let Some(root) = package_roots.get(&hyphenated) {
        return Some(root);
    }
    let underscored = pkg_name.replace('-', "_");
    if let Some(root) = package_roots.get(&underscored) {
        return Some(root);
    }
    package_roots
        .iter()
        .find(|(k, _)| k.replace('-', "_") == underscored)
        .map(|(_, v)| v)
}

fn resolve_import_for_lsp(
    imp: &ImportDecl,
    base_dir: Option<&Path>,
    stdlib_dir: Option<&Path>,
    package_roots: &HashMap<String, PathBuf>,
) -> Option<PathBuf> {
    if imp.is_std {
        let stdlib = stdlib_dir?;
        let rel = imp
            .path
            .strip_prefix("std.")
            .unwrap_or(&imp.path)
            .replace('.', std::path::MAIN_SEPARATOR_STR);
        let candidate = stdlib.join(format!("{}.ul", rel));
        return candidate.is_file().then_some(candidate);
    }

    if imp.path.ends_with(".ul") {
        if let Some(base) = base_dir {
            let candidate = base.join(&imp.path);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        if let Some(stdlib) = stdlib_dir {
            let candidate = stdlib.join(&imp.path);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        return None;
    }

    let rel = format!(
        "{}.ul",
        imp.path.replace('.', std::path::MAIN_SEPARATOR_STR)
    );
    if let Some(base) = base_dir {
        let candidate = base.join(&rel);
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    let mut parts = imp.path.split('.');
    if let Some(pkg_name) = parts.next() {
        if let Some(root_dir) = lookup_package_root(package_roots, pkg_name) {
            let rest: Vec<&str> = parts.collect();
            if rest.is_empty() {
                let candidates = [
                    root_dir.join("lib.ul"),
                    root_dir.join(format!("{}.ul", pkg_name)),
                    root_dir.join(format!("{}.ul", pkg_name.replace('_', "-"))),
                    root_dir.join("src").join("lib.ul"),
                ];
                for cand in candidates {
                    if cand.is_file() {
                        return Some(cand);
                    }
                }
            } else {
                let mut sub_rel = PathBuf::new();
                for (idx, seg) in rest.iter().enumerate() {
                    if idx + 1 == rest.len() {
                        sub_rel.push(format!("{}.ul", seg));
                    } else {
                        sub_rel.push(seg);
                    }
                }
                let candidates = [root_dir.join(&sub_rel), root_dir.join("src").join(&sub_rel)];
                for cand in candidates {
                    if cand.is_file() {
                        return Some(cand);
                    }
                }
            }
        }
    }

    if let Some(stdlib) = stdlib_dir {
        let candidate = stdlib.join(&rel);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn find_decl_span(prog: &Program, word: &str) -> Option<Span> {
    if word == "_" {
        return None;
    }
    for decl in &prog.declarations {
        let matched_span = match decl {
            Declaration::Const(c) if c.name == word => Some(c.span),
            Declaration::Function(f) if f.name == word => Some(f.span),
            Declaration::Struct(s) if s.name == word => Some(s.span),
            Declaration::Enum(e) if e.name == word => Some(e.span),
            Declaration::Trait(t) if t.name == word => Some(t.span),
            Declaration::Actor(a) if a.name == word => Some(a.span),
            _ => None,
        };
        if matched_span.is_some() {
            return matched_span;
        }
    }
    // Check local bindings (including `let (a, b) = ...` tuple destructuring).
    for body in iter_function_bodies(prog) {
        let mut env = HashMap::new();
        let mut bindings = Vec::new();
        collect_local_bindings(body, &mut env, &mut bindings);
        if let Some(b) = bindings.into_iter().find(|b| b.name == word) {
            return Some(b.span);
        }
    }
    None
}

struct LocalBinding {
    name: String,
    ty: Option<Type>,
    mutable: bool,
    is_tuple_destructure: bool,
    span: Span,
}

fn iter_function_bodies(prog: &Program) -> Vec<&[Statement]> {
    let mut bodies = Vec::new();
    for decl in &prog.declarations {
        match decl {
            Declaration::Function(f) => bodies.push(f.body.as_slice()),
            Declaration::Impl(imp) => {
                for m in &imp.methods {
                    bodies.push(m.body.as_slice());
                }
            }
            Declaration::Actor(a) => {
                for m in &a.methods {
                    bodies.push(m.body.as_slice());
                }
            }
            _ => {}
        }
    }
    bodies
}

fn infer_expr_type(expr: &Expression, env: &HashMap<String, Type>) -> Option<Type> {
    match &expr.kind {
        ExprKind::Literal(Literal::Int(_)) => Some(Type::I32),
        ExprKind::Literal(Literal::Float(_)) => Some(Type::F64),
        ExprKind::Literal(Literal::Bool(_)) => Some(Type::Bool),
        ExprKind::Literal(Literal::Char(_)) => Some(Type::Char),
        ExprKind::Literal(Literal::Str(_)) => Some(Type::Str),
        ExprKind::Literal(Literal::Null) => Some(Type::Ptr),
        ExprKind::FormatString { .. } => Some(Type::OwnedStr),
        ExprKind::Ident(name) => env.get(name).cloned(),
        ExprKind::Cast { ty, .. } => Some(ty.clone()),
        ExprKind::Tuple(elems) => {
            let elem_tys: Option<Vec<Type>> =
                elems.iter().map(|e| infer_expr_type(e, env)).collect();
            elem_tys.map(Type::Tuple)
        }
        ExprKind::TupleIndex { receiver, index } => {
            if let Some(Type::Tuple(elems)) = infer_expr_type(receiver, env) {
                elems.get(*index).cloned()
            } else {
                None
            }
        }
        ExprKind::If { then_expr, .. } => infer_expr_type(then_expr, env),
        ExprKind::Block { tail, .. } => infer_expr_type(tail, env),
        _ => None,
    }
}

fn collect_tuple_pattern_bindings(
    patterns: &[TuplePattern],
    tuple_ty: Option<&Type>,
    span: Span,
    env: &mut HashMap<String, Type>,
    out: &mut Vec<LocalBinding>,
) {
    let elem_tys = match tuple_ty {
        Some(Type::Tuple(elems)) => Some(elems.as_slice()),
        _ => None,
    };
    for (idx, pat) in patterns.iter().enumerate() {
        let elem_ty = elem_tys.and_then(|elems| elems.get(idx));
        match pat {
            TuplePattern::Ident { name, mutable } => {
                if name == "_" {
                    continue;
                }
                if let Some(t) = elem_ty {
                    env.insert(name.clone(), t.clone());
                }
                out.push(LocalBinding {
                    name: name.clone(),
                    ty: elem_ty.cloned(),
                    mutable: *mutable,
                    is_tuple_destructure: true,
                    span,
                });
            }
            TuplePattern::Wildcard => {}
            TuplePattern::Tuple(nested) => {
                collect_tuple_pattern_bindings(nested, elem_ty, span, env, out);
            }
        }
    }
}

fn collect_match_pattern_bindings(
    pattern: &MatchPattern,
    ty: Option<&Type>,
    span: Span,
    env: &mut HashMap<String, Type>,
    out: &mut Vec<LocalBinding>,
) {
    match pattern {
        MatchPattern::Tuple(elems) => {
            let elem_tys = match ty {
                Some(Type::Tuple(ts)) => Some(ts.as_slice()),
                _ => None,
            };
            for (idx, elem) in elems.iter().enumerate() {
                let elem_ty = elem_tys.and_then(|ts| ts.get(idx));
                collect_match_pattern_bindings(elem, elem_ty, span, env, out);
            }
        }
        MatchPattern::Ident(name) => {
            if name == "_" {
                return;
            }
            if let Some(t) = ty {
                env.insert(name.clone(), t.clone());
            }
            out.push(LocalBinding {
                name: name.clone(),
                ty: ty.cloned(),
                mutable: false,
                is_tuple_destructure: false,
                span,
            });
        }
        MatchPattern::Variant {
            binding: Some(name),
            ..
        } => {
            if name != "_" {
                out.push(LocalBinding {
                    name: name.clone(),
                    ty: None,
                    mutable: false,
                    is_tuple_destructure: false,
                    span,
                });
            }
        }
        MatchPattern::Variant { binding: None, .. }
        | MatchPattern::Literal(_)
        | MatchPattern::Wildcard => {}
    }
}

fn collect_local_bindings_in_expr(
    expr: &Expression,
    env: &mut HashMap<String, Type>,
    out: &mut Vec<LocalBinding>,
) {
    match &expr.kind {
        ExprKind::Tuple(elems) => {
            for e in elems {
                collect_local_bindings_in_expr(e, env, out);
            }
        }
        ExprKind::TupleIndex { receiver, .. } => {
            collect_local_bindings_in_expr(receiver, env, out);
        }
        ExprKind::FormatString { parts } => {
            for part in parts {
                if let FormatPart::Expr(e) = part {
                    collect_local_bindings_in_expr(e, env, out);
                }
            }
        }
        ExprKind::Binary { left, right, .. } => {
            collect_local_bindings_in_expr(left, env, out);
            collect_local_bindings_in_expr(right, env, out);
        }
        ExprKind::Unary { operand, .. } | ExprKind::Borrow { operand, .. } => {
            collect_local_bindings_in_expr(operand, env, out);
        }
        ExprKind::Call { args, .. } => {
            for a in args {
                collect_local_bindings_in_expr(a, env, out);
            }
        }
        ExprKind::CallExpr { callee, args } => {
            collect_local_bindings_in_expr(callee, env, out);
            for a in args {
                collect_local_bindings_in_expr(a, env, out);
            }
        }
        ExprKind::Closure { body, .. } => {
            collect_local_bindings_in_expr(body, env, out);
        }
        ExprKind::MethodCall { receiver, args, .. } => {
            collect_local_bindings_in_expr(receiver, env, out);
            for a in args {
                collect_local_bindings_in_expr(a, env, out);
            }
        }
        ExprKind::FieldAccess { receiver, .. } => {
            collect_local_bindings_in_expr(receiver, env, out);
        }
        ExprKind::Index { target, index } => {
            collect_local_bindings_in_expr(target, env, out);
            collect_local_bindings_in_expr(index, env, out);
        }
        ExprKind::StructInit { fields, .. } => {
            for (_, v) in fields {
                collect_local_bindings_in_expr(v, env, out);
            }
        }
        ExprKind::EnumInit {
            payload: Some(p), ..
        } => {
            collect_local_bindings_in_expr(p, env, out);
        }
        ExprKind::Await(inner) | ExprKind::Try(inner) => {
            collect_local_bindings_in_expr(inner, env, out);
        }
        ExprKind::Cast { expr: inner, .. } => {
            collect_local_bindings_in_expr(inner, env, out);
        }
        ExprKind::Match { scrutinee, arms } => {
            collect_local_bindings_in_expr(scrutinee, env, out);
            let scrut_ty = infer_expr_type(scrutinee, env);
            for arm in arms {
                collect_match_pattern_bindings(
                    &arm.pattern,
                    scrut_ty.as_ref(),
                    arm.span,
                    env,
                    out,
                );
                if let Some(g) = &arm.guard {
                    collect_local_bindings_in_expr(g, env, out);
                }
                collect_local_bindings_in_expr(&arm.value, env, out);
            }
        }
        ExprKind::If {
            condition,
            then_expr,
            else_expr,
        } => {
            collect_local_bindings_in_expr(condition, env, out);
            collect_local_bindings_in_expr(then_expr, env, out);
            collect_local_bindings_in_expr(else_expr, env, out);
        }
        ExprKind::Block { stmts, tail } => {
            collect_local_bindings(stmts, env, out);
            collect_local_bindings_in_expr(tail, env, out);
        }
        ExprKind::Literal(_)
        | ExprKind::Ident(_)
        | ExprKind::SelfValue
        | ExprKind::Spawn { .. }
        | ExprKind::EnumInit { payload: None, .. } => {}
    }
}

fn collect_local_bindings(
    stmts: &[Statement],
    env: &mut HashMap<String, Type>,
    out: &mut Vec<LocalBinding>,
) {
    for stmt in stmts {
        match &stmt.kind {
            StmtKind::Let {
                name,
                mutable,
                ty,
                value,
            } => {
                collect_local_bindings_in_expr(value, env, out);
                if name != "_" {
                    let resolved = ty.clone().or_else(|| infer_expr_type(value, env));
                    if let Some(ref t) = resolved {
                        env.insert(name.clone(), t.clone());
                    }
                    out.push(LocalBinding {
                        name: name.clone(),
                        ty: resolved,
                        mutable: *mutable,
                        is_tuple_destructure: false,
                        span: stmt.span,
                    });
                }
            }
            StmtKind::LetTuple {
                bindings,
                ty,
                value,
            } => {
                collect_local_bindings_in_expr(value, env, out);
                let resolved_ty = ty.clone().or_else(|| infer_expr_type(value, env));
                collect_tuple_pattern_bindings(
                    bindings,
                    resolved_ty.as_ref(),
                    stmt.span,
                    env,
                    out,
                );
            }
            StmtKind::Assign { target, value } => {
                collect_local_bindings_in_expr(target, env, out);
                collect_local_bindings_in_expr(value, env, out);
            }
            StmtKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                collect_local_bindings_in_expr(condition, env, out);
                collect_local_bindings(then_branch, env, out);
                if let Some(eb) = else_branch {
                    collect_local_bindings(eb, env, out);
                }
            }
            StmtKind::Match { scrutinee, arms } => {
                collect_local_bindings_in_expr(scrutinee, env, out);
                let scrut_ty = infer_expr_type(scrutinee, env);
                for arm in arms {
                    collect_match_pattern_bindings(
                        &arm.pattern,
                        scrut_ty.as_ref(),
                        arm.span,
                        env,
                        out,
                    );
                    if let Some(g) = &arm.guard {
                        collect_local_bindings_in_expr(g, env, out);
                    }
                    collect_local_bindings(&arm.body, env, out);
                }
            }
            StmtKind::While { condition, body } => {
                collect_local_bindings_in_expr(condition, env, out);
                collect_local_bindings(body, env, out);
            }
            StmtKind::ForRange {
                start, end, body, ..
            } => {
                collect_local_bindings_in_expr(start, env, out);
                collect_local_bindings_in_expr(end, env, out);
                collect_local_bindings(body, env, out);
            }
            StmtKind::ForEach { iterable, body, .. } => {
                collect_local_bindings_in_expr(iterable, env, out);
                collect_local_bindings(body, env, out);
            }
            StmtKind::Return(Some(expr)) | StmtKind::Expr(expr) => {
                collect_local_bindings_in_expr(expr, env, out);
            }
            StmtKind::Unsafe(inner) => {
                collect_local_bindings(inner, env, out);
            }
            StmtKind::Return(None) | StmtKind::Break | StmtKind::Continue => {}
        }
    }
}

#[allow(dead_code)]
fn collect_expr_ident_refs(expr: &Expression, out: &mut Vec<(String, Span)>) {
    match &expr.kind {
        ExprKind::Ident(name) => out.push((name.clone(), expr.span)),
        ExprKind::Tuple(elems) => {
            for e in elems {
                collect_expr_ident_refs(e, out);
            }
        }
        ExprKind::TupleIndex { receiver, .. } => collect_expr_ident_refs(receiver, out),
        ExprKind::FormatString { parts } => {
            for part in parts {
                if let FormatPart::Expr(e) = part {
                    collect_expr_ident_refs(e, out);
                }
            }
        }
        ExprKind::Binary { left, right, .. } => {
            collect_expr_ident_refs(left, out);
            collect_expr_ident_refs(right, out);
        }
        ExprKind::Unary { operand, .. } | ExprKind::Borrow { operand, .. } => {
            collect_expr_ident_refs(operand, out);
        }
        ExprKind::Call { args, .. } => {
            for a in args {
                collect_expr_ident_refs(a, out);
            }
        }
        ExprKind::CallExpr { callee, args } => {
            collect_expr_ident_refs(callee, out);
            for a in args {
                collect_expr_ident_refs(a, out);
            }
        }
        ExprKind::Closure { body, .. } => collect_expr_ident_refs(body, out),
        ExprKind::MethodCall { receiver, args, .. } => {
            collect_expr_ident_refs(receiver, out);
            for a in args {
                collect_expr_ident_refs(a, out);
            }
        }
        ExprKind::FieldAccess { receiver, .. } => collect_expr_ident_refs(receiver, out),
        ExprKind::Index { target, index } => {
            collect_expr_ident_refs(target, out);
            collect_expr_ident_refs(index, out);
        }
        ExprKind::StructInit { fields, .. } => {
            for (_, v) in fields {
                collect_expr_ident_refs(v, out);
            }
        }
        ExprKind::EnumInit {
            payload: Some(p), ..
        } => collect_expr_ident_refs(p, out),
        ExprKind::Await(inner) | ExprKind::Try(inner) => collect_expr_ident_refs(inner, out),
        ExprKind::Cast { expr: inner, .. } => collect_expr_ident_refs(inner, out),
        ExprKind::Match { scrutinee, arms } => {
            collect_expr_ident_refs(scrutinee, out);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    collect_expr_ident_refs(g, out);
                }
                collect_expr_ident_refs(&arm.value, out);
            }
        }
        ExprKind::If {
            condition,
            then_expr,
            else_expr,
        } => {
            collect_expr_ident_refs(condition, out);
            collect_expr_ident_refs(then_expr, out);
            collect_expr_ident_refs(else_expr, out);
        }
        ExprKind::Block { stmts, tail } => {
            for s in stmts {
                match &s.kind {
                    StmtKind::Let { value, .. } | StmtKind::LetTuple { value, .. } => {
                        collect_expr_ident_refs(value, out);
                    }
                    StmtKind::Assign { target, value } => {
                        collect_expr_ident_refs(target, out);
                        collect_expr_ident_refs(value, out);
                    }
                    StmtKind::Expr(e) | StmtKind::Return(Some(e)) => {
                        collect_expr_ident_refs(e, out);
                    }
                    _ => {}
                }
            }
            collect_expr_ident_refs(tail, out);
        }
        ExprKind::Literal(_)
        | ExprKind::SelfValue
        | ExprKind::Spawn { .. }
        | ExprKind::EnumInit { payload: None, .. } => {}
    }
}

fn push_program_completions(
    prog: &Program,
    source_label: Option<&str>,
    items: &mut Vec<CompletionItem>,
    seen: &mut HashSet<String>,
) {
    for decl in &prog.declarations {
        match decl {
            Declaration::Const(c) => {
                if seen.insert(c.name.clone()) {
                    let detail = match source_label {
                        Some(src) => format!("const {}: {} (from {})", c.name, c.ty, src),
                        None => format!("const {}: {}", c.name, c.ty),
                    };
                    items.push(CompletionItem {
                        label: c.name.clone(),
                        kind: Some(CompletionItemKind::CONSTANT),
                        detail: Some(detail),
                        ..Default::default()
                    });
                }
            }
            Declaration::Function(f) => {
                if seen.insert(f.name.clone()) {
                    let sig = format_fn_sig(f);
                    let detail = match source_label {
                        Some(src) => format!("{} (from {})", sig, src),
                        None => sig,
                    };
                    items.push(CompletionItem {
                        label: f.name.clone(),
                        kind: Some(CompletionItemKind::FUNCTION),
                        detail: Some(detail),
                        ..Default::default()
                    });
                }
            }
            Declaration::Struct(s) => {
                if seen.insert(s.name.clone()) {
                    items.push(CompletionItem {
                        label: s.name.clone(),
                        kind: Some(CompletionItemKind::STRUCT),
                        detail: source_label.map(|src| format!("from {}", src)),
                        ..Default::default()
                    });
                }
            }
            Declaration::Enum(e) => {
                if seen.insert(e.name.clone()) {
                    items.push(CompletionItem {
                        label: e.name.clone(),
                        kind: Some(CompletionItemKind::ENUM),
                        detail: source_label.map(|src| format!("from {}", src)),
                        ..Default::default()
                    });
                }
            }
            Declaration::Trait(t) => {
                if seen.insert(t.name.clone()) {
                    items.push(CompletionItem {
                        label: t.name.clone(),
                        kind: Some(CompletionItemKind::INTERFACE),
                        detail: source_label.map(|src| format!("from {}", src)),
                        ..Default::default()
                    });
                }
            }
            Declaration::Actor(a) => {
                if seen.insert(a.name.clone()) {
                    items.push(CompletionItem {
                        label: a.name.clone(),
                        kind: Some(CompletionItemKind::CLASS),
                        detail: source_label.map(|src| format!("from {}", src)),
                        ..Default::default()
                    });
                }
            }
            _ => {}
        }
    }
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

fn hover_in_program(prog: &Program, word: &str) -> Option<String> {
    for decl in &prog.declarations {
        match decl {
            Declaration::Const(c) if c.name == word => {
                let vis = if c.is_pub { "pub " } else { "" };
                return Some(format!("```u\n{}const {}: {}\n```", vis, c.name, c.ty));
            }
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
    if word != "_" {
        for body in iter_function_bodies(prog) {
            let mut env = HashMap::new();
            let mut bindings = Vec::new();
            collect_local_bindings(body, &mut env, &mut bindings);
            if let Some(b) = bindings.into_iter().find(|b| b.name == word) {
                let kw = if b.mutable { "var" } else { "let" };
                return match b.ty {
                    Some(t) => Some(format!("```u\n{} {}: {}\n```", kw, b.name, t)),
                    None => Some(format!("```u\n{} {}\n```", kw, b.name)),
                };
            }
        }
    }
    None
}

fn hover_for_word(text: &str, word: &str) -> Option<String> {
    if let Some(prog) = parse_lenient(text) {
        if let Some(doc) = hover_in_program(&prog, word) {
            return Some(doc);
        }
    }

    let builtin = match word {
        "String" => "Owned UTF-8 heap string (`Move`, automatically dropped at scope exit).",
        "Box" => "Owned heap allocation `Box<T>` (`Move`, automatically dropped).",
        "Vec" => "Owned growable array `Vec<T>` (`Move`, bounds-checked indexing `v[i]`).",
        "HashMap" => "Owned hash map `HashMap<K, V>` (`Move`, automatically drops keys & values).",
        "Future" => "Owned handle `Future<T>` to a concurrent `async` task (`Move`; resolved with `await`, auto-joined & dropped if unawaited).",
        "Option" => "Generic optional value `Option<T>` (`Some(T)` | `None`) from `std.option`.",
        "Result" => "Generic fallible value `Result<T, E>` (`Ok(T)` | `Err(E)`) from `std.result`.",
        "i8" => "8-bit signed integer (`Copy`).",
        "i16" => "16-bit signed integer (`Copy`).",
        "i32" => "32-bit signed integer (`Copy`).",
        "i64" => "64-bit signed integer (`Copy`).",
        "u8" => "8-bit unsigned integer (`Copy`).",
        "u16" => "16-bit unsigned integer (`Copy`).",
        "u32" => "32-bit unsigned integer (`Copy`).",
        "usize" => "Pointer-sized unsigned integer (`Copy`).",
        "f32" => "32-bit IEEE-754 floating-point number (`Copy`).",
        "f64" => "64-bit IEEE-754 floating-point number (`Copy`).",
        "bool" => "Boolean `true` / `false` (`Copy`).",
        "str" => "Borrowed string slice (`Copy`).",
        "ptr" => "Raw C pointer for `unsafe` FFI (`Copy`).",
        "drop" => "`fn drop(value: T)` — explicitly consumes and frees an owned value.",
        "float_to_string" => "`fn float_to_string(v: f64) -> String` — converts an `f64` value to an owned `String`.",
        "str_parse_f64" => "`fn str_parse_f64(s: &String) -> f64` — parses a `String` as `f64` (check `io_last_ok()`).",
        "str_parse_float" => "`fn str_parse_float(s: &String) -> Result<f64, String>` — parses a `String` as `f64` returning a `Result` (`std.str`).",
        "str_replace" => "`fn str_replace(s: &String, from: &String, to: &String) -> String` — replaces all occurrences of `from` with `to`.",
        "str_replace_all" => "`fn str_replace_all(s: &String, from: &String, to: &String) -> String` — replaces all occurrences of `from` with `to` (`std.str`).",
        "str_to_upper" => "`fn str_to_upper(s: &String) -> String` — converts an ASCII string to uppercase.",
        "str_to_uppercase" => "`fn str_to_uppercase(s: &String) -> String` — converts an ASCII string to uppercase (`std.str`).",
        "str_to_lower" => "`fn str_to_lower(s: &String) -> String` — converts an ASCII string to lowercase.",
        "str_to_lowercase" => "`fn str_to_lowercase(s: &String) -> String` — converts an ASCII string to lowercase (`std.str`).",
        "str_byte_at" => "`fn str_byte_at(s: &String, idx: i64) -> i64` — returns the byte value at byte index `idx` (or `-1` if out of bounds).",
        "str_utf8_len" => "`fn str_utf8_len(s: &String) -> i64` — returns the number of UTF-8 Unicode scalar values in `s`.",
        "keys" => "`HashMap<K, V>.keys(&self) -> Vec<K>` — returns a `Vec` containing the keys of the map.",
        "entries" => "`HashMap<K, V>.entries(&self) -> Vec<(K, V)>` — returns a `Vec` of `(key, value)` pairs from the map.",
        "dyn" => "Contextual trait object modifier for dynamic dispatch (e.g. `&dyn Trait`, `&mut dyn Trait`).",
        "macro_rules" => "Declares a declarative macro (`macro_rules! name { ($x:expr) => { ... }; }`). Fragment specifiers: `expr`, `ident`, `lit`, `ty`, `tt`.",
        "async" => "Marks a function as asynchronous; calling an `async fn` spawns concurrent work and returns `Future<T>`.",
        "await" => "Consumes a `Future<T>`, waits for the async task to complete, and yields `T`.",
        "const" => "Declares a compile-time constant item (`const NAME: Type = expr;`).",
        "pub" => "Marks a declaration (function, const, type, enum, trait, actor) as publicly visible across modules.",
        "match" => "Exhaustive pattern matching expression/statement over enums, literals, and bindings.",
        "unsafe" => "Marks a block permitted to call `extern` FFI functions or manipulate raw `ptr` values.",
        "extern" => "Declares foreign functions (e.g. `extern \"C\" { ... }`) for C ABI interoperability.",
        "actor" => "Declares an isolated concurrent actor with encapsulated state and message handlers.",
        "spawn" => "Instantiates and starts a new actor instance asynchronously.",
        "cfg" => "Conditional compilation attribute (`#[cfg(feature = \"...\")]`, `#[cfg(target_os = \"...\")]`, `#[cfg(windows)]`, etc.).",
        _ => return None,
    };
    Some(builtin.to_string())
}

#[allow(deprecated)]
fn collect_document_symbols(text: &str, prog: &Program) -> Vec<DocumentSymbol> {
    let mut syms = Vec::new();
    for decl in &prog.declarations {
        match decl {
            Declaration::Const(c) => {
                let range = span_to_lsp_range(text, c.span);
                syms.push(DocumentSymbol {
                    name: c.name.clone(),
                    detail: Some(format!("const {}: {}", c.name, c.ty)),
                    kind: SymbolKind::CONSTANT,
                    tags: None,
                    deprecated: None,
                    range,
                    selection_range: range,
                    children: None,
                });
            }
            Declaration::Function(f) => {
                let range = span_to_lsp_range(text, f.span);
                let mut env = HashMap::new();
                let mut bindings = Vec::new();
                collect_local_bindings(&f.body, &mut env, &mut bindings);
                let children: Vec<DocumentSymbol> = bindings
                    .into_iter()
                    .filter(|b| b.is_tuple_destructure && b.name != "_")
                    .map(|b| {
                        let b_range = span_to_lsp_range(text, b.span);
                        let kw = if b.mutable { "var" } else { "let" };
                        let detail = match b.ty {
                            Some(t) => Some(format!("{} {}: {}", kw, b.name, t)),
                            None => Some(format!("{} {}", kw, b.name)),
                        };
                        DocumentSymbol {
                            name: b.name,
                            detail,
                            kind: SymbolKind::VARIABLE,
                            tags: None,
                            deprecated: None,
                            range: b_range,
                            selection_range: b_range,
                            children: None,
                        }
                    })
                    .collect();
                syms.push(DocumentSymbol {
                    name: f.name.clone(),
                    detail: Some(format_fn_sig(f)),
                    kind: SymbolKind::FUNCTION,
                    tags: None,
                    deprecated: None,
                    range,
                    selection_range: range,
                    children: if children.is_empty() {
                        None
                    } else {
                        Some(children)
                    },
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

fn utf16_pos_to_byte_offset(text: &str, pos: Position) -> Option<usize> {
    let mut cur_line = 0u32;
    let mut cur_utf16 = 0u32;

    for (idx, ch) in text.char_indices() {
        if cur_line == pos.line {
            if cur_utf16 >= pos.character {
                return Some(idx);
            }
            if ch == '\n' {
                return Some(idx);
            }
            cur_utf16 += ch.len_utf16() as u32;
        } else if ch == '\n' {
            cur_line += 1;
        }
    }

    if cur_line == pos.line {
        Some(text.len())
    } else {
        None
    }
}

fn extract_fstr_ident_tokens(text: &str, fstr_span: Span) -> Vec<(String, Span)> {
    let mut out = Vec::new();
    let Some(raw) = text.get(fstr_span.start..fstr_span.end) else {
        return out;
    };
    if !raw.starts_with("f\"") || !raw.ends_with('"') || raw.len() < 3 {
        return out;
    }
    let body_start = fstr_span.start + 2;
    let body_end = fstr_span.end - 1;
    let body = &text[body_start..body_end];
    let bytes = body.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' {
            i += 2;
            continue;
        }
        if b == b'{' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'{' {
                i += 2;
                continue;
            }
            let expr_start = i + 1;
            i += 1;
            let mut depth = 1usize;
            let mut in_str = false;
            let mut escaped = false;
            while i < bytes.len() && depth > 0 {
                let c = bytes[i];
                if in_str {
                    if escaped {
                        escaped = false;
                    } else if c == b'\\' {
                        escaped = true;
                    } else if c == b'"' {
                        in_str = false;
                    }
                } else {
                    match c {
                        b'"' => in_str = true,
                        b'{' => depth += 1,
                        b'}' => {
                            depth -= 1;
                            if depth == 0 {
                                let expr_end = i;
                                let abs_start = body_start + expr_start;
                                let inner = &body[expr_start..expr_end];
                                if let Ok(inner_tokens) = Lexer::new(inner).tokenize() {
                                    for tok in inner_tokens {
                                        if let TokenKind::Ident(name) = tok.kind {
                                            if name != "_" {
                                                let s = abs_start + tok.span.start;
                                                let e = abs_start + tok.span.end;
                                                out.push((
                                                    name,
                                                    Span::new(s, e, fstr_span.line, fstr_span.column),
                                                ));
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
                i += 1;
            }
            continue;
        }
        if b == b'}' && i + 1 < bytes.len() && bytes[i + 1] == b'}' {
            i += 2;
            continue;
        }
        i += 1;
    }
    out
}

fn collect_renameable_ident_tokens(text: &str) -> Option<Vec<(String, Span)>> {
    let tokens = Lexer::new(text).tokenize().ok()?;
    let mut out = Vec::new();
    for tok in tokens {
        match tok.kind {
            TokenKind::Ident(name) => {
                if name != "_" {
                    out.push((name, tok.span));
                }
            }
            TokenKind::FStr(_) => {
                out.extend(extract_fstr_ident_tokens(text, tok.span));
            }
            _ => {}
        }
    }
    Some(out)
}

fn ident_token_at_position(text: &str, pos: Position) -> Option<(String, Span)> {
    let byte_offset = utf16_pos_to_byte_offset(text, pos)?;
    let idents = collect_renameable_ident_tokens(text)?;

    for (name, span) in &idents {
        if byte_offset >= span.start && byte_offset < span.end {
            return Some((name.clone(), *span));
        }
    }
    for (name, span) in &idents {
        if byte_offset == span.end {
            return Some((name.clone(), *span));
        }
    }
    None
}

fn is_valid_u_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return false;
    }
    !matches!(
        name,
        "fn" | "let"
            | "var"
            | "const"
            | "pub"
            | "mut"
            | "if"
            | "else"
            | "while"
            | "for"
            | "in"
            | "return"
            | "break"
            | "continue"
            | "true"
            | "false"
            | "null"
            | "nil"
            | "type"
            | "struct"
            | "enum"
            | "match"
            | "trait"
            | "impl"
            | "actor"
            | "spawn"
            | "async"
            | "await"
            | "extern"
            | "unsafe"
            | "ui"
            | "import"
            | "self"
    )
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

fn edit_span_to_lsp_range(text: &str, span: Span) -> Range {
    let start = byte_offset_to_utf16_pos(text, span.start);
    let end = byte_offset_to_utf16_pos(text, span.end.max(span.start));
    Range::new(start, end)
}

fn ranges_intersect(a: Range, b: Range) -> bool {
    let pos_le = |p1: Position, p2: Position| (p1.line, p1.character) <= (p2.line, p2.character);
    pos_le(a.start, b.end) && pos_le(b.start, a.end)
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

const STDLIB_MODULES: &[(&str, &str)] = &[
    ("core", "Core assertions and panic helpers"),
    ("math", "Math utilities (abs, min, max, clamp, pow, gcd, lcm)"),
    ("str", "String utilities (trim, split, replace, parse_i64, case conversion)"),
    ("collections", "Collection helpers for Vec and HashMap"),
    ("option", "Generic Option<T> enum and unwrap/map helpers"),
    ("result", "Generic Result<T, E> enum and error-handling helpers"),
    ("fs", "File system operations (read, write, append, remove, exists)"),
    ("io", "Standard I/O helpers (read_line, eprint)"),
    ("env", "Environment variable access (env_var, env_set)"),
    ("time", "Time and sleep utilities (now_ms, sleep_ms, elapsed_ms)"),
    ("process", "Process arguments, exit codes, and command execution"),
    ("json", "JSON AST/DOM parser, escaping, and serialization helpers"),
    ("net", "Portable TCP networking (TcpListener, TcpStream)"),
    ("http", "Pure-U HTTP/1.1 client and server utilities built on std.net"),
    ("bytes", "Binary buffer, endianness, Hex, Base64, and percent-encoding utilities"),
    ("crypto", "Pure-U SHA-256, SHA-512, HMAC-SHA256, PBKDF2, and constant-time comparison"),
    ("log", "Structured stderr logging with ISO-8601 UTC timestamps and levels"),
    ("regex", "Regular expression pattern matching, searching, and replacement"),
    ("kv", "Key-value store utilities"),
    ("aead", "Pure-U ChaCha20-Poly1305 and AES-256-GCM authenticated encryption"),
    ("ed25519", "Pure-U Ed25519 (RFC 8032) digital signatures"),
    ("sync", "User concurrency primitives (Mutex, RwLock, AtomicI64, typed channels)"),
];

fn line_prefix_at_utf16_position(text: &str, pos: Position) -> Option<&str> {
    let line_str = text.split('\n').nth(pos.line as usize)?;
    let line_str = line_str.strip_suffix('\r').unwrap_or(line_str);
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
    Some(&line_str[..byte_idx])
}

fn is_stdlib_import_context(line_prefix: &str) -> bool {
    let trimmed = line_prefix.trim_start();
    let Some(rest) = trimmed.strip_prefix("import") else {
        return false;
    };
    if !rest.starts_with(char::is_whitespace) {
        return false;
    }
    let after_import = rest.trim_start();
    let Some(partial_mod) = after_import.strip_prefix("std.") else {
        return false;
    };
    partial_mod
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn stdlib_import_completions() -> Vec<CompletionItem> {
    STDLIB_MODULES
        .iter()
        .map(|(name, detail)| CompletionItem {
            label: (*name).to_string(),
            kind: Some(CompletionItemKind::MODULE),
            detail: Some((*detail).to_string()),
            ..Default::default()
        })
        .collect()
}

fn extract_dot_receiver_ident(line_prefix: &str) -> Option<&str> {
    let dot_idx = line_prefix.rfind('.')?;
    let after_dot = &line_prefix[dot_idx + 1..];
    if !after_dot.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let before_dot = &line_prefix[..dot_idx];
    if before_dot.ends_with('.') {
        return None;
    }
    let ident_start = before_dot
        .char_indices()
        .rev()
        .take_while(|(_, c)| c.is_ascii_alphanumeric() || *c == '_')
        .last()
        .map(|(idx, _)| idx)?;
    let ident = &before_dot[ident_start..];
    let first = ident.chars().next()?;
    if first.is_ascii_digit() || !is_valid_u_identifier(ident) {
        return None;
    }
    Some(ident)
}

fn parse_lenient_for_completion(text: &str, pos: Position) -> Option<Program> {
    if let Some(prog) = parse_lenient(text) {
        return Some(prog);
    }

    let lines: Vec<&str> = text.split('\n').collect();
    let line_idx = pos.line as usize;
    if line_idx >= lines.len() {
        return None;
    }

    // Attempt 1: remove the trailing `.` (and any partial digits) right before the cursor.
    if let Some(prefix) = line_prefix_at_utf16_position(text, pos) {
        if let Some(dot_col) = prefix.rfind('.') {
            let line = lines[line_idx];
            let line_start = text
                .split('\n')
                .take(line_idx)
                .map(|l| l.len() + 1)
                .sum::<usize>();
            let dot_abs = line_start + dot_col;
            let cursor_abs = line_start + prefix.len().min(line.len());
            if dot_abs < cursor_abs && cursor_abs <= text.len() {
                let mut patched = String::with_capacity(text.len());
                patched.push_str(&text[..dot_abs]);
                patched.push_str(&text[cursor_abs..]);
                if let Some(prog) = parse_lenient(&patched) {
                    return Some(prog);
                }
            }
        }
    }

    // Attempt 2: blank out the cursor line while preserving line count and earlier bindings.
    let mut patched_lines = lines;
    patched_lines[line_idx] = "";
    let patched = patched_lines.join("\n");
    if let Some(prog) = parse_lenient(&patched) {
        return Some(prog);
    }

    // Attempt 3: blank out any incomplete lines ending with `.`.
    for line in &mut patched_lines {
        if line.trim_end().ends_with('.') {
            *line = "";
        }
    }
    parse_lenient(&patched_lines.join("\n"))
}

fn iter_functions_with_params<'a>(
    prog: &'a Program,
) -> Vec<(&'a [u_compiler::ast::Param], &'a [Statement], Span)> {
    let mut out = Vec::new();
    for decl in &prog.declarations {
        match decl {
            Declaration::Function(f) => out.push((f.params.as_slice(), f.body.as_slice(), f.span)),
            Declaration::Impl(imp) => {
                for m in &imp.methods {
                    out.push((m.params.as_slice(), m.body.as_slice(), m.span));
                }
            }
            Declaration::Actor(a) => {
                for m in &a.methods {
                    out.push((m.params.as_slice(), m.body.as_slice(), m.span));
                }
            }
            _ => {}
        }
    }
    out
}

fn tuple_index_completions(
    text: &str,
    pos: Position,
    line_prefix: &str,
) -> Option<Vec<CompletionItem>> {
    let ident = extract_dot_receiver_ident(line_prefix)?;
    let prog = parse_lenient_for_completion(text, pos)?;
    let funcs = iter_functions_with_params(&prog);
    if funcs.is_empty() {
        return None;
    }

    let cursor_offset = utf16_pos_to_byte_offset(text, pos).unwrap_or(0);
    // Prefer the most recent function starting at or before the cursor.
    let mut ordered: Vec<usize> = (0..funcs.len()).collect();
    ordered.sort_by_key(|&i| {
        let span = funcs[i].2;
        if span.start <= cursor_offset {
            (0usize, usize::MAX - span.start)
        } else {
            (1usize, span.start)
        }
    });

    for idx in ordered {
        let (params, body, _span) = funcs[idx];
        let mut env = HashMap::new();
        for p in params {
            env.insert(p.name.clone(), p.ty.clone());
        }
        let mut bindings = Vec::new();
        collect_local_bindings(body, &mut env, &mut bindings);

        if let Some(Type::Tuple(elems)) = env.get(ident) {
            let items = elems
                .iter()
                .enumerate()
                .map(|(i, elem_ty)| CompletionItem {
                    label: i.to_string(),
                    kind: Some(CompletionItemKind::FIELD),
                    detail: Some(format!("tuple field {}: {}", i, elem_ty)),
                    ..Default::default()
                })
                .collect();
            return Some(items);
        }
    }

    None
}

// ==================== References, Workspace Symbols, Signature Help, Inlay Hints & Semantic Tokens ====================

const MAX_WORKSPACE_SYMBOLS: usize = 200;

const SEMANTIC_TOKEN_TYPES: &[SemanticTokenType] = &[
    SemanticTokenType::KEYWORD,   // 0: keyword
    SemanticTokenType::FUNCTION,  // 1: function
    SemanticTokenType::TYPE,      // 2: type
    SemanticTokenType::PARAMETER, // 3: parameter
    SemanticTokenType::STRING,    // 4: string
    SemanticTokenType::NUMBER,    // 5: number
    SemanticTokenType::COMMENT,   // 6: comment
    SemanticTokenType::OPERATOR,  // 7: operator
    SemanticTokenType::MACRO,     // 8: macro
];

const ST_KEYWORD: u32 = 0;
const ST_FUNCTION: u32 = 1;
const ST_TYPE: u32 = 2;
const ST_PARAMETER: u32 = 3;
const ST_STRING: u32 = 4;
const ST_NUMBER: u32 = 5;
const ST_COMMENT: u32 = 6;
const ST_OPERATOR: u32 = 7;
const ST_MACRO: u32 = 8;

fn collect_decl_ident_spans(
    tokens: &[u_compiler::lexer::Token],
    target_name: &str,
) -> HashSet<(usize, usize)> {
    let mut out = HashSet::new();
    for (idx, tok) in tokens.iter().enumerate() {
        let TokenKind::Ident(name) = &tok.kind else {
            continue;
        };
        if name != target_name || idx == 0 {
            continue;
        }
        let is_decl = match &tokens[idx - 1].kind {
            TokenKind::Fn
            | TokenKind::Type
            | TokenKind::Struct
            | TokenKind::Enum
            | TokenKind::Trait
            | TokenKind::Actor
            | TokenKind::Const
            | TokenKind::Let
            | TokenKind::Var => true,
            TokenKind::Mut => {
                idx >= 2 && matches!(tokens[idx - 2].kind, TokenKind::Let | TokenKind::Var)
            }
            TokenKind::Bang => {
                idx >= 2
                    && matches!(&tokens[idx - 2].kind, TokenKind::Ident(k) if k == "macro_rules")
            }
            _ => false,
        };
        if is_decl {
            out.insert((tok.span.start, tok.span.end));
        }
    }
    out
}

#[allow(deprecated)]
fn push_workspace_symbol(
    out: &mut Vec<SymbolInformation>,
    query_lower: &str,
    name: &str,
    kind: SymbolKind,
    uri: &Url,
    text: &str,
    span: Span,
    container_name: Option<String>,
) {
    if out.len() >= MAX_WORKSPACE_SYMBOLS {
        return;
    }
    if !query_lower.is_empty() && !name.to_lowercase().contains(query_lower) {
        return;
    }
    out.push(SymbolInformation {
        name: name.to_string(),
        kind,
        tags: None,
        deprecated: None,
        location: Location {
            uri: uri.clone(),
            range: span_to_lsp_range(text, span),
        },
        container_name,
    });
}

fn collect_workspace_symbols_in_program(
    uri: &Url,
    text: &str,
    prog: &Program,
    query_lower: &str,
    out: &mut Vec<SymbolInformation>,
) {
    for decl in &prog.declarations {
        if out.len() >= MAX_WORKSPACE_SYMBOLS {
            return;
        }
        match decl {
            Declaration::Function(f) => {
                push_workspace_symbol(
                    out,
                    query_lower,
                    &f.name,
                    SymbolKind::FUNCTION,
                    uri,
                    text,
                    f.span,
                    None,
                );
            }
            Declaration::Struct(s) => {
                push_workspace_symbol(
                    out,
                    query_lower,
                    &s.name,
                    SymbolKind::STRUCT,
                    uri,
                    text,
                    s.span,
                    None,
                );
            }
            Declaration::Enum(e) => {
                push_workspace_symbol(
                    out,
                    query_lower,
                    &e.name,
                    SymbolKind::ENUM,
                    uri,
                    text,
                    e.span,
                    None,
                );
            }
            Declaration::Trait(t) => {
                push_workspace_symbol(
                    out,
                    query_lower,
                    &t.name,
                    SymbolKind::INTERFACE,
                    uri,
                    text,
                    t.span,
                    None,
                );
            }
            Declaration::Actor(a) => {
                push_workspace_symbol(
                    out,
                    query_lower,
                    &a.name,
                    SymbolKind::CLASS,
                    uri,
                    text,
                    a.span,
                    None,
                );
                for m in &a.methods {
                    push_workspace_symbol(
                        out,
                        query_lower,
                        &m.name,
                        SymbolKind::METHOD,
                        uri,
                        text,
                        m.span,
                        Some(a.name.clone()),
                    );
                }
            }
            Declaration::Impl(imp) => {
                for m in &imp.methods {
                    push_workspace_symbol(
                        out,
                        query_lower,
                        &m.name,
                        SymbolKind::METHOD,
                        uri,
                        text,
                        m.span,
                        Some(imp.target_type.clone()),
                    );
                }
            }
            Declaration::Const(c) => {
                push_workspace_symbol(
                    out,
                    query_lower,
                    &c.name,
                    SymbolKind::CONSTANT,
                    uri,
                    text,
                    c.span,
                    None,
                );
            }
            Declaration::ExternBlock(eb) => {
                for ef in &eb.functions {
                    push_workspace_symbol(
                        out,
                        query_lower,
                        &ef.name,
                        SymbolKind::FUNCTION,
                        uri,
                        text,
                        ef.span,
                        Some(format!("extern \"{}\"", eb.abi)),
                    );
                }
            }
            Declaration::Import(_) | Declaration::UiBlock(_) => {}
        }
    }
}

struct EnclosingCall {
    callee_name: String,
    is_method_call: bool,
    comma_count: u32,
}

struct CallScanFrame {
    open_ch: char,
    comma_count: u32,
    callee_name: Option<String>,
    is_method_call: bool,
}

fn find_enclosing_call(text: &str, cursor_offset: usize) -> Option<EnclosingCall> {
    let clamped = cursor_offset.min(text.len());
    let prefix = text.get(..clamped)?;
    let bytes = prefix.as_bytes();
    let mut stack: Vec<CallScanFrame> = Vec::new();
    let mut i = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        // Line comment
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // Nested block comment
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            let mut depth = 1usize;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        // String literal (including f-string)
        if b == b'"' {
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i += 2;
                } else if bytes[i] == b'"' {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        // Char literal
        if b == b'\'' {
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i += 2;
                } else if bytes[i] == b'\'' {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            continue;
        }

        match b {
            b'(' => {
                let (callee_name, is_method_call) = extract_callee_before_lparen(prefix, i);
                stack.push(CallScanFrame {
                    open_ch: '(',
                    comma_count: 0,
                    callee_name,
                    is_method_call,
                });
            }
            b'[' | b'{' => {
                stack.push(CallScanFrame {
                    open_ch: b as char,
                    comma_count: 0,
                    callee_name: None,
                    is_method_call: false,
                });
            }
            b',' => {
                if let Some(top) = stack.last_mut() {
                    top.comma_count += 1;
                }
            }
            b')' | b']' | b'}' => {
                let expected = match b {
                    b')' => '(',
                    b']' => '[',
                    _ => '{',
                };
                if let Some(pos) = stack.iter().rposition(|f| f.open_ch == expected) {
                    stack.truncate(pos);
                }
            }
            _ => {}
        }
        i += 1;
    }

    stack.into_iter().rev().find_map(|frame| {
        if frame.open_ch == '(' {
            frame.callee_name.map(|callee_name| EnclosingCall {
                callee_name,
                is_method_call: frame.is_method_call,
                comma_count: frame.comma_count,
            })
        } else {
            None
        }
    })
}

fn extract_callee_before_lparen(prefix: &str, lparen_byte: usize) -> (Option<String>, bool) {
    let before = prefix[..lparen_byte].trim_end();
    if before.is_empty() {
        return (None, false);
    }
    let bytes = before.as_bytes();
    let mut end = bytes.len();
    // Skip optional trailing `!` for macro invocations
    if end > 0 && bytes[end - 1] == b'!' {
        end -= 1;
    }
    let mut start = end;
    while start > 0 && (bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_') {
        start -= 1;
    }
    if start == end {
        return (None, false);
    }
    let name = &before[start..end];
    if name.as_bytes()[0].is_ascii_digit() || !is_valid_u_identifier(name) {
        return (None, false);
    }
    let before_name = before[..start].trim_end();
    let is_method_call = before_name.ends_with('.') && !before_name.ends_with("..");
    (Some(name.to_string()), is_method_call)
}

struct ResolvedSignature {
    info: SignatureInformation,
    params: Vec<String>,
}

fn build_signature_info(
    name: &str,
    param_labels: Vec<String>,
    return_type: &str,
    is_method: bool,
) -> ResolvedSignature {
    let prefix = if is_method {
        format!("fn .{}(", name)
    } else {
        format!("fn {}(", name)
    };
    let mut label = prefix;
    let mut parameters = Vec::with_capacity(param_labels.len());

    for (idx, param) in param_labels.iter().enumerate() {
        if idx > 0 {
            label.push_str(", ");
        }
        let start_u16 = label.encode_utf16().count() as u32;
        label.push_str(param);
        let end_u16 = label.encode_utf16().count() as u32;
        parameters.push(ParameterInformation {
            label: ParameterLabel::LabelOffsets([start_u16, end_u16]),
            documentation: None,
        });
    }
    label.push(')');
    if !return_type.is_empty() && return_type != "void" {
        label.push_str(" -> ");
        label.push_str(return_type);
    }

    ResolvedSignature {
        info: SignatureInformation {
            label,
            documentation: None,
            parameters: Some(parameters),
            active_parameter: None,
        },
        params: param_labels,
    }
}

fn format_params_for_sig(params: &[u_compiler::ast::Param], skip_self: bool) -> Vec<String> {
    params
        .iter()
        .filter(|p| !(skip_self && p.is_self))
        .map(|p| {
            if p.is_self {
                p.ty.to_string()
            } else {
                format!("{}: {}", p.name, p.ty)
            }
        })
        .collect()
}

fn find_signature_in_program(
    prog: &Program,
    callee: &str,
    is_method_call: bool,
) -> Option<ResolvedSignature> {
    if !is_method_call {
        for decl in &prog.declarations {
            match decl {
                Declaration::Function(f) if f.name == callee => {
                    let params = format_params_for_sig(&f.params, false);
                    return Some(build_signature_info(
                        &f.name,
                        params,
                        &f.return_type.to_string(),
                        false,
                    ));
                }
                Declaration::ExternBlock(eb) => {
                    if let Some(ef) = eb.functions.iter().find(|ef| ef.name == callee) {
                        let mut params = format_params_for_sig(&ef.params, false);
                        if ef.is_variadic {
                            params.push("...".to_string());
                        }
                        return Some(build_signature_info(
                            &ef.name,
                            params,
                            &ef.return_type.to_string(),
                            false,
                        ));
                    }
                }
                _ => {}
            }
        }
    }

    for decl in &prog.declarations {
        match decl {
            Declaration::Impl(imp) => {
                if let Some(m) = imp.methods.iter().find(|m| m.name == callee) {
                    let params = format_params_for_sig(&m.params, is_method_call);
                    return Some(build_signature_info(
                        &m.name,
                        params,
                        &m.return_type.to_string(),
                        is_method_call,
                    ));
                }
            }
            Declaration::Actor(a) => {
                if let Some(m) = a.methods.iter().find(|m| m.name == callee) {
                    let params = format_params_for_sig(&m.params, is_method_call);
                    return Some(build_signature_info(
                        &m.name,
                        params,
                        &m.return_type.to_string(),
                        is_method_call,
                    ));
                }
            }
            Declaration::Trait(t) => {
                if let Some(m) = t.methods.iter().find(|m| m.name == callee) {
                    let params = format_params_for_sig(&m.params, is_method_call);
                    return Some(build_signature_info(
                        &m.name,
                        params,
                        &m.return_type.to_string(),
                        is_method_call,
                    ));
                }
            }
            _ => {}
        }
    }
    None
}

fn builtin_signature(name: &str, is_method_call: bool) -> Option<ResolvedSignature> {
    if is_method_call {
        let (params, ret): (&[&str], &str) = match name {
            "push" => (&["value: T"], "void"),
            "pop" => (&[], "Option<T>"),
            "len" => (&[], "i64"),
            "is_empty" => (&[], "bool"),
            "get" => (&["key: &K"], "Option<V>"),
            "insert" => (&["key: K", "value: V"], "void"),
            "contains_key" => (&["key: &K"], "bool"),
            "remove" => (&["key: &K"], "void"),
            "keys" => (&[], "Vec<K>"),
            "entries" => (&[], "Vec<(K, V)>"),
            "clone" => (&[], "Self"),
            _ => return None,
        };
        return Some(build_signature_info(
            name,
            params.iter().map(|s| (*s).to_string()).collect(),
            ret,
            true,
        ));
    }

    let (params, ret): (&[&str], &str) = match name {
        "print" => (&["value: T"], "void"),
        "string_from" => (&["s: str"], "String"),
        "string_concat" => (&["a: &String", "b: &String"], "String"),
        "string_len" => (&["s: &String"], "i64"),
        "string_eq" => (&["a: &String", "b: &String"], "bool"),
        "box_new" => (&["value: T"], "Box<T>"),
        "vec_new" => (&[], "Vec<T>"),
        "hashmap_new" => (&[], "HashMap<K, V>"),
        "drop" => (&["value: T"], "void"),
        "int_to_string" => (&["n: i64"], "String"),
        "float_to_string" => (&["v: f64"], "String"),
        "str_parse_f64" => (&["s: &String"], "f64"),
        "str_parse_float" => (&["s: &String"], "Result<f64, String>"),
        "str_replace" => (&["s: &String", "from: &String", "to: &String"], "String"),
        "str_replace_all" => (&["s: &String", "from: &String", "to: &String"], "String"),
        "str_to_upper" => (&["s: &String"], "String"),
        "str_to_uppercase" => (&["s: &String"], "String"),
        "str_to_lower" => (&["s: &String"], "String"),
        "str_to_lowercase" => (&["s: &String"], "String"),
        "str_slice" => (&["s: &String", "start: i64", "end: i64"], "String"),
        "str_contains" => (&["haystack: &String", "needle: &String"], "bool"),
        "str_starts_with" => (&["s: &String", "prefix: &String"], "bool"),
        "str_ends_with" => (&["s: &String", "suffix: &String"], "bool"),
        "str_byte_at" => (&["s: &String", "idx: i64"], "i64"),
        "str_utf8_len" => (&["s: &String"], "i64"),
        "time_now_ms" => (&[], "i64"),
        "time_sleep_ms" => (&["ms: i64"], "void"),
        _ => return None,
    };
    Some(build_signature_info(
        name,
        params.iter().map(|s| (*s).to_string()).collect(),
        ret,
        false,
    ))
}

fn lookup_callable_signature(
    text: &str,
    pos: Position,
    base_dir: Option<&Path>,
    callee: &str,
    is_method_call: bool,
) -> Option<ResolvedSignature> {
    if let Some(prog) = parse_lenient_for_completion(text, pos) {
        if let Some(sig) = find_signature_in_program(&prog, callee, is_method_call) {
            return Some(sig);
        }
    }
    if let Some(sig) = builtin_signature(callee, is_method_call) {
        return Some(sig);
    }
    for (_mod_path, _mod_text, mod_prog) in collect_imported_modules(text, base_dir) {
        if let Some(sig) = find_signature_in_program(&mod_prog, callee, is_method_call) {
            return Some(sig);
        }
    }
    None
}

fn position_in_range(pos: Position, range: Range) -> bool {
    let key = (pos.line, pos.character);
    let start = (range.start.line, range.start.character);
    let end = (range.end.line, range.end.character);
    key >= start && key <= end
}

fn find_let_binding_name_end(text: &str, stmt_span: Span, binding_name: &str) -> Option<usize> {
    let slice = text.get(stmt_span.start..stmt_span.end.min(text.len()))?;
    let tokens = Lexer::new(slice).tokenize().ok()?;
    let mut idx = 0usize;
    if matches!(tokens.get(idx).map(|t| &t.kind), Some(TokenKind::Let | TokenKind::Var)) {
        idx += 1;
    } else {
        return None;
    }
    if matches!(tokens.get(idx).map(|t| &t.kind), Some(TokenKind::Mut)) {
        idx += 1;
    }
    match tokens.get(idx) {
        Some(tok) => match &tok.kind {
            TokenKind::Ident(name) if name == binding_name => Some(stmt_span.start + tok.span.end),
            _ => None,
        },
        None => None,
    }
}

fn collect_inlay_hints_in_expr(
    text: &str,
    expr: &Expression,
    range: Range,
    type_info: Option<&u_compiler::type_checker::TypeInfo>,
    env: &mut HashMap<String, Type>,
    out: &mut Vec<InlayHint>,
) {
    match &expr.kind {
        ExprKind::Block { stmts, tail } => {
            collect_inlay_hints_in_stmts(text, stmts, range, type_info, env, out);
            collect_inlay_hints_in_expr(text, tail, range, type_info, env, out);
        }
        ExprKind::If {
            condition,
            then_expr,
            else_expr,
        } => {
            collect_inlay_hints_in_expr(text, condition, range, type_info, env, out);
            collect_inlay_hints_in_expr(text, then_expr, range, type_info, env, out);
            collect_inlay_hints_in_expr(text, else_expr, range, type_info, env, out);
        }
        ExprKind::Match { scrutinee, arms } => {
            collect_inlay_hints_in_expr(text, scrutinee, range, type_info, env, out);
            for arm in arms {
                if let Some(g) = &arm.guard {
                    collect_inlay_hints_in_expr(text, g, range, type_info, env, out);
                }
                collect_inlay_hints_in_expr(text, &arm.value, range, type_info, env, out);
            }
        }
        ExprKind::Closure { body, .. } => {
            collect_inlay_hints_in_expr(text, body, range, type_info, env, out);
        }
        _ => {}
    }
}

fn collect_inlay_hints_in_stmts(
    text: &str,
    stmts: &[Statement],
    range: Range,
    type_info: Option<&u_compiler::type_checker::TypeInfo>,
    env: &mut HashMap<String, Type>,
    out: &mut Vec<InlayHint>,
) {
    for stmt in stmts {
        match &stmt.kind {
            StmtKind::Let {
                name, ty, value, ..
            } => {
                collect_inlay_hints_in_expr(text, value, range, type_info, env, out);
                let inferred = type_info
                    .and_then(|ti| {
                        ti.var_types
                            .get(&stmt.id)
                            .or_else(|| ti.expr_types.get(&value.id))
                    })
                    .cloned()
                    .or_else(|| ty.clone())
                    .or_else(|| infer_expr_type(value, env));

                if let Some(ref resolved) = inferred {
                    if name != "_" {
                        env.insert(name.clone(), resolved.clone());
                    }
                    if ty.is_none() && name != "_" && !matches!(resolved, Type::Void) {
                        if let Some(end_byte) = find_let_binding_name_end(text, stmt.span, name) {
                            let hint_pos = byte_offset_to_utf16_pos(text, end_byte);
                            if position_in_range(hint_pos, range) {
                                out.push(InlayHint {
                                    position: hint_pos,
                                    label: InlayHintLabel::String(format!(": {}", resolved)),
                                    kind: Some(InlayHintKind::TYPE),
                                    text_edits: None,
                                    tooltip: None,
                                    padding_left: None,
                                    padding_right: None,
                                    data: None,
                                });
                            }
                        }
                    }
                }
            }
            StmtKind::LetTuple {
                bindings,
                ty,
                value,
            } => {
                collect_inlay_hints_in_expr(text, value, range, type_info, env, out);
                let resolved_ty = type_info
                    .and_then(|ti| {
                        ti.var_types
                            .get(&stmt.id)
                            .or_else(|| ti.expr_types.get(&value.id))
                    })
                    .cloned()
                    .or_else(|| ty.clone())
                    .or_else(|| infer_expr_type(value, env));
                let mut dummy = Vec::new();
                collect_tuple_pattern_bindings(
                    bindings,
                    resolved_ty.as_ref(),
                    stmt.span,
                    env,
                    &mut dummy,
                );
            }
            StmtKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                collect_inlay_hints_in_expr(text, condition, range, type_info, env, out);
                let mut then_env = env.clone();
                collect_inlay_hints_in_stmts(text, then_branch, range, type_info, &mut then_env, out);
                if let Some(eb) = else_branch {
                    let mut else_env = env.clone();
                    collect_inlay_hints_in_stmts(text, eb, range, type_info, &mut else_env, out);
                }
            }
            StmtKind::Match { scrutinee, arms } => {
                collect_inlay_hints_in_expr(text, scrutinee, range, type_info, env, out);
                for arm in arms {
                    let mut arm_env = env.clone();
                    if let Some(g) = &arm.guard {
                        collect_inlay_hints_in_expr(text, g, range, type_info, &mut arm_env, out);
                    }
                    collect_inlay_hints_in_stmts(
                        text,
                        &arm.body,
                        range,
                        type_info,
                        &mut arm_env,
                        out,
                    );
                }
            }
            StmtKind::While { condition, body } => {
                collect_inlay_hints_in_expr(text, condition, range, type_info, env, out);
                let mut loop_env = env.clone();
                collect_inlay_hints_in_stmts(text, body, range, type_info, &mut loop_env, out);
            }
            StmtKind::ForRange {
                variable,
                start,
                end,
                body,
            } => {
                collect_inlay_hints_in_expr(text, start, range, type_info, env, out);
                collect_inlay_hints_in_expr(text, end, range, type_info, env, out);
                let mut loop_env = env.clone();
                if variable != "_" {
                    let var_ty = type_info
                        .and_then(|ti| ti.var_types.get(&stmt.id))
                        .cloned()
                        .unwrap_or(Type::I32);
                    loop_env.insert(variable.clone(), var_ty);
                }
                collect_inlay_hints_in_stmts(text, body, range, type_info, &mut loop_env, out);
            }
            StmtKind::ForEach {
                variable,
                iterable,
                body,
            } => {
                collect_inlay_hints_in_expr(text, iterable, range, type_info, env, out);
                let mut loop_env = env.clone();
                if variable != "_" {
                    if let Some(var_ty) = type_info.and_then(|ti| ti.var_types.get(&stmt.id)) {
                        loop_env.insert(variable.clone(), var_ty.clone());
                    }
                }
                collect_inlay_hints_in_stmts(text, body, range, type_info, &mut loop_env, out);
            }
            StmtKind::Unsafe(inner) => {
                collect_inlay_hints_in_stmts(text, inner, range, type_info, env, out);
            }
            StmtKind::Assign { target, value } => {
                collect_inlay_hints_in_expr(text, target, range, type_info, env, out);
                collect_inlay_hints_in_expr(text, value, range, type_info, env, out);
            }
            StmtKind::Return(Some(expr)) | StmtKind::Expr(expr) => {
                collect_inlay_hints_in_expr(text, expr, range, type_info, env, out);
            }
            StmtKind::Return(None) | StmtKind::Break | StmtKind::Continue => {}
        }
    }
}

fn collect_comment_spans(text: &str) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            let start = i;
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            let end = if i > start && bytes[i - 1] == b'\r' {
                i - 1
            } else {
                i
            };
            if end > start {
                out.push((start, end));
            }
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            let mut depth = 1usize;
            while i < bytes.len() && depth > 0 {
                if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            if i > start {
                out.push((start, i));
            }
            continue;
        }
        if b == b'"' {
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i += 2;
                } else if bytes[i] == b'"' {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        if b == b'\'' {
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i += 2;
                } else if bytes[i] == b'\'' {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        i += 1;
    }

    out
}

fn is_builtin_type_name(name: &str) -> bool {
    matches!(
        name,
        "i8" | "i16"
            | "i32"
            | "i64"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "usize"
            | "f32"
            | "f64"
            | "bool"
            | "char"
            | "str"
            | "String"
            | "Box"
            | "Vec"
            | "HashMap"
            | "Future"
            | "Option"
            | "Result"
            | "ptr"
            | "void"
            | "dyn"
    )
}

fn compute_semantic_tokens(text: &str) -> Option<Vec<SemanticToken>> {
    let mut raw: Vec<(usize, usize, u32)> = Vec::new();
    for (s, e) in collect_comment_spans(text) {
        raw.push((s, e, ST_COMMENT));
    }

    let mut known_types: HashSet<String> = HashSet::new();
    let mut param_scopes: Vec<(usize, usize, HashSet<String>)> = Vec::new();
    let mut param_decl_ranges: Vec<(usize, usize, String)> = Vec::new();

    if let Some(prog) = parse_lenient(text) {
        for decl in &prog.declarations {
            match decl {
                Declaration::Struct(s) => {
                    known_types.insert(s.name.clone());
                }
                Declaration::Enum(e) => {
                    known_types.insert(e.name.clone());
                }
                Declaration::Trait(t) => {
                    known_types.insert(t.name.clone());
                }
                Declaration::Actor(a) => {
                    known_types.insert(a.name.clone());
                    for m in &a.methods {
                        let names: HashSet<String> = m
                            .params
                            .iter()
                            .filter(|p| !p.is_self && p.name != "_")
                            .map(|p| {
                                param_decl_ranges.push((p.span.start, p.span.end, p.name.clone()));
                                p.name.clone()
                            })
                            .collect();
                        if !names.is_empty() {
                            param_scopes.push((m.span.start, m.span.end, names));
                        }
                    }
                }
                Declaration::Function(f) => {
                    let names: HashSet<String> = f
                        .params
                        .iter()
                        .filter(|p| !p.is_self && p.name != "_")
                        .map(|p| {
                            param_decl_ranges.push((p.span.start, p.span.end, p.name.clone()));
                            p.name.clone()
                        })
                        .collect();
                    if !names.is_empty() {
                        param_scopes.push((f.span.start, f.span.end, names));
                    }
                }
                Declaration::Impl(imp) => {
                    for m in &imp.methods {
                        let names: HashSet<String> = m
                            .params
                            .iter()
                            .filter(|p| !p.is_self && p.name != "_")
                            .map(|p| {
                                param_decl_ranges.push((p.span.start, p.span.end, p.name.clone()));
                                p.name.clone()
                            })
                            .collect();
                        if !names.is_empty() {
                            param_scopes.push((m.span.start, m.span.end, names));
                        }
                    }
                }
                Declaration::ExternBlock(eb) => {
                    for ef in &eb.functions {
                        for p in &ef.params {
                            if !p.is_self && p.name != "_" {
                                param_decl_ranges.push((p.span.start, p.span.end, p.name.clone()));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    if let Ok(tokens) = Lexer::new(text).tokenize() {
        for (idx, tok) in tokens.iter().enumerate() {
            let prev = idx.checked_sub(1).and_then(|i| tokens.get(i));
            let next = tokens.get(idx + 1);
            let token_type = match &tok.kind {
                TokenKind::Fn
                | TokenKind::Let
                | TokenKind::Var
                | TokenKind::Mut
                | TokenKind::If
                | TokenKind::Else
                | TokenKind::While
                | TokenKind::Loop
                | TokenKind::For
                | TokenKind::In
                | TokenKind::Return
                | TokenKind::Break
                | TokenKind::Continue
                | TokenKind::True
                | TokenKind::False
                | TokenKind::Null
                | TokenKind::Type
                | TokenKind::Struct
                | TokenKind::Enum
                | TokenKind::Match
                | TokenKind::Trait
                | TokenKind::Impl
                | TokenKind::Actor
                | TokenKind::Spawn
                | TokenKind::Async
                | TokenKind::Await
                | TokenKind::Extern
                | TokenKind::Unsafe
                | TokenKind::Ui
                | TokenKind::Import
                | TokenKind::Pub
                | TokenKind::Const
                | TokenKind::As
                | TokenKind::SelfValue => Some(ST_KEYWORD),

                TokenKind::Str(_) | TokenKind::FStr(_) | TokenKind::Char(_) => Some(ST_STRING),
                TokenKind::Int(_) | TokenKind::Float(_) => Some(ST_NUMBER),

                TokenKind::Plus
                | TokenKind::PlusEq
                | TokenKind::Minus
                | TokenKind::MinusEq
                | TokenKind::Star
                | TokenKind::StarEq
                | TokenKind::Slash
                | TokenKind::SlashEq
                | TokenKind::Percent
                | TokenKind::PercentEq
                | TokenKind::Eq
                | TokenKind::EqEq
                | TokenKind::Bang
                | TokenKind::BangEq
                | TokenKind::Lt
                | TokenKind::LtEq
                | TokenKind::Gt
                | TokenKind::GtEq
                | TokenKind::Amp
                | TokenKind::AmpAmp
                | TokenKind::Pipe
                | TokenKind::PipePipe
                | TokenKind::Caret
                | TokenKind::Tilde
                | TokenKind::Shl
                | TokenKind::Shr
                | TokenKind::Arrow
                | TokenKind::FatArrow
                | TokenKind::DotDot
                | TokenKind::Ellipsis
                | TokenKind::Question => Some(ST_OPERATOR),

                TokenKind::Ident(name) => {
                    let is_macro = matches!(next.map(|t| &t.kind), Some(TokenKind::Bang))
                        || (name == "macro_rules")
                        || matches!(
                            prev.map(|t| &t.kind),
                            Some(TokenKind::Bang)
                        ) && idx >= 2
                            && matches!(&tokens[idx - 2].kind, TokenKind::Ident(k) if k == "macro_rules");
                    let is_decl_type = matches!(
                        prev.map(|t| &t.kind),
                        Some(
                            TokenKind::Type
                                | TokenKind::Struct
                                | TokenKind::Enum
                                | TokenKind::Trait
                                | TokenKind::Actor
                                | TokenKind::Impl
                        )
                    );
                    let is_fn_decl = matches!(prev.map(|t| &t.kind), Some(TokenKind::Fn));
                    let is_param_decl = param_decl_ranges.iter().any(|(ps, pe, pn)| {
                        tok.span.start >= *ps && tok.span.end <= *pe && pn == name
                    });
                    let is_param_ref = !matches!(prev.map(|t| &t.kind), Some(TokenKind::Dot))
                        && param_scopes.iter().any(|(ss, se, names)| {
                            tok.span.start >= *ss && tok.span.end <= *se && names.contains(name)
                        });
                    let is_call = matches!(next.map(|t| &t.kind), Some(TokenKind::LParen));

                    if is_macro {
                        Some(ST_MACRO)
                    } else if is_fn_decl {
                        Some(ST_FUNCTION)
                    } else if is_decl_type || is_builtin_type_name(name) || known_types.contains(name)
                    {
                        Some(ST_TYPE)
                    } else if is_param_decl || is_param_ref {
                        Some(ST_PARAMETER)
                    } else if is_call {
                        Some(ST_FUNCTION)
                    } else {
                        None
                    }
                }
                _ => None,
            };

            if let Some(tt) = token_type {
                if tok.span.end > tok.span.start {
                    raw.push((tok.span.start, tok.span.end, tt));
                }
            }
        }
    }

    raw.sort_by_key(|&(s, e, _)| (s, e));

    // Split multi-line tokens so every SemanticToken is strictly single-line and UTF-16 safe.
    let mut single_line: Vec<(usize, usize, u32)> = Vec::new();
    for (s, e, tt) in raw {
        let Some(slice) = text.get(s..e) else {
            continue;
        };
        let mut offset = s;
        for part in slice.split('\n') {
            let trimmed = part.strip_suffix('\r').unwrap_or(part);
            if !trimmed.is_empty() {
                single_line.push((offset, offset + trimmed.len(), tt));
            }
            offset += part.len() + 1;
        }
    }

    // Linear O(N) delta encoding with UTF-16 columns & lengths.
    let mut out = Vec::with_capacity(single_line.len());
    let mut scan_byte = 0usize;
    let mut scan_line = 0u32;
    let mut scan_col_u16 = 0u32;
    let mut prev_line = 0u32;
    let mut prev_col_u16 = 0u32;
    let mut last_end_byte = 0usize;

    for (s, e, tt) in single_line {
        if s < last_end_byte || s < scan_byte {
            continue;
        }
        let Some(between) = text.get(scan_byte..s) else {
            continue;
        };
        for ch in between.chars() {
            if ch == '\n' {
                scan_line += 1;
                scan_col_u16 = 0;
            } else {
                scan_col_u16 += ch.len_utf16() as u32;
            }
        }
        scan_byte = s;

        let Some(seg) = text.get(s..e) else {
            continue;
        };
        let length = seg.encode_utf16().count() as u32;
        if length == 0 {
            continue;
        }

        let delta_line = scan_line - prev_line;
        let delta_start = if delta_line == 0 {
            scan_col_u16 - prev_col_u16
        } else {
            scan_col_u16
        };

        out.push(SemanticToken {
            delta_line,
            delta_start,
            length,
            token_type: tt,
            token_modifiers_bitset: 0,
        });

        prev_line = scan_line;
        prev_col_u16 = scan_col_u16;
        last_end_byte = e;
    }

    Some(out)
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

    fn apply_lsp_text_edits(text: &str, edits: &[TextEdit]) -> String {
        let mut byte_edits: Vec<(usize, usize, &str)> = edits
            .iter()
            .map(|e| {
                let s = utf16_pos_to_byte_offset(text, e.range.start).unwrap();
                let end = utf16_pos_to_byte_offset(text, e.range.end).unwrap();
                (s, end, e.new_text.as_str())
            })
            .collect();
        byte_edits.sort_by(|a, b| (b.0, b.1).cmp(&(a.0, a.1)));
        let mut out = text.to_string();
        for (start, end, replacement) in byte_edits {
            out.replace_range(start..end, replacement);
        }
        out
    }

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

    #[test]
    fn test_cross_file_goto_definition_and_hover() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let tmp_dir = std::env::temp_dir().join(format!(
            "u_lsp_cross_file_{}_{}",
            std::process::id(),
            nanos
        ));
        std::fs::create_dir_all(&tmp_dir).unwrap();

        let helper_path = tmp_dir.join("helper.ul");
        let main_path = tmp_dir.join("main.ul");

        let helper_src = "pub fn helper_add(a: i32, b: i32) -> i32 {\n    return a + b;\n}\n";
        let main_src =
            "import \"helper.ul\";\n\nfn main() -> i32 {\n    return helper_add(1, 2);\n}\n";

        std::fs::write(&helper_path, helper_src).unwrap();
        std::fs::write(&main_path, main_src).unwrap();

        let main_uri = Url::from_file_path(&main_path).unwrap();
        let mut server = ULanguageServer::new();
        server.documents.insert(main_uri.clone(), main_src.to_string());

        let call_offset = main_src.find("helper_add").unwrap();
        let call_pos = byte_offset_to_utf16_pos(main_src, call_offset + 2);

        let def = server.compute_definition(&GotoDefinitionParams {
            text_document_position_params: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier {
                    uri: main_uri.clone(),
                },
                position: call_pos,
            },
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        });

        match def {
            Some(GotoDefinitionResponse::Scalar(loc)) => {
                let target_path = loc.uri.to_file_path().unwrap();
                assert_eq!(
                    std::fs::canonicalize(&target_path).unwrap(),
                    std::fs::canonicalize(&helper_path).unwrap()
                );
                assert_eq!(loc.range.start.line, 0);
            }
            other => panic!("expected Scalar definition in helper.ul, got {:?}", other),
        }

        let hover = server
            .compute_hover(&HoverParams {
                text_document_position_params: TextDocumentPositionParams {
                    text_document: TextDocumentIdentifier {
                        uri: main_uri.clone(),
                    },
                    position: call_pos,
                },
                work_done_progress_params: Default::default(),
            })
            .expect("expected hover for imported helper_add");

        match hover.contents {
            HoverContents::Markup(m) => {
                assert!(
                    m.value.contains("fn helper_add(a: i32, b: i32) -> i32"),
                    "unexpected hover value: {}",
                    m.value
                );
                assert!(
                    m.value.contains("helper.ul"),
                    "expected source filename in hover: {}",
                    m.value
                );
            }
            other => panic!("expected Markup hover, got {:?}", other),
        }

        let completions = server.compute_completions(&CompletionParams {
            text_document_position: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri: main_uri },
                position: call_pos,
            },
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
            context: None,
        });
        assert!(completions.iter().any(|c| c.label == "helper_add"));

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn test_safe_rename_ignores_comments_and_strings() {
        let src = concat!(
            "// foo in line comment\n",
            "/* foo in block comment */\n",
            "fn foo(x: i32) -> i32 {\n",
            "    let msg = \"foo\";\n",
            "    let foobar = x + 1;\n",
            "    return foobar;\n",
            "}\n",
            "fn main() -> i32 {\n",
            "    return foo(41);\n",
            "}\n",
        );
        let uri = Url::parse("file:///test_rename.ul").unwrap();
        let mut server = ULanguageServer::new();
        server.documents.insert(uri.clone(), src.to_string());

        let call_offset = src.find("foo(41)").unwrap();
        let call_pos = byte_offset_to_utf16_pos(src, call_offset + 1);

        let prep = server.compute_prepare_rename(&TextDocumentPositionParams {
            text_document: TextDocumentIdentifier { uri: uri.clone() },
            position: call_pos,
        });
        assert!(matches!(prep, Some(PrepareRenameResponse::Range(_))));

        let comment_offset = src.find("// foo").unwrap() + 3;
        let comment_pos = byte_offset_to_utf16_pos(src, comment_offset);
        assert!(server
            .compute_prepare_rename(&TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri: uri.clone() },
                position: comment_pos,
            })
            .is_none());

        let str_offset = src.find("\"foo\"").unwrap() + 1;
        let str_pos = byte_offset_to_utf16_pos(src, str_offset);
        assert!(server
            .compute_prepare_rename(&TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri: uri.clone() },
                position: str_pos,
            })
            .is_none());

        assert!(server
            .compute_rename(&RenameParams {
                text_document_position: TextDocumentPositionParams {
                    text_document: TextDocumentIdentifier { uri: uri.clone() },
                    position: call_pos,
                },
                new_name: "fn".to_string(),
                work_done_progress_params: Default::default(),
            })
            .is_err());

        assert!(server
            .compute_rename(&RenameParams {
                text_document_position: TextDocumentPositionParams {
                    text_document: TextDocumentIdentifier { uri: uri.clone() },
                    position: call_pos,
                },
                new_name: "123invalid".to_string(),
                work_done_progress_params: Default::default(),
            })
            .is_err());

        let edit = server
            .compute_rename(&RenameParams {
                text_document_position: TextDocumentPositionParams {
                    text_document: TextDocumentIdentifier { uri: uri.clone() },
                    position: call_pos,
                },
                new_name: "bar_baz".to_string(),
                work_done_progress_params: Default::default(),
            })
            .expect("rename should succeed")
            .expect("workspace edit should be returned");

        let changes = edit.changes.expect("changes map should be present");
        let edits = changes.get(&uri).expect("edits for document");
        assert_eq!(edits.len(), 2);

        let mut byte_edits: Vec<(usize, usize, &str)> = edits
            .iter()
            .map(|e| {
                let s = utf16_pos_to_byte_offset(src, e.range.start).unwrap();
                let end = utf16_pos_to_byte_offset(src, e.range.end).unwrap();
                (s, end, e.new_text.as_str())
            })
            .collect();
        byte_edits.sort_by(|a, b| b.0.cmp(&a.0));

        let mut updated = src.to_string();
        for (start, end, replacement) in byte_edits {
            updated.replace_range(start..end, replacement);
        }

        assert!(updated.contains("// foo in line comment"));
        assert!(updated.contains("/* foo in block comment */"));
        assert!(updated.contains("let msg = \"foo\";"));
        assert!(updated.contains("let foobar = x + 1;"));
        assert!(updated.contains("fn bar_baz(x: i32) -> i32"));
        assert!(updated.contains("return bar_baz(41);"));
    }

    #[test]
    fn test_stdlib_import_completions() {
        let uri = Url::parse("file:///test_std_import.ul").unwrap();
        let mut server = ULanguageServer::new();

        let src_dot = "import std.";
        server.documents.insert(uri.clone(), src_dot.to_string());
        let items = server.compute_completions(&CompletionParams {
            text_document_position: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri: uri.clone() },
                position: Position::new(0, src_dot.len() as u32),
            },
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
            context: None,
        });

        let expected = [
            "core",
            "math",
            "str",
            "collections",
            "option",
            "result",
            "fs",
            "io",
            "env",
            "time",
            "process",
            "json",
            "net",
            "http",
            "bytes",
            "crypto",
            "log",
            "regex",
            "kv",
            "aead",
            "ed25519",
            "sync",
        ];
        assert_eq!(items.len(), expected.len());
        for module in expected {
            let item = items
                .iter()
                .find(|c| c.label == module)
                .unwrap_or_else(|| panic!("missing stdlib module completion: {}", module));
            assert_eq!(item.kind, Some(CompletionItemKind::MODULE));
            assert!(
                item.detail.as_deref().is_some_and(|d| !d.is_empty()),
                "expected non-empty detail for std.{}",
                module
            );
        }

        // Partial module prefix (`import std.ht`) also returns the 22 stdlib modules
        let src_partial = "  import std.ht\nfn main() {}\n";
        server
            .documents
            .insert(uri.clone(), src_partial.to_string());
        let partial_items = server.compute_completions(&CompletionParams {
            text_document_position: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri: uri.clone() },
                position: Position::new(0, 15),
            },
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
            context: None,
        });
        assert_eq!(partial_items.len(), 22);
        assert!(partial_items.iter().any(|c| c.label == "http"));
        assert!(partial_items.iter().any(|c| c.label == "net"));
        assert!(partial_items.iter().any(|c| c.label == "json"));
        assert!(partial_items.iter().any(|c| c.label == "fs"));

        // Non-import line returns normal completions rather than stdlib-only modules
        let normal_items = server.compute_completions(&CompletionParams {
            text_document_position: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri },
                position: Position::new(1, 3),
            },
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
            context: None,
        });
        assert!(normal_items
            .iter()
            .any(|c| c.label == "fn" && c.kind == Some(CompletionItemKind::KEYWORD)));
    }

    #[test]
    fn test_const_and_builtin_hover() {
        let src = concat!(
            "const MAX_RETRIES: i32 = 3;\n",
            "pub const DEFAULT_PORT: i32 = 8080;\n",
            "fn main() {}\n",
        );

        let max_hover = hover_for_word(src, "MAX_RETRIES").expect("hover for const MAX_RETRIES");
        assert!(
            max_hover.contains("const MAX_RETRIES: i32"),
            "unexpected const hover: {}",
            max_hover
        );

        let port_hover =
            hover_for_word(src, "DEFAULT_PORT").expect("hover for pub const DEFAULT_PORT");
        assert!(
            port_hover.contains("pub const DEFAULT_PORT: i32"),
            "unexpected pub const hover: {}",
            port_hover
        );

        for (word, expected_substr) in [
            ("Future", "Future<T>"),
            ("Option", "Option<T>"),
            ("Result", "Result<T, E>"),
            ("async", "Future<T>"),
            ("await", "Future<T>"),
            ("const", "constant"),
            ("pub", "publicly visible"),
            ("match", "pattern matching"),
            ("unsafe", "FFI"),
            ("extern", "C ABI"),
            ("actor", "actor"),
            ("spawn", "actor"),
            ("cfg", "#[cfg"),
        ] {
            let doc = hover_for_word(src, word)
                .unwrap_or_else(|| panic!("expected built-in hover for '{}'", word));
            assert!(
                doc.contains(expected_substr),
                "hover for '{}' did not contain '{}': {}",
                word,
                expected_substr,
                doc
            );
        }
    }

    #[test]
    fn test_tuple_destructuring_symbols_hover_and_index() {
        let src = concat!(
            "fn main() {\n",
            "    let t = (42, true);\n",
            "    let (a, _) = t;\n",
            "    let b = t.0;\n",
            "    let (x, y): (i64, bool) = (1, false);\n",
            "    print(a);\n",
            "    print(b);\n",
            "    print(x);\n",
            "    print(y);\n",
            "}\n",
        );
        let prog = parse_lenient(src).unwrap();
        let syms = collect_document_symbols(src, &prog);
        assert_eq!(syms.len(), 1);
        let children = syms[0].children.as_ref().expect("tuple binding children");
        let names: Vec<&str> = children.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["a", "x", "y"]);
        assert!(!names.contains(&"_"));

        let hover_a = hover_for_word(src, "a").expect("hover for tuple binding a");
        assert!(hover_a.contains("let a: i32"), "got: {}", hover_a);

        let hover_b = hover_for_word(src, "b").expect("hover for tuple index b");
        assert!(hover_b.contains("let b: i32"), "got: {}", hover_b);

        let hover_x = hover_for_word(src, "x").expect("hover for annotated binding x");
        assert!(hover_x.contains("let x: i64"), "got: {}", hover_x);

        assert!(hover_for_word(src, "_").is_none());
        assert!(find_decl_span(&prog, "a").is_some());
        assert!(find_decl_span(&prog, "_").is_none());
    }

    #[test]
    fn test_fstring_rename_and_new_str_builtins_hover() {
        let src = concat!(
            "fn greet(name: str) {\n",
            "    let pair = (name, 1);\n",
            "    let (label, _) = pair;\n",
            "    print(f\"name: {label}\");\n",
            "}\n",
        );
        let uri = Url::parse("file:///test_fstr_rename.ul").unwrap();
        let mut server = ULanguageServer::new();
        server.documents.insert(uri.clone(), src.to_string());

        // Rename `label` inside f-string interpolation `{label}`
        let interp_offset = src.find("{label}").unwrap() + 1;
        let interp_pos = byte_offset_to_utf16_pos(src, interp_offset + 1);
        let prep = server.compute_prepare_rename(&TextDocumentPositionParams {
            text_document: TextDocumentIdentifier { uri: uri.clone() },
            position: interp_pos,
        });
        assert!(matches!(prep, Some(PrepareRenameResponse::Range(_))));

        // Literal text inside f-string must NOT be renameable
        let lit_offset = src.find("f\"name:").unwrap() + 3;
        let lit_pos = byte_offset_to_utf16_pos(src, lit_offset);
        assert!(server
            .compute_prepare_rename(&TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri: uri.clone() },
                position: lit_pos,
            })
            .is_none());

        // Wildcard `_` in tuple destructuring must NOT be renameable
        let wc_offset = src.find(", _)").unwrap() + 2;
        let wc_pos = byte_offset_to_utf16_pos(src, wc_offset);
        assert!(server
            .compute_prepare_rename(&TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri: uri.clone() },
                position: wc_pos,
            })
            .is_none());

        let edit = server
            .compute_rename(&RenameParams {
                text_document_position: TextDocumentPositionParams {
                    text_document: TextDocumentIdentifier { uri: uri.clone() },
                    position: interp_pos,
                },
                new_name: "title".to_string(),
                work_done_progress_params: Default::default(),
            })
            .expect("rename should succeed")
            .expect("workspace edit expected");

        let edits = edit.changes.unwrap().remove(&uri).unwrap();
        assert_eq!(edits.len(), 2);

        let mut byte_edits: Vec<(usize, usize, &str)> = edits
            .iter()
            .map(|e| {
                let s = utf16_pos_to_byte_offset(src, e.range.start).unwrap();
                let end = utf16_pos_to_byte_offset(src, e.range.end).unwrap();
                (s, end, e.new_text.as_str())
            })
            .collect();
        byte_edits.sort_by(|a, b| b.0.cmp(&a.0));

        let mut updated = src.to_string();
        for (start, end, replacement) in byte_edits {
            updated.replace_range(start..end, replacement);
        }
        assert!(updated.contains("let (title, _) = pair;"));
        assert!(updated.contains("print(f\"name: {title}\");"));

        // Verify Ola A string builtin hovers
        for (name, expected) in [
            ("float_to_string", "f64"),
            ("str_parse_float", "Result<f64, String>"),
            ("str_replace_all", "String"),
            ("str_to_uppercase", "uppercase"),
            ("str_to_lowercase", "lowercase"),
            ("str_byte_at", "byte"),
            ("str_utf8_len", "UTF-8"),
            ("dyn", "trait object"),
            ("macro_rules", "macro_rules!"),
            ("keys", "HashMap"),
            ("entries", "HashMap"),
        ] {
            let doc = hover_for_word(src, name)
                .unwrap_or_else(|| panic!("expected hover for '{}'", name));
            assert!(
                doc.contains(expected),
                "hover for '{}' missing '{}': {}",
                name,
                expected,
                doc
            );
        }
    }

    #[test]
    fn test_tuple_index_completions() {
        let src = concat!(
            "fn demo(pair: (i32, bool)) {\n",
            "    let annotated: (i32, String) = (1, string_from(\"hi\"));\n",
            "    let (nested, _) = ((10, 20), true);\n",
            "    annotated.\n",
            "    pair.\n",
            "    nested.\n",
            "}\n",
        );
        let uri = Url::parse("file:///test_tuple_comp.ul").unwrap();
        let mut server = ULanguageServer::new();
        server.documents.insert(uri.clone(), src.to_string());

        let complete_after = |line: u32, col: u32| {
            server.compute_completions(&CompletionParams {
                text_document_position: TextDocumentPositionParams {
                    text_document: TextDocumentIdentifier { uri: uri.clone() },
                    position: Position::new(line, col),
                },
                work_done_progress_params: Default::default(),
                partial_result_params: Default::default(),
                context: None,
            })
        };

        // Line 3: `    annotated.`
        let ann_items = complete_after(3, 14);
        assert_eq!(ann_items.len(), 2, "expected 2 tuple completions: {:?}", ann_items);
        assert_eq!(ann_items[0].label, "0");
        assert_eq!(ann_items[0].kind, Some(CompletionItemKind::FIELD));
        assert_eq!(ann_items[0].detail.as_deref(), Some("tuple field 0: i32"));
        assert_eq!(ann_items[1].label, "1");
        assert_eq!(ann_items[1].kind, Some(CompletionItemKind::FIELD));
        assert_eq!(
            ann_items[1].detail.as_deref(),
            Some("tuple field 1: String")
        );

        // Line 4: `    pair.` (from function param)
        let param_items = complete_after(4, 9);
        assert_eq!(param_items.len(), 2);
        assert_eq!(param_items[0].detail.as_deref(), Some("tuple field 0: i32"));
        assert_eq!(param_items[1].detail.as_deref(), Some("tuple field 1: bool"));

        // Line 5: `    nested.` (from `let (nested, _) = ((10, 20), true);`)
        let nested_items = complete_after(5, 11);
        assert_eq!(nested_items.len(), 2);
        assert_eq!(nested_items[0].detail.as_deref(), Some("tuple field 0: i32"));
        assert_eq!(nested_items[1].detail.as_deref(), Some("tuple field 1: i32"));
    }

    #[test]
    fn test_initialize_advertises_code_action_provider() {
        let caps_json = serde_json::to_value(server_capabilities()).unwrap();
        let cap = caps_json
            .get("codeActionProvider")
            .expect("codeActionProvider must be advertised");
        assert!(
            cap == &serde_json::json!(true)
                || cap.get("codeActionKinds") == Some(&serde_json::json!(["quickfix"])),
            "unexpected codeActionProvider capability: {}",
            cap
        );
    }

    #[test]
    fn test_code_action_w0102_trailing_whitespace() {
        let src = "fn main() {   \n    print(1);\n}\n";
        let uri = Url::parse("file:///test_w0102.ul").unwrap();
        let mut server = ULanguageServer::new();
        server.documents.insert(uri.clone(), src.to_string());

        let resp = server.handle_request(Request::new(
            lsp_server::RequestId::from(1),
            "textDocument/codeAction".to_string(),
            serde_json::json!({
                "textDocument": { "uri": uri },
                "range": {
                    "start": { "line": 0, "character": 0 },
                    "end": { "line": 0, "character": 14 }
                }
            }),
        ));
        assert!(resp.error.is_none(), "unexpected error: {:?}", resp.error);
        let actions: Vec<CodeAction> = serde_json::from_value(resp.result.unwrap()).unwrap();
        let action = actions
            .iter()
            .find(|a| {
                a.diagnostics.as_ref().is_some_and(|ds| {
                    ds.iter()
                        .any(|d| d.code == Some(NumberOrString::String("W0102".to_string())))
                })
            })
            .expect("expected W0102 quickfix action");
        assert_eq!(action.kind, Some(CodeActionKind::QUICKFIX));
        assert_eq!(action.is_preferred, Some(true));
        let edits = action
            .edit
            .as_ref()
            .unwrap()
            .changes
            .as_ref()
            .unwrap()
            .get(&uri)
            .unwrap();
        assert_eq!(edits.len(), 1);
        assert_eq!(apply_lsp_text_edits(src, edits), "fn main() {\n    print(1);\n}\n");

        // Out-of-range request filters out line 0 diagnostic
        let resp_other = server.handle_request(Request::new(
            lsp_server::RequestId::from(2),
            "textDocument/codeAction".to_string(),
            serde_json::json!({
                "textDocument": { "uri": uri },
                "range": {
                    "start": { "line": 2, "character": 0 },
                    "end": { "line": 2, "character": 1 }
                }
            }),
        ));
        let other_actions: Vec<CodeAction> =
            serde_json::from_value(resp_other.result.unwrap()).unwrap();
        assert!(other_actions.is_empty());
    }

    #[test]
    fn test_code_action_e0409_borrow_vec_iteration() {
        let src = concat!(
            "fn show(items: Vec<String>) {\n",
            "    for x in items {\n",
            "        print(x);\n",
            "    }\n",
            "}\n",
            "fn main() {}\n",
        );
        let uri = Url::parse("file:///test_e0409.ul").unwrap();
        let mut server = ULanguageServer::new();
        server.documents.insert(uri.clone(), src.to_string());

        // Omit optional range to verify all actions are returned
        let resp = server.handle_request(Request::new(
            lsp_server::RequestId::from(3),
            "textDocument/codeAction".to_string(),
            serde_json::json!({
                "textDocument": { "uri": uri }
            }),
        ));
        assert!(resp.error.is_none(), "unexpected error: {:?}", resp.error);
        let actions: Vec<CodeAction> = serde_json::from_value(resp.result.unwrap()).unwrap();
        let action = actions
            .iter()
            .find(|a| {
                a.diagnostics.as_ref().is_some_and(|ds| {
                    ds.iter()
                        .any(|d| d.code == Some(NumberOrString::String("E0409".to_string())))
                })
            })
            .unwrap_or_else(|| panic!("expected E0409 quickfix action, got {:?}", actions));
        assert_eq!(action.kind, Some(CodeActionKind::QUICKFIX));
        assert_eq!(action.is_preferred, Some(true));
        let edits = action
            .edit
            .as_ref()
            .unwrap()
            .changes
            .as_ref()
            .unwrap()
            .get(&uri)
            .unwrap();
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0].new_text, "&");
        assert_eq!(edits[0].range.start, edits[0].range.end);
        let fixed = apply_lsp_text_edits(src, edits);
        assert!(
            fixed.contains("for x in &items {"),
            "expected borrowed iteration, got:\n{}",
            fixed
        );
    }

    #[test]
    fn test_code_action_e0310_atomic_unsafe_wrap() {
        let src = concat!(
            "extern \"C\" {\n",
            "    fn ext_noop();\n",
            "}\n",
            "fn main() {\n",
            "    ext_noop();\n",
            "}\n",
        );
        let uri = Url::parse("file:///test_e0310.ul").unwrap();
        let mut server = ULanguageServer::new();
        server.documents.insert(uri.clone(), src.to_string());

        let resp = server.handle_request(Request::new(
            lsp_server::RequestId::from(4),
            "textDocument/codeAction".to_string(),
            serde_json::json!({
                "textDocument": { "uri": uri },
                "range": {
                    "start": { "line": 4, "character": 4 },
                    "end": { "line": 4, "character": 14 }
                }
            }),
        ));
        assert!(resp.error.is_none(), "unexpected error: {:?}", resp.error);
        let actions: Vec<CodeAction> = serde_json::from_value(resp.result.unwrap()).unwrap();
        let e0310_actions: Vec<&CodeAction> = actions
            .iter()
            .filter(|a| {
                a.diagnostics.as_ref().is_some_and(|ds| {
                    ds.iter()
                        .any(|d| d.code == Some(NumberOrString::String("E0310".to_string())))
                })
            })
            .collect();
        assert_eq!(
            e0310_actions.len(),
            1,
            "expected a single atomic CodeAction for E0310, got {:?}",
            e0310_actions
        );
        let action = e0310_actions[0];
        assert_eq!(action.kind, Some(CodeActionKind::QUICKFIX));
        assert_eq!(action.is_preferred, Some(true));
        let edits = action
            .edit
            .as_ref()
            .unwrap()
            .changes
            .as_ref()
            .unwrap()
            .get(&uri)
            .unwrap();
        assert_eq!(edits.len(), 2, "expected 2 paired TextEdits, got {:?}", edits);
        assert_eq!(edits[0].new_text, "unsafe { ");
        assert_eq!(edits[1].new_text, " }");
        assert_eq!(edits[0].range.start, edits[0].range.end);
        assert_eq!(edits[1].range.start, edits[1].range.end);
        let fixed = apply_lsp_text_edits(src, edits);
        assert!(
            fixed.contains("    unsafe { ext_noop(); }\n"),
            "expected wrapped unsafe call, got:\n{}",
            fixed
        );
    }

    #[test]
    fn test_references_respects_include_declaration_comments_strings_and_utf16() {
        let src_a = concat!(
            "// 🚀 target_fn in comment\n",
            "/* target_fn in block comment */\n",
            "fn target_fn(x: i32) -> i32 {\n",
            "    let msg = \"target_fn\";\n",
            "    return x;\n",
            "}\n",
            "fn caller() -> i32 {\n",
            "    return target_fn(1) + target_fn(2);\n",
            "}\n",
        );
        let src_b = "fn other() -> i32 { return target_fn(99); }\n";
        let uri_a = Url::parse("file:///ref_a.ul").unwrap();
        let uri_b = Url::parse("file:///ref_b.ul").unwrap();
        let mut server = ULanguageServer::new();
        server.documents.insert(uri_a.clone(), src_a.to_string());
        server.documents.insert(uri_b.clone(), src_b.to_string());

        let decl_offset = src_a.find("fn target_fn").unwrap() + 3;
        let decl_pos = byte_offset_to_utf16_pos(src_a, decl_offset);

        // include_declaration = true: decl + 2 calls in ref_a + 1 call in ref_b = 4
        let resp_all = server.handle_request(Request::new(
            lsp_server::RequestId::from(10),
            "textDocument/references".to_string(),
            serde_json::json!({
                "textDocument": { "uri": uri_a },
                "position": decl_pos,
                "context": { "includeDeclaration": true }
            }),
        ));
        assert!(resp_all.error.is_none());
        let locs_all: Vec<Location> = serde_json::from_value(resp_all.result.unwrap()).unwrap();
        assert_eq!(locs_all.len(), 4, "got refs: {:?}", locs_all);
        assert_eq!(locs_all.iter().filter(|l| l.uri == uri_a).count(), 3);
        assert_eq!(locs_all.iter().filter(|l| l.uri == uri_b).count(), 1);
        // None on comment lines 0 or 1
        assert!(locs_all.iter().all(|l| l.uri != uri_a || l.range.start.line >= 2));

        // include_declaration = false: excludes `fn target_fn`, leaves 3 call sites
        let resp_no_decl = server.handle_request(Request::new(
            lsp_server::RequestId::from(11),
            "textDocument/references".to_string(),
            serde_json::json!({
                "textDocument": { "uri": uri_a },
                "position": decl_pos,
                "context": { "includeDeclaration": false }
            }),
        ));
        let locs_no_decl: Vec<Location> =
            serde_json::from_value(resp_no_decl.result.unwrap()).unwrap();
        assert_eq!(locs_no_decl.len(), 3, "got refs: {:?}", locs_no_decl);
        assert!(locs_no_decl
            .iter()
            .all(|l| l.uri != uri_a || l.range.start.line == 7));
    }

    #[test]
    fn test_workspace_symbol_search_and_cap() {
        let src_a = concat!(
            "const MAX_ITEMS: i32 = 10;\n",
            "type Point { x: i32, y: i32 }\n",
            "enum Color { Red, Blue }\n",
            "trait Drawable { fn draw(&self); }\n",
            "actor Worker { fn ping(&self) {} }\n",
            "fn compute_point() -> i32 { return 1; }\n",
        );
        let uri_a = Url::parse("file:///ws_a.ul").unwrap();
        let mut server = ULanguageServer::new();
        server.documents.insert(uri_a.clone(), src_a.to_string());

        // Case-insensitive substring query
        let resp = server.handle_request(Request::new(
            lsp_server::RequestId::from(12),
            "workspace/symbol".to_string(),
            serde_json::json!({ "query": "pOiNt" }),
        ));
        assert!(resp.error.is_none());
        let syms: Vec<SymbolInformation> = serde_json::from_value(resp.result.unwrap()).unwrap();
        let names: Vec<&str> = syms.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["Point", "compute_point"]);

        // Empty query returns all symbols across kinds
        let resp_all = server.handle_request(Request::new(
            lsp_server::RequestId::from(13),
            "workspace/symbol".to_string(),
            serde_json::json!({ "query": "" }),
        ));
        let all_syms: Vec<SymbolInformation> =
            serde_json::from_value(resp_all.result.unwrap()).unwrap();
        for expected in [
            "MAX_ITEMS",
            "Point",
            "Color",
            "Drawable",
            "Worker",
            "ping",
            "compute_point",
        ] {
            assert!(
                all_syms.iter().any(|s| s.name == expected),
                "missing workspace symbol '{}', got {:?}",
                expected,
                all_syms
            );
        }

        // Verify 200-symbol cap on a large synthetic document
        let mut big = String::new();
        for i in 0..250 {
            big.push_str(&format!("fn fn_{}() {{}}\n", i));
        }
        let uri_big = Url::parse("file:///ws_big.ul").unwrap();
        server.documents.insert(uri_big, big);
        let capped = server.compute_workspace_symbols(&WorkspaceSymbolParams {
            query: String::new(),
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        });
        assert_eq!(capped.len(), MAX_WORKSPACE_SYMBOLS);
    }

    #[test]
    fn test_signature_help_active_parameter_and_nested_calls() {
        let src = concat!(
            "fn add3(alpha: i32, beta: i32, gamma: i32) -> i32 {\n",
            "    return alpha + beta + gamma;\n",
            "}\n",
            "fn pair_sum(x: i32, y: i32) -> i32 { return x + y; }\n",
            "fn main() {\n",
            "    let _r = add3(1, pair_sum(2, 3), 4);\n",
            "    let _u = add3(10, \"🚀\", 30);\n",
            "}\n",
        );
        let uri = Url::parse("file:///sig_help.ul").unwrap();
        let mut server = ULanguageServer::new();
        server.documents.insert(uri.clone(), src.to_string());

        let query = |byte_off: usize| {
            let pos = byte_offset_to_utf16_pos(src, byte_off);
            server.compute_signature_help(&SignatureHelpParams {
                text_document_position_params: TextDocumentPositionParams {
                    text_document: TextDocumentIdentifier { uri: uri.clone() },
                    position: pos,
                },
                work_done_progress_params: Default::default(),
                context: None,
            })
        };

        // Cursor at `1` inside `add3(1, ...)` -> param 0
        let h0 = query(src.find("add3(1,").unwrap() + 5).expect("sig help 0");
        assert_eq!(h0.active_parameter, Some(0));
        assert_eq!(h0.signatures[0].parameters.as_ref().unwrap().len(), 3);
        assert!(h0.signatures[0].label.contains("fn add3(alpha: i32, beta: i32, gamma: i32) -> i32"));

        // Cursor inside nested `pair_sum(2, 3)` after `, ` -> pair_sum param 1
        let h_nested = query(src.find("pair_sum(2, 3)").unwrap() + 12).expect("sig help nested");
        assert!(h_nested.signatures[0].label.starts_with("fn pair_sum("));
        assert_eq!(h_nested.active_parameter, Some(1));

        // Cursor after nested call closing `), ` -> outer add3 param 2
        let h2 = query(src.find("pair_sum(2, 3), 4").unwrap() + 16).expect("sig help 2");
        assert!(h2.signatures[0].label.starts_with("fn add3("));
        assert_eq!(h2.active_parameter, Some(2));

        // UTF-16 emoji argument before cursor still tracks param 2
        let h_emoji = query(src.find("\"🚀\", 30").unwrap() + "\"🚀\", ".len())
            .expect("sig help emoji");
        assert!(h_emoji.signatures[0].label.starts_with("fn add3("));
        assert_eq!(h_emoji.active_parameter, Some(2));
    }

    #[test]
    fn test_inlay_hints_untyped_only_and_utf16() {
        let src = concat!(
            "fn make_num() -> i64 { return 7; }\n",
            "fn main() {\n",
            "    // 🚀 café\n",
            "    let a = 42;\n",
            "    var b = true;\n",
            "    let c = make_num();\n",
            "    let s = string_from(\"hi\");\n",
            "    let explicit: i64 = 99;\n",
            "    let _ = 123;\n",
            "    let emoji = \"🚀\"; print(emoji);\n",
            "}\n",
        );
        let uri = Url::parse("file:///inlay.ul").unwrap();
        let mut server = ULanguageServer::new();
        server.documents.insert(uri.clone(), src.to_string());

        let resp = server.handle_request(Request::new(
            lsp_server::RequestId::from(14),
            "textDocument/inlayHint".to_string(),
            serde_json::json!({
                "textDocument": { "uri": uri },
                "range": {
                    "start": { "line": 0, "character": 0 },
                    "end": { "line": 20, "character": 0 }
                }
            }),
        ));
        assert!(resp.error.is_none());
        let hints: Vec<InlayHint> = serde_json::from_value(resp.result.unwrap()).unwrap();

        let by_line: HashMap<u32, (&InlayHint, String)> = hints
            .iter()
            .map(|h| {
                let lbl = match &h.label {
                    InlayHintLabel::String(s) => s.clone(),
                    _ => panic!("expected string inlay label"),
                };
                (h.position.line, (h, lbl))
            })
            .collect();

        assert_eq!(by_line.get(&3).map(|(_, s)| s.as_str()), Some(": i32"));
        assert_eq!(by_line.get(&3).unwrap().0.kind, Some(InlayHintKind::TYPE));
        assert_eq!(by_line.get(&4).map(|(_, s)| s.as_str()), Some(": bool"));
        assert_eq!(by_line.get(&5).map(|(_, s)| s.as_str()), Some(": i64"));
        assert_eq!(by_line.get(&6).map(|(_, s)| s.as_str()), Some(": String"));
        assert!(by_line.get(&7).is_none(), "explicitly typed `let` must be skipped");
        assert!(by_line.get(&8).is_none(), "wildcard `_` must be skipped");
        assert_eq!(by_line.get(&9).map(|(_, s)| s.as_str()), Some(": str"));
        // Verify exact UTF-16 position right after `emoji` (`    let emoji` = 13 chars)
        assert_eq!(by_line.get(&9).unwrap().0.position, Position::new(9, 13));
    }

    #[test]
    fn test_semantic_tokens_delta_encoding_and_utf16_multiline() {
        let src = concat!(
            "// 🚀 café comment\n",
            "/* multi\n",
            "   line 🚀 */\n",
            "fn greet(msg: String) -> i32 {\n",
            "    let s = \"héllo 🚀\";\n",
            "    print(s);\n",
            "    return 42;\n",
            "}\n",
        );
        let uri = Url::parse("file:///sem.ul").unwrap();
        let mut server = ULanguageServer::new();
        server.documents.insert(uri.clone(), src.to_string());

        let caps_json = serde_json::to_value(server_capabilities()).unwrap();
        assert_eq!(caps_json["referencesProvider"], serde_json::json!(true));
        assert_eq!(caps_json["workspaceSymbolProvider"], serde_json::json!(true));
        assert_eq!(caps_json["inlayHintProvider"], serde_json::json!(true));
        assert_eq!(
            caps_json["signatureHelpProvider"]["triggerCharacters"],
            serde_json::json!(["(", ","])
        );
        assert_eq!(
            caps_json["semanticTokensProvider"]["legend"]["tokenTypes"],
            serde_json::json!([
                "keyword",
                "function",
                "type",
                "parameter",
                "string",
                "number",
                "comment",
                "operator",
                "macro"
            ])
        );

        let resp = server.handle_request(Request::new(
            lsp_server::RequestId::from(15),
            "textDocument/semanticTokens/full".to_string(),
            serde_json::json!({
                "textDocument": { "uri": uri }
            }),
        ));
        assert!(resp.error.is_none());
        let SemanticTokensResult::Tokens(tokens) =
            serde_json::from_value::<Option<SemanticTokensResult>>(resp.result.unwrap())
                .unwrap()
                .expect("expected semantic tokens")
        else {
            panic!("expected full SemanticTokens variant");
        };
        assert!(!tokens.data.is_empty());

        // Decode deltas and verify strictly monotonic single-line UTF-16 ranges!
        let lines: Vec<&str> = src.split('\n').collect();
        let mut cur_line = 0u32;
        let mut cur_col = 0u32;
        let mut decoded: Vec<(u32, u32, u32, u32)> = Vec::new();
        for tok in &tokens.data {
            cur_line += tok.delta_line;
            if tok.delta_line == 0 {
                cur_col += tok.delta_start;
            } else {
                cur_col = tok.delta_start;
            }
            assert!(tok.length > 0);
            let line_u16_len = lines[cur_line as usize].encode_utf16().count() as u32;
            assert!(
                cur_col + tok.length <= line_u16_len,
                "token out of line bounds: line={} col={} len={} line_u16={}",
                cur_line,
                cur_col,
                tok.length,
                line_u16_len
            );
            decoded.push((cur_line, cur_col, tok.length, tok.token_type));
        }

        // Verify key token classifications across lines
        // Line 0: `// 🚀 café comment` (comment)
        assert!(decoded.iter().any(|&(l, c, _, tt)| l == 0 && c == 0 && tt == ST_COMMENT));
        // Line 3: `fn` (keyword), `greet` (function), `msg` (parameter), `String` (type), `->` (operator), `i32` (type)
        assert!(decoded.iter().any(|&(l, c, _, tt)| l == 3 && c == 0 && tt == ST_KEYWORD));
        assert!(decoded.iter().any(|&(l, c, _, tt)| l == 3 && c == 3 && tt == ST_FUNCTION));
        assert!(decoded.iter().any(|&(l, c, _, tt)| l == 3 && c == 9 && tt == ST_PARAMETER));
        assert!(decoded.iter().any(|&(l, c, _, tt)| l == 3 && c == 14 && tt == ST_TYPE));
        assert!(decoded.iter().any(|&(l, c, _, tt)| l == 3 && c == 22 && tt == ST_OPERATOR));
        assert!(decoded.iter().any(|&(l, c, _, tt)| l == 3 && c == 25 && tt == ST_TYPE));
        // Line 4: `"héllo 🚀"` (string) with exact UTF-16 length: " + h + é + l + l + o + space + 🚀(2) + " = 10
        assert!(decoded.iter().any(|&(l, c, len, tt)| l == 4 && c == 12 && len == 10 && tt == ST_STRING));
        // Line 6: `42` (number)
        assert!(decoded.iter().any(|&(l, c, len, tt)| l == 6 && c == 11 && len == 2 && tt == ST_NUMBER));
    }
}
