//! Phase 5 AI assistant for U-Lang.
//!
//! Provides OpenAI-compatible HTTP chat integration (works with cloud providers
//! and local runtimes like Ollama / LM Studio / vLLM) using only existing
//! workspace dependencies (`ureq`, `serde`, `serde_json`, `std`).
//!
//! Security invariants:
//! - Plaintext API keys are never stored on config structs, written to disk,
//!   printed in logs/errors, or exposed via `Debug`.
//! - Secret environment variables listed in [`SECRET_ENV_VARS`] are stripped
//!   from child processes via [`sanitize_child_command`].
//! - Keys are resolved from environment variables at request time; only
//!   loopback endpoints (`localhost`, `127.0.0.1`, `[::1]`) may omit a key.

use crate::diagnostics::Diagnostic;
use crate::package_manager::AiConfig;
use serde_json::{json, Value};
use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// Environment variables that must never leak into spawned child processes.
pub const SECRET_ENV_VARS: &[&str] = &[
    "UL_AI_API_KEY",
    "UL_ANDROID_STORE_PASS",
    "UL_ANDROID_KEY_PASS",
    "UL_KEYSTORE_PASS",
    "UL_WIN_SIGN_PASS",
    "OPENAI_API_KEY",
    "GEMINI_API_KEY",
    "ANTHROPIC_API_KEY",
];

const DEFAULT_PROVIDER: &str = "openai-compatible";
const DEFAULT_ENDPOINT: &str = "https://api.openai.com/v1";
const DEFAULT_MODEL: &str = "gpt-4o-mini";
const DEFAULT_API_KEY_ENV: &str = "UL_AI_API_KEY";
const DEFAULT_TIMEOUT_SECS: u64 = 60;
const DIFF_CONTEXT_LINES: usize = 3;
const MAX_LCS_CELLS: usize = 250_000;

const ULANG_SYNTAX_CHEAT_SHEET: &str = r#"U-Lang syntax cheat-sheet (use ONLY valid U-Lang syntax):
- Functions: `fn add(a: i32, b: i32) -> i32 { return a + b; }` (void functions omit `-> ...`).
- Entry point: `fn main() { ... }`.
- Primitive types: `i32`, `i64`, `f64`, `bool`, `String`.
- Collections & tuples: `Vec<T>`, `HashMap<K, V>`, `(T1, T2)`.
- Variables: immutable `let x = 1;`, mutable `var count = 0;`.
- Control flow: `if cond { ... } else { ... }`, `while cond { ... }`, `for x in items { ... }`, `match expr { pat => expr, _ => expr }`.
- Types & traits: `struct Point { x: f64, y: f64 }`, `enum Result<T, E> { Ok(T), Err(E) }`, `trait Name { fn m(self) -> i32; }`.
- Strings & output: f-strings `f"value={x}"` and `print(msg);`."#;

/// Remove all known secret environment variables from a child process command.
pub fn sanitize_child_command(cmd: &mut Command) {
    for var in SECRET_ENV_VARS {
        cmd.env_remove(var);
    }
}

/// Runtime request configuration for AI operations.
///
/// Intentionally holds only the environment variable *name* (`api_key_env`),
/// never a secret value, so `Debug` and cloning are always safe.
#[derive(Debug, Clone)]
pub struct AiRequestConfig {
    pub provider: String,
    pub endpoint: String,
    pub model: String,
    pub api_key_env: String,
    pub timeout_secs: u64,
}

impl Default for AiRequestConfig {
    fn default() -> Self {
        Self {
            provider: DEFAULT_PROVIDER.to_string(),
            endpoint: DEFAULT_ENDPOINT.to_string(),
            model: DEFAULT_MODEL.to_string(),
            api_key_env: DEFAULT_API_KEY_ENV.to_string(),
            timeout_secs: DEFAULT_TIMEOUT_SECS,
        }
    }
}

