//! Built-in Model Context Protocol (MCP) server for U-Lang over stdio.
//!
//! Speaks JSON-RPC 2.0 over newline-delimited `stdin`/`stdout` (protocol version
//! `2024-11-05`) with zero additional dependencies beyond `std`, `serde`, and
//! `serde_json`. Diagnostic logs, if any, must go to `stderr`; `stdout` is
//! reserved strictly for JSON-RPC frames.

use crate::ai_assistant::sanitize_child_command;
use crate::ast::{
    ActorDecl, ConstDecl, Declaration, EnumDecl, FunctionDecl, Param, Program, StructDecl,
    TraitDecl, TraitMethodSig, Type, TypeParam,
};
use crate::diagnostics::Diagnostic;
use crate::error_codes;
use crate::lexer::Lexer;
use crate::module_loader::discover_stdlib_dir;
use crate::parser::Parser;
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

const MCP_PROTOCOL_VERSION: &str = "2024-11-05";
const SERVER_NAME: &str = "ul-mcp";
const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

const JSONRPC_PARSE_ERROR: i64 = -32700;
const JSONRPC_INVALID_REQUEST: i64 = -32600;
const JSONRPC_METHOD_NOT_FOUND: i64 = -32601;
const JSONRPC_INVALID_PARAMS: i64 = -32602;
const MCP_RESOURCE_NOT_FOUND: i64 = -32002;

struct ResourceEntry {
    uri: &'static str,
    name: &'static str,
    description: &'static str,
    mime_type: &'static str,
    content: &'static str,
}

static RESOURCES: &[ResourceEntry] = &[
    ResourceEntry {
        uri: "ulang://cheatsheet",
        name: "U-Lang Cheat Sheet",
        description: "Single-page reference for U-Lang syntax, types, ownership, stdlib, CLI targets, and common traps.",
        mime_type: "text/markdown",
        content: include_str!("../../docs/CHEATSHEET.md"),
    },
    ResourceEntry {
        uri: "ulang://error-codes",
        name: "U-Lang Error Codes",
        description: "Catalog of compiler diagnostic error (E0xxx) and warning (W0xxx) codes.",
        mime_type: "text/markdown",
        content: include_str!("../../docs/ERROR_CODES.md"),
    },
    ResourceEntry {
        uri: "ulang://llms",
        name: "U-Lang llms.txt",
        description: "Concise overview of U-Lang capabilities, references, and ecosystem layout.",
        mime_type: "text/plain",
        content: include_str!("../../llms.txt"),
    },
    ResourceEntry {
        uri: "ulang://ul-toml-schema",
        name: "ul.toml JSON Schema",
        description: "JSON Schema (Draft 2020-12) for validating U-Lang ul.toml manifests.",
        mime_type: "application/schema+json",
        content: include_str!("../../docs/ul.toml.schema.json"),
    },
];

/// Run the MCP server loop over `stdin`/`stdout` using newline-delimited JSON-RPC 2.0.
pub fn run_mcp_stdio() -> Result<(), String> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = stdin.lock();
    let mut writer = stdout.lock();
    let mut line = String::new();

    loop {
        line.clear();
        let bytes = reader
            .read_line(&mut line)
            .map_err(|e| format!("failed to read from stdin: {}", e))?;
        if bytes == 0 {
            break;
        }
        if let Some(response) = handle_request_line(&line) {
            writeln!(writer, "{}", response)
                .map_err(|e| format!("failed to write to stdout: {}", e))?;
            writer
                .flush()
                .map_err(|e| format!("failed to flush stdout: {}", e))?;
        }
    }

    Ok(())
}

/// Process a single JSON-RPC 2.0 line and return an optional JSON-RPC response line.
///
/// Blank lines and JSON-RPC notifications (messages without an `"id"` field) return `None`.
pub fn handle_request_line(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }

    let request: Value = match serde_json::from_str(trimmed) {
        Ok(v) => v,
        Err(e) => {
            return Some(error_response(
                Value::Null,
                JSONRPC_PARSE_ERROR,
                format!("parse error: {}", e),
            ));
        }
    };

    let Some(obj) = request.as_object() else {
        return Some(error_response(
            Value::Null,
            JSONRPC_INVALID_REQUEST,
            "invalid request: expected JSON object".to_string(),
        ));
    };

    let id_opt = obj.get("id").cloned();

    if let Some(version) = obj.get("jsonrpc") {
        if version.as_str() != Some("2.0") {
            return Some(error_response(
                id_opt.unwrap_or(Value::Null),
                JSONRPC_INVALID_REQUEST,
                "invalid request: jsonrpc must be \"2.0\"".to_string(),
            ));
        }
    }

    let method = match obj.get("method").and_then(Value::as_str) {
        Some(m) => m,
        None => {
            return Some(error_response(
                id_opt.unwrap_or(Value::Null),
                JSONRPC_INVALID_REQUEST,
                "invalid request: missing string \"method\" field".to_string(),
            ));
        }
    };

    // Notifications omit `id` and must not receive a response.
    let id = id_opt?;

    let params = obj.get("params").cloned().unwrap_or_else(|| json!({}));

    let outcome = match method {
        "initialize" => Ok(handle_initialize()),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(handle_tools_list()),
        "tools/call" => handle_tools_call(&params),
        "resources/list" => Ok(handle_resources_list()),
        "resources/read" => handle_resources_read(&params),
        other => Err((
            JSONRPC_METHOD_NOT_FOUND,
            format!("method not found: {}", other),
        )),
    };

    Some(match outcome {
        Ok(result) => success_response(id, result),
        Err((code, message)) => error_response(id, code, message),
    })
}

