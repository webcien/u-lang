//! JSON-RPC 2.0-style backend dispatcher for U-Lang Studio.
//!
//! Security invariants:
//! - Zero secret values ever leave this module (only boolean presence flags + env var names).
//! - Every child process command is sanitized via `crate::ai_assistant::sanitize_child_command`.
//! - Every workspace file path is strictly validated against `workspace_root` via
//!   [`resolve_workspace_path`].

use crate::ai_assistant::{
    explain_file, fix_file, generate_code, generate_tests, sanitize_child_command, AiRequestConfig,
    SECRET_ENV_VARS,
};
use crate::ast::{Declaration, FunctionDecl, Program, StmtKind, TuplePattern};
use crate::codegen::wasm::FreestandingConfig;
use crate::diagnostics::{apply_suggested_edits, Diagnostic, SuggestedEdit};
use crate::error_codes;
use crate::formatter::{Formatter, FormatterConfig};
use crate::lexer::Lexer;
use crate::linter::{Linter, LinterConfig};
use crate::module_loader::discover_stdlib_dir;
use crate::package_manager::{discover_manifest, Package};
use crate::packager::android::{package_android_apk, AndroidPackageConfig};
use crate::packager::doctor::{detect_tools, find_in_path};
use crate::packager::linux::{package_linux, LinuxArch, LinuxPackageConfig};
use crate::packager::web::{find_zig_exe, package_web, WebPackageConfig};
use crate::packager::windows::{package_windows, WindowsPackageConfig};
use crate::parser::Parser;
use crate::scaffold::{scaffold_project, ProjectTemplate};
use crate::CompileOptions;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashSet};
use std::env;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_LIST_ENTRIES: usize = 500;
const SKIP_DIRS: &[&str] = &[
    ".git",
    "target",
    "zig",
    "node_modules",
    "build",
    ".ul-studio-preview",
];
const KEYRING_NOTE: &str = "OS keyring evaluation is planned for local interactive sessions; environment variables remain the highest-priority source for CI and headless builds.";

static TOKEN_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Shared state for a running U-Lang Studio session.
#[derive(Debug, Clone)]
pub struct StudioState {
    pub workspace_root: PathBuf,
    pub session_token: String,
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(unix)]
fn fill_os_csprng(buf: &mut [u8]) -> Result<(), String> {
    use std::io::Read;
    let mut file = fs::File::open("/dev/urandom")
        .map_err(|e| format!("Failed to open /dev/urandom: {e}"))?;
    file.read_exact(buf)
        .map_err(|e| format!("Failed to read random bytes from /dev/urandom: {e}"))
}

#[cfg(windows)]
fn fill_os_csprng(buf: &mut [u8]) -> Result<(), String> {
    const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
    #[link(name = "bcrypt")]
    extern "system" {
        fn BCryptGenRandom(
            h_algorithm: *mut std::ffi::c_void,
            pb_buffer: *mut u8,
            cb_buffer: u32,
            dw_flags: u32,
        ) -> i32;
    }

    let len = u32::try_from(buf.len())
        .map_err(|_| "Requested random buffer exceeds u32::MAX bytes".to_string())?;
    let status = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            buf.as_mut_ptr(),
            len,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status == 0 {
        Ok(())
    } else {
        Err(format!(
            "BCryptGenRandom failed with NTSTATUS 0x{status:08x}"
        ))
    }
}

#[cfg(not(any(unix, windows)))]
fn fill_os_csprng(_buf: &mut [u8]) -> Result<(), String> {
    Err("OS CSPRNG is not supported on this target platform".to_string())
}

/// Generate a per-session 64-hex-char auth token (256 bits) from the OS CSPRNG.
///
/// Panics if the OS CSPRNG fails rather than falling back to a predictable PRNG.
pub fn generate_session_token() -> String {
    const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut bytes = [0u8; 32];
    fill_os_csprng(&mut bytes)
        .unwrap_or_else(|e| panic!("Failed to generate Studio session token: {e}"));

    let mut token = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        token.push(HEX_DIGITS[(b >> 4) as usize] as char);
        token.push(HEX_DIGITS[(b & 0x0f) as usize] as char);
    }
    token
}

/// Compare two strings in constant time with respect to their contents.
pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let max_len = ab.len().max(bb.len());
    let mut diff: u8 = if ab.len() == bb.len() { 0 } else { 1 };
    for i in 0..max_len {
        let x = ab.get(i).copied().unwrap_or(0);
        let y = bb.get(i).copied().unwrap_or(0);
        diff |= x ^ y;
    }
    diff == 0
}

fn has_windows_drive_prefix(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Resolve a relative workspace path safely inside `root`.
///
/// Rejects empty strings, null bytes, absolute paths, Windows drive/UNC prefixes,
/// `..` traversal components (with `/` or `\`), and symlink escapes outside `root`.
pub fn resolve_workspace_path(root: &Path, rel: &str) -> Result<PathBuf, String> {
    if rel.is_empty() {
        return Err("Path cannot be empty".to_string());
    }
    if rel.contains('\0') {
        return Err("Path contains a null byte".to_string());
    }
    if rel.starts_with('/') || rel.starts_with('\\') || has_windows_drive_prefix(rel) {
        return Err(format!("Absolute paths are not allowed: '{rel}'"));
    }
    if Path::new(rel).is_absolute() {
        return Err(format!("Absolute paths are not allowed: '{rel}'"));
    }

    let mut clean_rel = PathBuf::new();
    for segment in rel.split(['/', '\\']) {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." {
            return Err(format!("Path traversal ('..') is not allowed: '{rel}'"));
        }
        if has_windows_drive_prefix(segment) {
            return Err(format!("Drive prefix is not allowed in path: '{rel}'"));
        }
        clean_rel.push(segment);
    }

    if clean_rel.as_os_str().is_empty() {
        return Err("Path must point to a file or subdirectory inside the workspace".to_string());
    }

    let base_root = fs::canonicalize(root).unwrap_or_else(|_| lexical_normalize(root));
    let candidate = base_root.join(&clean_rel);

    if candidate.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(format!("Path escapes workspace root: '{rel}'"));
    }

    // Check symlink containment for existing paths or deepest existing ancestor.
    if let Ok(canon_root) = fs::canonicalize(root) {
        if candidate.exists() {
            let canon_cand = fs::canonicalize(&candidate)
                .map_err(|e| format!("Failed to resolve path '{rel}': {e}"))?;
            if !canon_cand.starts_with(&canon_root) {
                return Err(format!("Path escapes workspace root via symlink: '{rel}'"));
            }
            return Ok(canon_cand);
        }

        let mut probe = candidate.as_path();
        while !probe.exists() {
            match probe.parent() {
                Some(parent) => probe = parent,
                None => return Err(format!("Path escapes workspace root: '{rel}'")),
            }
        }
        if let Ok(canon_probe) = fs::canonicalize(probe) {
            if !canon_probe.starts_with(&canon_root) {
                return Err(format!("Path escapes workspace root via symlink: '{rel}'"));
            }
        }
        return Ok(candidate);
    }

    let norm_root = lexical_normalize(&base_root);
    let norm_cand = lexical_normalize(&candidate);
    if !norm_cand.starts_with(&norm_root) {
        return Err(format!("Path escapes workspace root: '{rel}'"));
    }

    Ok(candidate)
}

fn rpc_ok(id: &Value, result: Value) -> String {
    json!({
        "id": id,
        "ok": true,
        "result": result,
    })
    .to_string()
}

fn rpc_err(id: &Value, error: impl Into<String>) -> String {
    json!({
        "id": id,
        "ok": false,
        "error": error.into(),
    })
    .to_string()
}

/// Dispatch a single JSON-RPC 2.0-style request string and return the JSON response string.
pub fn handle_rpc(state: &StudioState, raw_json: &str) -> String {
    let parsed: Value = match serde_json::from_str(raw_json) {
        Ok(v) => v,
        Err(e) => return rpc_err(&Value::Null, format!("Invalid JSON request: {e}")),
    };

    let id = parsed.get("id").cloned().unwrap_or(Value::Null);
    let method = match parsed.get("method").and_then(Value::as_str) {
        Some(m) if !m.trim().is_empty() => m.trim(),
        _ => return rpc_err(&id, "Missing or invalid 'method' field"),
    };
    let params = parsed.get("params").unwrap_or(&Value::Null);

    let outcome = match method {
        "workspace.info" => rpc_workspace_info(state),
        "secrets.status" => Ok(rpc_secrets_status()),
        "fs.list" => rpc_fs_list(state),
        "fs.read" => rpc_fs_read(state, params),
        "fs.write" => rpc_fs_write(state, params),
        "fs.create_template" => rpc_fs_create_template(state, params),
        "project.new" => rpc_project_new(state, params),
        "diagnostics.explain" => rpc_diagnostics_explain(params),
        "diagnostics.fix" => rpc_diagnostics_fix(state, params),
        "ul.check" => rpc_ul_check(state, params),
        "ul.fmt" => rpc_ul_fmt(params),
        "ul.lint" => rpc_ul_lint(state, params),
        "ul.run" => rpc_ul_run(state, params),
        "ul.package" => rpc_ul_package(state, params),
        "ai.explain" => rpc_ai_explain(state, params),
        "ai.fix" => rpc_ai_fix(state, params),
        "ai.gen" => rpc_ai_gen(state, params),
        "ai.test" => rpc_ai_test(state, params),
        "lsp.complete" => rpc_lsp_complete(state, params),
        "lsp.hover" => rpc_lsp_hover(state, params),
        "lsp.goto_def" => rpc_lsp_goto_def(state, params),
        "lsp.symbols" => rpc_lsp_symbols(state, params),
        "dap.status" => Ok(rpc_dap_status()),
        "dap.run_with_trace" => rpc_dap_run_with_trace(state, params),
        other => Err(format!("Unknown RPC method: '{other}'")),
    };

    match outcome {
        Ok(val) => rpc_ok(&id, val),
        Err(err) => rpc_err(&id, err),
    }
}

fn env_var_is_set(name: &str) -> bool {
    env::var_os(name)
        .map(|v| !v.to_string_lossy().trim().is_empty())
        .unwrap_or(false)
}

fn load_workspace_manifest(root: &Path) -> Option<Package> {
    let manifest_path = discover_manifest(root)?;
    let content = fs::read_to_string(manifest_path).ok()?;
    toml::from_str::<Package>(&content).ok()
}

fn load_ai_config(root: &Path) -> AiRequestConfig {
    load_workspace_manifest(root)
        .and_then(|pkg| pkg.ai)
        .map(|ai| AiRequestConfig::from_manifest_config(&ai))
        .unwrap_or_default()
}

fn rpc_workspace_info(state: &StudioState) -> Result<Value, String> {
    let name = state
        .workspace_root
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("workspace")
        .to_string();

    let manifest_pkg = load_workspace_manifest(&state.workspace_root);
    let manifest = manifest_pkg.as_ref().map(|pkg| {
        let entry = pkg
            .app
            .as_ref()
            .and_then(|a| a.entry.clone())
            .or_else(|| pkg.bin.first().map(|b| b.path.clone()))
            .or_else(|| pkg.lib.as_ref().map(|l| l.path.clone()));
        json!({
            "name": pkg.package.name,
            "version": pkg.package.version,
            "description": pkg.package.description,
            "entry": entry,
            "has_ai": pkg.ai.is_some(),
        })
    });

    let ai_cfg = manifest_pkg
        .as_ref()
        .and_then(|p| p.ai.as_ref())
        .map(AiRequestConfig::from_manifest_config)
        .unwrap_or_default();

    let tools: Vec<Value> = detect_tools()
        .into_iter()
        .map(|t| {
            json!({
                "name": t.name,
                "found": t.found,
                "detail": t.detail,
            })
        })
        .collect();

    Ok(json!({
        "name": name,
        "root": state.workspace_root.display().to_string(),
        "manifest": manifest,
        "tools": tools,
        "ai": {
            "provider": ai_cfg.provider,
            "endpoint": ai_cfg.endpoint,
            "model": ai_cfg.model,
            "api_key_env": ai_cfg.api_key_env,
            "api_key_set": env_var_is_set(&ai_cfg.api_key_env),
            "is_local": ai_cfg.is_local_endpoint(),
        }
    }))
}

fn rpc_secrets_status() -> Value {
    let vars: Vec<Value> = SECRET_ENV_VARS
        .iter()
        .map(|&name| {
            json!({
                "name": name,
                "set": env_var_is_set(name),
            })
        })
        .collect();
    json!({
        "vars": vars,
        "keyring_note": KEYRING_NOTE,
    })
}

fn matches_studio_extension(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    if ext == "S" {
        return true;
    }
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "ul" | "toml" | "md" | "html" | "js" | "css" | "json" | "ld"
    )
}

fn collect_workspace_files(
    root: &Path,
    dir: &Path,
    out: &mut Vec<String>,
    truncated: &mut bool,
) {
    if out.len() >= MAX_LIST_ENTRIES {
        *truncated = true;
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();

    for path in paths {
        if out.len() >= MAX_LIST_ENTRIES {
            *truncated = true;
            return;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if path.is_dir() {
            if SKIP_DIRS.contains(&name) {
                continue;
            }
            collect_workspace_files(root, &path, out, truncated);
        } else if path.is_file() && matches_studio_extension(&path) {
            if let Ok(rel) = path.strip_prefix(root) {
                let rel_str = rel
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                out.push(rel_str);
            }
        }
    }
}

fn rpc_fs_list(state: &StudioState) -> Result<Value, String> {
    let mut files = Vec::new();
    let mut truncated = false;
    collect_workspace_files(&state.workspace_root, &state.workspace_root, &mut files, &mut truncated);
    files.sort();
    Ok(json!({
        "files": files,
        "truncated": truncated,
    }))
}

fn required_str<'a>(params: &'a Value, key: &str) -> Result<&'a str, String> {
    params
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("Missing required string parameter '{key}'"))
}