impl AiRequestConfig {
    /// Build a runtime configuration from a manifest `[ai]` table, applying
    /// safe defaults for any missing or blank fields.
    pub fn from_manifest_config(ai: &AiConfig) -> Self {
        let defaults = Self::default();
        let non_empty = |opt: &Option<String>, fallback: String| -> String {
            opt.as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or(fallback)
        };

        let endpoint = non_empty(&ai.endpoint, defaults.endpoint)
            .trim_end_matches('/')
            .to_string();

        Self {
            provider: non_empty(&ai.provider, defaults.provider),
            endpoint,
            model: non_empty(&ai.model, defaults.model),
            api_key_env: non_empty(&ai.api_key_env, defaults.api_key_env),
            timeout_secs: defaults.timeout_secs,
        }
    }

    /// Return `true` if `endpoint` targets a loopback host (`localhost`,
    /// `127.0.0.1`, `[::1]`, or another loopback IP).
    pub fn is_local_endpoint(&self) -> bool {
        let host = match extract_url_host(&self.endpoint) {
            Some(h) => h,
            None => return false,
        };
        if host.eq_ignore_ascii_case("localhost") {
            return true;
        }
        let ip_candidate = host
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(host);
        ip_candidate
            .parse::<IpAddr>()
            .map(|ip| ip.is_loopback())
            .unwrap_or(false)
    }

    /// Return the normalized `/chat/completions` URL for this endpoint.
    pub fn chat_completions_url(&self) -> String {
        let trimmed = self.endpoint.trim().trim_end_matches('/');
        if trimmed.ends_with("/chat/completions") {
            trimmed.to_string()
        } else {
            format!("{}/chat/completions", trimmed)
        }
    }
}

/// Outcome of an AI-assisted file repair attempt.
#[derive(Debug, Clone)]
pub struct AiFixResult {
    pub already_ok: bool,
    pub diagnostics_summary: String,
    pub proposed_source: String,
    pub diff: String,
    pub validated: bool,
    pub validation_errors: String,
    pub applied: bool,
}

/// Outcome of an AI-assisted code or test generation request.
#[derive(Debug, Clone)]
pub struct AiGenResult {
    pub source: String,
    pub validated: bool,
    pub validation_errors: String,
    pub written_to: Option<PathBuf>,
}

/// Resolve the API key for `config` from the environment.
///
/// Resolution order:
/// 1. `config.api_key_env` (defaults to `"UL_AI_API_KEY"` if blank).
/// 2. For loopback endpoints (`is_local_endpoint()`), returns `Ok(None)`.
/// 3. Otherwise returns an error naming the env var to set (never echoing values).
pub fn resolve_api_key(config: &AiRequestConfig) -> Result<Option<String>, String> {
    let var_name = if config.api_key_env.trim().is_empty() {
        DEFAULT_API_KEY_ENV
    } else {
        config.api_key_env.trim()
    };

    if let Ok(value) = std::env::var(var_name) {
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            return Ok(Some(trimmed.to_string()));
        }
    }

    if config.is_local_endpoint() {
        return Ok(None);
    }

    Err(format!(
        "Missing API key for remote AI endpoint '{}'. Set the environment variable '{}' before running this command (do not store plaintext keys in ul.toml).",
        config.endpoint, var_name
    ))
}

/// Build an OpenAI-compatible chat completions JSON request body.
pub fn build_chat_payload(model: &str, system: &str, user: &str) -> Value {
    json!({
        "model": model,
        "messages": [
            { "role": "system", "content": system },
            { "role": "user", "content": user }
        ],
        "temperature": 0.2
    })
}

/// Extract assistant message text from an OpenAI-compatible chat completion JSON response.
pub fn extract_assistant_text(response_json: &Value) -> Result<String, String> {
    if let Some(err) = response_json.get("error") {
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .or_else(|| err.as_str())
            .unwrap_or("unknown AI provider error");
        return Err(format!("AI provider error: {}", msg));
    }

    let content = response_json
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| choices.first())
        .and_then(|choice| choice.get("message"))
        .and_then(|msg| msg.get("content"))
        .ok_or_else(|| "AI response missing choices[0].message.content".to_string())?;

    let text = match content {
        Value::String(s) => s.trim().to_string(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| part.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("")
            .trim()
            .to_string(),
        _ => {
            return Err("AI response choices[0].message.content has unsupported type".to_string());
        }
    };

    if text.is_empty() {
        return Err("AI response contained empty assistant content".to_string());
    }

    Ok(text)
}