fn success_response(id: Value, result: Value) -> String {
    serde_json::to_string(&json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result
    }))
    .expect("JSON-RPC response serialization should not fail")
}

fn error_response(id: Value, code: i64, message: String) -> String {
    serde_json::to_string(&json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message
        }
    }))
    .expect("JSON-RPC error serialization should not fail")
}

fn handle_initialize() -> Value {
    json!({
        "protocolVersion": MCP_PROTOCOL_VERSION,
        "capabilities": {
            "tools": {},
            "resources": {}
        },
        "serverInfo": {
            "name": SERVER_NAME,
            "version": SERVER_VERSION
        }
    })
}

fn handle_tools_list() -> Value {
    json!({
        "tools": [
            {
                "name": "check",
                "description": "Lex, parse, type-check, ownership-check, and concurrency-check a .ul file.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "file": { "type": "string", "description": "Path to the .ul source file." }
                    },
                    "required": ["file"],
                    "additionalProperties": false
                }
            },
            {
                "name": "build",
                "description": "Compile a .ul file using `ul build --json` with optional release, target, profile, and emit flags.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "file": { "type": "string", "description": "Path to the .ul source file." },
                        "release": { "type": "boolean", "description": "Build with release optimizations." },
                        "target": { "type": "string", "description": "Optional target triple (e.g. wasm32-wasi, wasm32-freestanding)." },
                        "profile": { "type": "string", "description": "Optional build profile (e.g. embedded-no-alloc)." },
                        "emit_c": { "type": "boolean", "description": "Save generated C file alongside the output binary." },
                        "emit_llvm": { "type": "boolean", "description": "Emit textual LLVM IR (.ll) instead of linking via C." },
                        "no_link": { "type": "boolean", "description": "Emit C code only without invoking the C compiler." }
                    },
                    "required": ["file"],
                    "additionalProperties": false
                }
            },
            {
                "name": "test",
                "description": "Discover and run top-level zero-arg void `fn test_*()` functions with leak checking.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "file": { "type": "string", "description": "Optional path to a .ul file (defaults to project entry)." }
                    },
                    "additionalProperties": false
                }
            },
            {
                "name": "fmt",
                "description": "Format a .ul file in place or verify canonical formatting with check=true.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "file": { "type": "string", "description": "Path to the .ul file (or directory when check=true)." },
                        "check": { "type": "boolean", "description": "If true, check formatting without modifying files (default: false)." }
                    },
                    "required": ["file"],
                    "additionalProperties": false
                }
            },
            {
                "name": "lint",
                "description": "Lint a .ul file for style and naming convention warnings.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "file": { "type": "string", "description": "Path to the .ul source file." }
                    },
                    "required": ["file"],
                    "additionalProperties": false
                }
            },
            {
                "name": "explain_error",
                "description": "Return offline explanation and examples for a compiler diagnostic code (e.g. E0301, W0202).",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "code": { "type": "string", "description": "Diagnostic code (e.g. E0410)." }
                    },
                    "required": ["code"],
                    "additionalProperties": false
                }
            },
            {
                "name": "stdlib_lookup",
                "description": "Inspect U-Lang standard library modules and items, optionally filtered by module and substring query.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "module": { "type": "string", "description": "Exact module name filter (e.g. \"std.str\" or \"str\")." },
                        "query": { "type": "string", "description": "Case-insensitive substring filter matched against name, signature, and doc." }
                    },
                    "additionalProperties": false
                }
            },
            {
                "name": "doc",
                "description": "Extract a structured JSON API symbol index for a .ul file or directory.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Path to a .ul file or directory containing .ul files." }
                    },
                    "required": ["path"],
                    "additionalProperties": false
                }
            }
        ]
    })
}

fn handle_resources_list() -> Value {
    let list: Vec<Value> = RESOURCES
        .iter()
        .map(|r| {
            json!({
                "uri": r.uri,
                "name": r.name,
                "description": r.description,
                "mimeType": r.mime_type
            })
        })
        .collect();
    json!({ "resources": list })
}

