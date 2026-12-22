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
use crate::codegen::wasm::FreestandingConfig;
use crate::diagnostics::Diagnostic;
use crate::formatter::{Formatter, FormatterConfig};
use crate::lexer::Lexer;
use crate::linter::{Linter, LinterConfig};
use crate::package_manager::{discover_manifest, Package};
use crate::packager::android::{package_android_apk, AndroidPackageConfig};
use crate::packager::doctor::{detect_tools, find_in_path};
use crate::packager::linux::{package_linux, LinuxArch, LinuxPackageConfig};
use crate::packager::web::{find_zig_exe, package_web, WebPackageConfig};
use crate::packager::windows::{package_windows, WindowsPackageConfig};
use crate::parser::Parser;
use crate::CompileOptions;
use serde_json::{json, Value};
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

fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = x;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// Generate a per-session 32-hex-char auth token using `std`-only entropy mixed via SplitMix64.
pub fn generate_session_token() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let pid = std::process::id() as u64;
    let counter = TOKEN_COUNTER.fetch_add(1, Ordering::Relaxed);
    let local_marker = 0u64;
    let stack_addr = (&local_marker as *const u64) as usize as u64;

    let seed_a = (nanos as u64) ^ pid.rotate_left(17) ^ stack_addr;
    let seed_b = ((nanos >> 64) as u64) ^ counter.wrapping_mul(0x517c_c1b7_2722_0a95) ^ stack_addr.rotate_left(29);

    let hi = splitmix64(seed_a ^ splitmix64(seed_b));
    let lo = splitmix64(seed_b ^ splitmix64(hi.wrapping_add(counter)));
    format!("{hi:016x}{lo:016x}")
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
        "ul.check" => rpc_ul_check(state, params),
        "ul.fmt" => rpc_ul_fmt(params),
        "ul.lint" => rpc_ul_lint(state, params),
        "ul.run" => rpc_ul_run(state, params),
        "ul.package" => rpc_ul_package(state, params),
        "ai.explain" => rpc_ai_explain(state, params),
        "ai.fix" => rpc_ai_fix(state, params),
        "ai.gen" => rpc_ai_gen(state, params),
        "ai.test" => rpc_ai_test(state, params),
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
    fn generate_session_token_is_32_hex_chars() {
        let t1 = generate_session_token();
        let t2 = generate_session_token();
        assert_eq!(t1.len(), 32);
        assert!(t1.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(t2.len(), 32);
        assert!(t2.bytes().all(|b| b.is_ascii_hexdigit()));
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
}