/// Extract the contents of the first fenced code block (` ```ul `, ` ```u `, or ` ``` `),
/// or return the trimmed input text when no code fence is present.
pub fn extract_code_block(text: &str) -> String {
    let mut in_fence = false;
    let mut lines: Vec<&str> = Vec::new();

    for line in text.lines() {
        let trimmed = line.trim_start();
        if !in_fence {
            if trimmed.starts_with("```") {
                in_fence = true;
            }
        } else if trimmed.starts_with("```") {
            return lines.join("\n");
        } else {
            lines.push(line);
        }
    }

    if in_fence {
        lines.join("\n").trim_end().to_string()
    } else {
        text.trim().to_string()
    }
}

/// Produce a readable unified-style line diff between `original` and `updated`.
/// Returns an empty string when there are no line differences.
pub fn simple_diff(original: &str, updated: &str, label: &str) -> String {
    if original == updated {
        return String::new();
    }

    let old_lines: Vec<&str> = original.lines().collect();
    let new_lines: Vec<&str> = updated.lines().collect();
    if old_lines == new_lines {
        return String::new();
    }

    let ops = compute_diff_ops(&old_lines, &new_lines);
    let change_indices: Vec<usize> = ops
        .iter()
        .enumerate()
        .filter_map(|(i, op)| match op {
            DiffOp::Equal(_) => None,
            DiffOp::Delete(_) | DiffOp::Insert(_) => Some(i),
        })
        .collect();

    if change_indices.is_empty() {
        return String::new();
    }

    let mut out = format!("--- a/{}\n+++ b/{}\n", label, label);

    // Group nearby changes into hunks with up to DIFF_CONTEXT_LINES of context.
    let mut hunks: Vec<(usize, usize)> = Vec::new();
    for idx in change_indices {
        let start = idx.saturating_sub(DIFF_CONTEXT_LINES);
        let end = (idx + DIFF_CONTEXT_LINES + 1).min(ops.len());
        if let Some(last) = hunks.last_mut() {
            if start <= last.1 {
                last.1 = last.1.max(end);
                continue;
            }
        }
        hunks.push((start, end));
    }

    // Track 1-based line numbers prior to each op index.
    let mut old_pos = vec![1usize; ops.len() + 1];
    let mut new_pos = vec![1usize; ops.len() + 1];
    for (i, op) in ops.iter().enumerate() {
        old_pos[i + 1] = old_pos[i];
        new_pos[i + 1] = new_pos[i];
        match op {
            DiffOp::Equal(_) => {
                old_pos[i + 1] += 1;
                new_pos[i + 1] += 1;
            }
            DiffOp::Delete(_) => old_pos[i + 1] += 1,
            DiffOp::Insert(_) => new_pos[i + 1] += 1,
        }
    }

    for (start, end) in hunks {
        let old_count = old_pos[end] - old_pos[start];
        let new_count = new_pos[end] - new_pos[start];
        let old_start = if old_count == 0 {
            old_pos[start].saturating_sub(1)
        } else {
            old_pos[start]
        };
        let new_start = if new_count == 0 {
            new_pos[start].saturating_sub(1)
        } else {
            new_pos[start]
        };

        out.push_str(&format!(
            "@@ -{},{} +{},{} @@\n",
            old_start, old_count, new_start, new_count
        ));
        for op in &ops[start..end] {
            match op {
                DiffOp::Equal(line) => {
                    out.push(' ');
                    out.push_str(line);
                    out.push('\n');
                }
                DiffOp::Delete(line) => {
                    out.push('-');
                    out.push_str(line);
                    out.push('\n');
                }
                DiffOp::Insert(line) => {
                    out.push('+');
                    out.push_str(line);
                    out.push('\n');
                }
            }
        }
    }

    out
}