fn handle_resources_read(params: &Value) -> Result<Value, (i64, String)> {
    let uri = params
        .as_object()
        .and_then(|m| m.get("uri"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            (
                JSONRPC_INVALID_PARAMS,
                "invalid params: \"uri\" string is required".to_string(),
            )
        })?;

    let entry = RESOURCES
        .iter()
        .find(|r| r.uri == uri)
        .ok_or_else(|| (MCP_RESOURCE_NOT_FOUND, format!("resource not found: {}", uri)))?;

    Ok(json!({
        "contents": [
            {
                "uri": entry.uri,
                "mimeType": entry.mime_type,
                "text": entry.content
            }
        ]
    }))
}

fn handle_tools_call(params: &Value) -> Result<Value, (i64, String)> {
    let obj = params.as_object().ok_or_else(|| {
        (
            JSONRPC_INVALID_PARAMS,
            "invalid params: expected JSON object".to_string(),
        )
    })?;

    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            (
                JSONRPC_INVALID_PARAMS,
                "invalid params: missing string \"name\"".to_string(),
            )
        })?;

    let empty_map = Map::new();
    let args = match obj.get("arguments") {
        None => &empty_map,
        Some(v) => v.as_object().ok_or_else(|| {
            (
                JSONRPC_INVALID_PARAMS,
                "invalid params: \"arguments\" must be an object".to_string(),
            )
        })?,
    };

    match name {
        "check" => {
            let file = require_str(args, "file")?;
            let cli_args = vec!["check".to_string(), "--json".to_string(), "--".to_string(), file];
            Ok(run_cli_json(&cli_args))
        }
        "build" => {
            let file = require_str(args, "file")?;
            let release = optional_bool(args, "release")?.unwrap_or(false);
            let target = optional_str(args, "target")?;
            let profile = optional_str(args, "profile")?;
            let emit_c = optional_bool(args, "emit_c")?.unwrap_or(false);
            let emit_llvm = optional_bool(args, "emit_llvm")?.unwrap_or(false);
            let no_link = optional_bool(args, "no_link")?.unwrap_or(false);

            let mut cli_args = vec!["build".to_string(), "--json".to_string()];
            if release {
                cli_args.push("--release".to_string());
            }
            if let Some(t) = target {
                if t.contains('\0') {
                    return Err((
                        JSONRPC_INVALID_PARAMS,
                        "invalid params: \"target\" must not contain NUL bytes".to_string(),
                    ));
                }
                cli_args.push(format!("--target={}", t));
            }
            if let Some(p) = profile {
                if p.contains('\0') {
                    return Err((
                        JSONRPC_INVALID_PARAMS,
                        "invalid params: \"profile\" must not contain NUL bytes".to_string(),
                    ));
                }
                cli_args.push(format!("--profile={}", p));
            }
            if emit_c {
                cli_args.push("--emit-c".to_string());
            }
            if emit_llvm {
                cli_args.push("--emit-llvm".to_string());
            }
            if no_link {
                cli_args.push("--no-link".to_string());
            }
            cli_args.push("--".to_string());
            cli_args.push(file);

            Ok(run_cli_json(&cli_args))
        }
        "test" => {
            let file = optional_str(args, "file")?;
            let mut cli_args = vec!["test".to_string(), "--json".to_string()];
            if let Some(f) = file {
                cli_args.push("--".to_string());
                cli_args.push(f);
            }
            Ok(run_cli_json(&cli_args))
        }
        "fmt" => {
            let file = require_str(args, "file")?;
            let check = optional_bool(args, "check")?.unwrap_or(false);
            let mode_flag = if check { "--check" } else { "--write" };
            let cli_args = vec![
                "fmt".to_string(),
                mode_flag.to_string(),
                "--json".to_string(),
                "--".to_string(),
                file,
            ];
            Ok(run_cli_json(&cli_args))
        }
        "lint" => {
            let file = require_str(args, "file")?;
            let cli_args = vec!["lint".to_string(), "--json".to_string(), "--".to_string(), file];
            Ok(run_cli_json(&cli_args))
        }
        "explain_error" => {
            let code = require_str(args, "code")?;
            Ok(tool_explain_error(&code))
        }
        "stdlib_lookup" => {
            let module = optional_str(args, "module")?;
            let query = optional_str(args, "query")?;
            Ok(tool_stdlib_lookup(module.as_deref(), query.as_deref()))
        }
        "doc" => {
            let path = require_str(args, "path")?;
            Ok(tool_doc(&path))
        }
        other => Err((
            JSONRPC_INVALID_PARAMS,
            format!("unknown tool: {}", other),
        )),
    }
}

fn require_str(args: &Map<String, Value>, key: &str) -> Result<String, (i64, String)> {
    match args.get(key).and_then(Value::as_str) {
        Some(s) => Ok(s.to_string()),
        None => Err((
            JSONRPC_INVALID_PARAMS,
            format!("invalid params: \"{}\" string is required", key),
        )),
    }
}

fn optional_str(args: &Map<String, Value>, key: &str) -> Result<Option<String>, (i64, String)> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_str().map(|s| Some(s.to_string())).ok_or_else(|| {
            (
                JSONRPC_INVALID_PARAMS,
                format!("invalid params: \"{}\" must be a string", key),
            )
        }),
    }
}