fn optional_str<'a>(params: &'a Value, key: &str) -> Option<&'a str> {
    params.get(key).and_then(Value::as_str)
}

fn rpc_fs_read(state: &StudioState, params: &Value) -> Result<Value, String> {
    let rel = required_str(params, "path")?;
    let full = resolve_workspace_path(&state.workspace_root, rel)?;
    let content =
        fs::read_to_string(&full).map_err(|e| format!("Failed to read '{rel}': {e}"))?;
    Ok(json!({
        "path": rel,
        "content": content,
    }))
}

fn rpc_fs_write(state: &StudioState, params: &Value) -> Result<Value, String> {
    let rel = required_str(params, "path")?;
    let content = required_str(params, "content")?;
    let full = resolve_workspace_path(&state.workspace_root, rel)?;
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create parent directories for '{rel}': {e}"))?;
    }
    fs::write(&full, content).map_err(|e| format!("Failed to write '{rel}': {e}"))?;
    Ok(json!({
        "path": rel,
        "bytes": content.len(),
    }))
}

fn template_source(template: &str) -> Result<&'static str, String> {
    match template {
        "calc" => Ok(r#"// Simple U-Lang calculator starter
fn add(a: i32, b: i32) -> i32 {
    return a + b;
}

fn sub(a: i32, b: i32) -> i32 {
    return a - b;
}

fn mul(a: i32, b: i32) -> i32 {
    return a * b;
}

fn safe_div(a: i32, b: i32) -> i32 {
    if b == 0 {
        return 0;
    }
    return a / b;
}

fn main() {
    let a = 42;
    let b = 7;
    print("add(42, 7) =");
    print(add(a, b));
    print("sub(42, 7) =");
    print(sub(a, b));
    print("mul(42, 7) =");
    print(mul(a, b));
    print("safe_div(42, 7) =");
    print(safe_div(a, b));
}
"#),
        "web" => Ok(r#"// U-Lang WebAssembly starter (package with target "web" to preview!)
fn fib(n: i32) -> i32 {
    if n <= 1 {
        return n;
    }
    return fib(n - 1) + fib(n - 2);
}

fn main() {
    print("Hello from U-Lang WebAssembly!");
    var total = 0;
    for i in 1..8 {
        let val = fib(i);
        print(val);
        total = total + val;
    }
    print("Sum of fib(1..8):");
    print(total);
}
"#),
        "rv32e" => Ok(r#"// U-Lang RV32E zero-heap bare-metal starter (embedded-no-alloc safe)
fn accumulate(limit: u32) -> u32 {
    var acc: u32 = 0 as u32;
    var i: u32 = 1 as u32;
    while i <= limit {
        acc = acc + i;
        i = i + (1 as u32);
    }
    return acc;
}

fn main() {
    let result: u32 = accumulate(10 as u32);
    print(result as i32);
}
"#),
        other => Err(format!(
            "Unknown template '{other}'. Expected 'calc', 'web', or 'rv32e'."
        )),
    }
}

fn rpc_fs_create_template(state: &StudioState, params: &Value) -> Result<Value, String> {
    let template = required_str(params, "template")?;
    let rel = required_str(params, "path")?;
    let source = template_source(template)?;
    let full = resolve_workspace_path(&state.workspace_root, rel)?;
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create parent directories for '{rel}': {e}"))?;
    }
    fs::write(&full, source).map_err(|e| format!("Failed to write '{rel}': {e}"))?;
    Ok(json!({
        "path": rel,
        "template": template,
        "content": source,
    }))
}

fn diag_to_json(d: &Diagnostic) -> Value {
    let (line, col) = d
        .span
        .map(|s| (s.line, s.column))
        .unwrap_or((0, 0));
    json!({
        "code": d.code,
        "severity": d.severity.to_string(),
        "message": d.message,
        "line": line,
        "col": col,
        "help": d.hint,
    })
}

fn load_source_and_base(
    state: &StudioState,
    params: &Value,
) -> Result<(String, PathBuf, Option<PathBuf>), String> {
    let rel = required_str(params, "path")?;
    let full = resolve_workspace_path(&state.workspace_root, rel)?;
    let src = match optional_str(params, "content") {
        Some(c) => c.to_string(),
        None => fs::read_to_string(&full).map_err(|e| format!("Failed to read '{rel}': {e}"))?,
    };
    let base_dir = full.parent().map(Path::to_path_buf);
    Ok((src, full, base_dir))
}

fn is_valid_edit_span(source: &str, edit: &SuggestedEdit) -> bool {
    let s = edit.span.start;
    let e = edit.span.end;
    s <= e && e <= source.len() && source.is_char_boundary(s) && source.is_char_boundary(e)
}

fn edits_conflict(a: &SuggestedEdit, b: &SuggestedEdit) -> bool {
    let (earlier, later) = if (a.span.start, a.span.end) <= (b.span.start, b.span.end) {
        (a, b)
    } else {
        (b, a)
    };
    earlier.span.end > later.span.start || earlier.span.start == later.span.start
}

fn partition_non_overlapping_edits(
    source: &str,
    candidates: Vec<SuggestedEdit>,
) -> (Vec<SuggestedEdit>, Vec<SuggestedEdit>) {
    let mut accepted: Vec<SuggestedEdit> = Vec::new();
    let mut skipped: Vec<SuggestedEdit> = Vec::new();
    for edit in candidates {
        if !is_valid_edit_span(source, &edit)
            || accepted.iter().any(|existing| edits_conflict(existing, &edit))
        {
            skipped.push(edit);
        } else {
            accepted.push(edit);
        }
    }
    (accepted, skipped)
}

fn rpc_diagnostics_explain(params: &Value) -> Result<Value, String> {
    let code = required_str(params, "code")?;
    match error_codes::explain_code(code) {
        Some(info) => Ok(json!({
            "found": true,
            "info": info,
        })),
        None => {
            let trimmed = code.trim();
            Ok(json!({
                "found": false,
                "code": trimmed.to_ascii_uppercase(),
                "message": format!("No documentation found for diagnostic code '{trimmed}'."),
            }))
        }
    }
}

fn rpc_diagnostics_fix(state: &StudioState, params: &Value) -> Result<Value, String> {
    let rel = required_str(params, "path")?;
    let dry_run = params.get("dry_run").and_then(Value::as_bool).unwrap_or(true);
    let full = resolve_workspace_path(&state.workspace_root, rel)?;
    let source = match optional_str(params, "content") {
        Some(c) if dry_run => c.to_string(),
        _ => fs::read_to_string(&full).map_err(|e| format!("Failed to read '{rel}': {e}"))?,
    };
    let base_dir = full.parent();

    let mut all_diagnostics: Vec<Diagnostic> = Vec::new();
    if let Err(diags) = crate::check_source_with_dir(&source, base_dir) {
        all_diagnostics.extend(diags);
    }

    let program = parse_lenient_ast(&source);
    let lint_bag = Linter::new(LinterConfig::default()).lint(&source, program.as_ref());
    all_diagnostics.extend(lint_bag.into_vec());

    let candidates: Vec<SuggestedEdit> = all_diagnostics
        .into_iter()
        .flat_map(|d| d.suggestions)
        .collect();
    let (applied, skipped) = partition_non_overlapping_edits(&source, candidates);

    if !dry_run && !applied.is_empty() {
        let updated = apply_suggested_edits(&source, &applied)?;
        fs::write(&full, updated).map_err(|e| format!("Failed to write '{rel}': {e}"))?;
    }

    Ok(json!({
        "path": rel,
        "dry_run": dry_run,
        "applied_count": applied.len(),
        "skipped_count": skipped.len(),
        "applied": applied,
        "skipped": skipped,
    }))
}

fn rpc_project_new(state: &StudioState, params: &Value) -> Result<Value, String> {
    let name = required_str(params, "name")?;
    let template_str = required_str(params, "template")?;
    let template = ProjectTemplate::parse(template_str)?;
    let base_dir = match optional_str(params, "dir")
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != ".")
    {
        Some(rel_dir) => resolve_workspace_path(&state.workspace_root, rel_dir)?,
        None => state.workspace_root.clone(),
    };

    let result = scaffold_project(name, Some(&base_dir), template)?;
    serde_json::to_value(result).map_err(|e| format!("Failed to serialize scaffold result: {e}"))
}

fn rpc_ul_check(state: &StudioState, params: &Value) -> Result<Value, String> {
    let (src, _full, base_dir) = load_source_and_base(state, params)?;
    match crate::check_source_with_dir(&src, base_dir.as_deref()) {
        Ok(()) => Ok(json!({
            "ok": true,
            "diagnostics": [],
        })),
        Err(diags) => {
            let items: Vec<Value> = diags.iter().map(diag_to_json).collect();
            Ok(json!({
                "ok": false,
                "diagnostics": items,
            }))
        }
    }
}

fn rpc_ul_fmt(params: &Value) -> Result<Value, String> {
    let content = required_str(params, "content")?;
    let formatted = Formatter::new(FormatterConfig::default()).format(content);
    Ok(json!({
        "formatted": formatted,
    }))
}

fn rpc_ul_lint(state: &StudioState, params: &Value) -> Result<Value, String> {
    let (src, _full, _base_dir) = load_source_and_base(state, params)?;
    let program = Lexer::new(&src)
        .tokenize()
        .ok()
        .and_then(|tokens| Parser::new(tokens).parse().ok());
    let bag = Linter::new(LinterConfig::default()).lint(&src, program.as_ref());
    let issues: Vec<Value> = bag.diagnostics().iter().map(diag_to_json).collect();
    Ok(json!({
        "ok": issues.is_empty(),
        "issues": issues,
    }))
}

fn make_temp_dir(prefix: &str) -> Result<PathBuf, String> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let pid = std::process::id();
    let seq = TOKEN_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = env::temp_dir().join(format!("{prefix}_{pid}_{stamp}_{seq}"));
    fs::create_dir_all(&dir)
        .map_err(|e| format!("Failed to create temporary build directory: {e}"))?;
    Ok(dir)
}

fn find_host_c_compiler() -> Result<(PathBuf, bool), String> {
    if let Some(gcc) = find_in_path("gcc") {
        return Ok((gcc, false));
    }
    if let Some(clang) = find_in_path("clang") {
        return Ok((clang, false));
    }
    if cfg!(target_os = "windows") {
        let llvm = PathBuf::from(r"C:\Program Files\LLVM\bin\clang.exe");
        if llvm.is_file() {
            return Ok((llvm, false));
        }
    }
    if let Some(zig) = find_zig_exe() {
        return Ok((zig, true));
    }
    Err("No C compiler found on PATH (expected gcc, clang, or zig).".to_string())
}

fn format_diags(diags: &[Diagnostic], label: &str, src: &str) -> String {
    diags
        .iter()
        .map(|d| d.format_with_source(label, Some(src)))
        .collect::<Vec<_>>()
        .join("")
}

fn rpc_ul_run(state: &StudioState, params: &Value) -> Result<Value, String> {
    let rel = required_str(params, "path")?;
    let (src, _full, base_dir) = load_source_and_base(state, params)?;

    let compiled = match crate::compile_to_c_with_dir(&src, base_dir.as_deref(), false) {
        Ok(out) => out,
        Err(diags) => {
            return Ok(json!({
                "exit_code": 1,
                "stdout": "",
                "stderr": format_diags(&diags, rel, &src),
            }));
        }
    };

    let (compiler, is_zig) = find_host_c_compiler()?;
    let tmp_dir = make_temp_dir("ul_studio_run")?;
    let _guard = TempDirGuard(tmp_dir.clone());

    let c_path = tmp_dir.join("main.c");
    fs::write(&c_path, &compiled.c_code)
        .map_err(|e| format!("Failed to write temporary C file: {e}"))?;

    let bin_name = if cfg!(target_os = "windows") {
        "app.exe"
    } else {
        "app"
    };
    let bin_path = tmp_dir.join(bin_name);

    let mut cc = Command::new(&compiler);
    sanitize_child_command(&mut cc);
    if is_zig {
        cc.arg("cc");
    }
    cc.arg("-std=c99")
        .arg("-O0")
        .arg("-o")
        .arg(&bin_path)
        .arg(&c_path);

    if (compiled.uses_async || compiled.uses_actors) && !cfg!(target_os = "windows") {
        cc.arg("-pthread");
    }
    if compiled.uses_net && cfg!(target_os = "windows") {
        cc.arg("-lws2_32");
    }

    let cc_out = cc
        .output()
        .map_err(|e| format!("Failed to invoke C compiler ({}): {e}", compiler.display()))?;
    if !cc_out.status.success() {
        let stderr = format!(
            "C compilation failed (exit {:?}):\n{}{}",
            cc_out.status.code(),
            String::from_utf8_lossy(&cc_out.stdout),
            String::from_utf8_lossy(&cc_out.stderr)
        );
        return Ok(json!({
            "exit_code": cc_out.status.code().unwrap_or(1),
            "stdout": "",
            "stderr": stderr,
        }));
    }

    let mut run_cmd = Command::new(&bin_path);
    sanitize_child_command(&mut run_cmd);
    run_cmd.current_dir(&state.workspace_root);
    let run_out = run_cmd
        .output()
        .map_err(|e| format!("Failed to execute compiled binary: {e}"))?;

    Ok(json!({
        "exit_code": run_out.status.code().unwrap_or(1),
        "stdout": String::from_utf8_lossy(&run_out.stdout).into_owned(),
        "stderr": String::from_utf8_lossy(&run_out.stderr).into_owned(),
    }))
}