/// Explain a `.ul` source file, including real compiler diagnostics if present.
pub fn explain_file(
    config: &AiRequestConfig,
    path: &Path,
    question: Option<&str>,
) -> Result<String, String> {
    let source = fs::read_to_string(path)
        .map_err(|e| format!("Failed to read '{}': {}", path.display(), e))?;
    let label = display_filename(path);

    let diag_section = match crate::check_file(path) {
        Ok(()) => "Compiler diagnostics: none (file checks cleanly).\n".to_string(),
        Err(diags) => format!(
            "Compiler diagnostics:\n{}\n",
            format_diagnostics(&diags, &label, Some(&source))
        ),
    };

    let system = format!(
        "You are an expert U-Lang programming assistant. Explain code clearly, concisely, and accurately.\n{}",
        ULANG_SYNTAX_CHEAT_SHEET
    );

    let mut user = format!(
        "File: {}\n\n```ul\n{}\n```\n\n{}",
        label, source, diag_section
    );
    if let Some(q) = question.map(str::trim).filter(|s| !s.is_empty()) {
        user.push_str(&format!("\nQuestion: {}\n", q));
    } else {
        user.push_str("\nPlease explain what this file does and any issues shown above.\n");
    }

    send_chat_request(config, &system, &user)
}

/// Check a `.ul` file and, if diagnostics are reported, ask the AI for a fix,
/// validate the proposed source with the compiler, and optionally overwrite the file.
///
/// If the file already passes `check_file`, returns `already_ok: true` with no network call.
pub fn fix_file(
    config: &AiRequestConfig,
    path: &Path,
    apply: bool,
) -> Result<AiFixResult, String> {
    let original = fs::read_to_string(path)
        .map_err(|e| format!("Failed to read '{}': {}", path.display(), e))?;
    let label = display_filename(path);

    let diags = match crate::check_file(path) {
        Ok(()) => {
            return Ok(AiFixResult {
                already_ok: true,
                diagnostics_summary: String::new(),
                proposed_source: original,
                diff: String::new(),
                validated: true,
                validation_errors: String::new(),
                applied: false,
            });
        }
        Err(diags) => diags,
    };

    let diagnostics_summary = format_diagnostics(&diags, &label, Some(&original));
    let system = format!(
        "You are an expert U-Lang compiler fixer. Return ONLY the complete corrected U-Lang source file inside a single ```ul code block with no explanations.\n{}",
        ULANG_SYNTAX_CHEAT_SHEET
    );
    let user = format!(
        "Fix the compiler errors in '{}'. Preserve existing behavior and structure.\n\nCurrent source:\n```ul\n{}\n```\n\nCompiler diagnostics:\n{}",
        label, original, diagnostics_summary
    );

    let raw_reply = send_chat_request(config, &system, &user)?;
    let proposed_source = extract_code_block(&raw_reply);
    let diff = simple_diff(&original, &proposed_source, &label);

    let (validated, validation_errors) =
        validate_source(&proposed_source, non_empty_parent(path), &label);

    let mut applied = false;
    if apply && validated {
        fs::write(path, &proposed_source)
            .map_err(|e| format!("Failed to write fixed file '{}': {}", path.display(), e))?;
        applied = true;
    }

    Ok(AiFixResult {
        already_ok: false,
        diagnostics_summary,
        proposed_source,
        diff,
        validated,
        validation_errors,
        applied,
    })
}

/// Generate U-Lang source code from a natural-language prompt, validate it with
/// the compiler, and optionally write it to `out_path` if validation succeeds.
pub fn generate_code(
    config: &AiRequestConfig,
    prompt: &str,
    out_path: Option<&Path>,
) -> Result<AiGenResult, String> {
    let system = format!(
        "You are an expert U-Lang developer. Respond with ONLY valid, complete U-Lang source code inside a single ```ul code block.\n{}",
        ULANG_SYNTAX_CHEAT_SHEET
    );
    let user = format!("Write U-Lang code for the following request:\n\n{}", prompt.trim());

    let raw_reply = send_chat_request(config, &system, &user)?;
    let source = extract_code_block(&raw_reply);
    let base_dir = out_path.and_then(non_empty_parent);
    let label = out_path
        .map(display_filename)
        .unwrap_or_else(|| "generated.ul".to_string());

    let (validated, validation_errors) = validate_source(&source, base_dir, &label);
    let written_to = write_if_validated(out_path, &source, validated)?;

    Ok(AiGenResult {
        source,
        validated,
        validation_errors,
        written_to,
    })
}