fn optional_bool(args: &Map<String, Value>, key: &str) -> Result<Option<bool>, (i64, String)> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_bool().map(Some).ok_or_else(|| {
            (
                JSONRPC_INVALID_PARAMS,
                format!("invalid params: \"{}\" must be a boolean", key),
            )
        }),
    }
}

fn mcp_tool_result(payload: &Value, is_error: bool) -> Value {
    let text = serde_json::to_string_pretty(payload)
        .expect("tool payload serialization should not fail");
    json!({
        "content": [
            {
                "type": "text",
                "text": text
            }
        ],
        "isError": is_error
    })
}

fn run_cli_json(args: &[String]) -> Value {
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            return mcp_tool_result(
                &json!({
                    "ok": false,
                    "error": format!("failed to locate current executable: {}", e)
                }),
                true,
            );
        }
    };

    let mut cmd = Command::new(exe);
    cmd.args(args);
    sanitize_child_command(&mut cmd);

    let output = match cmd.output() {
        Ok(out) => out,
        Err(e) => {
            return mcp_tool_result(
                &json!({
                    "ok": false,
                    "error": format!("failed to execute ul subprocess: {}", e)
                }),
                true,
            );
        }
    };

    let ok = output.status.success();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let trimmed = stdout.trim();

    if !trimmed.is_empty() {
        if let Ok(parsed) = serde_json::from_str::<Value>(trimmed) {
            return mcp_tool_result(&parsed, !ok);
        }
    }

    mcp_tool_result(
        &json!({
            "ok": ok,
            "exit_code": output.status.code(),
            "stdout": stdout.as_ref(),
            "stderr": stderr.as_ref()
        }),
        !ok,
    )
}

fn tool_explain_error(code: &str) -> Value {
    match error_codes::explain_code(code) {
        Some(info) => mcp_tool_result(
            &json!({
                "ok": true,
                "code": info.code,
                "title": info.title,
                "explanation": info.explanation,
                "bad_example": info.bad_example,
                "fixed_example": info.fixed_example
            }),
            false,
        ),
        None => mcp_tool_result(
            &json!({
                "ok": false,
                "code": code.trim(),
                "error": format!("unknown diagnostic code '{}'", code.trim())
            }),
            true,
        ),
    }
}

fn locate_stdlib_dir() -> Option<PathBuf> {
    if let Ok(env_dir) = std::env::var("ULANG_STDLIB_DIR") {
        let p = PathBuf::from(env_dir);
        if p.is_dir() {
            return Some(p);
        }
    }
    if let Some(dir) = discover_stdlib_dir() {
        return Some(dir);
    }
    if let Some(parent) = Path::new(env!("CARGO_MANIFEST_DIR")).parent() {
        let cand = parent.join("stdlib");
        if cand.is_dir() {
            return Some(cand);
        }
    }
    None
}

fn normalize_stdlib_module_name(raw: &str) -> String {
    let trimmed = raw.trim().to_ascii_lowercase();
    trimmed
        .strip_prefix("std.")
        .unwrap_or(&trimmed)
        .to_string()
}

fn tool_stdlib_lookup(module_filter: Option<&str>, query: Option<&str>) -> Value {
    let Some(stdlib_dir) = locate_stdlib_dir() else {
        return mcp_tool_result(
            &json!({
                "ok": false,
                "error": "could not locate stdlib/ directory (set ULANG_STDLIB_DIR or UL_STDLIB_DIR)"
            }),
            true,
        );
    };

    let mut files = Vec::new();
    if let Err(e) = collect_ul_files(&stdlib_dir, &mut files) {
        return mcp_tool_result(&json!({ "ok": false, "error": e }), true);
    }
    files.sort();

    let norm_module = module_filter
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(normalize_stdlib_module_name);
    let norm_query = query
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase());

    let mut modules = Vec::new();
    for file in &files {
        let stem = file
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("module");

        if let Some(target_mod) = &norm_module {
            if stem.to_ascii_lowercase() != *target_mod {
                continue;
            }
        }

        let source = match fs::read_to_string(file) {
            Ok(s) => s,
            Err(e) => {
                return mcp_tool_result(
                    &json!({
                        "ok": false,
                        "error": format!("failed to read '{}': {}", file.display(), e)
                    }),
                    true,
                );
            }
        };

        let display = file.display().to_string();
        let module_name = format!("std.{}", stem);
        let mut module_doc = match extract_module_doc(&source, &module_name, Some(&display)) {
            Ok(doc) => doc,
            Err(diags) => {
                return mcp_tool_result(
                    &json!({
                        "ok": false,
                        "file": display,
                        "diagnostics": diags
                    }),
                    true,
                );
            }
        };

        if let Some(q) = &norm_query {
            module_doc.items.retain(|item| item_matches_query(item, q));
            if module_doc.items.is_empty() {
                continue;
            }
        }

        modules.push(module_doc);
    }

    let index = DocIndex {
        schema_version: 1,
        modules,
    };
    let val = serde_json::to_value(&index).expect("DocIndex serialization should not fail");
    mcp_tool_result(&val, false)
}