fn app_name_from_workspace(root: &Path, entry: &Path) -> String {
    load_workspace_manifest(root)
        .and_then(|pkg| {
            pkg.app
                .and_then(|a| a.display_name)
                .or(Some(pkg.package.name))
        })
        .or_else(|| {
            entry
                .file_stem()
                .and_then(|s| s.to_str())
                .map(str::to_string)
        })
        .unwrap_or_else(|| "U-Lang App".to_string())
}

fn app_version_from_workspace(root: &Path) -> String {
    load_workspace_manifest(root)
        .map(|p| p.package.version)
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "0.1.0".to_string())
}

fn rpc_ul_package(state: &StudioState, params: &Value) -> Result<Value, String> {
    let target = required_str(params, "target")?;
    let rel = required_str(params, "path")?;
    let entry_or_dir = resolve_workspace_path(&state.workspace_root, rel)?;

    match target {
        "web" => {
            let out_dir = state.workspace_root.join(".ul-studio-preview");
            let app_name = app_name_from_workspace(&state.workspace_root, &entry_or_dir);
            let cfg = WebPackageConfig {
                entry: entry_or_dir,
                out_dir: out_dir.clone(),
                app_name,
                base_path: "/".to_string(),
                pwa: false,
                apache_htaccess: false,
                optimize: true,
                custom_html: None,
                dev_reload: false,
            };
            let res = package_web(&cfg)?;
            Ok(json!({
                "summary": format!(
                    "Packaged WebAssembly app ({} bytes wasm, {} files)",
                    res.wasm_bytes,
                    res.files_written.len()
                ),
                "out_dir": res.out_dir.display().to_string(),
                "preview_url": "/preview/index.html",
            }))
        }
        "windows" => {
            let out_dir = state.workspace_root.join("dist").join("windows");
            let app_name = app_name_from_workspace(&state.workspace_root, &entry_or_dir);
            let version = app_version_from_workspace(&state.workspace_root);
            let cfg = WindowsPackageConfig {
                entry: entry_or_dir,
                out_dir: out_dir.clone(),
                app_name: app_name.clone(),
                app_id: format!("dev.ulang.{}", crate::packager::windows::sanitize_file_stem(&app_name)),
                version,
                icon_ico: None,
                gui_subsystem: false,
                optimize: true,
                sign_pfx: None,
                sign_pass_env: None,
                create_zip: false,
            };
            let res = package_windows(&cfg)?;
            let mut summary = format!(
                "Built Windows executable {} ({} bytes)",
                res.exe_path.display(),
                res.exe_bytes
            );
            if !res.notes.is_empty() {
                summary.push_str(&format!("\nNotes: {}", res.notes.join(" ")));
            }
            Ok(json!({
                "summary": summary,
                "out_dir": out_dir.display().to_string(),
                "preview_url": Value::Null,
            }))
        }
        "linux-x86_64" | "linux-aarch64" | "linux-riscv64" => {
            let arch_str = target.strip_prefix("linux-").unwrap_or("x86_64");
            let arch = LinuxArch::parse(arch_str)?;
            let out_dir = state.workspace_root.join("dist").join(target);
            let app_name = app_name_from_workspace(&state.workspace_root, &entry_or_dir);
            let version = app_version_from_workspace(&state.workspace_root);
            let cfg = LinuxPackageConfig {
                entry: entry_or_dir,
                out_dir: out_dir.clone(),
                app_name: app_name.clone(),
                package_name: app_name,
                version,
                description: "Built with U-Lang Studio".to_string(),
                maintainer: "U-Lang Developer <dev@u-lang.org>".to_string(),
                categories: "Utility;".to_string(),
                icon_png: None,
                arch,
                optimize: true,
                format_deb: false,
                format_appimage: false,
                format_tar_gz: false,
            };
            let res = package_linux(&cfg)?;
            Ok(json!({
                "summary": format!(
                    "Built static Linux {} binary {} ({} bytes)",
                    arch.zig_target(),
                    res.binary_path.display(),
                    res.binary_bytes
                ),
                "out_dir": out_dir.display().to_string(),
                "preview_url": Value::Null,
            }))
        }
        "rv32e-no-alloc" => {
            let src = fs::read_to_string(&entry_or_dir)
                .map_err(|e| format!("Failed to read '{rel}': {e}"))?;
            let options = CompileOptions {
                target_os: "none".to_string(),
                optimize: true,
                ..CompileOptions::default()
            };
            let fs_cfg = FreestandingConfig::bare_metal(0);
            let compiled = crate::compile_to_freestanding_c_with_options(
                &src,
                entry_or_dir.parent(),
                &options,
                fs_cfg,
                "riscv32",
                "32",
                "",
                true,
            )
            .map_err(|diags| format_diags(&diags, rel, &src))?;

            let out_dir = state.workspace_root.join("dist").join("rv32e-no-alloc");
            fs::create_dir_all(&out_dir)
                .map_err(|e| format!("Failed to create output directory: {e}"))?;
            let c_out = out_dir.join("app.c");
            fs::write(&c_out, &compiled.c_code)
                .map_err(|e| format!("Failed to write {}: {e}", c_out.display()))?;

            let summary = if let Some(rv_gcc) = find_in_path("riscv32-unknown-elf-gcc") {
                let obj_out = out_dir.join("app.o");
                let mut cmd = Command::new(&rv_gcc);
                sanitize_child_command(&mut cmd);
                cmd.args([
                    "-march=rv32e",
                    "-mabi=ilp32e",
                    "-ffreestanding",
                    "-nostdlib",
                    "-std=c99",
                    "-O2",
                    "-c",
                    "-o",
                ])
                .arg(&obj_out)
                .arg(&c_out);
                let out = cmd
                    .output()
                    .map_err(|e| format!("Failed to invoke riscv32-unknown-elf-gcc: {e}"))?;
                if !out.status.success() {
                    return Err(format!(
                        "riscv32-unknown-elf-gcc failed (exit {:?}):\n{}",
                        out.status.code(),
                        String::from_utf8_lossy(&out.stderr).trim()
                    ));
                }
                let obj_bytes = fs::metadata(&obj_out).map(|m| m.len()).unwrap_or(0);
                format!(
                    "Verified zero-heap RV32E build: emitted {} and {} ({obj_bytes} bytes)",
                    c_out.display(),
                    obj_out.display()
                )
            } else {
                format!(
                    "Verified zero-heap RV32E build: emitted {} (riscv32-unknown-elf-gcc not on PATH; skipped .o compile)",
                    c_out.display()
                )
            };

            Ok(json!({
                "summary": summary,
                "out_dir": out_dir.display().to_string(),
                "preview_url": Value::Null,
            }))
        }
        "android-apk" => {
            let app_dir = if entry_or_dir.is_dir() {
                entry_or_dir
            } else {
                entry_or_dir
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| state.workspace_root.clone())
            };
            let store_pass = env::var("UL_ANDROID_STORE_PASS")
                .ok()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    "Missing UL_ANDROID_STORE_PASS environment variable required for Android APK signing."
                        .to_string()
                })?;
            let key_pass = env::var("UL_ANDROID_KEY_PASS")
                .ok()
                .filter(|s| !s.is_empty());

            let out_dir = state.workspace_root.join("dist").join("android");
            let out_apk = out_dir.join("app.apk");
            let keystore = out_dir.join("debug.keystore");
            let cfg = AndroidPackageConfig {
                app_dir,
                out_apk: out_apk.clone(),
                keystore,
                key_alias: "uldebug".to_string(),
                store_pass: store_pass.clone(),
                key_pass: key_pass.clone(),
                package_id: None,
                auto_create_debug_keystore: true,
            };
            let apk = package_android_apk(&cfg).map_err(|err| {
                let mut scrubbed = err.replace(&store_pass, "[REDACTED]");
                if let Some(ref kp) = key_pass {
                    scrubbed = scrubbed.replace(kp, "[REDACTED]");
                }
                scrubbed
            })?;
            let apk_bytes = fs::metadata(&apk).map(|m| m.len()).unwrap_or(0);
            Ok(json!({
                "summary": format!("Built signed Android APK {} ({apk_bytes} bytes)", apk.display()),
                "out_dir": out_dir.display().to_string(),
                "preview_url": Value::Null,
            }))
        }
        other => Err(format!("Unsupported packaging target: '{other}'")),
    }
}

fn rpc_ai_explain(state: &StudioState, params: &Value) -> Result<Value, String> {
    let rel = required_str(params, "path")?;
    let question = optional_str(params, "question");
    let full = resolve_workspace_path(&state.workspace_root, rel)?;
    let cfg = load_ai_config(&state.workspace_root);
    let text = explain_file(&cfg, &full, question)?;
    Ok(json!({ "text": text }))
}

fn rpc_ai_fix(state: &StudioState, params: &Value) -> Result<Value, String> {
    let rel = required_str(params, "path")?;
    let apply = params.get("apply").and_then(Value::as_bool).unwrap_or(false);
    let full = resolve_workspace_path(&state.workspace_root, rel)?;
    let cfg = load_ai_config(&state.workspace_root);
    let res = fix_file(&cfg, &full, apply)?;
    Ok(json!({
        "already_ok": res.already_ok,
        "diagnostics_summary": res.diagnostics_summary,
        "proposed_source": res.proposed_source,
        "diff": res.diff,
        "validated": res.validated,
        "validation_errors": res.validation_errors,
        "applied": res.applied,
    }))
}

fn rpc_ai_gen(state: &StudioState, params: &Value) -> Result<Value, String> {
    let prompt = required_str(params, "prompt")?;
    let out_rel = optional_str(params, "out_path").filter(|s| !s.trim().is_empty());
    let out_full = match out_rel {
        Some(rel) => Some(resolve_workspace_path(&state.workspace_root, rel)?),
        None => None,
    };
    let cfg = load_ai_config(&state.workspace_root);
    let res = generate_code(&cfg, prompt, out_full.as_deref())?;
    let written_to = res.written_to.as_ref().and_then(|_| out_rel.map(str::to_string));
    Ok(json!({
        "source": res.source,
        "validated": res.validated,
        "validation_errors": res.validation_errors,
        "written_to": written_to,
    }))
}

fn rpc_ai_test(state: &StudioState, params: &Value) -> Result<Value, String> {
    let rel = required_str(params, "path")?;
    let full = resolve_workspace_path(&state.workspace_root, rel)?;
    let out_rel = optional_str(params, "out_path").filter(|s| !s.trim().is_empty());
    let out_full = match out_rel {
        Some(r) => Some(resolve_workspace_path(&state.workspace_root, r)?),
        None => None,
    };
    let cfg = load_ai_config(&state.workspace_root);
    let res = generate_tests(&cfg, &full, out_full.as_deref())?;
    let written_to = res.written_to.as_ref().and_then(|_| out_rel.map(str::to_string));
    Ok(json!({
        "source": res.source,
        "validated": res.validated,
        "validation_errors": res.validation_errors,
        "written_to": written_to,
    }))
}

// ============================================================================
// Live IDE Intelligence: LSP & DAP Bridge
// ============================================================================

const MAX_COMPLETION_ITEMS: usize = 40;

const STDLIB_MODULE_NAMES_FALLBACK: &[&str] = &[
    "std.math",
    "std.str",
    "std.collections",
    "std.core",
    "std.option",
    "std.result",
    "std.fs",
    "std.io",
    "std.env",
    "std.time",
    "std.process",
    "std.json",
    "std.net",
    "std.http",
    "std.bytes",
    "std.crypto",
    "std.log",
    "std.regex",
    "std.kv",
    "std.aead",
    "std.ed25519",
    "std.sync",
];

struct StdlibSymbolDoc {
    module: String,
    name: String,
    signature: String,
    doc: String,
}

struct StdlibModuleInfo {
    name: String,
    doc: String,
    symbols: Vec<StdlibSymbolDoc>,
}

fn clean_stdlib_header_comment(raw: &str, stem: &str) -> String {
    let mut text = raw.trim();
    if let Some(rest) = text.strip_prefix("U-Lang Standard Library:") {
        text = rest.trim();
    }
    let dotted = format!("std.{stem}");
    if let Some(rest) = text.strip_prefix(&dotted) {
        let rest = rest.trim_start();
        text = rest
            .strip_prefix('—')
            .or_else(|| rest.strip_prefix('-'))
            .unwrap_or(rest)
            .trim();
    }
    text.to_string()
}

fn extract_pub_symbol_from_line(trimmed: &str) -> Option<(String, String)> {
    let rest = trimmed.strip_prefix("pub ")?;
    let rest = rest.strip_prefix("async ").unwrap_or(rest);
    for kw in ["fn ", "type ", "struct ", "enum ", "trait ", "const "] {
        if let Some(after_kw) = rest.strip_prefix(kw) {
            let name: String = after_kw.chars().take_while(|c| is_ident_char(*c)).collect();
            if !name.is_empty() {
                let sig = trimmed
                    .split('{')
                    .next()
                    .unwrap_or(trimmed)
                    .trim_end_matches(';')
                    .trim()
                    .to_string();
                return Some((name, sig));
            }
        }
    }
    None
}