/// Generate `ul test`-compatible unit tests (`fn test_*()` with no args and void return)
/// for an existing `.ul` file, validate them, and optionally write them to `out_path`.
pub fn generate_tests(
    config: &AiRequestConfig,
    path: &Path,
    out_path: Option<&Path>,
) -> Result<AiGenResult, String> {
    let target_source = fs::read_to_string(path)
        .map_err(|e| format!("Failed to read '{}': {}", path.display(), e))?;
    let label = display_filename(path);

    let system = format!(
        "You are an expert U-Lang test author. Write unit tests compatible with `ul test`: top-level, non-async, zero-argument, void-returning functions named `test_*()`. Return ONLY valid U-Lang source code inside a single ```ul code block.\n{}",
        ULANG_SYNTAX_CHEAT_SHEET
    );
    let user = format!(
        "Write thorough unit tests for '{}'. Include the needed code or imports so the file type-checks cleanly.\n\nSource:\n```ul\n{}\n```",
        label, target_source
    );

    let raw_reply = send_chat_request(config, &system, &user)?;
    let source = extract_code_block(&raw_reply);
    let base_dir = out_path.or(Some(path)).and_then(non_empty_parent);
    let out_label = out_path
        .map(display_filename)
        .unwrap_or_else(|| format!("{}_tests.ul", label));

    let (validated, validation_errors) = validate_source(&source, base_dir, &out_label);
    let written_to = write_if_validated(out_path, &source, validated)?;

    Ok(AiGenResult {
        source,
        validated,
        validation_errors,
        written_to,
    })
}

// ============================================================================
// Internal Helpers
// ============================================================================

enum DiffOp<'a> {
    Equal(&'a str),
    Delete(&'a str),
    Insert(&'a str),
}

fn compute_diff_ops<'a>(old: &[&'a str], new: &[&'a str]) -> Vec<DiffOp<'a>> {
    let mut prefix = 0;
    while prefix < old.len() && prefix < new.len() && old[prefix] == new[prefix] {
        prefix += 1;
    }

    let mut suffix = 0;
    while suffix < old.len() - prefix
        && suffix < new.len() - prefix
        && old[old.len() - 1 - suffix] == new[new.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let mid_old = &old[prefix..old.len() - suffix];
    let mid_new = &new[prefix..new.len() - suffix];

    let mut ops = Vec::with_capacity(old.len() + new.len());
    for &line in &old[..prefix] {
        ops.push(DiffOp::Equal(line));
    }

    if mid_old.len().saturating_mul(mid_new.len()) <= MAX_LCS_CELLS {
        let m = mid_old.len();
        let n = mid_new.len();
        let cols = n + 1;
        let mut dp = vec![0u32; (m + 1) * cols];

        for i in (0..m).rev() {
            for j in (0..n).rev() {
                dp[i * cols + j] = if mid_old[i] == mid_new[j] {
                    dp[(i + 1) * cols + (j + 1)] + 1
                } else {
                    dp[(i + 1) * cols + j].max(dp[i * cols + (j + 1)])
                };
            }
        }

        let (mut i, mut j) = (0, 0);
        while i < m && j < n {
            if mid_old[i] == mid_new[j] {
                ops.push(DiffOp::Equal(mid_old[i]));
                i += 1;
                j += 1;
            } else if dp[(i + 1) * cols + j] >= dp[i * cols + (j + 1)] {
                ops.push(DiffOp::Delete(mid_old[i]));
                i += 1;
            } else {
                ops.push(DiffOp::Insert(mid_new[j]));
                j += 1;
            }
        }
        while i < m {
            ops.push(DiffOp::Delete(mid_old[i]));
            i += 1;
        }
        while j < n {
            ops.push(DiffOp::Insert(mid_new[j]));
            j += 1;
        }
    } else {
        for &line in mid_old {
            ops.push(DiffOp::Delete(line));
        }
        for &line in mid_new {
            ops.push(DiffOp::Insert(line));
        }
    }

    for &line in &old[old.len() - suffix..] {
        ops.push(DiffOp::Equal(line));
    }

    ops
}

fn extract_url_host(url: &str) -> Option<&str> {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }

    let without_scheme = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))
        .unwrap_or(trimmed);

    let authority = without_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("");
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    if host_port.is_empty() {
        return None;
    }

    if host_port.starts_with('[') {
        let end = host_port.find(']')?;
        Some(&host_port[..=end])
    } else if let Some((host, _port)) = host_port.rsplit_once(':') {
        if host.is_empty() {
            None
        } else {
            Some(host)
        }
    } else {
        Some(host_port)
    }
}