fn item_matches_query(item: &DocItem, query_lower: &str) -> bool {
    if item.name.to_ascii_lowercase().contains(query_lower)
        || item.signature.to_ascii_lowercase().contains(query_lower)
        || item.doc.to_ascii_lowercase().contains(query_lower)
    {
        return true;
    }
    item.fields
        .iter()
        .chain(item.variants.iter())
        .chain(item.methods.iter())
        .any(|m| {
            m.name.to_ascii_lowercase().contains(query_lower)
                || m.signature.to_ascii_lowercase().contains(query_lower)
                || m.doc.to_ascii_lowercase().contains(query_lower)
        })
}

fn tool_doc(raw_path: &str) -> Value {
    let path = Path::new(raw_path);
    if !path.exists() {
        return mcp_tool_result(
            &json!({
                "ok": false,
                "error": format!("path does not exist: '{}'", raw_path)
            }),
            true,
        );
    }

    let files = if path.is_dir() {
        let mut collected = Vec::new();
        if let Err(e) = collect_ul_files(path, &mut collected) {
            return mcp_tool_result(&json!({ "ok": false, "error": e }), true);
        }
        collected.sort();
        if collected.is_empty() {
            return mcp_tool_result(
                &json!({
                    "ok": false,
                    "error": format!("no .ul files found in '{}'", raw_path)
                }),
                true,
            );
        }
        collected
    } else {
        vec![path.to_path_buf()]
    };

    let mut modules = Vec::with_capacity(files.len());
    for file in &files {
        let source = match fs::read_to_string(file) {
            Ok(s) => s,
            Err(e) => {
                return mcp_tool_result(
                    &json!({
                        "ok": false,
                        "error": format!("failed to read '{}': {}", file.display(), e)
                    }),
                    true,
                );
            }
        };
        let display = file.display().to_string();
        let module_name = file
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("module");
        match extract_module_doc(&source, module_name, Some(&display)) {
            Ok(doc) => modules.push(doc),
            Err(diags) => {
                return mcp_tool_result(
                    &json!({
                        "ok": false,
                        "file": display,
                        "diagnostics": diags
                    }),
                    true,
                );
            }
        }
    }

    let index = DocIndex {
        schema_version: 1,
        modules,
    };
    let val = serde_json::to_value(&index).expect("DocIndex serialization should not fail");
    mcp_tool_result(&val, false)
}

fn collect_ul_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = fs::read_dir(dir)
        .map_err(|e| format!("failed to read directory '{}': {}", dir.display(), e))?;
    for entry in entries {
        let entry =
            entry.map_err(|e| format!("failed to read entry in '{}': {}", dir.display(), e))?;
        let path = entry.path();
        if path.is_dir() {
            collect_ul_files(&path, out)?;
        } else if path.extension().and_then(|e| e.to_str()) == Some("ul") {
            out.push(path);
        }
    }
    Ok(())
}

// --- In-process JSON symbol index extraction (mirrors `ul doc --format json`) ---

#[derive(Debug, Clone, Serialize)]
struct DocIndex {
    schema_version: u32,
    modules: Vec<ModuleDoc>,
}

#[derive(Debug, Clone, Serialize)]
struct ModuleDoc {
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    items: Vec<DocItem>,
}

#[derive(Debug, Clone, Serialize)]
struct DocItem {
    kind: &'static str,
    name: String,
    visibility: &'static str,
    signature: String,
    doc: String,
    line: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    assoc_types: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    fields: Vec<DocMember>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    variants: Vec<DocMember>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    methods: Vec<DocMember>,
}

#[derive(Debug, Clone, Serialize)]
struct DocMember {
    name: String,
    signature: String,
    doc: String,
    line: usize,
}

fn extract_module_doc(
    source: &str,
    module_name: &str,
    path: Option<&str>,
) -> Result<ModuleDoc, Vec<Diagnostic>> {
    let tokens = Lexer::new(source).tokenize().map_err(|d| vec![d])?;
    let program = Parser::new(tokens).parse().map_err(|d| vec![d])?;
    let lines: Vec<&str> = source.lines().collect();
    Ok(build_module_doc(&program, &lines, module_name, path))
}

fn extract_doc_comment(lines: &[&str], decl_line: usize) -> String {
    if decl_line <= 1 || lines.is_empty() {
        return String::new();
    }

    let mut idx = (decl_line - 2).min(lines.len() - 1);
    let mut collected = Vec::new();

    loop {
        let trimmed = lines[idx].trim_start();
        if let Some(rest) = trimmed.strip_prefix("///") {
            let text = rest.strip_prefix(' ').unwrap_or(rest);
            collected.push(text.to_string());
        } else if let Some(rest) = trimmed.strip_prefix("//") {
            let text = rest.strip_prefix(' ').unwrap_or(rest);
            collected.push(text.to_string());
        } else if trimmed.starts_with("#[") && collected.is_empty() {
            // Skip attribute lines immediately above the declaration so doc comments attach.
        } else {
            break;
        }

        if idx == 0 {
            break;
        }
        idx -= 1;
    }

    collected.reverse();
    collected.join("\n").trim().to_string()
}