fn parse_stdlib_module(stem: &str, src: &str) -> StdlibModuleInfo {
    let module_name = format!("std.{stem}");
    let mut header_doc: Option<String> = None;
    let mut first_doc_comment: Option<String> = None;
    let mut pending_doc: Vec<String> = Vec::new();
    let mut symbols: Vec<StdlibSymbolDoc> = Vec::new();
    let mut in_header = true;

    for raw_line in src.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            pending_doc.clear();
            continue;
        }
        if let Some(doc_text) = trimmed.strip_prefix("///") {
            let cleaned = doc_text.trim();
            if !cleaned.is_empty() {
                if first_doc_comment.is_none() {
                    first_doc_comment = Some(cleaned.to_string());
                }
                pending_doc.push(cleaned.to_string());
            }
            in_header = false;
            continue;
        }
        if let Some(comment) = trimmed.strip_prefix("//") {
            if in_header && header_doc.is_none() {
                let cleaned = clean_stdlib_header_comment(comment, stem);
                if !cleaned.is_empty() {
                    header_doc = Some(cleaned);
                }
            }
            pending_doc.clear();
            continue;
        }
        if trimmed.starts_with("#[") {
            continue;
        }
        in_header = false;

        if let Some((name, signature)) = extract_pub_symbol_from_line(trimmed) {
            let doc = pending_doc.join(" ");
            pending_doc.clear();
            symbols.push(StdlibSymbolDoc {
                module: module_name.clone(),
                name,
                signature,
                doc,
            });
        } else {
            pending_doc.clear();
        }
    }

    let doc = match (header_doc, first_doc_comment) {
        (Some(h), Some(first)) if !h.is_empty() && !symbols.is_empty() => {
            format!("{h} — e.g. {first}")
        }
        (Some(h), _) if !h.is_empty() => h,
        (None, Some(first)) => first,
        _ => format!("Standard library module {module_name}"),
    };

    StdlibModuleInfo {
        name: module_name,
        doc,
        symbols,
    }
}

fn load_stdlib_modules_from_dir(dir: &Path) -> Vec<StdlibModuleInfo> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("ul"))
        .collect();
    paths.sort();

    let mut modules = Vec::new();
    for path in paths {
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if let Ok(src) = fs::read_to_string(&path) {
            modules.push(parse_stdlib_module(stem, &src));
        }
    }
    modules
}

fn load_stdlib_modules() -> Vec<StdlibModuleInfo> {
    if let Some(dir) = discover_stdlib_dir() {
        let live = load_stdlib_modules_from_dir(&dir);
        if !live.is_empty() {
            return live;
        }
    }
    STDLIB_MODULE_NAMES_FALLBACK
        .iter()
        .map(|&name| StdlibModuleInfo {
            name: name.to_string(),
            doc: format!("Standard library module {name}"),
            symbols: Vec::new(),
        })
        .collect()
}

const DOT_COMPLETIONS: &[(&str, &str, &str, &str)] = &[
    (".0", "field", "Tuple element 0", "0"),
    (".1", "field", "Tuple element 1", "1"),
    ("len()", "fn", "Returns the number of elements or bytes", "len()"),
    ("push()", "fn", "Appends an element to the end of a Vec", "push()"),
    ("pop()", "fn", "Removes and returns the last element of a Vec", "pop()"),
    ("clear()", "fn", "Removes all elements from a collection", "clear()"),
    ("clone()", "fn", "Creates an owned deep copy of the value", "clone()"),
    ("insert()", "fn", "Inserts a key-value pair into a HashMap", "insert()"),
    ("contains_key()", "fn", "Returns true if a HashMap contains the given key", "contains_key()"),
    ("get_or()", "fn", "Looks up a HashMap key or returns a fallback value", "get_or()"),
    ("remove()", "fn", "Removes a key or element from a collection", "remove()"),
];

const KEYWORDS: &[&str] = &[
    "fn", "async", "await", "let", "var", "const", "pub", "mut", "if", "else", "match", "while",
    "for", "in", "return", "break", "continue", "true", "false", "null", "type", "struct", "enum",
    "trait", "impl", "dyn", "macro_rules", "actor", "spawn", "extern", "unsafe", "ui", "import",
    "as", "self",
];

const PRIMITIVE_TYPES: &[(&str, &str, &str)] = &[
    ("i8", "i8", "8-bit signed integer (Copy)."),
    ("i16", "i16", "16-bit signed integer (Copy)."),
    ("i32", "i32", "32-bit signed integer (Copy)."),
    ("i64", "i64", "64-bit signed integer (Copy)."),
    ("u8", "u8", "8-bit unsigned integer (Copy)."),
    ("u16", "u16", "16-bit unsigned integer (Copy)."),
    ("u32", "u32", "32-bit unsigned integer (Copy)."),
    ("usize", "usize", "Pointer-sized unsigned integer (Copy)."),
    ("f32", "f32", "32-bit IEEE-754 floating-point number (Copy)."),
    ("f64", "f64", "64-bit IEEE-754 floating-point number (Copy)."),
    ("bool", "bool", "Boolean true / false (Copy)."),
    ("void", "void", "Unit / empty return type (Copy)."),
    ("str", "str", "Borrowed/static UTF-8 string slice (Copy)."),
    ("String", "String", "Owned UTF-8 heap string (Move, auto-dropped at scope exit)."),
    ("Vec", "Vec<T>", "Owned growable array (Move, bounds-checked indexing v[i])."),
    ("HashMap", "HashMap<K, V>", "Owned hash map (Move, auto-drops keys and values)."),
    ("Option", "Option<T>", "Generic optional value (Some(T) | None) from std.option."),
    ("Result", "Result<T, E>", "Generic fallible value (Ok(T) | Err(E)) from std.result."),
    ("Box", "Box<T>", "Owned heap allocation Box<T> (Move, auto-dropped)."),
    ("Future", "Future<T>", "Owned handle to a concurrent async task (resolved with await)."),
    ("ptr", "ptr", "Raw C pointer for unsafe FFI (Copy)."),
];

const BUILTINS: &[(&str, &str, &str)] = &[
    ("print", "fn print(value)", "Prints a value to stdout followed by a newline."),
    ("box_new", "fn box_new(value: T) -> Box<T>", "Allocates a value on the heap inside a Box<T>."),
    ("vec_new", "fn vec_new<T>() -> Vec<T>", "Creates a new empty growable Vec<T>."),
    ("hashmap_new", "fn hashmap_new<K, V>() -> HashMap<K, V>", "Creates a new empty HashMap<K, V>."),
    ("string_from", "fn string_from(s: str) -> String", "Creates an owned String from a borrowed str slice."),
    ("string_concat", "fn string_concat(a: &String, b: &String) -> String", "Concatenates two strings into a new owned String."),
    ("string_len", "fn string_len(s: &String) -> i64", "Returns the byte length of a String."),
    ("string_eq", "fn string_eq(a: &String, b: &String) -> bool", "Compares two String values for equality."),
    ("int_to_string", "fn int_to_string(n: i64) -> String", "Converts an integer value to an owned String."),
    ("float_to_string", "fn float_to_string(v: f64) -> String", "Converts an f64 value to an owned String."),
    ("drop", "fn drop(value: T)", "Explicitly consumes and frees an owned value."),
    ("str_parse_f64", "fn str_parse_f64(s: &String) -> f64", "Parses a String as f64 (check io_last_ok())."),
    ("str_parse_float", "fn str_parse_float(s: &String) -> Result<f64, String>", "Parses a String as f64 returning Result (std.str)."),
    ("str_replace", "fn str_replace(s: &String, from: &String, to: &String) -> String", "Replaces occurrences of `from` with `to`."),
    ("str_replace_all", "fn str_replace_all(s: &String, from: &String, to: &String) -> String", "Replaces all occurrences of `from` with `to` (std.str)."),
    ("str_to_upper", "fn str_to_upper(s: &String) -> String", "Converts an ASCII string to uppercase."),
    ("str_to_uppercase", "fn str_to_uppercase(s: &String) -> String", "Converts an ASCII string to uppercase (std.str)."),
    ("str_to_lower", "fn str_to_lower(s: &String) -> String", "Converts an ASCII string to lowercase."),
    ("str_to_lowercase", "fn str_to_lowercase(s: &String) -> String", "Converts an ASCII string to lowercase (std.str)."),
    ("str_slice", "fn str_slice(s: &String, start: i64, end: i64) -> String", "Returns a substring slice between byte offsets start and end."),
    ("str_contains", "fn str_contains(haystack: &String, needle: &String) -> bool", "Returns true if haystack contains needle."),
    ("str_starts_with", "fn str_starts_with(s: &String, prefix: &String) -> bool", "Returns true if s starts with prefix."),
    ("str_ends_with", "fn str_ends_with(s: &String, suffix: &String) -> bool", "Returns true if s ends with suffix."),
    ("str_byte_at", "fn str_byte_at(s: &String, idx: i64) -> i64", "Returns the byte value at byte index idx (or -1 if out of bounds)."),
    ("str_utf8_len", "fn str_utf8_len(s: &String) -> i64", "Returns the number of UTF-8 Unicode scalar values in s."),
    ("time_now_ms", "fn time_now_ms() -> i64", "Returns the current Unix timestamp in milliseconds."),
    ("time_monotonic_ms", "fn time_monotonic_ms() -> i64", "Returns a monotonic clock timestamp in milliseconds."),
    ("time_sleep_ms", "fn time_sleep_ms(ms: i64)", "Sleeps the current thread for ms milliseconds."),
    ("io_last_errno", "fn io_last_errno() -> i32", "Returns the thread-local errno captured by the last I/O operation."),
    ("crypto_random_bytes_raw", "fn crypto_random_bytes_raw(n: i64) -> Vec<u8>", "Returns n cryptographically secure random bytes from the OS CSPRNG."),
    ("fs_read_bytes_raw", "fn fs_read_bytes_raw(path: &String) -> Vec<u8>", "Reads the entire file at path as raw bytes."),
    ("fs_write_bytes_raw", "fn fs_write_bytes_raw(path: &String, data: &Vec<u8>) -> bool", "Writes raw bytes to path, returning true on success."),
    ("fs_append_raw", "fn fs_append_raw(path: &String, content: &String) -> bool", "Appends a UTF-8 string to path, returning true on success."),
    ("fs_create_dir_raw", "fn fs_create_dir_raw(path: &String) -> bool", "Creates a directory at path, returning true on success."),
    ("fs_remove_dir_raw", "fn fs_remove_dir_raw(path: &String) -> bool", "Removes an empty directory at path, returning true on success."),
    ("fs_read_dir_raw", "fn fs_read_dir_raw(path: &String) -> Vec<String>", "Lists entry names inside directory path."),
    ("fs_rename_raw", "fn fs_rename_raw(from: &String, to: &String) -> bool", "Renames or moves a file or directory from `from` to `to`."),
    ("fs_is_dir_raw", "fn fs_is_dir_raw(path: &String) -> bool", "Returns true if path exists and is a directory."),
    ("fs_is_file_raw", "fn fs_is_file_raw(path: &String) -> bool", "Returns true if path exists and is a regular file."),
    ("fs_file_size_raw", "fn fs_file_size_raw(path: &String) -> i64", "Returns the size of the file at path in bytes (or -1 on error)."),
    ("net_tcp_set_timeout_ms", "fn net_tcp_set_timeout_ms(fd: i64, timeout_ms: i32) -> bool", "Sets send/receive timeout in milliseconds on a TCP socket fd."),
    ("net_dns_resolve", "fn net_dns_resolve(host: &String) -> Vec<String>", "Resolves a hostname to a list of IP address strings."),
    ("net_udp_bind", "fn net_udp_bind(host: &String, port: i32) -> i64", "Binds a UDP socket to host:port and returns its handle fd."),
    ("net_udp_send_to", "fn net_udp_send_to(fd: i64, host: &String, port: i32, data: &String) -> i64", "Sends a UDP datagram to host:port, returning bytes sent or -1."),
    ("net_udp_recv_from", "fn net_udp_recv_from(fd: i64, max_bytes: i64) -> String", "Receives up to max_bytes from a bound UDP socket fd."),
];

struct LspCompletionItem {
    label: String,
    kind: &'static str,
    detail: String,
    insert: String,
}

impl LspCompletionItem {
    fn into_json(self) -> Value {
        json!({
            "label": self.label,
            "kind": self.kind,
            "detail": self.detail,
            "insert": self.insert,
        })
    }
}

fn load_lsp_source(state: &StudioState, params: &Value) -> Result<(String, String), String> {
    let rel = optional_str(params, "path").unwrap_or("");
    if let Some(content) = optional_str(params, "content") {
        if !rel.is_empty() {
            let _ = resolve_workspace_path(&state.workspace_root, rel)?;
        }
        return Ok((rel.to_string(), content.to_string()));
    }
    let rel_req = required_str(params, "path")?;
    let full = resolve_workspace_path(&state.workspace_root, rel_req)?;
    let content =
        fs::read_to_string(&full).map_err(|e| format!("Failed to read '{rel_req}': {e}"))?;
    Ok((rel_req.to_string(), content))
}

fn one_based_u32(params: &Value, key: &str) -> u32 {
    params
        .get(key)
        .and_then(Value::as_u64)
        .map(|v| v.clamp(1, u32::MAX as u64) as u32)
        .unwrap_or(1)
}

fn is_ident_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

fn line_prefix_at(src: &str, line: u32, col: u32) -> &str {
    let line_idx = line.saturating_sub(1) as usize;
    let Some(raw_line) = src.split('\n').nth(line_idx) else {
        return "";
    };
    let clean_line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
    let target_chars = col.saturating_sub(1) as usize;
    let byte_end = clean_line
        .char_indices()
        .nth(target_chars)
        .map(|(idx, _)| idx)
        .unwrap_or(clean_line.len());
    &clean_line[..byte_end]
}

fn extract_ident_at(src: &str, line: u32, col: u32) -> Option<String> {
    let line_idx = line.saturating_sub(1) as usize;
    let raw_line = src.split('\n').nth(line_idx)?;
    let clean_line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
    let target_chars = col.saturating_sub(1) as usize;
    let byte_idx = clean_line
        .char_indices()
        .nth(target_chars)
        .map(|(idx, _)| idx)
        .unwrap_or(clean_line.len());

    let mut start = byte_idx;
    for (idx, ch) in clean_line[..byte_idx].char_indices().rev() {
        if is_ident_char(ch) {
            start = idx;
        } else {
            break;
        }
    }

    let mut end = byte_idx;
    for (rel, ch) in clean_line[byte_idx..].char_indices() {
        if is_ident_char(ch) {
            end = byte_idx + rel + ch.len_utf8();
        } else {
            break;
        }
    }

    if start < end {
        Some(clean_line[start..end].to_string())
    } else {
        None
    }
}