fn send_chat_request(
    config: &AiRequestConfig,
    system: &str,
    user: &str,
) -> Result<String, String> {
    let url = config.chat_completions_url();
    if !(url.starts_with("http://") || url.starts_with("https://"))
        || url.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(format!("Invalid AI endpoint URL '{}'", url));
    }

    let api_key = resolve_api_key(config)?;
    let payload = build_chat_payload(&config.model, system, user);
    let body = serde_json::to_string(&payload)
        .map_err(|e| format!("Failed to serialize AI request payload: {}", e))?;

    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(config.timeout_secs.max(1)))
        .build();

    let mut req = agent.post(&url).set("Content-Type", "application/json");
    if let Some(ref key) = api_key {
        req = req.set("Authorization", &format!("Bearer {}", key));
    }

    let response = req.send_string(&body).map_err(|err| match err {
        ureq::Error::Status(code, resp) => {
            let detail = resp.into_string().unwrap_or_default();
            let detail = redact_secret(&detail, api_key.as_deref());
            if detail.trim().is_empty() {
                format!("AI request to '{}' failed with HTTP {}", url, code)
            } else {
                format!(
                    "AI request to '{}' failed with HTTP {}: {}",
                    url,
                    code,
                    detail.trim()
                )
            }
        }
        ureq::Error::Transport(transport) => {
            let msg = redact_secret(&transport.to_string(), api_key.as_deref());
            format!("AI transport error calling '{}': {}", url, msg)
        }
    })?;

    let raw = response
        .into_string()
        .map_err(|e| format!("Failed to read AI response body: {}", e))?;
    let parsed: Value = serde_json::from_str(&raw)
        .map_err(|e| format!("Failed to parse AI JSON response: {}", e))?;

    extract_assistant_text(&parsed)
}

fn redact_secret(text: &str, secret: Option<&str>) -> String {
    match secret {
        Some(s) if !s.is_empty() => text.replace(s, "[REDACTED]"),
        _ => text.to_string(),
    }
}

fn format_diagnostics(diags: &[Diagnostic], filename: &str, source: Option<&str>) -> String {
    diags
        .iter()
        .map(|d| d.format_with_source(filename, source))
        .collect::<Vec<_>>()
        .join("")
}

fn validate_source(source: &str, base_dir: Option<&Path>, label: &str) -> (bool, String) {
    match crate::check_source_with_dir(source, base_dir) {
        Ok(()) => (true, String::new()),
        Err(diags) => (false, format_diagnostics(&diags, label, Some(source))),
    }
}

fn write_if_validated(
    out_path: Option<&Path>,
    source: &str,
    validated: bool,
) -> Result<Option<PathBuf>, String> {
    let path = match out_path {
        Some(p) if validated => p,
        _ => return Ok(None),
    };
    if let Some(parent) = non_empty_parent(path) {
        fs::create_dir_all(parent).map_err(|e| {
            format!(
                "Failed to create directory '{}': {}",
                parent.display(),
                e
            )
        })?;
    }
    fs::write(path, source)
        .map_err(|e| format!("Failed to write '{}': {}", path.display(), e))?;
    Ok(Some(path.to_path_buf()))
}

fn non_empty_parent(path: &Path) -> Option<&Path> {
    path.parent().filter(|p| !p.as_os_str().is_empty())
}