fn fmt_type_params(type_params: &[TypeParam]) -> String {
    if type_params.is_empty() {
        return String::new();
    }
    let parts: Vec<String> = type_params
        .iter()
        .map(|tp| {
            if tp.bounds.is_empty() {
                tp.name.clone()
            } else {
                format!("{}: {}", tp.name, tp.bounds.join(" + "))
            }
        })
        .collect();
    format!("<{}>", parts.join(", "))
}

fn fmt_params(params: &[Param]) -> String {
    params
        .iter()
        .map(|p| {
            if p.is_self {
                match &p.ty {
                    Type::Ref { mutable: true, .. } => "&mut self".to_string(),
                    Type::Ref { mutable: false, .. } => "&self".to_string(),
                    _ => "self".to_string(),
                }
            } else {
                format!("{}: {}", p.name, p.ty)
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn fmt_fn_sig(f: &FunctionDecl) -> String {
    let vis = if f.is_pub { "pub " } else { "" };
    let async_kw = if f.is_async { "async " } else { "" };
    let tp = fmt_type_params(&f.type_params);
    let params = fmt_params(&f.params);
    if f.return_type == Type::Void {
        format!("{}{}fn {}{}({})", vis, async_kw, f.name, tp, params)
    } else {
        format!(
            "{}{}fn {}{}({}) -> {}",
            vis, async_kw, f.name, tp, params, f.return_type
        )
    }
}

fn fmt_const_sig(c: &ConstDecl) -> String {
    let vis = if c.is_pub { "pub " } else { "" };
    format!("{}const {}: {}", vis, c.name, c.ty)
}

fn fmt_struct_header(s: &StructDecl) -> String {
    let vis = if s.is_pub { "pub " } else { "" };
    format!("{}type {}{}", vis, s.name, fmt_type_params(&s.type_params))
}

fn fmt_enum_header(e: &EnumDecl) -> String {
    let vis = if e.is_pub { "pub " } else { "" };
    format!("{}enum {}{}", vis, e.name, fmt_type_params(&e.type_params))
}

fn fmt_trait_header(t: &TraitDecl) -> String {
    let vis = if t.is_pub { "pub " } else { "" };
    format!("{}trait {}", vis, t.name)
}

fn fmt_actor_header(a: &ActorDecl) -> String {
    let vis = if a.is_pub { "pub " } else { "" };
    format!("{}actor {}", vis, a.name)
}

fn fmt_trait_method_sig(m: &TraitMethodSig) -> String {
    let params = fmt_params(&m.params);
    let ret = if m.return_type == Type::Void {
        String::new()
    } else {
        format!(" -> {}", m.return_type)
    };
    if m.body.is_some() {
        format!("fn {}({}){} {{ /* default */ }}", m.name, params, ret)
    } else {
        format!("fn {}({}){};", m.name, params, ret)
    }
}

fn build_module_doc(
    program: &Program,
    lines: &[&str],
    module_name: &str,
    path: Option<&str>,
) -> ModuleDoc {
    let mut items = Vec::new();
    for decl in &program.declarations {
        match decl {
            Declaration::Const(c) => items.push(DocItem {
                kind: "const",
                name: c.name.clone(),
                visibility: if c.is_pub { "pub" } else { "private" },
                signature: fmt_const_sig(c),
                doc: extract_doc_comment(lines, c.span.line),
                line: c.span.line,
                assoc_types: Vec::new(),
                fields: Vec::new(),
                variants: Vec::new(),
                methods: Vec::new(),
            }),
            Declaration::Function(f) => items.push(DocItem {
                kind: "fn",
                name: f.name.clone(),
                visibility: if f.is_pub { "pub" } else { "private" },
                signature: fmt_fn_sig(f),
                doc: extract_doc_comment(lines, f.span.line),
                line: f.span.line,
                assoc_types: Vec::new(),
                fields: Vec::new(),
                variants: Vec::new(),
                methods: Vec::new(),
            }),
            Declaration::Struct(s) => items.push(DocItem {
                kind: "struct",
                name: s.name.clone(),
                visibility: if s.is_pub { "pub" } else { "private" },
                signature: fmt_struct_header(s),
                doc: extract_doc_comment(lines, s.span.line),
                line: s.span.line,
                assoc_types: Vec::new(),
                fields: s
                    .fields
                    .iter()
                    .map(|field| DocMember {
                        name: field.name.clone(),
                        signature: format!("{}: {}", field.name, field.ty),
                        doc: extract_doc_comment(lines, field.span.line),
                        line: field.span.line,
                    })
                    .collect(),
                variants: Vec::new(),
                methods: Vec::new(),
            }),
            Declaration::Enum(e) => items.push(DocItem {
                kind: "enum",
                name: e.name.clone(),
                visibility: if e.is_pub { "pub" } else { "private" },
                signature: fmt_enum_header(e),
                doc: extract_doc_comment(lines, e.span.line),
                line: e.span.line,
                assoc_types: Vec::new(),
                fields: Vec::new(),
                variants: e
                    .variants
                    .iter()
                    .map(|v| DocMember {
                        name: v.name.clone(),
                        signature: match &v.payload {
                            Some(ty) => format!("{}({})", v.name, ty),
                            None => v.name.clone(),
                        },
                        doc: extract_doc_comment(lines, v.span.line),
                        line: v.span.line,
                    })
                    .collect(),
                methods: Vec::new(),
            }),
            Declaration::Trait(t) => items.push(DocItem {
                kind: "trait",
                name: t.name.clone(),
                visibility: if t.is_pub { "pub" } else { "private" },
                signature: fmt_trait_header(t),
                doc: extract_doc_comment(lines, t.span.line),
                line: t.span.line,
                assoc_types: t.assoc_types.clone(),
                fields: Vec::new(),
                variants: Vec::new(),
                methods: t
                    .methods
                    .iter()
                    .map(|m| DocMember {
                        name: m.name.clone(),
                        signature: fmt_trait_method_sig(m),
                        doc: extract_doc_comment(lines, m.span.line),
                        line: m.span.line,
                    })
                    .collect(),
            }),
            Declaration::Actor(a) => items.push(DocItem {
                kind: "actor",
                name: a.name.clone(),
                visibility: if a.is_pub { "pub" } else { "private" },
                signature: fmt_actor_header(a),
                doc: extract_doc_comment(lines, a.span.line),
                line: a.span.line,
                assoc_types: Vec::new(),
                fields: a
                    .state_vars
                    .iter()
                    .map(|sv| DocMember {
                        name: sv.name.clone(),
                        signature: match &sv.ty {
                            Some(ty) => format!("{}: {}", sv.name, ty),
                            None => sv.name.clone(),
                        },
                        doc: extract_doc_comment(lines, sv.span.line),
                        line: sv.span.line,
                    })
                    .collect(),
                variants: Vec::new(),
                methods: a
                    .methods
                    .iter()
                    .map(|m| DocMember {
                        name: m.name.clone(),
                        signature: fmt_fn_sig(m),
                        doc: extract_doc_comment(lines, m.span.line),
                        line: m.span.line,
                    })
                    .collect(),
            }),
            Declaration::Import(_)
            | Declaration::Impl(_)
            | Declaration::ExternBlock(_)
            | Declaration::UiBlock(_) => {}
        }
    }

    ModuleDoc {
        name: module_name.to_string(),
        path: path.map(str::to_string),
        items,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(req: Value) -> Value {
        let line = serde_json::to_string(&req).unwrap();
        let resp = handle_request_line(&line).expect("expected JSON-RPC response");
        serde_json::from_str(&resp).expect("response must be valid JSON")
    }

    #[test]
    fn test_initialize() {
        let resp = call(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": { "name": "test-client", "version": "0.1.0" }
            }
        }));
        assert_eq!(resp["jsonrpc"], "2.0");
        assert_eq!(resp["id"], 1);
        assert_eq!(resp["result"]["protocolVersion"], "2024-11-05");
        assert!(resp["result"]["capabilities"]["tools"].is_object());
        assert!(resp["result"]["capabilities"]["resources"].is_object());
        assert_eq!(resp["result"]["serverInfo"]["name"], "ul-mcp");
        assert_eq!(
            resp["result"]["serverInfo"]["version"],
            env!("CARGO_PKG_VERSION")
        );
    }

    #[test]
    fn test_notification_initialized_emits_no_response() {
        let line = r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#;
        assert!(handle_request_line(line).is_none());
        assert!(handle_request_line("   ").is_none());
    }

    #[test]
    fn test_ping() {
        let resp = call(json!({
            "jsonrpc": "2.0",
            "id": "ping-1",
            "method": "ping"
        }));
        assert_eq!(resp["id"], "ping-1");
        assert_eq!(resp["result"], json!({}));
    }

    #[test]
    fn test_tools_list_has_all_eight_tools() {
        let resp = call(json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/list"
        }));
        let tools = resp["result"]["tools"]
            .as_array()
            .expect("tools must be an array");
        assert_eq!(tools.len(), 8);

        let expected = [
            "check",
            "build",
            "test",
            "fmt",
            "lint",
            "explain_error",
            "stdlib_lookup",
            "doc",
        ];
        for name in expected {
            let tool = tools
                .iter()
                .find(|t| t["name"].as_str() == Some(name))
                .unwrap_or_else(|| panic!("missing tool '{}'", name));
            assert!(tool["description"].as_str().map(|s| !s.is_empty()).unwrap_or(false));
            assert_eq!(tool["inputSchema"]["type"], "object");
            assert!(tool["inputSchema"]["properties"].is_object());
        }
    }

    #[test]
    fn test_resources_list_and_read() {
        let list_resp = call(json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "resources/list"
        }));
        let resources = list_resp["result"]["resources"]
            .as_array()
            .expect("resources must be an array");
        assert_eq!(resources.len(), 4);

        let cheatsheet = call(json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "resources/read",
            "params": { "uri": "ulang://cheatsheet" }
        }));
        let cs_text = cheatsheet["result"]["contents"][0]["text"]
            .as_str()
            .expect("cheatsheet text");
        assert!(cs_text.contains("U-Lang Cheat Sheet"));

        let schema = call(json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "resources/read",
            "params": { "uri": "ulang://ul-toml-schema" }
        }));
        let schema_text = schema["result"]["contents"][0]["text"]
            .as_str()
            .expect("schema text");
        let parsed: Value =
            serde_json::from_str(schema_text).expect("ul.toml schema must be valid JSON");
        assert!(parsed["properties"]["package"].is_object());

        let missing = call(json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "resources/read",
            "params": { "uri": "ulang://does-not-exist" }
        }));
        assert_eq!(missing["error"]["code"], MCP_RESOURCE_NOT_FOUND);
    }

    #[test]
    fn test_tool_explain_error() {
        let ok_resp = call(json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {
                "name": "explain_error",
                "arguments": { "code": "E0410" }
            }
        }));
        assert_eq!(ok_resp["result"]["isError"], false);
        let text = ok_resp["result"]["content"][0]["text"]
            .as_str()
            .expect("text content");
        let payload: Value = serde_json::from_str(text).expect("valid JSON");
        assert_eq!(payload["ok"], true);
        assert_eq!(payload["code"], "E0410");
        assert!(payload["title"].as_str().map(|s| !s.is_empty()).unwrap_or(false));

        let err_resp = call(json!({
            "jsonrpc": "2.0",
            "id": 8,
            "method": "tools/call",
            "params": {
                "name": "explain_error",
                "arguments": { "code": "E9999" }
            }
        }));
        assert_eq!(err_resp["result"]["isError"], true);
        let err_text = err_resp["result"]["content"][0]["text"]
            .as_str()
            .expect("text content");
        let err_payload: Value = serde_json::from_str(err_text).expect("valid JSON");
        assert_eq!(err_payload["ok"], false);
    }

    #[test]
    fn test_tool_stdlib_lookup() {
        let resp = call(json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "tools/call",
            "params": {
                "name": "stdlib_lookup",
                "arguments": { "module": "std.str" }
            }
        }));
        assert_eq!(resp["result"]["isError"], false);
        let text = resp["result"]["content"][0]["text"]
            .as_str()
            .expect("text content");
        let payload: Value = serde_json::from_str(text).expect("valid JSON");
        assert_eq!(payload["schema_version"], 1);
        let modules = payload["modules"].as_array().expect("modules array");
        assert_eq!(modules.len(), 1);
        assert_eq!(modules[0]["name"], "std.str");
        let items = modules[0]["items"].as_array().expect("items array");
        assert!(items.iter().any(|it| it["name"] == "str_is_empty"));

        let filtered = call(json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {
                "name": "stdlib_lookup",
                "arguments": { "module": "str", "query": "join_with" }
            }
        }));
        assert_eq!(filtered["result"]["isError"], false);
        let f_text = filtered["result"]["content"][0]["text"]
            .as_str()
            .expect("text content");
        let f_payload: Value = serde_json::from_str(f_text).expect("valid JSON");
        let f_items = f_payload["modules"][0]["items"]
            .as_array()
            .expect("filtered items array");
        assert!(f_items.iter().any(|it| it["name"] == "str_join_with"));
        assert!(!f_items.iter().any(|it| it["name"] == "str_is_empty"));
    }

    #[test]
    fn test_invalid_json_and_unknown_method() {
        let parse_err_raw = handle_request_line("{not valid json").expect("expected error");
        let parse_err: Value = serde_json::from_str(&parse_err_raw).unwrap();
        assert_eq!(parse_err["error"]["code"], JSONRPC_PARSE_ERROR);
        assert!(parse_err["id"].is_null());

        let unknown_method = call(json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "does/not/exist"
        }));
        assert_eq!(unknown_method["id"], 11);
        assert_eq!(unknown_method["error"]["code"], JSONRPC_METHOD_NOT_FOUND);

        let bad_params = call(json!({
            "jsonrpc": "2.0",
            "id": 12,
            "method": "tools/call",
            "params": {
                "name": "explain_error",
                "arguments": {}
            }
        }));
        assert_eq!(bad_params["id"], 12);
        assert_eq!(bad_params["error"]["code"], JSONRPC_INVALID_PARAMS);
    }
}