fn ident_prefix_at(line_prefix: &str) -> &str {
    let start = line_prefix
        .char_indices()
        .rev()
        .take_while(|(_, ch)| is_ident_char(*ch))
        .last()
        .map(|(idx, _)| idx)
        .unwrap_or(line_prefix.len());
    &line_prefix[start..]
}

fn import_completion_prefix(line_prefix: &str) -> Option<&str> {
    let trimmed = line_prefix.trim_start();
    let rest = trimmed.strip_prefix("import")?;
    if !rest.starts_with(|c: char| c == ' ' || c == '\t') {
        return None;
    }
    let after = rest.trim_start();
    if after.contains('"') || after.contains(';') {
        return None;
    }
    Some(after)
}

fn dot_completion_prefix(line_prefix: &str) -> Option<&str> {
    let dot_idx = line_prefix.rfind('.')?;
    if dot_idx > 0 && line_prefix.as_bytes()[dot_idx - 1] == b'.' {
        return None;
    }
    let after_dot = &line_prefix[dot_idx + 1..];
    if after_dot.chars().all(is_ident_char) {
        Some(after_dot)
    } else {
        None
    }
}

fn parse_lenient_ast(src: &str) -> Option<Program> {
    let tokens = Lexer::new(src).tokenize().ok()?;
    Parser::new(tokens).parse().ok()
}

fn format_fn_signature(f: &FunctionDecl) -> String {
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
    let prefix = if f.is_async { "async fn" } else { "fn" };
    format!("{prefix} {}({}) -> {}", f.name, params.join(", "), f.return_type)
}

fn push_tuple_pattern_names(
    patterns: &[TuplePattern],
    out: &mut Vec<LspCompletionItem>,
    seen: &mut HashSet<String>,
) {
    for pat in patterns {
        match pat {
            TuplePattern::Ident { name, mutable } if name != "_" => {
                if seen.insert(name.clone()) {
                    let kw = if *mutable { "var" } else { "let" };
                    out.push(LspCompletionItem {
                        label: name.clone(),
                        kind: "var",
                        detail: format!("{kw} {name}"),
                        insert: name.clone(),
                    });
                }
            }
            TuplePattern::Tuple(nested) => push_tuple_pattern_names(nested, out, seen),
            _ => {}
        }
    }
}

fn collect_local_vars_for_completion(
    stmts: &[crate::ast::Statement],
    out: &mut Vec<LspCompletionItem>,
    seen: &mut HashSet<String>,
) {
    for stmt in stmts {
        match &stmt.kind {
            StmtKind::Let { name, mutable, ty, .. } => {
                if name != "_" && seen.insert(name.clone()) {
                    let kw = if *mutable { "var" } else { "let" };
                    let detail = match ty {
                        Some(t) => format!("{kw} {name}: {t}"),
                        None => format!("{kw} {name}"),
                    };
                    out.push(LspCompletionItem {
                        label: name.clone(),
                        kind: "var",
                        detail,
                        insert: name.clone(),
                    });
                }
            }
            StmtKind::LetTuple { bindings, .. } => {
                push_tuple_pattern_names(bindings, out, seen);
            }
            StmtKind::If {
                then_branch,
                else_branch,
                ..
            } => {
                collect_local_vars_for_completion(then_branch, out, seen);
                if let Some(eb) = else_branch {
                    collect_local_vars_for_completion(eb, out, seen);
                }
            }
            StmtKind::Match { arms, .. } => {
                for arm in arms {
                    collect_local_vars_for_completion(&arm.body, out, seen);
                }
            }
            StmtKind::While { body, .. }
            | StmtKind::ForRange { body, .. }
            | StmtKind::ForEach { body, .. }
            | StmtKind::Unsafe(body) => {
                collect_local_vars_for_completion(body, out, seen);
            }
            _ => {}
        }
    }
}

fn collect_program_completion_items(
    prog: &Program,
    out: &mut Vec<LspCompletionItem>,
    seen: &mut HashSet<String>,
) {
    for decl in &prog.declarations {
        match decl {
            Declaration::Function(f) => {
                if seen.insert(f.name.clone()) {
                    out.push(LspCompletionItem {
                        label: f.name.clone(),
                        kind: "fn",
                        detail: format_fn_signature(f),
                        insert: f.name.clone(),
                    });
                }
                for p in &f.params {
                    if !p.is_self && p.name != "_" && seen.insert(p.name.clone()) {
                        out.push(LspCompletionItem {
                            label: p.name.clone(),
                            kind: "var",
                            detail: format!("param {}: {}", p.name, p.ty),
                            insert: p.name.clone(),
                        });
                    }
                }
                collect_local_vars_for_completion(&f.body, out, seen);
            }
            Declaration::Struct(s) => {
                if seen.insert(s.name.clone()) {
                    out.push(LspCompletionItem {
                        label: s.name.clone(),
                        kind: "struct",
                        detail: format!("type {} ({} fields)", s.name, s.fields.len()),
                        insert: s.name.clone(),
                    });
                }
                for field in &s.fields {
                    if seen.insert(field.name.clone()) {
                        out.push(LspCompletionItem {
                            label: field.name.clone(),
                            kind: "field",
                            detail: format!("{}.{}: {}", s.name, field.name, field.ty),
                            insert: field.name.clone(),
                        });
                    }
                }
            }
            Declaration::Enum(e) => {
                if seen.insert(e.name.clone()) {
                    out.push(LspCompletionItem {
                        label: e.name.clone(),
                        kind: "enum",
                        detail: format!("enum {} ({} variants)", e.name, e.variants.len()),
                        insert: e.name.clone(),
                    });
                }
            }
            Declaration::Trait(t) => {
                if seen.insert(t.name.clone()) {
                    out.push(LspCompletionItem {
                        label: t.name.clone(),
                        kind: "trait",
                        detail: format!("trait {} ({} methods)", t.name, t.methods.len()),
                        insert: t.name.clone(),
                    });
                }
            }
            Declaration::Const(c) => {
                if seen.insert(c.name.clone()) {
                    out.push(LspCompletionItem {
                        label: c.name.clone(),
                        kind: "const",
                        detail: format!("const {}: {}", c.name, c.ty),
                        insert: c.name.clone(),
                    });
                }
            }
            Declaration::Actor(a) => {
                if seen.insert(a.name.clone()) {
                    out.push(LspCompletionItem {
                        label: a.name.clone(),
                        kind: "struct",
                        detail: format!("actor {} ({} handlers)", a.name, a.methods.len()),
                        insert: a.name.clone(),
                    });
                }
            }
            Declaration::Impl(imp) => {
                for m in &imp.methods {
                    if seen.insert(m.name.clone()) {
                        out.push(LspCompletionItem {
                            label: m.name.clone(),
                            kind: "fn",
                            detail: format_fn_signature(m),
                            insert: m.name.clone(),
                        });
                    }
                }
            }
            _ => {}
        }
    }
}

fn scan_buffer_symbols_fallback(
    src: &str,
    out: &mut Vec<LspCompletionItem>,
    seen: &mut HashSet<String>,
) {
    for raw_line in src.lines() {
        let line = raw_line.trim_start();
        let line = line.strip_prefix("pub ").unwrap_or(line);
        let line = line.strip_prefix("async ").unwrap_or(line);
        for (kw, kind, label_prefix) in [
            ("fn ", "fn", "fn"),
            ("struct ", "struct", "struct"),
            ("type ", "struct", "type"),
            ("enum ", "enum", "enum"),
            ("trait ", "trait", "trait"),
            ("const ", "const", "const"),
            ("actor ", "struct", "actor"),
            ("let mut ", "var", "let mut"),
            ("let ", "var", "let"),
            ("var ", "var", "var"),
        ] {
            if let Some(rest) = line.strip_prefix(kw) {
                let name: String = rest.chars().take_while(|c| is_ident_char(*c)).collect();
                if !name.is_empty() && name != "_" && seen.insert(name.clone()) {
                    out.push(LspCompletionItem {
                        label: name.clone(),
                        kind,
                        detail: format!("{label_prefix} {name}"),
                        insert: name,
                    });
                }
                break;
            }
        }
    }
}

fn rpc_lsp_complete(state: &StudioState, params: &Value) -> Result<Value, String> {
    let (_rel, src) = load_lsp_source(state, params)?;
    let line = one_based_u32(params, "line");
    let col = one_based_u32(params, "col");
    let prefix_line = line_prefix_at(&src, line, col);

    let mut items: Vec<LspCompletionItem> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    if let Some(imp_prefix) = import_completion_prefix(prefix_line) {
        let pfx_lower = imp_prefix.to_ascii_lowercase();
        for module in load_stdlib_modules() {
            if pfx_lower.is_empty() || module.name.to_ascii_lowercase().starts_with(&pfx_lower) {
                if seen.insert(module.name.clone()) {
                    items.push(LspCompletionItem {
                        label: module.name.clone(),
                        kind: "stdlib",
                        detail: module.doc,
                        insert: module.name,
                    });
                }
            }
        }
    } else if let Some(dot_prefix) = dot_completion_prefix(prefix_line) {
        let pfx_lower = dot_prefix.to_ascii_lowercase();
        for &(label, kind, detail, insert) in DOT_COMPLETIONS {
            let matches = pfx_lower.is_empty()
                || insert.to_ascii_lowercase().starts_with(&pfx_lower)
                || label.to_ascii_lowercase().starts_with(&pfx_lower);
            if matches && seen.insert(label.to_string()) {
                items.push(LspCompletionItem {
                    label: label.to_string(),
                    kind,
                    detail: detail.to_string(),
                    insert: insert.to_string(),
                });
            }
        }
    } else {
        let ident_pfx = ident_prefix_at(prefix_line);
        let pfx_lower = ident_pfx.to_ascii_lowercase();

        let mut candidates: Vec<LspCompletionItem> = Vec::new();
        if let Some(prog) = parse_lenient_ast(&src) {
            collect_program_completion_items(&prog, &mut candidates, &mut seen);
        } else {
            scan_buffer_symbols_fallback(&src, &mut candidates, &mut seen);
        }

        for &kw in KEYWORDS {
            if seen.insert(kw.to_string()) {
                candidates.push(LspCompletionItem {
                    label: kw.to_string(),
                    kind: "keyword",
                    detail: "keyword".to_string(),
                    insert: kw.to_string(),
                });
            }
        }
        for &(ty, sig, doc) in PRIMITIVE_TYPES {
            if seen.insert(ty.to_string()) {
                candidates.push(LspCompletionItem {
                    label: ty.to_string(),
                    kind: "type",
                    detail: format!("{sig} — {doc}"),
                    insert: ty.to_string(),
                });
            }
        }
        for &(name, sig, _doc) in BUILTINS {
            if seen.insert(name.to_string()) {
                candidates.push(LspCompletionItem {
                    label: name.to_string(),
                    kind: "builtin",
                    detail: sig.to_string(),
                    insert: name.to_string(),
                });
            }
        }

        items = candidates
            .into_iter()
            .filter(|item| {
                pfx_lower.is_empty() || item.label.to_ascii_lowercase().starts_with(&pfx_lower)
            })
            .collect();
    }

    items.sort_by(|a, b| {
        a.label
            .to_ascii_lowercase()
            .cmp(&b.label.to_ascii_lowercase())
            .then_with(|| a.label.cmp(&b.label))
    });
    items.truncate(MAX_COMPLETION_ITEMS);

    let json_items: Vec<Value> = items.into_iter().map(LspCompletionItem::into_json).collect();
    Ok(json!({ "items": json_items }))
}

fn hover_in_ast(prog: &Program, symbol: &str) -> Option<(String, String)> {
    for decl in &prog.declarations {
        match decl {
            Declaration::Function(f) if f.name == symbol => {
                let sig = format_fn_signature(f);
                let vis = if f.is_pub { "Public function" } else { "Function" };
                return Some((sig, format!("{vis} declared on line {}.", f.span.line)));
            }
            Declaration::Struct(s) if s.name == symbol => {
                let fields: Vec<String> = s
                    .fields
                    .iter()
                    .map(|f| format!("    {}: {},", f.name, f.ty))
                    .collect();
                let sig = if fields.is_empty() {
                    format!("type {} {{}}", s.name)
                } else {
                    format!("type {} {{\n{}\n}}", s.name, fields.join("\n"))
                };
                return Some((
                    sig,
                    format!("Struct with {} field(s) declared on line {}.", s.fields.len(), s.span.line),
                ));
            }
            Declaration::Enum(e) if e.name == symbol => {
                let variants: Vec<String> = e
                    .variants
                    .iter()
                    .map(|v| match &v.payload {
                        Some(p) => format!("    {}({}),", v.name, p),
                        None => format!("    {},", v.name),
                    })
                    .collect();
                let sig = if variants.is_empty() {
                    format!("enum {} {{}}", e.name)
                } else {
                    format!("enum {} {{\n{}\n}}", e.name, variants.join("\n"))
                };
                return Some((
                    sig,
                    format!("Enum with {} variant(s) declared on line {}.", e.variants.len(), e.span.line),
                ));
            }
            Declaration::Trait(t) if t.name == symbol => {
                let methods: Vec<String> = t.methods.iter().map(|m| m.name.clone()).collect();
                let doc = if methods.is_empty() {
                    format!("Trait declared on line {}.", t.span.line)
                } else {
                    format!("Trait declared on line {}. Methods: {}.", t.span.line, methods.join(", "))
                };
                return Some((format!("trait {}", t.name), doc));
            }
            Declaration::Const(c) if c.name == symbol => {
                let vis = if c.is_pub { "pub " } else { "" };
                return Some((
                    format!("{vis}const {}: {}", c.name, c.ty),
                    format!("Constant declared on line {}.", c.span.line),
                ));
            }
            Declaration::Actor(a) if a.name == symbol => {
                return Some((
                    format!("actor {}", a.name),
                    format!(
                        "Actor with {} state var(s) and {} handler(s) declared on line {}.",
                        a.state_vars.len(),
                        a.methods.len(),
                        a.span.line
                    ),
                ));
            }
            Declaration::Impl(imp) => {
                for m in &imp.methods {
                    if m.name == symbol {
                        let sig = format_fn_signature(m);
                        return Some((
                            sig,
                            format!("Method on `{}` declared on line {}.", imp.target_type, m.span.line),
                        ));
                    }
                }
            }
            _ => {}
        }
    }
    None
}