fn display_filename(path: &Path) -> String {
    path.file_name()
        .and_then(|n| n.to_str())
        .map(str::to_string)
        .unwrap_or_else(|| path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn sanitize_child_command_removes_all_secret_env_vars() {
        let mut cmd = Command::new("echo");
        cmd.env("UL_KEEP_VAR", "ok");
        for var in SECRET_ENV_VARS {
            cmd.env(var, "dummy-secret");
        }
        sanitize_child_command(&mut cmd);

        for var in SECRET_ENV_VARS {
            let entry = cmd.get_envs().find(|(k, _)| *k == OsStr::new(var));
            assert_eq!(entry, Some((OsStr::new(var), None)), "expected {} removed", var);
        }
        let kept = cmd.get_envs().find(|(k, _)| *k == OsStr::new("UL_KEEP_VAR"));
        assert_eq!(kept, Some((OsStr::new("UL_KEEP_VAR"), Some(OsStr::new("ok")))));
    }

    #[test]
    fn is_local_endpoint_handles_loopback_and_remote() {
        let cfg = |endpoint: &str| AiRequestConfig {
            endpoint: endpoint.to_string(),
            ..AiRequestConfig::default()
        };

        assert!(cfg("http://localhost:11434/v1").is_local_endpoint());
        assert!(cfg("https://LOCALHOST/v1").is_local_endpoint());
        assert!(cfg("http://127.0.0.1:8080/v1").is_local_endpoint());
        assert!(cfg("http://[::1]:1234/v1").is_local_endpoint());
        assert!(cfg("http://user:pass@127.0.0.1:8000/v1").is_local_endpoint());

        assert!(!cfg("https://api.openai.com/v1").is_local_endpoint());
        assert!(!cfg("https://localhost.evil.com/v1").is_local_endpoint());
        assert!(!cfg("https://evil.example.com?host=localhost").is_local_endpoint());
        assert!(!cfg("http://0.0.0.0:8000/v1").is_local_endpoint());
    }

    #[test]
    fn resolve_api_key_local_remote_and_env_var() {
        let missing_var = "UL_AI_TEST_MISSING_KEY_9182";
        std::env::remove_var(missing_var);

        let local_cfg = AiRequestConfig {
            endpoint: "http://127.0.0.1:11434/v1".to_string(),
            api_key_env: missing_var.to_string(),
            ..AiRequestConfig::default()
        };
        assert_eq!(resolve_api_key(&local_cfg).unwrap(), None);

        let remote_cfg = AiRequestConfig {
            endpoint: "https://api.openai.com/v1".to_string(),
            api_key_env: missing_var.to_string(),
            ..AiRequestConfig::default()
        };
        let err = resolve_api_key(&remote_cfg).unwrap_err();
        assert!(err.contains(missing_var));

        let present_var = "UL_AI_TEST_PRESENT_KEY_9182";
        let token = "test-token-value-xyz";
        std::env::set_var(present_var, token);
        let present_cfg = AiRequestConfig {
            endpoint: "https://api.openai.com/v1".to_string(),
            api_key_env: present_var.to_string(),
            ..AiRequestConfig::default()
        };
        assert_eq!(resolve_api_key(&present_cfg).unwrap(), Some(token.to_string()));
        let debug_repr = format!("{:?}", present_cfg);
        assert!(!debug_repr.contains(token));
        std::env::remove_var(present_var);
    }

    #[test]
    fn chat_completions_url_normalizes_endpoint() {
        let c1 = AiRequestConfig {
            endpoint: "https://api.openai.com/v1/".to_string(),
            ..AiRequestConfig::default()
        };
        assert_eq!(
            c1.chat_completions_url(),
            "https://api.openai.com/v1/chat/completions"
        );

        let c2 = AiRequestConfig {
            endpoint: "http://localhost:11434/v1".to_string(),
            ..AiRequestConfig::default()
        };
        assert_eq!(
            c2.chat_completions_url(),
            "http://localhost:11434/v1/chat/completions"
        );

        let c3 = AiRequestConfig {
            endpoint: "http://localhost:11434/v1/chat/completions/".to_string(),
            ..AiRequestConfig::default()
        };
        assert_eq!(
            c3.chat_completions_url(),
            "http://localhost:11434/v1/chat/completions"
        );
    }

    #[test]
    fn from_manifest_config_maps_fields_and_defaults() {
        let manifest_ai = AiConfig {
            provider: Some("ollama".to_string()),
            endpoint: Some("http://localhost:11434/v1/".to_string()),
            model: Some("qwen2.5-coder:7b".to_string()),
            api_key_env: Some("  ".to_string()),
        };
        let cfg = AiRequestConfig::from_manifest_config(&manifest_ai);
        assert_eq!(cfg.provider, "ollama");
        assert_eq!(cfg.endpoint, "http://localhost:11434/v1");
        assert_eq!(cfg.model, "qwen2.5-coder:7b");
        assert_eq!(cfg.api_key_env, DEFAULT_API_KEY_ENV);
        assert_eq!(cfg.timeout_secs, DEFAULT_TIMEOUT_SECS);
    }

    #[test]
    fn build_payload_and_extract_assistant_text() {
        let payload = build_chat_payload("gpt-4o-mini", "sys prompt", "usr prompt");
        assert_eq!(payload["model"], "gpt-4o-mini");
        assert_eq!(payload["messages"][0]["role"], "system");
        assert_eq!(payload["messages"][0]["content"], "sys prompt");
        assert_eq!(payload["messages"][1]["role"], "user");
        assert_eq!(payload["messages"][1]["content"], "usr prompt");

        let resp_str = json!({
            "choices": [{ "message": { "content": "  hello world  " } }]
        });
        assert_eq!(extract_assistant_text(&resp_str).unwrap(), "hello world");

        let resp_arr = json!({
            "choices": [{
                "message": {
                    "content": [
                        { "type": "text", "text": "line 1\n" },
                        { "type": "text", "text": "line 2" }
                    ]
                }
            }]
        });
        assert_eq!(extract_assistant_text(&resp_arr).unwrap(), "line 1\nline 2");

        let resp_err = json!({ "error": { "message": "rate limited" } });
        assert!(extract_assistant_text(&resp_err).unwrap_err().contains("rate limited"));

        assert!(extract_assistant_text(&json!({})).is_err());
    }

    #[test]
    fn extract_code_block_handles_fences_and_plain_text() {
        let ul_fenced = "Sure!\n```ul\nfn main() {\n    print(\"hi\");\n}\n```\nDone.";
        assert_eq!(
            extract_code_block(ul_fenced),
            "fn main() {\n    print(\"hi\");\n}"
        );

        let plain_fenced = "```\nlet x = 1;\n```";
        assert_eq!(extract_code_block(plain_fenced), "let x = 1;");

        let no_fence = "  let y = 2;\n";
        assert_eq!(extract_code_block(no_fence), "let y = 2;");
    }

    #[test]
    fn simple_diff_unchanged_and_changed() {
        let src = "fn main() {\n    let x = 1;\n    print(x);\n}\n";
        assert_eq!(simple_diff(src, src, "main.ul"), "");

        let updated = "fn main() {\n    let x = 2;\n    print(x);\n}\n";
        let diff = simple_diff(src, updated, "main.ul");
        assert!(diff.contains("--- a/main.ul"));
        assert!(diff.contains("+++ b/main.ul"));
        assert!(diff.contains("@@ "));
        assert!(diff.contains("-    let x = 1;"));
        assert!(diff.contains("+    let x = 2;"));
        assert!(diff.contains(" fn main() {"));
    }

    #[test]
    fn fix_file_skips_network_for_valid_source() {
        let tmp_path = std::env::temp_dir().join(format!(
            "ul_ai_assistant_valid_{}.ul",
            std::process::id()
        ));
        let valid_src = "fn main() {\n    let x = 42;\n    print(x);\n}\n";
        fs::write(&tmp_path, valid_src).unwrap();

        let cfg = AiRequestConfig {
            endpoint: "https://unreachable.invalid/v1".to_string(),
            api_key_env: "UL_AI_TEST_DEFINITELY_UNSET_9182".to_string(),
            ..AiRequestConfig::default()
        };
        std::env::remove_var(&cfg.api_key_env);

        let result = fix_file(&cfg, &tmp_path, true).unwrap();
        let _ = fs::remove_file(&tmp_path);

        assert!(result.already_ok);
        assert!(result.validated);
        assert!(!result.applied);
        assert!(result.diff.is_empty());
        assert_eq!(result.proposed_source, valid_src);
    }
}