fn rpc_lsp_hover(state: &StudioState, params: &Value) -> Result<Value, String> {
    let (_rel, src) = load_lsp_source(state, params)?;
    let line = one_based_u32(params, "line");
    let col = one_based_u32(params, "col");

    let Some(symbol) = extract_ident_at(&src, line, col) else {
        return Ok(json!({
            "found": false,
            "symbol": "",
            "signature": "",
            "doc": "",
        }));
    };

    if let Some(prog) = parse_lenient_ast(&src) {
        if let Some((sig, doc)) = hover_in_ast(&prog, &symbol) {
            return Ok(json!({
                "found": true,
                "symbol": symbol,
                "signature": sig,
                "doc": doc,
            }));
        }
    }

    if let Some(&(_, sig, doc)) = BUILTINS.iter().find(|&&(name, _, _)| name == symbol) {
        return Ok(json!({
            "found": true,
            "symbol": symbol,
            "signature": sig,
            "doc": doc,
        }));
    }

    if let Some(&(_, sig, doc)) = PRIMITIVE_TYPES.iter().find(|&&(name, _, _)| name == symbol) {
        return Ok(json!({
            "found": true,
            "symbol": symbol,
            "signature": sig,
            "doc": doc,
        }));
    }

    for module in load_stdlib_modules() {
        if let Some(sym) = module.symbols.iter().find(|s| s.name == symbol) {
            let doc = if sym.doc.is_empty() {
                format!("Exported from {}.", sym.module)
            } else {
                format!("{} ({})", sym.doc, sym.module)
            };
            return Ok(json!({
                "found": true,
                "symbol": sym.name,
                "signature": sym.signature,
                "doc": doc,
            }));
        }
    }

    Ok(json!({
        "found": false,
        "symbol": symbol,
        "signature": "",
        "doc": "",
    }))
}

fn find_decl_location(prog: &Program, symbol: &str) -> Option<(u32, u32)> {
    for decl in &prog.declarations {
        let span = match decl {
            Declaration::Const(c) if c.name == symbol => Some(c.span),
            Declaration::Function(f) if f.name == symbol => Some(f.span),
            Declaration::Struct(s) if s.name == symbol => Some(s.span),
            Declaration::Enum(e) if e.name == symbol => Some(e.span),
            Declaration::Trait(t) if t.name == symbol => Some(t.span),
            Declaration::Actor(a) if a.name == symbol => Some(a.span),
            Declaration::Impl(imp) => imp
                .methods
                .iter()
                .find(|m| m.name == symbol)
                .map(|m| m.span),
            _ => None,
        };
        if let Some(sp) = span {
            return Some((sp.line.max(1) as u32, sp.column.max(1) as u32));
        }
    }
    None
}

fn normalize_relative_join(base_dir_rel: &str, import_path: &str) -> Result<String, String> {
    let mut parts: Vec<&str> = Vec::new();
    for seg in base_dir_rel.split(['/', '\\']) {
        if !seg.is_empty() && seg != "." {
            parts.push(seg);
        }
    }
    let rel_with_ext = if import_path.ends_with(".ul") {
        import_path.to_string()
    } else {
        format!("{}.ul", import_path.replace('.', "/"))
    };
    for seg in rel_with_ext.split(['/', '\\']) {
        match seg {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return Err(format!("Import escapes workspace root: '{import_path}'"));
                }
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        return Err(format!("Invalid import path: '{import_path}'"));
    }
    Ok(parts.join("/"))
}

fn rpc_lsp_goto_def(state: &StudioState, params: &Value) -> Result<Value, String> {
    let (rel, src) = load_lsp_source(state, params)?;
    let line = one_based_u32(params, "line");
    let col = one_based_u32(params, "col");

    let Some(symbol) = extract_ident_at(&src, line, col) else {
        return Ok(json!({
            "found": false,
            "path": "",
            "line": 0,
            "col": 0,
            "symbol": "",
        }));
    };

    let Some(prog) = parse_lenient_ast(&src) else {
        return Ok(json!({
            "found": false,
            "path": "",
            "line": 0,
            "col": 0,
            "symbol": symbol,
        }));
    };

    if let Some((def_line, def_col)) = find_decl_location(&prog, &symbol) {
        return Ok(json!({
            "found": true,
            "path": rel,
            "line": def_line,
            "col": def_col,
            "symbol": symbol,
        }));
    }

    let base_dir_rel = Path::new(&rel)
        .parent()
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default();

    for decl in &prog.declarations {
        let Declaration::Import(imp) = decl else {
            continue;
        };
        if imp.is_std {
            continue;
        }
        let Ok(imp_rel) = normalize_relative_join(&base_dir_rel, &imp.path) else {
            continue;
        };
        let Ok(imp_full) = resolve_workspace_path(&state.workspace_root, &imp_rel) else {
            continue;
        };
        let Ok(imp_src) = fs::read_to_string(&imp_full) else {
            continue;
        };
        let Some(imp_prog) = parse_lenient_ast(&imp_src) else {
            continue;
        };
        if let Some((def_line, def_col)) = find_decl_location(&imp_prog, &symbol) {
            return Ok(json!({
                "found": true,
                "path": imp_rel,
                "line": def_line,
                "col": def_col,
                "symbol": symbol,
            }));
        }
    }

    Ok(json!({
        "found": false,
        "path": "",
        "line": 0,
        "col": 0,
        "symbol": symbol,
    }))
}

fn rpc_lsp_symbols(state: &StudioState, params: &Value) -> Result<Value, String> {
    let (_rel, src) = load_lsp_source(state, params)?;
    let Some(prog) = parse_lenient_ast(&src) else {
        return Ok(json!({ "symbols": [] }));
    };

    let mut symbols: Vec<Value> = Vec::new();
    for decl in &prog.declarations {
        match decl {
            Declaration::Function(f) => {
                symbols.push(json!({
                    "name": f.name,
                    "kind": "fn",
                    "line": f.span.line.max(1) as u32,
                    "detail": format_fn_signature(f),
                }));
            }
            Declaration::Struct(s) => {
                symbols.push(json!({
                    "name": s.name,
                    "kind": "struct",
                    "line": s.span.line.max(1) as u32,
                    "detail": format!("{} field(s)", s.fields.len()),
                }));
            }
            Declaration::Enum(e) => {
                symbols.push(json!({
                    "name": e.name,
                    "kind": "enum",
                    "line": e.span.line.max(1) as u32,
                    "detail": format!("{} variant(s)", e.variants.len()),
                }));
            }
            Declaration::Trait(t) => {
                symbols.push(json!({
                    "name": t.name,
                    "kind": "trait",
                    "line": t.span.line.max(1) as u32,
                    "detail": format!("{} method(s)", t.methods.len()),
                }));
            }
            Declaration::Const(c) => {
                symbols.push(json!({
                    "name": c.name,
                    "kind": "const",
                    "line": c.span.line.max(1) as u32,
                    "detail": format!("const {}: {}", c.name, c.ty),
                }));
            }
            Declaration::Actor(a) => {
                symbols.push(json!({
                    "name": a.name,
                    "kind": "actor",
                    "line": a.span.line.max(1) as u32,
                    "detail": format!("{} state var(s), {} handler(s)", a.state_vars.len(), a.methods.len()),
                }));
            }
            Declaration::Impl(i) => {
                let name = match &i.trait_name {
                    Some(tr) => format!("{tr} for {}", i.target_type),
                    None => i.target_type.clone(),
                };
                symbols.push(json!({
                    "name": name,
                    "kind": "impl",
                    "line": i.span.line.max(1) as u32,
                    "detail": format!("{} method(s)", i.methods.len()),
                }));
            }
            _ => {}
        }
    }

    Ok(json!({ "symbols": symbols }))
}

fn find_u_dap_binary() -> bool {
    let exe_name = if cfg!(target_os = "windows") {
        "u-dap.exe"
    } else {
        "u-dap"
    };
    if let Ok(cur_exe) = env::current_exe() {
        if let Some(dir) = cur_exe.parent() {
            if dir.join(exe_name).is_file() {
                return true;
            }
        }
    }
    find_in_path("u-dap").is_some()
}

fn detect_debug_backend() -> (bool, bool, bool, &'static str) {
    let u_dap = find_u_dap_binary();
    let gdb = find_in_path("gdb").is_some();
    let lldb = find_in_path("lldb").is_some();
    let backend = if gdb {
        "gdb"
    } else if lldb {
        "lldb"
    } else {
        "direct"
    };
    (u_dap, gdb, lldb, backend)
}

fn rpc_dap_status() -> Value {
    let (u_dap, gdb, lldb, backend) = detect_debug_backend();
    json!({
        "u_dap": u_dap,
        "gdb": gdb,
        "lldb": lldb,
        "backend": backend,
    })
}

fn filter_verified_breakpoints(src: &str, requested: &[u32]) -> Vec<u32> {
    let lines: Vec<&str> = src.lines().collect();
    let mut verified = BTreeSet::new();
    for &line in requested {
        if line == 0 {
            continue;
        }
        let Some(text) = lines.get((line - 1) as usize) else {
            continue;
        };
        let trimmed = text.trim();
        if trimmed.is_empty() || trimmed.starts_with("//") {
            continue;
        }
        verified.insert(line);
    }
    verified.into_iter().collect()
}

fn rpc_dap_run_with_trace(state: &StudioState, params: &Value) -> Result<Value, String> {
    let rel = required_str(params, "path")?;
    let (src, _full, base_dir) = load_source_and_base(state, params)?;

    let requested_bps: Vec<u32> = params
        .get("breakpoints")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_u64)
                .filter(|&v| v <= u32::MAX as u64)
                .map(|v| v as u32)
                .collect()
        })
        .unwrap_or_default();

    let verified_bps = filter_verified_breakpoints(&src, &requested_bps);
    let (_u_dap, _gdb, _lldb, backend) = detect_debug_backend();
    let note = format!(
        "Compiled with -g -O0 -DU_CHECK_LEAKS; verified {}/{} breakpoint(s); backend={backend}.",
        verified_bps.len(),
        requested_bps.len(),
    );

    let compiled = match crate::compile_to_c_with_dir(&src, base_dir.as_deref(), false) {
        Ok(out) => out,
        Err(diags) => {
            return Ok(json!({
                "exit_code": 1,
                "stdout": "",
                "stderr": format_diags(&diags, rel, &src),
                "verified_breakpoints": verified_bps,
                "debug_backend": backend,
                "note": note,
            }));
        }
    };

    let (compiler, is_zig) = find_host_c_compiler()?;
    let tmp_dir = make_temp_dir("ul_studio_dap_trace")?;
    let _guard = TempDirGuard(tmp_dir.clone());

    let c_path = tmp_dir.join("main.c");
    fs::write(&c_path, &compiled.c_code)
        .map_err(|e| format!("Failed to write temporary C file: {e}"))?;

    let bin_name = if cfg!(target_os = "windows") {
        "app_debug.exe"
    } else {
        "app_debug"
    };
    let bin_path = tmp_dir.join(bin_name);

    let mut cc = Command::new(&compiler);
    sanitize_child_command(&mut cc);
    if is_zig {
        cc.arg("cc");
    }
    cc.arg("-std=c99")
        .arg("-g")
        .arg("-O0")
        .arg("-DU_CHECK_LEAKS")
        .arg("-o")
        .arg(&bin_path)
        .arg(&c_path);

    if (compiled.uses_async || compiled.uses_actors) && !cfg!(target_os = "windows") {
        cc.arg("-pthread");
    }
    if compiled.uses_net && cfg!(target_os = "windows") {
        cc.arg("-lws2_32");
    }

    let cc_out = cc
        .output()
        .map_err(|e| format!("Failed to invoke C compiler ({}): {e}", compiler.display()))?;
    if !cc_out.status.success() {
        let stderr = format!(
            "Debug C compilation failed (exit {:?}):\n{}{}",
            cc_out.status.code(),
            String::from_utf8_lossy(&cc_out.stdout),
            String::from_utf8_lossy(&cc_out.stderr)
        );
        return Ok(json!({
            "exit_code": cc_out.status.code().unwrap_or(1),
            "stdout": "",
            "stderr": stderr,
            "verified_breakpoints": verified_bps,
            "debug_backend": backend,
            "note": note,
        }));
    }

    let mut run_cmd = Command::new(&bin_path);
    sanitize_child_command(&mut run_cmd);
    run_cmd.current_dir(&state.workspace_root);
    let run_out = run_cmd
        .output()
        .map_err(|e| format!("Failed to execute debug binary: {e}"))?;

    Ok(json!({
        "exit_code": run_out.status.code().unwrap_or(1),
        "stdout": String::from_utf8_lossy(&run_out.stdout).into_owned(),
        "stderr": String::from_utf8_lossy(&run_out.stderr).into_owned(),
        "verified_breakpoints": verified_bps,
        "debug_backend": backend,
        "note": note,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_workspace(tag: &str) -> (PathBuf, TempDirGuard) {
        let dir = make_temp_dir(&format!("ul_studio_test_{tag}")).expect("create temp workspace");
        let guard = TempDirGuard(dir.clone());
        (dir, guard)
    }

    fn test_state(root: PathBuf) -> StudioState {
        StudioState {
            workspace_root: root,
            session_token: generate_session_token(),
        }
    }

    #[test]
    fn generate_session_token_is_64_lowercase_hex_chars() {
        let t1 = generate_session_token();
        let t2 = generate_session_token();
        assert_eq!(t1.len(), 64);
        assert!(t1
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
        assert_eq!(t2.len(), 64);
        assert!(t2
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
        assert_ne!(t1, t2);
    }

    #[test]
    fn constant_time_eq_compares_correctly() {
        assert!(constant_time_eq("abc123", "abc123"));
        assert!(!constant_time_eq("abc123", "abc124"));
        assert!(!constant_time_eq("abc123", "abc12"));
        assert!(!constant_time_eq("", "a"));
        assert!(constant_time_eq("", ""));
    }

    #[test]
    fn resolve_workspace_path_validates_containment() {
        let (root, _guard) = temp_workspace("paths");
        assert!(resolve_workspace_path(&root, "../secret").is_err());
        assert!(resolve_workspace_path(&root, "src/../../secret").is_err());
        assert!(resolve_workspace_path(&root, "/etc/passwd").is_err());
        assert!(resolve_workspace_path(&root, r"C:\Windows\win.ini").is_err());
        assert!(resolve_workspace_path(&root, r"\\server\share\file").is_err());
        assert!(resolve_workspace_path(&root, "src/main.ul\0.txt").is_err());
        assert!(resolve_workspace_path(&root, "").is_err());

        let allowed = resolve_workspace_path(&root, "src/main.ul").expect("should allow src/main.ul");
        let canon_root = fs::canonicalize(&root).unwrap_or(root);
        assert!(allowed.starts_with(&canon_root));
        assert!(allowed.ends_with(Path::new("src").join("main.ul")));
    }

    #[test]
    fn secrets_status_returns_booleans_and_never_leaks_values() {
        let sentinel = "SUPER_SECRET_STUDIO_TEST_VALUE_987654";
        env::set_var("UL_AI_API_KEY", sentinel);

        let (root, _guard) = temp_workspace("secrets");
        let state = test_state(root);
        let raw = handle_rpc(
            &state,
            r#"{"id":1,"method":"secrets.status","params":{}}"#,
        );

        env::remove_var("UL_AI_API_KEY");

        assert!(!raw.contains(sentinel), "secret value must NEVER appear in RPC output");
        let parsed: Value = serde_json::from_str(&raw).expect("valid JSON");
        assert_eq!(parsed["ok"], true);
        assert!(parsed["result"]["keyring_note"].as_str().unwrap_or("").contains("keyring"));
        let vars = parsed["result"]["vars"].as_array().expect("vars array");
        assert_eq!(vars.len(), SECRET_ENV_VARS.len());
        let ai_var = vars
            .iter()
            .find(|v| v["name"] == "UL_AI_API_KEY")
            .expect("UL_AI_API_KEY present");
        assert_eq!(ai_var["set"], true);
        assert_eq!(ai_var.as_object().unwrap().len(), 2, "must contain ONLY name and set");
    }

    #[test]
    fn fs_write_read_and_list_work_in_workspace() {
        let (root, _guard) = temp_workspace("fs");
        let state = test_state(root.clone());

        let write_resp: Value = serde_json::from_str(&handle_rpc(
            &state,
            &json!({
                "id": 1,
                "method": "fs.write",
                "params": { "path": "src/main.ul", "content": "fn main() {}\n" }
            })
            .to_string(),
        ))
        .unwrap();
        assert_eq!(write_resp["ok"], true);

        // Files in skipped dirs or non-matching extensions must not appear in fs.list.
        fs::create_dir_all(root.join("target")).unwrap();
        fs::write(root.join("target").join("ignored.ul"), "").unwrap();
        fs::write(root.join("notes.bin"), "ignored").unwrap();

        let read_resp: Value = serde_json::from_str(&handle_rpc(
            &state,
            r#"{"id":2,"method":"fs.read","params":{"path":"src/main.ul"}}"#,
        ))
        .unwrap();
        assert_eq!(read_resp["ok"], true);
        assert_eq!(read_resp["result"]["content"], "fn main() {}\n");

        let list_resp: Value = serde_json::from_str(&handle_rpc(
            &state,
            r#"{"id":3,"method":"fs.list","params":{}}"#,
        ))
        .unwrap();
        assert_eq!(list_resp["ok"], true);
        assert_eq!(list_resp["result"]["files"], json!(["src/main.ul"]));
    }

    #[test]
    fn ul_check_reports_clean_and_error_diagnostics() {
        let (root, _guard) = temp_workspace("check");
        let state = test_state(root);

        let ok_resp: Value = serde_json::from_str(&handle_rpc(
            &state,
            &json!({
                "id": 1,
                "method": "ul.check",
                "params": {
                    "path": "src/ok.ul",
                    "content": "fn main() {\n    let x: i32 = 42;\n    print(x);\n}\n"
                }
            })
            .to_string(),
        ))
        .unwrap();
        assert_eq!(ok_resp["ok"], true);
        assert_eq!(ok_resp["result"]["ok"], true);
        assert_eq!(ok_resp["result"]["diagnostics"].as_array().unwrap().len(), 0);

        let err_resp: Value = serde_json::from_str(&handle_rpc(
            &state,
            &json!({
                "id": 2,
                "method": "ul.check",
                "params": {
                    "path": "src/bad.ul",
                    "content": "fn main() {\n    let x: i32 = \"oops\";\n}\n"
                }
            })
            .to_string(),
        ))
        .unwrap();
        assert_eq!(err_resp["ok"], true);
        assert_eq!(err_resp["result"]["ok"], false);
        let diags = err_resp["result"]["diagnostics"].as_array().unwrap();
        assert!(!diags.is_empty());
        assert_eq!(diags[0]["severity"], "error");
        assert!(diags[0]["code"].as_str().unwrap_or("").starts_with('E'));
    }

    #[test]
    fn ul_fmt_formats_source_cleanly() {
        let (root, _guard) = temp_workspace("fmt");
        let state = test_state(root);

        let resp: Value = serde_json::from_str(&handle_rpc(
            &state,
            &json!({
                "id": 1,
                "method": "ul.fmt",
                "params": { "content": "fn main() {\nlet x = 1;\n}\n" }
            })
            .to_string(),
        ))
        .unwrap();
        assert_eq!(resp["ok"], true);
        assert_eq!(resp["result"]["formatted"], "fn main() {\n    let x = 1;\n}\n");
    }

    #[test]
    fn ul_lint_returns_issues_cleanly() {
        let (root, _guard) = temp_workspace("lint");
        let state = test_state(root);

        let resp: Value = serde_json::from_str(&handle_rpc(
            &state,
            &json!({
                "id": 1,
                "method": "ul.lint",
                "params": {
                    "path": "src/style.ul",
                    "content": "fn BadName() {\n    let x = 1;\n}\n"
                }
            })
            .to_string(),
        ))
        .unwrap();
        assert_eq!(resp["ok"], true);
        assert_eq!(resp["result"]["ok"], false);
        let issues = resp["result"]["issues"].as_array().unwrap();
        assert!(issues.iter().any(|i| i["code"] == "W0202"));
    }

    #[test]
    fn templates_typecheck_and_rv32e_is_no_alloc() {
        let (root, _guard) = temp_workspace("templates");
        let state = test_state(root);

        for tmpl in ["calc", "web", "rv32e"] {
            let rel = format!("src/{tmpl}.ul");
            let created: Value = serde_json::from_str(&handle_rpc(
                &state,
                &json!({
                    "id": 1,
                    "method": "fs.create_template",
                    "params": { "template": tmpl, "path": rel }
                })
                .to_string(),
            ))
            .unwrap();
            assert_eq!(created["ok"], true, "create_template failed for {tmpl}");

            let checked: Value = serde_json::from_str(&handle_rpc(
                &state,
                &json!({
                    "id": 2,
                    "method": "ul.check",
                    "params": { "path": rel }
                })
                .to_string(),
            ))
            .unwrap();
            assert_eq!(checked["ok"], true);
            assert_eq!(
                checked["result"]["ok"], true,
                "template {tmpl} failed check: {}",
                checked["result"]["diagnostics"]
            );

            if tmpl == "rv32e" {
                let src = created["result"]["content"].as_str().unwrap();
                let tokens = Lexer::new(src).tokenize().unwrap();
                let prog = Parser::new(tokens).parse().unwrap();
                assert!(
                    crate::embedded::check_no_alloc(&prog).is_ok(),
                    "rv32e template must pass embedded-no-alloc"
                );
            }
        }
    }

    #[test]
    fn lsp_complete_supports_general_import_and_dot_contexts() {
        let (root, _guard) = temp_workspace("lsp_complete");
        let state = test_state(root);

        let src = "fn compute_total(val: i32) -> i32 {\n    return val;\n}\nimport std.m\nvec.\ncomp\n";

        // 1. General prefix match includes user fn.
        let gen_resp: Value = serde_json::from_str(&handle_rpc(
            &state,
            &json!({
                "id": 1,
                "method": "lsp.complete",
                "params": { "path": "src/main.ul", "content": src, "line": 6, "col": 5 }
            })
            .to_string(),
        ))
        .unwrap();
        assert_eq!(gen_resp["ok"], true);
        let gen_items = gen_resp["result"]["items"].as_array().unwrap();
        assert!(gen_items.len() <= 40);
        assert!(gen_items.iter().any(|i| i["label"] == "compute_total" && i["kind"] == "fn"));

        // 2. After `import ` returns all 22 stdlib modules.
        let imp_src = "import \n";
        let imp_resp: Value = serde_json::from_str(&handle_rpc(
            &state,
            &json!({
                "id": 2,
                "method": "lsp.complete",
                "params": { "path": "src/main.ul", "content": imp_src, "line": 1, "col": 8 }
            })
            .to_string(),
        ))
        .unwrap();
        assert_eq!(imp_resp["ok"], true);
        let imp_items = imp_resp["result"]["items"].as_array().unwrap();
        assert_eq!(imp_items.len(), 22);
        assert!(imp_items.iter().all(|i| i["kind"] == "stdlib"));
        assert!(imp_items.iter().any(|i| i["label"] == "std.math"));
        assert!(imp_items.iter().any(|i| i["label"] == "std.http"));

        // 3. After `.` returns tuple indices and common collection/string methods.
        let dot_resp: Value = serde_json::from_str(&handle_rpc(
            &state,
            &json!({
                "id": 3,
                "method": "lsp.complete",
                "params": { "path": "src/main.ul", "content": src, "line": 5, "col": 5 }
            })
            .to_string(),
        ))
        .unwrap();
        assert_eq!(dot_resp["ok"], true);
        let dot_items = dot_resp["result"]["items"].as_array().unwrap();
        for expected in [".0", ".1", "len()", "push()", "pop()", "contains_key()", "get_or()"] {
            assert!(
                dot_items.iter().any(|i| i["label"] == expected),
                "missing dot completion '{expected}'"
            );
        }

        // 4. Empty prefix is capped at 40 unique sorted items.
        let cap_resp: Value = serde_json::from_str(&handle_rpc(
            &state,
            &json!({
                "id": 4,
                "method": "lsp.complete",
                "params": { "path": "src/main.ul", "content": "", "line": 1, "col": 1 }
            })
            .to_string(),
        ))
        .unwrap();
        let cap_items = cap_resp["result"]["items"].as_array().unwrap();
        assert_eq!(cap_items.len(), 40);
    }

    #[test]
    fn lsp_hover_resolves_user_fn_compact_type_and_unknown() {
        let (root, _guard) = temp_workspace("lsp_hover");
        let state = test_state(root);

        let src = "fn add_nums(a: i32, b: u8) -> i32 {\n    return a + (b as i32);\n}\nfn main() {\n    let z = unknown_sym_xyz;\n}\n";

        let fn_resp: Value = serde_json::from_str(&handle_rpc(
            &state,
            &json!({
                "id": 1,
                "method": "lsp.hover",
                "params": { "path": "src/main.ul", "content": src, "line": 1, "col": 5 }
            })
            .to_string(),
        ))
        .unwrap();
        assert_eq!(fn_resp["ok"], true);
        assert_eq!(fn_resp["result"]["found"], true);
        assert_eq!(fn_resp["result"]["symbol"], "add_nums");
        assert!(fn_resp["result"]["signature"].as_str().unwrap().contains("fn add_nums(a: i32, b: u8) -> i32"));

        let ty_resp: Value = serde_json::from_str(&handle_rpc(
            &state,
            &json!({
                "id": 2,
                "method": "lsp.hover",
                "params": { "path": "src/main.ul", "content": src, "line": 1, "col": 25 }
            })
            .to_string(),
        ))
        .unwrap();
        assert_eq!(ty_resp["ok"], true);
        assert_eq!(ty_resp["result"]["found"], true);
        assert_eq!(ty_resp["result"]["symbol"], "u8");
        assert!(ty_resp["result"]["doc"].as_str().unwrap().contains("8-bit unsigned"));

        let unk_resp: Value = serde_json::from_str(&handle_rpc(
            &state,
            &json!({
                "id": 3,
                "method": "lsp.hover",
                "params": { "path": "src/main.ul", "content": src, "line": 5, "col": 15 }
            })
            .to_string(),
        ))
        .unwrap();
        assert_eq!(unk_resp["ok"], true);
        assert_eq!(unk_resp["result"]["found"], false);
        assert_eq!(unk_resp["result"]["symbol"], "unknown_sym_xyz");
    }

    #[test]
    fn lsp_goto_def_finds_in_file_and_relative_import() {
        let (root, _guard) = temp_workspace("lsp_goto");
        let state = test_state(root.clone());

        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(
            root.join("src/helper.ul"),
            "pub fn helper_fn() -> i32 {\n    return 7;\n}\n",
        )
        .unwrap();

        let src = "import \"helper.ul\";\nfn local_fn() -> i32 {\n    return 1;\n}\nfn main() {\n    let a = local_fn();\n    let b = helper_fn();\n}\n";

        let local_resp: Value = serde_json::from_str(&handle_rpc(
            &state,
            &json!({
                "id": 1,
                "method": "lsp.goto_def",
                "params": { "path": "src/main.ul", "content": src, "line": 6, "col": 14 }
            })
            .to_string(),
        ))
        .unwrap();
        assert_eq!(local_resp["ok"], true);
        assert_eq!(local_resp["result"]["found"], true);
        assert_eq!(local_resp["result"]["path"], "src/main.ul");
        assert_eq!(local_resp["result"]["line"], 2);
        assert_eq!(local_resp["result"]["symbol"], "local_fn");

        let imp_resp: Value = serde_json::from_str(&handle_rpc(
            &state,
            &json!({
                "id": 2,
                "method": "lsp.goto_def",
                "params": { "path": "src/main.ul", "content": src, "line": 7, "col": 14 }
            })
            .to_string(),
        ))
        .unwrap();
        assert_eq!(imp_resp["ok"], true);
        assert_eq!(imp_resp["result"]["found"], true);
        assert_eq!(imp_resp["result"]["path"], "src/helper.ul");
        assert_eq!(imp_resp["result"]["line"], 1);
        assert_eq!(imp_resp["result"]["symbol"], "helper_fn");
    }

    #[test]
    fn lsp_symbols_extracts_outline_and_handles_syntax_errors() {
        let (root, _guard) = temp_workspace("lsp_symbols");
        let state = test_state(root);

        let src = "const MAX_N: i32 = 10;\ntype Point {\n    x: i32,\n    y: i32,\n}\nenum Color {\n    Red,\n    Blue,\n}\nfn main() {}\n";
        let resp: Value = serde_json::from_str(&handle_rpc(
            &state,
            &json!({
                "id": 1,
                "method": "lsp.symbols",
                "params": { "path": "src/main.ul", "content": src }
            })
            .to_string(),
        ))
        .unwrap();
        assert_eq!(resp["ok"], true);
        let syms = resp["result"]["symbols"].as_array().unwrap();
        assert!(syms.iter().any(|s| s["name"] == "MAX_N" && s["kind"] == "const" && s["line"] == 1));
        assert!(syms.iter().any(|s| s["name"] == "Point" && s["kind"] == "struct" && s["line"] == 2));
        assert!(syms.iter().any(|s| s["name"] == "Color" && s["kind"] == "enum" && s["line"] == 6));
        assert!(syms.iter().any(|s| s["name"] == "main" && s["kind"] == "fn" && s["line"] == 10));

        // Broken syntax returns empty list instead of failing or panicking.
        let bad_resp: Value = serde_json::from_str(&handle_rpc(
            &state,
            &json!({
                "id": 2,
                "method": "lsp.symbols",
                "params": { "path": "src/bad.ul", "content": "fn {{{ broken" }
            })
            .to_string(),
        ))
        .unwrap();
        assert_eq!(bad_resp["ok"], true);
        assert_eq!(bad_resp["result"]["symbols"], json!([]));
    }

    #[test]
    fn dap_status_and_breakpoint_filtering_work() {
        let (root, _guard) = temp_workspace("dap");
        let state = test_state(root);

        let status_resp: Value = serde_json::from_str(&handle_rpc(
            &state,
            r#"{"id":1,"method":"dap.status","params":{}}"#,
        ))
        .unwrap();
        assert_eq!(status_resp["ok"], true);
        assert!(status_resp["result"]["u_dap"].is_boolean());
        assert!(status_resp["result"]["gdb"].is_boolean());
        assert!(status_resp["result"]["lldb"].is_boolean());
        let backend = status_resp["result"]["backend"].as_str().unwrap();
        assert!(matches!(backend, "gdb" | "lldb" | "direct"));

        // Breakpoint filtering unit check directly + via dap.run_with_trace.
        let sample = "// header comment\n\nfn main() {\n    let x: i32 = 1;\n    // inner comment\n    print(x);\n}\n";
        assert_eq!(filter_verified_breakpoints(sample, &[0, 1, 2, 3, 4, 5, 6, 99]), vec![3, 4, 6]);

        // Use a deliberate U-Lang compile error so this test never depends on an external C compiler.
        let bad_src = "// comment\n\nfn main() {\n    let x: i32 = \"not_an_int\";\n}\n";
        let trace_resp: Value = serde_json::from_str(&handle_rpc(
            &state,
            &json!({
                "id": 2,
                "method": "dap.run_with_trace",
                "params": {
                    "path": "src/trace.ul",
                    "content": bad_src,
                    "breakpoints": [0, 1, 2, 3, 4, 5, 42]
                }
            })
            .to_string(),
        ))
        .unwrap();
        assert_eq!(trace_resp["ok"], true);
        assert_eq!(trace_resp["result"]["verified_breakpoints"], json!([3, 4, 5]));
        assert_ne!(trace_resp["result"]["exit_code"], 0);
        assert!(trace_resp["result"]["note"].as_str().unwrap().contains("-DU_CHECK_LEAKS"));
        assert!(matches!(
            trace_resp["result"]["debug_backend"].as_str().unwrap(),
            "gdb" | "lldb" | "direct"
        ));
    }

    #[test]
    fn diagnostics_explain_returns_catalog_entry_and_missing_message() {
        let (root, _guard) = temp_workspace("diag_explain");
        let state = test_state(root);

        let found: Value = serde_json::from_str(&handle_rpc(
            &state,
            r#"{"id":1,"method":"diagnostics.explain","params":{"code":"E0410"}}"#,
        ))
        .unwrap();
        assert_eq!(found["ok"], true);
        assert_eq!(found["result"]["found"], true);
        assert_eq!(found["result"]["info"]["code"], "E0410");
        assert!(!found["result"]["info"]["title"].as_str().unwrap().is_empty());
        assert!(!found["result"]["info"]["explanation"].as_str().unwrap().is_empty());
        assert!(!found["result"]["info"]["bad_example"].as_str().unwrap().is_empty());
        assert!(!found["result"]["info"]["fixed_example"].as_str().unwrap().is_empty());

        let lower: Value = serde_json::from_str(&handle_rpc(
            &state,
            r#"{"id":2,"method":"diagnostics.explain","params":{"code":" w0102 "}}"#,
        ))
        .unwrap();
        assert_eq!(lower["ok"], true);
        assert_eq!(lower["result"]["found"], true);
        assert_eq!(lower["result"]["info"]["code"], "W0102");

        let missing: Value = serde_json::from_str(&handle_rpc(
            &state,
            r#"{"id":3,"method":"diagnostics.explain","params":{"code":"E9999"}}"#,
        ))
        .unwrap();
        assert_eq!(missing["ok"], true);
        assert_eq!(missing["result"]["found"], false);
        assert!(missing["result"]["message"]
            .as_str()
            .unwrap()
            .contains("E9999"));
    }

    #[test]
    fn diagnostics_fix_supports_dry_run_and_apply_for_w0102_and_e0409() {
        let (root, _guard) = temp_workspace("diag_fix");
        let state = test_state(root.clone());

        let src_dir = root.join("src");
        fs::create_dir_all(&src_dir).unwrap();
        let target = src_dir.join("fixme.ul");
        let original = "fn show(items: Vec<String>) {   \n    for s in items {\n        print(string_len(&s));\n    }\n}\n";
        fs::write(&target, original).unwrap();

        // Dry run must report fixes without mutating disk.
        let dry: Value = serde_json::from_str(&handle_rpc(
            &state,
            r#"{"id":1,"method":"diagnostics.fix","params":{"path":"src/fixme.ul","dry_run":true}}"#,
        ))
        .unwrap();
        assert_eq!(dry["ok"], true);
        assert_eq!(dry["result"]["dry_run"], true);
        assert!(dry["result"]["applied_count"].as_u64().unwrap() >= 2);
        assert_eq!(dry["result"]["skipped_count"], 0);
        assert_eq!(fs::read_to_string(&target).unwrap(), original);

        // Apply mode writes the non-overlapping W0102 + E0409 edits cleanly.
        let apply: Value = serde_json::from_str(&handle_rpc(
            &state,
            r#"{"id":2,"method":"diagnostics.fix","params":{"path":"src/fixme.ul","dry_run":false}}"#,
        ))
        .unwrap();
        assert_eq!(apply["ok"], true);
        assert_eq!(apply["result"]["dry_run"], false);
        assert!(apply["result"]["applied_count"].as_u64().unwrap() >= 2);
        let updated = fs::read_to_string(&target).unwrap();
        assert!(updated.contains("fn show(items: Vec<String>) {\n"));
        assert!(updated.contains("for s in &items"));

        // Running fix again finds zero remaining edits.
        let rerun: Value = serde_json::from_str(&handle_rpc(
            &state,
            r#"{"id":3,"method":"diagnostics.fix","params":{"path":"src/fixme.ul","dry_run":false}}"#,
        ))
        .unwrap();
        assert_eq!(rerun["ok"], true);
        assert_eq!(rerun["result"]["applied_count"], 0);

        // Sandbox blocks escaping paths.
        let escape: Value = serde_json::from_str(&handle_rpc(
            &state,
            r#"{"id":4,"method":"diagnostics.fix","params":{"path":"../escape.ul","dry_run":true}}"#,
        ))
        .unwrap();
        assert_eq!(escape["ok"], false);
    }

    #[test]
    fn project_new_scaffolds_inside_workspace_and_blocks_escape() {
        let (root, _guard) = temp_workspace("project_new");
        let state = test_state(root.clone());

        let created: Value = serde_json::from_str(&handle_rpc(
            &state,
            r#"{"id":1,"method":"project.new","params":{"name":"demo_cli","template":"cli"}}"#,
        ))
        .unwrap();
        assert_eq!(created["ok"], true, "project.new failed: {created}");
        assert_eq!(created["result"]["name"], "demo_cli");
        assert_eq!(created["result"]["template"], "cli");
        let files = created["result"]["files_created"].as_array().unwrap();
        assert!(files.iter().any(|f| f == "ul.toml"));
        assert!(files.iter().any(|f| f == "src/main.ul"));
        assert!(root.join("demo_cli").join("src").join("main.ul").is_file());

        let nested: Value = serde_json::from_str(&handle_rpc(
            &state,
            r#"{"id":2,"method":"project.new","params":{"name":"fw_node","template":"embedded","dir":"apps"}}"#,
        ))
        .unwrap();
        assert_eq!(nested["ok"], true, "nested project.new failed: {nested}");
        assert!(root.join("apps").join("fw_node").join("ul.toml").is_file());

        let escape: Value = serde_json::from_str(&handle_rpc(
            &state,
            r#"{"id":3,"method":"project.new","params":{"name":"bad_app","template":"cli","dir":"../outside"}}"#,
        ))
        .unwrap();
        assert_eq!(escape["ok"], false);

        let bad_tpl: Value = serde_json::from_str(&handle_rpc(
            &state,
            r#"{"id":4,"method":"project.new","params":{"name":"bad_tpl","template":"unknown"}}"#,
        ))
        .unwrap();
        assert_eq!(bad_tpl["ok"], false);
    }

    #[test]
    fn live_stdlib_docs_populate_completion_and_hover_with_fallback() {
        let (root, _guard) = temp_workspace("stdlib_docs");
        let state = test_state(root.clone());

        // Live stdlib dir should be discovered in the repo workspace.
        assert!(discover_stdlib_dir().is_some(), "expected stdlib dir in repo");

        let imp_resp: Value = serde_json::from_str(&handle_rpc(
            &state,
            &json!({
                "id": 1,
                "method": "lsp.complete",
                "params": { "path": "src/main.ul", "content": "import std.math\n", "line": 1, "col": 14 }
            })
            .to_string(),
        ))
        .unwrap();
        assert_eq!(imp_resp["ok"], true);
        let items = imp_resp["result"]["items"].as_array().unwrap();
        let math = items
            .iter()
            .find(|i| i["label"] == "std.math")
            .expect("std.math completion missing");
        let math_detail = math["detail"].as_str().unwrap();
        assert!(
            math_detail.contains("Returns the absolute value"),
            "expected live /// doc comment in std.math detail, got: {math_detail}"
        );

        let hover_resp: Value = serde_json::from_str(&handle_rpc(
            &state,
            &json!({
                "id": 2,
                "method": "lsp.hover",
                "params": { "path": "src/main.ul", "content": "let v = abs_i32(-5);\n", "line": 1, "col": 10 }
            })
            .to_string(),
        ))
        .unwrap();
        assert_eq!(hover_resp["ok"], true);
        assert_eq!(hover_resp["result"]["found"], true);
        assert_eq!(hover_resp["result"]["symbol"], "abs_i32");
        assert!(hover_resp["result"]["signature"].as_str().unwrap().contains("pub fn abs_i32"));
        assert!(hover_resp["result"]["doc"].as_str().unwrap().contains("absolute value"));
        assert!(hover_resp["result"]["doc"].as_str().unwrap().contains("std.math"));

        // Non-existent dir gracefully yields empty list from directory scanner.
        let empty = load_stdlib_modules_from_dir(&root.join("missing_stdlib"));
        assert!(empty.is_empty());
        assert_eq!(STDLIB_MODULE_NAMES_FALLBACK.len(), 22);
    }
}
