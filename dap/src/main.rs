//! Debug Adapter Protocol (DAP) Server for U-Lang (`u-dap`).
//!
//! Communicates over standard input/output using exact DAP `Content-Length`
//! framing (`Content-Length: <bytes>\r\n\r\n<UTF-8 JSON payload>`).
//!
//! When launching a `.ul` program, `u-dap` compiles it via `u_compiler` into
//! unoptimized ISO C99, builds a native debug binary (`-g -O0`) using the host
//! C toolchain (`gcc`, `clang`, or `zig cc`), and attaches `gdb --interpreter=mi2`
//! when `gdb` is available on `PATH`. If `gdb` is not installed, `u-dap` falls
//! back to executing the compiled debug binary directly and streaming its output,
//! exit code, and termination events cleanly.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

/// Maximum accepted DAP message body size (64 MiB) to guard against malformed streams.
const MAX_CONTENT_LENGTH: usize = 64 * 1024 * 1024;

/// Scope variable reference base offsets so `variables` can distinguish Locals vs Arguments.
const LOCALS_REF_BASE: u64 = 1_000;
const ARGS_REF_BASE: u64 = 2_000;

fn main() {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = stdin.lock();
    let mut writer = stdout.lock();

    let mut session = DapSession::new();
    if let Err(err) = session.run_stdio(&mut reader, &mut writer) {
        let _ = writeln!(io::stderr(), "u-dap: fatal I/O error: {}", err);
    }
}

// ============================================================================
// DAP Framing Layer (Content-Length: N\r\n\r\n)
// ============================================================================

/// Read a single DAP JSON message from `reader` using exact `Content-Length` framing.
///
/// Returns `Ok(None)` on clean EOF before any header bytes are read.
pub fn read_dap_message<R: BufRead>(reader: &mut R) -> io::Result<Option<String>> {
    let mut content_length: Option<usize> = None;
    let mut saw_any_header = false;
    let mut header_line = String::new();

    loop {
        header_line.clear();
        let bytes_read = reader.read_line(&mut header_line)?;
        if bytes_read == 0 {
            if !saw_any_header {
                return Ok(None);
            }
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "unexpected EOF while reading DAP headers",
            ));
        }

        let trimmed = header_line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            if saw_any_header {
                break;
            }
            // Skip stray leading blank lines gracefully.
            continue;
        }

        saw_any_header = true;
        if let Some((name, value)) = trimmed.split_once(':') {
            if name.trim().eq_ignore_ascii_case("Content-Length") {
                let parsed = value.trim().parse::<usize>().map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("invalid Content-Length header value: '{}'", value.trim()),
                    )
                })?;
                if parsed > MAX_CONTENT_LENGTH {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!(
                            "Content-Length {} exceeds maximum allowed size ({})",
                            parsed, MAX_CONTENT_LENGTH
                        ),
                    ));
                }
                content_length = Some(parsed);
            }
        }
    }

    let length = content_length.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "missing required Content-Length header in DAP message",
        )
    })?;

    let mut body = vec![0u8; length];
    reader.read_exact(&mut body)?;

    String::from_utf8(body).map(Some).map_err(|e| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("DAP message body is not valid UTF-8: {}", e),
        )
    })
}

/// Write a single DAP JSON message to `writer` with exact `Content-Length` byte header.
pub fn write_dap_message<W: Write>(writer: &mut W, payload: &Value) -> io::Result<()> {
    let body = serde_json::to_vec(payload)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    write!(writer, "Content-Length: {}\r\n\r\n", body.len())?;
    writer.write_all(&body)?;
    writer.flush()
}

// ============================================================================
// DAP Protocol Data Structures
// ============================================================================

#[derive(Debug, Deserialize)]
struct DapRequest {
    #[serde(default)]
    seq: u64,
    #[serde(rename = "type")]
    msg_type: String,
    #[serde(default)]
    command: String,
    #[serde(default)]
    arguments: Value,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct DapExceptionBreakpointFilter {
    filter: String,
    label: String,
    default: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct DapCapabilities {
    supports_configuration_done_request: bool,
    supports_function_breakpoints: bool,
    supports_conditional_breakpoints: bool,
    supports_evaluate_for_hovers: bool,
    supports_terminate_request: bool,
    supports_exception_info_request: bool,
    exception_breakpoint_filters: Vec<DapExceptionBreakpointFilter>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DapSource {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DapBreakpoint {
    pub id: u64,
    pub verified: bool,
    pub line: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<DapSource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip)]
    pub condition: Option<String>,
    #[serde(skip)]
    pub hit_condition: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DapThread {
    pub id: u64,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DapStackFrame {
    pub id: u64,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<DapSource>,
    pub line: u64,
    pub column: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DapScope {
    pub name: String,
    pub variables_reference: u64,
    pub expensive: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DapVariable {
    pub name: String,
    pub value: String,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub var_type: Option<String>,
    pub variables_reference: u64,
}

// ============================================================================
// Breakpoint Verification
// ============================================================================

/// Validate requested 1-based line numbers against the actual `.ul` source text.
pub fn verify_breakpoints_in_source(
    source_text: &str,
    requested_lines: &[u64],
    source_path: Option<&str>,
    next_id: &mut u64,
) -> Vec<DapBreakpoint> {
    let lines: Vec<&str> = source_text.lines().collect();
    let line_count = lines.len();
    let source_obj = source_path.map(|p| DapSource {
        name: Path::new(p)
            .file_name()
            .and_then(|n| n.to_str())
            .map(ToString::to_string),
        path: Some(p.to_string()),
    });

    let mut result = Vec::with_capacity(requested_lines.len());
    for &line in requested_lines {
        let id = *next_id;
        *next_id += 1;

        if line == 0 || (line as usize) > line_count {
            result.push(DapBreakpoint {
                id,
                verified: false,
                line,
                source: source_obj.clone(),
                message: Some(format!(
                    "Line {} is out of range (file has {} lines)",
                    line, line_count
                )),
                condition: None,
                hit_condition: None,
            });
            continue;
        }

        let text = lines[(line - 1) as usize].trim();
        if text.is_empty() || text.starts_with("//") {
            result.push(DapBreakpoint {
                id,
                verified: false,
                line,
                source: source_obj.clone(),
                message: Some(format!(
                    "Line {} is blank or a comment and cannot hold a breakpoint",
                    line
                )),
                condition: None,
                hit_condition: None,
            });
            continue;
        }

        result.push(DapBreakpoint {
            id,
            verified: true,
            line,
            source: source_obj.clone(),
            message: None,
            condition: None,
            hit_condition: None,
        });
    }

    result
}

// ============================================================================
// Debug Build Pipeline (u_compiler + Host C Compiler with -g -O0)
// ============================================================================

#[derive(Debug)]
struct DebugBuildArtifact {
    temp_dir: PathBuf,
    source_path: PathBuf,
    c_path: PathBuf,
    binary_path: PathBuf,
    source_text: String,
}

impl Drop for DebugBuildArtifact {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.temp_dir);
    }
}

enum CToolchain {
    NativeCc(PathBuf),
    Zig(PathBuf),
}

fn find_debug_c_toolchain() -> Result<CToolchain, String> {
    if let Ok(custom) = std::env::var("UL_CC") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return Ok(CToolchain::NativeCc(PathBuf::from(trimmed)));
        }
    }

    for candidate in &["gcc", "clang", "cc"] {
        if Command::new(candidate)
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
        {
            return Ok(CToolchain::NativeCc(PathBuf::from(candidate)));
        }
    }

    if Command::new("zig")
        .arg("version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
    {
        return Ok(CToolchain::Zig(PathBuf::from("zig")));
    }

    Err(
        "no C compiler found on PATH: install 'gcc', 'clang', or 'zig' (or set UL_CC)"
            .to_string(),
    )
}

fn create_temp_debug_dir() -> Result<PathBuf, String> {
    let base = std::env::temp_dir();
    let pid = std::process::id();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = base.join(format!("u-dap-build-{}-{}", pid, nanos));
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("failed to create temporary debug build dir: {}", e))?;
    Ok(dir)
}

fn compile_ul_for_debug(program: &Path) -> Result<DebugBuildArtifact, String> {
    if !program.is_file() {
        return Err(format!("program file not found: '{}'", program.display()));
    }

    let source_text = std::fs::read_to_string(program)
        .map_err(|e| format!("failed to read '{}': {}", program.display(), e))?;
    let display = program.display().to_string();

    let compiled = u_compiler::compile_to_c_with_dir(&source_text, program.parent(), false)
        .map_err(|diags| {
            let mut msg = String::new();
            for d in &diags {
                msg.push_str(&d.format_with_source(&display, Some(&source_text)));
            }
            if msg.is_empty() {
                format!("U-Lang compilation failed for '{}'", display)
            } else {
                msg
            }
        })?;

    let stem = program
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty() && !s.starts_with('-'))
        .unwrap_or("u_debug_target");

    let temp_dir = create_temp_debug_dir()?;
    let c_path = temp_dir.join(format!("{}.c", stem));
    let bin_name = if cfg!(windows) {
        format!("{}.exe", stem)
    } else {
        stem.to_string()
    };
    let binary_path = temp_dir.join(bin_name);

    if let Err(e) = std::fs::write(&c_path, &compiled.c_code) {
        let _ = std::fs::remove_dir_all(&temp_dir);
        return Err(format!(
            "failed to write intermediate C file '{}': {}",
            c_path.display(),
            e
        ));
    }

    let toolchain = match find_debug_c_toolchain() {
        Ok(tc) => tc,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&temp_dir);
            return Err(e);
        }
    };

    let mut cmd = match &toolchain {
        CToolchain::NativeCc(cc) => Command::new(cc),
        CToolchain::Zig(zig) => {
            let mut c = Command::new(zig);
            c.arg("cc");
            c
        }
    };

    cmd.arg("-std=c99")
        .arg("-g")
        .arg("-O0")
        .arg(&c_path)
        .arg("-o")
        .arg(&binary_path);

    if (compiled.uses_async || compiled.uses_actors) && !cfg!(windows) {
        cmd.arg("-pthread");
    }
    if compiled.uses_net && cfg!(windows) {
        cmd.arg("-lws2_32");
    }

    let output = match cmd.output() {
        Ok(o) => o,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&temp_dir);
            return Err(format!("failed to invoke C compiler: {}", e));
        }
    };

    if !output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let _ = std::fs::remove_dir_all(&temp_dir);
        return Err(format!("C compiler failed with -g -O0:\n{}{}", stdout, stderr));
    }

    Ok(DebugBuildArtifact {
        temp_dir,
        source_path: program.to_path_buf(),
        c_path,
        binary_path,
        source_text,
    })
}

// ============================================================================
// Optional GDB/MI2 & LLDB-MI Backends
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DebuggerBackendKind {
    GdbMi,
    LldbMi,
    DirectFallback,
}

impl DebuggerBackendKind {
    fn label(self) -> &'static str {
        match self {
            DebuggerBackendKind::GdbMi => "gdb/MI2",
            DebuggerBackendKind::LldbMi => "lldb-mi",
            DebuggerBackendKind::DirectFallback => "direct",
        }
    }
}

fn is_gdb_available() -> bool {
    Command::new("gdb")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn is_lldb_mi_available() -> bool {
    Command::new("lldb-mi")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

fn select_debugger_backend_for_os(
    requested: Option<&str>,
    has_gdb: bool,
    has_lldb_mi: bool,
    prefer_lldb: bool,
) -> Result<DebuggerBackendKind, String> {
    let norm = requested
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);

    match norm.as_deref() {
        None | Some("auto") => {
            if prefer_lldb {
                if has_lldb_mi {
                    Ok(DebuggerBackendKind::LldbMi)
                } else if has_gdb {
                    Ok(DebuggerBackendKind::GdbMi)
                } else {
                    Ok(DebuggerBackendKind::DirectFallback)
                }
            } else if has_gdb {
                Ok(DebuggerBackendKind::GdbMi)
            } else if has_lldb_mi {
                Ok(DebuggerBackendKind::LldbMi)
            } else {
                Ok(DebuggerBackendKind::DirectFallback)
            }
        }
        Some("gdb") => {
            if has_gdb {
                Ok(DebuggerBackendKind::GdbMi)
            } else {
                Err("Requested debugger 'gdb' was not found on PATH".to_string())
            }
        }
        Some("lldb") | Some("lldb-mi") => {
            if has_lldb_mi {
                Ok(DebuggerBackendKind::LldbMi)
            } else {
                Err("Requested debugger 'lldb-mi' was not found on PATH".to_string())
            }
        }
        Some("direct") => Ok(DebuggerBackendKind::DirectFallback),
        Some(other) => Err(format!(
            "Unsupported debugger backend '{}'; expected 'auto', 'gdb', 'lldb', or 'direct'",
            other
        )),
    }
}

fn select_debugger_backend(
    requested: Option<&str>,
    has_gdb: bool,
    has_lldb_mi: bool,
) -> Result<DebuggerBackendKind, String> {
    select_debugger_backend_for_os(requested, has_gdb, has_lldb_mi, cfg!(target_os = "macos"))
}

fn select_attach_backend(
    requested: Option<&str>,
    has_gdb: bool,
    has_lldb_mi: bool,
) -> Result<DebuggerBackendKind, String> {
    match select_debugger_backend(requested, has_gdb, has_lldb_mi)? {
        DebuggerBackendKind::DirectFallback => Err(
            "Cannot attach to process: no 'gdb' or 'lldb-mi' debugger backend is available on PATH"
                .to_string(),
        ),
        backend => Ok(backend),
    }
}

#[derive(Debug, Default)]
struct MiCommandOutput {
    result_line: Option<String>,
    stopped_line: Option<String>,
    console_output: String,
    target_output: String,
}

#[derive(Debug, PartialEq, Eq)]
enum MiStopOutcome {
    Stopped {
        reason: String,
        thread_id: u64,
        console_output: String,
        target_output: String,
    },
    Exited {
        exit_code: i64,
        console_output: String,
        target_output: String,
    },
}

struct GdbMiClient {
    backend: DebuggerBackendKind,
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    gdb_bkpt_numbers: HashMap<String, Vec<String>>,
}

impl GdbMiClient {
    fn spawn(
        backend: DebuggerBackendKind,
        binary: &Path,
        args: &[String],
        cwd: Option<&Path>,
    ) -> Result<Self, String> {
        let mut cmd = match backend {
            DebuggerBackendKind::GdbMi => {
                let mut c = Command::new("gdb");
                c.arg("--interpreter=mi2").arg("--quiet").arg(binary);
                c
            }
            DebuggerBackendKind::LldbMi => {
                let mut c = Command::new("lldb-mi");
                c.arg("--interpreter").arg(binary);
                c
            }
            DebuggerBackendKind::DirectFallback => {
                return Err("Cannot spawn MI client for direct fallback backend".to_string());
            }
        };

        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());

        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("failed to start {}: {}", backend.label(), e))?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| format!("failed to open {} stdin pipe", backend.label()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| format!("failed to open {} stdout pipe", backend.label()))?;

        let mut client = Self {
            backend,
            child,
            stdin,
            stdout: BufReader::new(stdout),
            gdb_bkpt_numbers: HashMap::new(),
        };

        // Drain initial MI banner up to first `(gdb)` prompt.
        let _ = client.read_until_prompt();

        if let Some(dir) = cwd {
            let escaped = mi_quote(&dir.to_string_lossy().replace('\\', "/"));
            let _ = client.send_command(&format!("-environment-cd {}", escaped));
        }

        if !args.is_empty() {
            let quoted_args: Vec<String> = args.iter().map(|a| mi_quote(a)).collect();
            let _ = client.send_command(&format!("-exec-arguments {}", quoted_args.join(" ")));
        }

        Ok(client)
    }

    fn spawn_attach(
        backend: DebuggerBackendKind,
        pid: u64,
        cwd: Option<&Path>,
    ) -> Result<Self, String> {
        let mut cmd = match backend {
            DebuggerBackendKind::GdbMi => {
                let mut c = Command::new("gdb");
                c.arg("--interpreter=mi2").arg("--quiet");
                c
            }
            DebuggerBackendKind::LldbMi => {
                let mut c = Command::new("lldb-mi");
                c.arg("--interpreter");
                c
            }
            DebuggerBackendKind::DirectFallback => {
                return Err("Cannot attach using direct fallback backend".to_string());
            }
        };

        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());

        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("failed to start {} for attach: {}", backend.label(), e))?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| format!("failed to open {} stdin pipe", backend.label()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| format!("failed to open {} stdout pipe", backend.label()))?;

        let mut client = Self {
            backend,
            child,
            stdin,
            stdout: BufReader::new(stdout),
            gdb_bkpt_numbers: HashMap::new(),
        };

        let _ = client.read_until_prompt();

        if let Some(dir) = cwd {
            let escaped = mi_quote(&dir.to_string_lossy().replace('\\', "/"));
            let _ = client.send_command(&format!("-environment-cd {}", escaped));
        }

        let attach_out = client.send_command(&format!("-target-attach {}", pid))?;
        if let Some(ref res_line) = attach_out.result_line {
            if res_line.starts_with("^error") {
                let msg = mi_extract_field(res_line, "msg")
                    .unwrap_or_else(|| format!("failed to attach to process {}", pid));
                client.shutdown();
                return Err(format!("{} attach failed: {}", backend.label(), msg));
            }
        }

        Ok(client)
    }

    fn backend_label(&self) -> &'static str {
        self.backend.label()
    }

    fn read_until_prompt(&mut self) -> Result<MiCommandOutput, String> {
        let mut out = MiCommandOutput::default();
        let mut line = String::new();
        loop {
            line.clear();
            let n = self
                .stdout
                .read_line(&mut line)
                .map_err(|e| format!("failed reading gdb MI output: {}", e))?;
            if n == 0 {
                break;
            }
            let trimmed = line.trim_end_matches(['\r', '\n']);
            if trimmed == "(gdb)" {
                break;
            }
            if let Some(rest) = trimmed.strip_prefix('~') {
                out.console_output.push_str(&mi_unescape_c_string(rest));
            } else if let Some(rest) = trimmed.strip_prefix('@') {
                out.target_output.push_str(&mi_unescape_c_string(rest));
            } else if trimmed.starts_with('^') {
                out.result_line = Some(trimmed.to_string());
            } else if trimmed.starts_with("*stopped") {
                out.stopped_line = Some(trimmed.to_string());
            }
        }
        Ok(out)
    }

    fn read_until_stopped(&mut self, initial: MiCommandOutput) -> Result<MiCommandOutput, String> {
        let mut out = initial;
        if out.stopped_line.is_some() {
            return Ok(out);
        }
        if let Some(ref res) = out.result_line {
            if res.starts_with("^error") {
                return Ok(out);
            }
        }

        let mut line = String::new();
        loop {
            line.clear();
            let n = self
                .stdout
                .read_line(&mut line)
                .map_err(|e| format!("failed waiting for gdb stop event: {}", e))?;
            if n == 0 {
                break;
            }
            let trimmed = line.trim_end_matches(['\r', '\n']);
            if let Some(rest) = trimmed.strip_prefix('~') {
                out.console_output.push_str(&mi_unescape_c_string(rest));
            } else if let Some(rest) = trimmed.strip_prefix('@') {
                out.target_output.push_str(&mi_unescape_c_string(rest));
            } else if trimmed.starts_with("*stopped") {
                out.stopped_line = Some(trimmed.to_string());
            } else if trimmed == "(gdb)" && out.stopped_line.is_some() {
                break;
            }
        }
        Ok(out)
    }

    fn send_command(&mut self, cmd: &str) -> Result<MiCommandOutput, String> {
        writeln!(self.stdin, "{}", cmd)
            .and_then(|()| self.stdin.flush())
            .map_err(|e| format!("failed sending MI command '{}': {}", cmd, e))?;
        self.read_until_prompt()
    }

    fn sync_breakpoints(
        &mut self,
        source_key: &str,
        location_file: &str,
        breakpoints: &[DapBreakpoint],
    ) {
        if let Some(old_nums) = self.gdb_bkpt_numbers.remove(source_key) {
            for num in old_nums {
                let _ = self.send_command(&format!("-break-delete {}", num));
            }
        }

        let mut new_nums = Vec::new();
        for bp in breakpoints {
            let cmd = format_mi_break_insert_command(
                location_file,
                bp.line,
                bp.condition.as_deref(),
            );
            if let Ok(res) = self.send_command(&cmd) {
                if let Some(ref rline) = res.result_line {
                    if let Some(num) = mi_extract_field(rline, "number") {
                        new_nums.push(num);
                    }
                }
            }
        }
        if !new_nums.is_empty() {
            self.gdb_bkpt_numbers.insert(source_key.to_string(), new_nums);
        }
    }

    fn run(&mut self, stop_on_entry: bool) -> Result<MiStopOutcome, String> {
        let cmd = if stop_on_entry {
            "-exec-run --start"
        } else {
            "-exec-run"
        };
        let initial = self.send_command(cmd)?;
        let final_out = self.read_until_stopped(initial)?;
        Ok(parse_mi_stop_outcome(&final_out))
    }

    fn exec_and_wait(&mut self, cmd: &str) -> Result<MiStopOutcome, String> {
        let initial = self.send_command(cmd)?;
        let final_out = self.read_until_stopped(initial)?;
        Ok(parse_mi_stop_outcome(&final_out))
    }

    fn list_threads(&mut self) -> Vec<DapThread> {
        match self.send_command("-thread-info") {
            Ok(out) => {
                if let Some(ref line) = out.result_line {
                    let parsed = parse_mi_threads(line);
                    if !parsed.is_empty() {
                        return parsed;
                    }
                }
                vec![DapThread {
                    id: 1,
                    name: "main".to_string(),
                }]
            }
            Err(_) => vec![DapThread {
                id: 1,
                name: "main".to_string(),
            }],
        }
    }

    fn stack_trace(&mut self, start_frame: Option<usize>, levels: Option<usize>) -> Vec<DapStackFrame> {
        let cmd = match (start_frame, levels) {
            (Some(s), Some(l)) if l > 0 => {
                format!("-stack-list-frames {} {}", s, s.saturating_add(l).saturating_sub(1))
            }
            _ => "-stack-list-frames".to_string(),
        };
        match self.send_command(&cmd) {
            Ok(out) => out
                .result_line
                .as_deref()
                .map(parse_mi_stack_frames)
                .unwrap_or_default(),
            Err(_) => Vec::new(),
        }
    }

    fn list_locals(&mut self, frame_id: u64) -> Vec<DapVariable> {
        let _ = self.send_command(&format!("-stack-select-frame {}", frame_id));
        match self.send_command("-stack-list-locals --simple-values") {
            Ok(out) => out
                .result_line
                .as_deref()
                .map(parse_mi_variables)
                .unwrap_or_default(),
            Err(_) => Vec::new(),
        }
    }

    fn list_arguments(&mut self, frame_id: u64) -> Vec<DapVariable> {
        let cmd = format!(
            "-stack-list-arguments --simple-values {} {}",
            frame_id, frame_id
        );
        match self.send_command(&cmd) {
            Ok(out) => out
                .result_line
                .as_deref()
                .map(parse_mi_variables)
                .unwrap_or_default(),
            Err(_) => Vec::new(),
        }
    }

    fn evaluate_expression(&mut self, expr: &str, frame_id: Option<u64>) -> Result<String, String> {
        if let Some(fid) = frame_id {
            let _ = self.send_command(&format!("-stack-select-frame {}", fid));
        }
        let out = self.send_command(&format!("-data-evaluate-expression {}", mi_quote(expr)))?;
        let line = out
            .result_line
            .as_deref()
            .ok_or_else(|| "No MI result received for expression evaluation".to_string())?;
        parse_mi_evaluate_value(line)
    }

    fn shutdown(&mut self) {
        let _ = writeln!(self.stdin, "-gdb-exit");
        let _ = self.stdin.flush();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for GdbMiClient {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn format_mi_break_insert_command(
    location_file: &str,
    line: u64,
    condition: Option<&str>,
) -> String {
    let normalized = location_file.replace('\\', "/");
    let loc = mi_quote(&format!("{}:{}", normalized, line));
    match condition.map(str::trim).filter(|c| !c.is_empty()) {
        Some(cond) => format!("-break-insert -f -c {} {}", mi_quote(cond), loc),
        None => format!("-break-insert -f {}", loc),
    }
}

fn mi_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn mi_unescape_c_string(raw: &str) -> String {
    let trimmed = raw.trim();
    let inner = trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(trimmed);

    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Extract a quoted MI field value such as `key="value"` from `input`.
fn mi_extract_field(input: &str, key: &str) -> Option<String> {
    let needle = format!("{}=\"", key);
    let mut search_start = 0;
    while let Some(rel_idx) = input[search_start..].find(&needle) {
        let idx = search_start + rel_idx;
        let valid_boundary = idx == 0
            || matches!(
                input.as_bytes()[idx - 1],
                b',' | b'{' | b'[' | b' ' | b'^' | b'*'
            );
        if valid_boundary {
            let val_start = idx + needle.len();
            let mut escaped = false;
            for (offset, ch) in input[val_start..].char_indices() {
                if escaped {
                    escaped = false;
                    continue;
                }
                if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    let raw_slice = &input[val_start..val_start + offset];
                    return Some(mi_unescape_c_string(raw_slice));
                }
            }
            return None;
        }
        search_start = idx + 1;
    }
    None
}

/// Extract top-level `{...}` tuple substrings inside a list section.
fn mi_extract_tuples(input: &str) -> Vec<&str> {
    let mut tuples = Vec::new();
    let mut depth: usize = 0;
    let mut start: Option<usize> = None;
    let mut in_string = false;
    let mut escaped = false;

    for (idx, ch) in input.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '{' => {
                if depth == 0 {
                    start = Some(idx);
                }
                depth += 1;
            }
            '}' => {
                if depth > 0 {
                    depth -= 1;
                    if depth == 0 {
                        if let Some(s) = start.take() {
                            tuples.push(&input[s..=idx]);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    tuples
}

fn parse_mi_stop_outcome(out: &MiCommandOutput) -> MiStopOutcome {
    if let Some(ref stopped) = out.stopped_line {
        let reason_raw = mi_extract_field(stopped, "reason").unwrap_or_default();
        if reason_raw.starts_with("exited") {
            let code = mi_extract_field(stopped, "exit-code")
                .and_then(|c| i64::from_str_radix(c.trim_start_matches('0'), 8).ok().or_else(|| c.parse::<i64>().ok()))
                .unwrap_or(0);
            return MiStopOutcome::Exited {
                exit_code: code,
                console_output: out.console_output.clone(),
                target_output: out.target_output.clone(),
            };
        }

        let dap_reason = match reason_raw.as_str() {
            "breakpoint-hit" => "breakpoint",
            "end-stepping-range" | "function-finished" | "location-reached" => "step",
            "signal-received" => "exception",
            _ => "pause",
        };
        let thread_id = mi_extract_field(stopped, "thread-id")
            .and_then(|t| t.parse::<u64>().ok())
            .unwrap_or(1);

        return MiStopOutcome::Stopped {
            reason: dap_reason.to_string(),
            thread_id,
            console_output: out.console_output.clone(),
            target_output: out.target_output.clone(),
        };
    }

    MiStopOutcome::Exited {
        exit_code: 0,
        console_output: out.console_output.clone(),
        target_output: out.target_output.clone(),
    }
}

fn parse_mi_threads(result_line: &str) -> Vec<DapThread> {
    let slice = result_line
        .find("threads=[")
        .map(|i| &result_line[i + "threads=[".len()..])
        .unwrap_or(result_line);

    let mut threads = Vec::new();
    for tuple in mi_extract_tuples(slice) {
        if let Some(id_str) = mi_extract_field(tuple, "id") {
            if let Ok(id) = id_str.parse::<u64>() {
                let name = mi_extract_field(tuple, "name")
                    .or_else(|| mi_extract_field(tuple, "target-id"))
                    .unwrap_or_else(|| format!("thread-{}", id));
                threads.push(DapThread { id, name });
            }
        }
    }
    threads
}

fn parse_mi_stack_frames(result_line: &str) -> Vec<DapStackFrame> {
    let slice = result_line
        .find("stack=[")
        .map(|i| &result_line[i + "stack=[".len()..])
        .unwrap_or(result_line);

    let mut frames = Vec::new();
    for tuple in mi_extract_tuples(slice) {
        let id = mi_extract_field(tuple, "level")
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(frames.len() as u64);
        let name = mi_extract_field(tuple, "func").unwrap_or_else(|| "<unknown>".to_string());
        let line = mi_extract_field(tuple, "line")
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0);
        let path = mi_extract_field(tuple, "fullname").or_else(|| mi_extract_field(tuple, "file"));
        let source = path.map(|p| DapSource {
            name: Path::new(&p)
                .file_name()
                .and_then(|n| n.to_str())
                .map(ToString::to_string),
            path: Some(p),
        });
        frames.push(DapStackFrame {
            id,
            name,
            source,
            line,
            column: 1,
        });
    }
    frames
}

fn split_c_struct_fields(inner: &str) -> Option<Vec<(&str, &str)>> {
    let mut fields = Vec::new();
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    let mut start = 0usize;

    for (idx, ch) in inner.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '{' => depth += 1,
            '}' => {
                if depth == 0 {
                    return None;
                }
                depth -= 1;
            }
            ',' if depth == 0 => {
                let seg = inner[start..idx].trim();
                if !seg.is_empty() {
                    let (k, v) = seg.split_once('=')?;
                    fields.push((k.trim(), v.trim()));
                }
                start = idx + 1;
            }
            _ => {}
        }
    }

    if depth != 0 || in_string {
        return None;
    }

    let tail = inner[start..].trim();
    if !tail.is_empty() {
        let (k, v) = tail.split_once('=')?;
        fields.push((k.trim(), v.trim()));
    }

    Some(fields)
}

fn is_tuple_field_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix('f') else {
        return false;
    };
    !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit())
}

/// Pretty-print generated C99 U-Lang runtime values (tuples and tagged enums) from GDB/MI output.
fn format_u_debug_value(raw: &str, c_type: Option<&str>) -> String {
    let trimmed = raw.trim();
    let Some(inner) = trimmed.strip_prefix('{').and_then(|s| s.strip_suffix('}')) else {
        return raw.to_string();
    };
    let Some(fields) = split_c_struct_fields(inner) else {
        return raw.to_string();
    };
    if fields.is_empty() {
        return raw.to_string();
    }

    let norm_type = c_type
        .map(str::trim)
        .map(|t| t.strip_prefix("struct ").unwrap_or(t).trim());
    let is_tuple_type = norm_type.is_some_and(|t| t.starts_with("u_tup_"));
    let is_enum_type = norm_type.is_some_and(|t| t.starts_with("u_enum_"));

    if is_tuple_type || fields.iter().all(|(k, _)| is_tuple_field_name(k)) {
        let formatted: Vec<String> = fields
            .iter()
            .map(|(_, v)| format_u_debug_value(v, None))
            .collect();
        return format!("({})", formatted.join(", "));
    }

    if is_enum_type || fields.iter().any(|(k, _)| *k == "tag") {
        let enum_name = norm_type
            .and_then(|t| t.strip_prefix("u_enum_"))
            .filter(|s| !s.is_empty())
            .unwrap_or("enum");
        let tag_val = fields
            .iter()
            .find(|(k, _)| *k == "tag")
            .map(|(_, v)| *v)
            .unwrap_or("?");
        let rest: Vec<String> = fields
            .iter()
            .filter(|(k, _)| *k != "tag")
            .map(|(k, v)| format!("{}={}", k, format_u_debug_value(v, None)))
            .collect();
        return if rest.is_empty() {
            format!("{}(tag={})", enum_name, tag_val)
        } else {
            format!("{}(tag={}, {})", enum_name, tag_val, rest.join(", "))
        };
    }

    raw.to_string()
}

fn parse_mi_variables(result_line: &str) -> Vec<DapVariable> {
    let slice = result_line
        .find("locals=[")
        .map(|i| &result_line[i + "locals=[".len()..])
        .or_else(|| {
            result_line
                .find("args=[")
                .map(|i| &result_line[i + "args=[".len()..])
        })
        .unwrap_or(result_line);

    let mut vars = Vec::new();
    for tuple in mi_extract_tuples(slice) {
        if let Some(name) = mi_extract_field(tuple, "name") {
            let raw_value =
                mi_extract_field(tuple, "value").unwrap_or_else(|| "<unavailable>".to_string());
            let var_type = mi_extract_field(tuple, "type");
            let value = format_u_debug_value(&raw_value, var_type.as_deref());
            vars.push(DapVariable {
                name,
                value,
                var_type,
                variables_reference: 0,
            });
        }
    }
    vars
}

fn parse_mi_evaluate_value(result_line: &str) -> Result<String, String> {
    if result_line.starts_with("^done") {
        let raw_value = mi_extract_field(result_line, "value")
            .ok_or_else(|| "Missing 'value' field in MI evaluate response".to_string())?;
        let c_type = mi_extract_field(result_line, "type");
        Ok(format_u_debug_value(&raw_value, c_type.as_deref()))
    } else if result_line.starts_with("^error") {
        let msg = mi_extract_field(result_line, "msg")
            .unwrap_or_else(|| "Expression evaluation failed".to_string());
        Err(msg)
    } else {
        Err(format!("Unexpected MI evaluate response: {}", result_line))
    }
}

// ============================================================================
// DAP Session State Machine
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExecutionState {
    Idle,
    Launched,
    Running,
    Stopped,
    Terminated,
}

#[derive(Debug, Default)]
struct LaunchConfig {
    args: Vec<String>,
    cwd: Option<PathBuf>,
    stop_on_entry: bool,
    no_debug: bool,
}

/// Stateful Debug Adapter Protocol session for U-Lang.
pub struct DapSession {
    next_seq: u64,
    next_breakpoint_id: u64,
    initialized: bool,
    should_exit: bool,
    state: ExecutionState,
    launch_config: LaunchConfig,
    artifact: Option<DebugBuildArtifact>,
    gdb: Option<GdbMiClient>,
    breakpoints: HashMap<String, Vec<DapBreakpoint>>,
    source_overrides: HashMap<String, String>,
}

impl Default for DapSession {
    fn default() -> Self {
        Self::new()
    }
}

impl DapSession {
    pub fn new() -> Self {
        Self {
            next_seq: 1,
            next_breakpoint_id: 1,
            initialized: false,
            should_exit: false,
            state: ExecutionState::Idle,
            launch_config: LaunchConfig::default(),
            artifact: None,
            gdb: None,
            breakpoints: HashMap::new(),
            source_overrides: HashMap::new(),
        }
    }

    /// Returns true once the client has sent `disconnect`.
    pub fn should_exit(&self) -> bool {
        self.should_exit
    }

    /// Register an in-memory source string for a virtual/test path (used for testing).
    #[cfg(test)]
    pub fn set_source_override(&mut self, path: impl Into<String>, source: impl Into<String>) {
        self.source_overrides
            .insert(normalize_path_key(&path.into()), source.into());
    }

    /// Main DAP stdio framing loop. Reads `Content-Length` framed JSON requests,
    /// dispatches them through the session state machine, and writes all responses
    /// and events back with `Content-Length` framing.
    pub fn run_stdio<R: BufRead, W: Write>(
        &mut self,
        reader: &mut R,
        writer: &mut W,
    ) -> io::Result<()> {
        while !self.should_exit {
            let raw = match read_dap_message(reader) {
                Ok(Some(msg)) => msg,
                Ok(None) => break,
                Err(err) if err.kind() == io::ErrorKind::InvalidData => {
                    let resp = self.build_error_response(
                        0,
                        "",
                        &format!("Malformed DAP framing: {}", err),
                    );
                    write_dap_message(writer, &resp)?;
                    continue;
                }
                Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => break,
                Err(err) => return Err(err),
            };

            let outgoing = self.handle_raw_message(&raw);
            for msg in outgoing {
                write_dap_message(writer, &msg)?;
            }
        }
        Ok(())
    }

    /// Parse a raw JSON message string and dispatch it to the session state machine.
    /// Never panics on malformed JSON or unknown commands.
    pub fn handle_raw_message(&mut self, raw: &str) -> Vec<Value> {
        let value: Value = match serde_json::from_str(raw) {
            Ok(v) => v,
            Err(err) => {
                return vec![self.build_error_response(
                    0,
                    "",
                    &format!("Invalid JSON in DAP message: {}", err),
                )];
            }
        };

        let request: DapRequest = match serde_json::from_value(value.clone()) {
            Ok(req) => req,
            Err(err) => {
                let req_seq = value.get("seq").and_then(Value::as_u64).unwrap_or(0);
                let cmd = value
                    .get("command")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                return vec![self.build_error_response(
                    req_seq,
                    cmd,
                    &format!("Malformed DAP request: {}", err),
                )];
            }
        };

        if request.msg_type != "request" {
            return vec![self.build_error_response(
                request.seq,
                &request.command,
                &format!("Expected DAP message type 'request', got '{}'", request.msg_type),
            )];
        }

        self.handle_request(request)
    }

    fn alloc_seq(&mut self) -> u64 {
        let seq = self.next_seq;
        self.next_seq += 1;
        seq
    }

    fn build_response(&mut self, request_seq: u64, command: &str, body: Option<Value>) -> Value {
        let seq = self.alloc_seq();
        let mut obj = json!({
            "seq": seq,
            "type": "response",
            "request_seq": request_seq,
            "success": true,
            "command": command,
        });
        if let (Some(b), Some(map)) = (body, obj.as_object_mut()) {
            map.insert("body".to_string(), b);
        }
        obj
    }

    fn build_error_response(&mut self, request_seq: u64, command: &str, message: &str) -> Value {
        let seq = self.alloc_seq();
        json!({
            "seq": seq,
            "type": "response",
            "request_seq": request_seq,
            "success": false,
            "command": command,
            "message": message,
        })
    }

    fn build_event(&mut self, event: &str, body: Option<Value>) -> Value {
        let seq = self.alloc_seq();
        let mut obj = json!({
            "seq": seq,
            "type": "event",
            "event": event,
        });
        if let (Some(b), Some(map)) = (body, obj.as_object_mut()) {
            map.insert("body".to_string(), b);
        }
        obj
    }

    fn build_output_event(&mut self, category: &str, output: &str) -> Value {
        self.build_event(
            "output",
            Some(json!({
                "category": category,
                "output": output,
            })),
        )
    }

    fn handle_request(&mut self, req: DapRequest) -> Vec<Value> {
        match req.command.as_str() {
            "initialize" => self.on_initialize(req),
            "launch" => self.on_launch(req),
            "attach" => self.on_attach(req),
            "setBreakpoints" => self.on_set_breakpoints(req),
            "setExceptionBreakpoints" => self.on_set_exception_breakpoints(req),
            "configurationDone" => self.on_configuration_done(req),
            "threads" => self.on_threads(req),
            "stackTrace" => self.on_stack_trace(req),
            "scopes" => self.on_scopes(req),
            "variables" => self.on_variables(req),
            "evaluate" => self.on_evaluate(req),
            "continue" => self.on_continue(req),
            "pause" => self.on_pause(req),
            "next" => self.on_step(req, "-exec-next"),
            "stepIn" => self.on_step(req, "-exec-step"),
            "stepOut" => self.on_step(req, "-exec-finish"),
            "terminate" => self.on_terminate(req),
            "disconnect" => self.on_disconnect(req),
            other => vec![self.build_error_response(
                req.seq,
                other,
                &format!("Unsupported DAP command: '{}'", other),
            )],
        }
    }

    fn on_initialize(&mut self, req: DapRequest) -> Vec<Value> {
        self.initialized = true;
        let capabilities = DapCapabilities {
            supports_configuration_done_request: true,
            supports_function_breakpoints: false,
            supports_conditional_breakpoints: true,
            supports_evaluate_for_hovers: true,
            supports_terminate_request: true,
            supports_exception_info_request: false,
            exception_breakpoint_filters: Vec::new(),
        };
        let body = serde_json::to_value(capabilities).ok();
        let resp = self.build_response(req.seq, &req.command, body);
        let initialized_evt = self.build_event("initialized", None);
        vec![resp, initialized_evt]
    }

    fn on_launch(&mut self, req: DapRequest) -> Vec<Value> {
        let mut events = Vec::new();

        let program_str = match req
            .arguments
            .get("program")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(p) => p.to_string(),
            None => {
                return vec![self.build_error_response(
                    req.seq,
                    &req.command,
                    "Missing required 'program' argument in launch request",
                )];
            }
        };

        let args: Vec<String> = req
            .arguments
            .get("args")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(ToString::to_string))
                    .collect()
            })
            .unwrap_or_default();

        let cwd = req
            .arguments
            .get("cwd")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from);

        let stop_on_entry = req
            .arguments
            .get("stopOnEntry")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let no_debug = req
            .arguments
            .get("noDebug")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let debugger = req
            .arguments
            .get("debugger")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        // Shut down any previous active debug target before building a new one.
        self.cleanup_target();

        let selected_backend = if no_debug {
            DebuggerBackendKind::DirectFallback
        } else {
            match select_debugger_backend(
                debugger.as_deref(),
                is_gdb_available(),
                is_lldb_mi_available(),
            ) {
                Ok(kind) => kind,
                Err(err_msg) => {
                    let err_resp = self.build_error_response(req.seq, &req.command, &err_msg);
                    let out_evt = self.build_output_event("stderr", &format!("{}\n", err_msg));
                    return vec![err_resp, out_evt];
                }
            }
        };

        let program_path = PathBuf::from(&program_str);
        let artifact = match compile_ul_for_debug(&program_path) {
            Ok(a) => a,
            Err(err_msg) => {
                let err_resp = self.build_error_response(req.seq, &req.command, &err_msg);
                let out_evt = self.build_output_event("stderr", &format!("{}\n", err_msg));
                return vec![err_resp, out_evt];
            }
        };

        self.launch_config = LaunchConfig {
            args,
            cwd,
            stop_on_entry,
            no_debug,
        };

        if !self.launch_config.no_debug {
            match selected_backend {
                DebuggerBackendKind::GdbMi | DebuggerBackendKind::LldbMi => {
                    match GdbMiClient::spawn(
                        selected_backend,
                        &artifact.binary_path,
                        &self.launch_config.args,
                        self.launch_config.cwd.as_deref(),
                    ) {
                        Ok(client) => {
                            let label = client.backend_label();
                            self.gdb = Some(client);
                            events.push(self.build_output_event(
                                "console",
                                &format!(
                                    "u-dap: compiled '{}' with debug info (-g -O0) and attached {}\n",
                                    program_path.display(),
                                    label
                                ),
                            ));
                        }
                        Err(err) => {
                            events.push(self.build_output_event(
                                "console",
                                &format!(
                                    "u-dap: {} found but failed to attach ({}); falling back to direct execution\n",
                                    selected_backend.label(),
                                    err
                                ),
                            ));
                        }
                    }
                }
                DebuggerBackendKind::DirectFallback => {
                    events.push(self.build_output_event(
                        "console",
                        &format!(
                            "u-dap: compiled '{}' with debug info (-g -O0); running binary directly (no MI debugger attached)\n",
                            program_path.display()
                        ),
                    ));
                }
            }
        }

        self.artifact = Some(artifact);
        self.state = ExecutionState::Launched;

        let resp = self.build_response(req.seq, &req.command, None);
        let mut out = Vec::with_capacity(1 + events.len());
        out.push(resp);
        out.extend(events);
        out
    }

    fn on_attach(&mut self, req: DapRequest) -> Vec<Value> {
        self.handle_attach_with_backend(req, is_gdb_available(), is_lldb_mi_available())
    }

    fn handle_attach_with_backend(
        &mut self,
        req: DapRequest,
        has_gdb: bool,
        has_lldb_mi: bool,
    ) -> Vec<Value> {
        let pid = match parse_attach_process_id(&req.arguments) {
            Ok(id) => id,
            Err(err_msg) => {
                return vec![self.build_error_response(req.seq, &req.command, &err_msg)];
            }
        };

        let debugger = req
            .arguments
            .get("debugger")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        let selected_backend = match select_attach_backend(debugger.as_deref(), has_gdb, has_lldb_mi) {
            Ok(kind) => kind,
            Err(err_msg) => {
                return vec![self.build_error_response(req.seq, &req.command, &err_msg)];
            }
        };

        let cwd = req
            .arguments
            .get("cwd")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from);

        self.cleanup_target();

        match GdbMiClient::spawn_attach(selected_backend, pid, cwd.as_deref()) {
            Ok(client) => {
                let label = client.backend_label();
                self.gdb = Some(client);
                self.state = ExecutionState::Stopped;
                let resp = self.build_response(req.seq, &req.command, None);
                let out_evt = self.build_output_event(
                    "console",
                    &format!("u-dap: attached {} to process {}\n", label, pid),
                );
                let stopped_evt = self.build_event(
                    "stopped",
                    Some(json!({
                        "reason": "pause",
                        "threadId": 1,
                        "allThreadsStopped": true,
                    })),
                );
                vec![resp, out_evt, stopped_evt]
            }
            Err(err_msg) => {
                let err_resp = self.build_error_response(req.seq, &req.command, &err_msg);
                let out_evt = self.build_output_event("stderr", &format!("{}\n", err_msg));
                vec![err_resp, out_evt]
            }
        }
    }

    fn on_set_breakpoints(&mut self, req: DapRequest) -> Vec<Value> {
        let source_path = req
            .arguments
            .get("source")
            .and_then(|s| s.get("path"))
            .and_then(Value::as_str)
            .map(ToString::to_string);

        let requested = extract_requested_breakpoints(&req.arguments);
        let requested_lines: Vec<u64> = requested.iter().map(|b| b.line).collect();

        let key = source_path
            .as_deref()
            .map(normalize_path_key)
            .unwrap_or_default();

        let source_text = self.resolve_source_text(source_path.as_deref());

        let mut verified_bps = match source_text {
            Some(text) => verify_breakpoints_in_source(
                &text,
                &requested_lines,
                source_path.as_deref(),
                &mut self.next_breakpoint_id,
            ),
            None => requested_lines
                .iter()
                .map(|&line| {
                    let id = self.next_breakpoint_id;
                    self.next_breakpoint_id += 1;
                    DapBreakpoint {
                        id,
                        verified: false,
                        line,
                        source: source_path.as_ref().map(|p| DapSource {
                            name: Path::new(p)
                                .file_name()
                                .and_then(|n| n.to_str())
                                .map(ToString::to_string),
                            path: Some(p.clone()),
                        }),
                        message: Some(match source_path.as_deref() {
                            Some(p) => format!("Source file '{}' could not be read", p),
                            None => "No source path provided in setBreakpoints".to_string(),
                        }),
                        condition: None,
                        hit_condition: None,
                    }
                })
                .collect(),
        };

        for (bp, req_bp) in verified_bps.iter_mut().zip(requested.into_iter()) {
            bp.condition = req_bp.condition;
            bp.hit_condition = req_bp.hit_condition;
        }

        if !key.is_empty() {
            self.breakpoints.insert(key.clone(), verified_bps.clone());
        }

        // Forward verified breakpoints to active GDB/MI session if attached.
        if let Some(ref path) = source_path {
            let target_file = self.map_breakpoint_file_for_gdb(path);
            if let Some(ref mut gdb) = self.gdb {
                let valid_bps: Vec<DapBreakpoint> = verified_bps
                    .iter()
                    .filter(|b| b.verified)
                    .cloned()
                    .collect();
                gdb.sync_breakpoints(&key, &target_file, &valid_bps);
            }
        }

        let body = json!({
            "breakpoints": verified_bps,
        });
        vec![self.build_response(req.seq, &req.command, Some(body))]
    }

    fn on_set_exception_breakpoints(&mut self, req: DapRequest) -> Vec<Value> {
        let filters: Vec<String> = req
            .arguments
            .get("filters")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(ToString::to_string))
                    .collect()
            })
            .unwrap_or_default();

        let breakpoints: Vec<DapBreakpoint> = filters
            .into_iter()
            .map(|filter| {
                let id = self.next_breakpoint_id;
                self.next_breakpoint_id += 1;
                DapBreakpoint {
                    id,
                    verified: false,
                    line: 0,
                    source: None,
                    message: Some(format!(
                        "Exception breakpoint filter '{}' is not supported by u-dap",
                        filter
                    )),
                    condition: None,
                    hit_condition: None,
                }
            })
            .collect();

        vec![self.build_response(
            req.seq,
            &req.command,
            Some(json!({ "breakpoints": breakpoints })),
        )]
    }

    fn on_configuration_done(&mut self, req: DapRequest) -> Vec<Value> {
        let mut out = vec![self.build_response(req.seq, &req.command, None)];

        if self.state != ExecutionState::Launched {
            return out;
        }

        // If GDB/MI is attached, push any pre-registered breakpoints and start execution.
        if self.gdb.is_some() {
            let bp_snapshot: Vec<(String, String, Vec<DapBreakpoint>)> = self
                .breakpoints
                .iter()
                .map(|(k, bps)| {
                    let file_path = bps
                        .first()
                        .and_then(|b| b.source.as_ref())
                        .and_then(|s| s.path.as_deref())
                        .unwrap_or(k.as_str())
                        .to_string();
                    let valid_bps: Vec<DapBreakpoint> = bps
                        .iter()
                        .filter(|b| b.verified)
                        .cloned()
                        .collect();
                    (k.clone(), self.map_breakpoint_file_for_gdb(&file_path), valid_bps)
                })
                .collect();

            let stop_on_entry = self.launch_config.stop_on_entry;
            let run_result = if let Some(ref mut gdb) = self.gdb {
                for (k, file, bps) in bp_snapshot {
                    if !bps.is_empty() {
                        gdb.sync_breakpoints(&k, &file, &bps);
                    }
                }
                self.state = ExecutionState::Running;
                Some(gdb.run(stop_on_entry))
            } else {
                None
            };

            if let Some(res) = run_result {
                self.emit_mi_outcome(res, &mut out);
                return out;
            }
        }

        // Fallback mode (no gdb installed or noDebug=true): execute compiled debug binary directly.
        self.run_fallback_binary(&mut out);
        out
    }

    fn on_threads(&mut self, req: DapRequest) -> Vec<Value> {
        let threads = if let Some(ref mut gdb) = self.gdb {
            if self.state == ExecutionState::Stopped || self.state == ExecutionState::Running {
                gdb.list_threads()
            } else {
                vec![DapThread {
                    id: 1,
                    name: "main".to_string(),
                }]
            }
        } else {
            vec![DapThread {
                id: 1,
                name: "main".to_string(),
            }]
        };

        vec![self.build_response(req.seq, &req.command, Some(json!({ "threads": threads })))]
    }

    fn on_stack_trace(&mut self, req: DapRequest) -> Vec<Value> {
        let start_frame = req
            .arguments
            .get("startFrame")
            .and_then(Value::as_u64)
            .map(|v| v as usize);
        let levels = req
            .arguments
            .get("levels")
            .and_then(Value::as_u64)
            .map(|v| v as usize);

        let frames = if let Some(ref mut gdb) = self.gdb {
            if self.state == ExecutionState::Stopped {
                gdb.stack_trace(start_frame, levels)
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };

        let total_frames = frames.len();
        vec![self.build_response(
            req.seq,
            &req.command,
            Some(json!({
                "stackFrames": frames,
                "totalFrames": total_frames,
            })),
        )]
    }

    fn on_scopes(&mut self, req: DapRequest) -> Vec<Value> {
        let frame_id = req
            .arguments
            .get("frameId")
            .and_then(Value::as_u64)
            .unwrap_or(0);

        let scopes = if self.state == ExecutionState::Stopped {
            vec![
                DapScope {
                    name: "Locals".to_string(),
                    variables_reference: LOCALS_REF_BASE.saturating_add(frame_id),
                    expensive: false,
                },
                DapScope {
                    name: "Arguments".to_string(),
                    variables_reference: ARGS_REF_BASE.saturating_add(frame_id),
                    expensive: false,
                },
            ]
        } else {
            Vec::new()
        };

        vec![self.build_response(req.seq, &req.command, Some(json!({ "scopes": scopes })))]
    }

    fn on_variables(&mut self, req: DapRequest) -> Vec<Value> {
        let var_ref = req
            .arguments
            .get("variablesReference")
            .and_then(Value::as_u64)
            .unwrap_or(0);

        let variables = if self.state == ExecutionState::Stopped {
            if let Some(ref mut gdb) = self.gdb {
                if var_ref >= ARGS_REF_BASE {
                    gdb.list_arguments(var_ref - ARGS_REF_BASE)
                } else if var_ref >= LOCALS_REF_BASE {
                    gdb.list_locals(var_ref - LOCALS_REF_BASE)
                } else {
                    Vec::new()
                }
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };

        vec![self.build_response(
            req.seq,
            &req.command,
            Some(json!({ "variables": variables })),
        )]
    }

    fn on_evaluate(&mut self, req: DapRequest) -> Vec<Value> {
        let expression = match req
            .arguments
            .get("expression")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(expr) => expr.to_string(),
            None => {
                return vec![self.build_error_response(
                    req.seq,
                    &req.command,
                    "Missing required 'expression' argument in evaluate request",
                )];
            }
        };

        let frame_id = req.arguments.get("frameId").and_then(Value::as_u64);

        let result = if let Some(ref mut gdb) = self.gdb {
            if self.state == ExecutionState::Stopped {
                gdb.evaluate_expression(&expression, frame_id)
            } else {
                Err("Cannot evaluate expression while target is not stopped".to_string())
            }
        } else {
            Err(
                "Expression evaluation requires an active GDB/MI or LLDB-MI debug session"
                    .to_string(),
            )
        };

        match result {
            Ok(value) => vec![self.build_response(
                req.seq,
                &req.command,
                Some(json!({
                    "result": value,
                    "variablesReference": 0,
                })),
            )],
            Err(err) => vec![self.build_error_response(req.seq, &req.command, &err)],
        }
    }

    fn on_continue(&mut self, req: DapRequest) -> Vec<Value> {
        let mut out = vec![self.build_response(
            req.seq,
            &req.command,
            Some(json!({ "allThreadsContinued": true })),
        )];

        if let Some(ref mut gdb) = self.gdb {
            self.state = ExecutionState::Running;
            let res = gdb.exec_and_wait("-exec-continue");
            self.emit_mi_outcome(res, &mut out);
        } else if self.state != ExecutionState::Terminated && self.state != ExecutionState::Idle {
            self.state = ExecutionState::Terminated;
            out.push(self.build_event("exited", Some(json!({ "exitCode": 0 }))));
            out.push(self.build_event("terminated", Some(json!({}))));
        }

        out
    }

    fn on_pause(&mut self, req: DapRequest) -> Vec<Value> {
        if self.gdb.is_none() {
            return vec![self.build_error_response(
                req.seq,
                &req.command,
                "Cannot pause: no active MI debug session",
            )];
        }

        if self.state != ExecutionState::Running {
            return vec![self.build_error_response(
                req.seq,
                &req.command,
                "Cannot pause: target is not currently running",
            )];
        }

        let mut out = vec![self.build_response(req.seq, &req.command, None)];
        let res = if let Some(ref mut gdb) = self.gdb {
            Some(gdb.exec_and_wait("-exec-interrupt"))
        } else {
            None
        };
        if let Some(outcome) = res {
            self.emit_mi_outcome(outcome, &mut out);
        }
        out
    }

    fn on_step(&mut self, req: DapRequest, mi_cmd: &str) -> Vec<Value> {
        let mut out = vec![self.build_response(req.seq, &req.command, None)];

        if let Some(ref mut gdb) = self.gdb {
            if self.state == ExecutionState::Stopped {
                self.state = ExecutionState::Running;
                let res = gdb.exec_and_wait(mi_cmd);
                self.emit_mi_outcome(res, &mut out);
                return out;
            }
        }

        out.push(self.build_output_event(
            "console",
            &format!(
                "u-dap: '{}' requires an active paused gdb session (install 'gdb' on PATH for interactive stepping)\n",
                req.command
            ),
        ));
        out
    }

    fn on_terminate(&mut self, req: DapRequest) -> Vec<Value> {
        let was_active = self.state != ExecutionState::Terminated && self.state != ExecutionState::Idle;
        self.cleanup_target();
        self.state = ExecutionState::Terminated;

        let mut out = vec![self.build_response(req.seq, &req.command, None)];
        if was_active {
            out.push(self.build_event("terminated", Some(json!({}))));
        }
        out
    }

    fn on_disconnect(&mut self, req: DapRequest) -> Vec<Value> {
        self.cleanup_target();
        self.state = ExecutionState::Terminated;
        self.should_exit = true;
        vec![self.build_response(req.seq, &req.command, None)]
    }

    fn cleanup_target(&mut self) {
        if let Some(mut gdb) = self.gdb.take() {
            gdb.shutdown();
        }
        self.artifact = None;
    }

    fn resolve_source_text(&self, source_path: Option<&str>) -> Option<String> {
        let path = source_path?;
        let key = normalize_path_key(path);

        if let Some(overridden) = self.source_overrides.get(&key) {
            return Some(overridden.clone());
        }

        if let Some(ref artifact) = self.artifact {
            if normalize_path_key(&artifact.source_path.to_string_lossy()) == key {
                return Some(artifact.source_text.clone());
            }
        }

        std::fs::read_to_string(path).ok()
    }

    fn map_breakpoint_file_for_gdb(&self, requested_path: &str) -> String {
        if let Some(ref artifact) = self.artifact {
            if normalize_path_key(&artifact.source_path.to_string_lossy())
                == normalize_path_key(requested_path)
            {
                return artifact.c_path.to_string_lossy().to_string();
            }
        }
        requested_path.to_string()
    }

    fn emit_mi_outcome(&mut self, outcome: Result<MiStopOutcome, String>, out: &mut Vec<Value>) {
        match outcome {
            Ok(MiStopOutcome::Stopped {
                reason,
                thread_id,
                console_output,
                target_output,
            }) => {
                self.state = ExecutionState::Stopped;
                if !target_output.is_empty() {
                    out.push(self.build_output_event("stdout", &target_output));
                }
                if !console_output.is_empty() {
                    out.push(self.build_output_event("console", &console_output));
                }
                out.push(self.build_event(
                    "stopped",
                    Some(json!({
                        "reason": reason,
                        "threadId": thread_id,
                        "allThreadsStopped": true,
                    })),
                ));
            }
            Ok(MiStopOutcome::Exited {
                exit_code,
                console_output,
                target_output,
            }) => {
                self.state = ExecutionState::Terminated;
                if !target_output.is_empty() {
                    out.push(self.build_output_event("stdout", &target_output));
                }
                if !console_output.is_empty() {
                    out.push(self.build_output_event("console", &console_output));
                }
                out.push(self.build_event("exited", Some(json!({ "exitCode": exit_code }))));
                out.push(self.build_event("terminated", Some(json!({}))));
            }
            Err(err) => {
                self.state = ExecutionState::Terminated;
                out.push(self.build_output_event("stderr", &format!("u-dap gdb error: {}\n", err)));
                out.push(self.build_event("exited", Some(json!({ "exitCode": 1 }))));
                out.push(self.build_event("terminated", Some(json!({}))));
            }
        }
    }

    fn run_fallback_binary(&mut self, out: &mut Vec<Value>) {
        let Some(ref artifact) = self.artifact else {
            return;
        };

        let mut cmd = Command::new(&artifact.binary_path);
        cmd.args(&self.launch_config.args);
        if let Some(ref cwd) = self.launch_config.cwd {
            cmd.current_dir(cwd);
        }

        self.state = ExecutionState::Running;
        match cmd.output() {
            Ok(output) => {
                let stdout = String::from_utf8_lossy(&output.stdout);
                let stderr = String::from_utf8_lossy(&output.stderr);
                if !stdout.is_empty() {
                    out.push(self.build_output_event("stdout", &stdout));
                }
                if !stderr.is_empty() {
                    out.push(self.build_output_event("stderr", &stderr));
                }
                let exit_code = output.status.code().unwrap_or(1);
                self.state = ExecutionState::Terminated;
                out.push(self.build_event("exited", Some(json!({ "exitCode": exit_code }))));
                out.push(self.build_event("terminated", Some(json!({}))));
            }
            Err(err) => {
                self.state = ExecutionState::Terminated;
                out.push(self.build_output_event(
                    "stderr",
                    &format!(
                        "u-dap: failed to execute compiled debug binary '{}': {}\n",
                        artifact.binary_path.display(),
                        err
                    ),
                ));
                out.push(self.build_event("exited", Some(json!({ "exitCode": 1 }))));
                out.push(self.build_event("terminated", Some(json!({}))));
            }
        }
    }
}

impl Drop for DapSession {
    fn drop(&mut self) {
        self.cleanup_target();
    }
}

fn normalize_path_key(path: &str) -> String {
    let replaced = path.replace('\\', "/");
    if cfg!(windows) {
        replaced.to_lowercase()
    } else {
        replaced
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RequestedBreakpoint {
    line: u64,
    condition: Option<String>,
    hit_condition: Option<String>,
}

fn extract_requested_breakpoints(arguments: &Value) -> Vec<RequestedBreakpoint> {
    if let Some(bps) = arguments.get("breakpoints").and_then(Value::as_array) {
        return bps
            .iter()
            .filter_map(|bp| {
                let line = bp.get("line").and_then(Value::as_u64)?;
                let condition = bp
                    .get("condition")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
                let hit_condition = bp
                    .get("hitCondition")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
                Some(RequestedBreakpoint {
                    line,
                    condition,
                    hit_condition,
                })
            })
            .collect();
    }
    if let Some(lines) = arguments.get("lines").and_then(Value::as_array) {
        return lines
            .iter()
            .filter_map(Value::as_u64)
            .map(|line| RequestedBreakpoint {
                line,
                condition: None,
                hit_condition: None,
            })
            .collect();
    }
    Vec::new()
}

fn parse_attach_process_id(arguments: &Value) -> Result<u64, String> {
    let raw = arguments
        .get("processId")
        .or_else(|| arguments.get("pid"));
    match raw {
        None | Some(Value::Null) => {
            Err("Missing required 'processId' argument in attach request".to_string())
        }
        Some(Value::Number(n)) => n
            .as_u64()
            .filter(|&id| id > 0)
            .ok_or_else(|| {
                "Invalid 'processId' argument in attach request: expected a positive integer"
                    .to_string()
            }),
        Some(Value::String(s)) => s
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|&id| id > 0)
            .ok_or_else(|| {
                "Invalid 'processId' argument in attach request: expected a positive integer"
                    .to_string()
            }),
        Some(_) => Err(
            "Invalid 'processId' argument in attach request: expected a positive integer"
                .to_string(),
        ),
    }
}

// ============================================================================
// Comprehensive Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn frame_message(val: &Value) -> Vec<u8> {
        let mut buf = Vec::new();
        write_dap_message(&mut buf, val).expect("write_dap_message failed");
        buf
    }

    fn read_all_framed(bytes: &[u8]) -> Vec<Value> {
        let mut cursor = Cursor::new(bytes);
        let mut messages = Vec::new();
        while let Some(raw) = read_dap_message(&mut cursor).expect("read_dap_message failed") {
            let val: Value = serde_json::from_str(&raw).expect("valid JSON output");
            messages.push(val);
        }
        messages
    }

    #[test]
    fn test_framing_round_trip_with_utf8_multibyte() {
        let msg1 = json!({
            "seq": 1,
            "type": "request",
            "command": "initialize",
            "arguments": {
                "clientName": "U-Lang IDE — 日本語 🚀 café",
                "adapterID": "u-dap"
            }
        });
        let msg2 = json!({
            "seq": 2,
            "type": "event",
            "event": "output",
            "body": {
                "category": "stdout",
                "output": "Hola mundo: αβγδ 🔥\n"
            }
        });

        let mut wire = Vec::new();
        write_dap_message(&mut wire, &msg1).expect("write msg1");
        write_dap_message(&mut wire, &msg2).expect("write msg2");

        // Verify exact Content-Length header uses UTF-8 byte count (not char count).
        let msg1_bytes = serde_json::to_vec(&msg1).expect("serialize msg1");
        let expected_prefix = format!("Content-Length: {}\r\n\r\n", msg1_bytes.len());
        assert!(
            wire.starts_with(expected_prefix.as_bytes()),
            "expected exact Content-Length byte prefix"
        );

        let mut cursor = Cursor::new(&wire);
        let raw1 = read_dap_message(&mut cursor)
            .expect("read msg1")
            .expect("msg1 present");
        let raw2 = read_dap_message(&mut cursor)
            .expect("read msg2")
            .expect("msg2 present");
        let eof = read_dap_message(&mut cursor).expect("read eof");

        assert_eq!(serde_json::from_str::<Value>(&raw1).expect("parse 1"), msg1);
        assert_eq!(serde_json::from_str::<Value>(&raw2).expect("parse 2"), msg2);
        assert!(eof.is_none());
    }

    #[test]
    fn test_framing_accepts_optional_content_type_header() {
        let payload = json!({"seq": 1, "type": "request", "command": "threads"});
        let body = serde_json::to_string(&payload).expect("serialize");
        let raw = format!(
            "Content-Type: application/vscode-jsonrpc; charset=utf-8\r\ncontent-length: {}\r\n\r\n{}",
            body.len(),
            body
        );
        let mut cursor = Cursor::new(raw.as_bytes());
        let decoded = read_dap_message(&mut cursor)
            .expect("read ok")
            .expect("some payload");
        assert_eq!(serde_json::from_str::<Value>(&decoded).expect("json"), payload);
    }

    #[test]
    fn test_full_protocol_handshake_over_stdio() {
        let mut session = DapSession::new();
        let sample_ul = "fn main() {\n    let x: i32 = 10;\n    let y: i32 = x + 32;\n    print(y);\n}\n";
        session.set_source_override("/workspace/main.ul", sample_ul);

        let mut input_stream = Vec::new();
        input_stream.extend(frame_message(&json!({
            "seq": 1,
            "type": "request",
            "command": "initialize",
            "arguments": { "adapterID": "u-dap" }
        })));
        input_stream.extend(frame_message(&json!({
            "seq": 2,
            "type": "request",
            "command": "setBreakpoints",
            "arguments": {
                "source": { "path": "/workspace/main.ul" },
                "breakpoints": [
                    { "line": 2 },
                    { "line": 4 },
                    { "line": 99 }
                ]
            }
        })));
        input_stream.extend(frame_message(&json!({
            "seq": 3,
            "type": "request",
            "command": "configurationDone"
        })));
        input_stream.extend(frame_message(&json!({
            "seq": 4,
            "type": "request",
            "command": "threads"
        })));
        input_stream.extend(frame_message(&json!({
            "seq": 5,
            "type": "request",
            "command": "stackTrace",
            "arguments": { "threadId": 1 }
        })));
        input_stream.extend(frame_message(&json!({
            "seq": 6,
            "type": "request",
            "command": "scopes",
            "arguments": { "frameId": 0 }
        })));
        input_stream.extend(frame_message(&json!({
            "seq": 7,
            "type": "request",
            "command": "variables",
            "arguments": { "variablesReference": 1000 }
        })));
        input_stream.extend(frame_message(&json!({
            "seq": 8,
            "type": "request",
            "command": "disconnect"
        })));

        let mut reader = Cursor::new(input_stream);
        let mut writer = Vec::new();
        session
            .run_stdio(&mut reader, &mut writer)
            .expect("run_stdio should succeed");
        assert!(session.should_exit());

        let responses = read_all_framed(&writer);
        // Expect: initialize resp + initialized event + setBreakpoints + configurationDone
        //         + threads + stackTrace + scopes + variables + disconnect = 9 messages.
        assert_eq!(responses.len(), 9, "unexpected response count: {:?}", responses);

        // 1. initialize response
        assert_eq!(responses[0]["type"], "response");
        assert_eq!(responses[0]["command"], "initialize");
        assert_eq!(responses[0]["success"], true);
        assert_eq!(responses[0]["body"]["supportsConfigurationDoneRequest"], true);
        assert_eq!(responses[0]["body"]["supportsFunctionBreakpoints"], false);
        assert_eq!(responses[0]["body"]["supportsConditionalBreakpoints"], true);
        assert_eq!(responses[0]["body"]["supportsEvaluateForHovers"], true);
        assert_eq!(responses[0]["body"]["supportsTerminateRequest"], true);
        assert_eq!(responses[0]["body"]["supportsExceptionInfoRequest"], false);
        assert_eq!(responses[0]["body"]["exceptionBreakpointFilters"], json!([]));

        // 2. initialized event
        assert_eq!(responses[1]["type"], "event");
        assert_eq!(responses[1]["event"], "initialized");

        // 3. setBreakpoints response
        assert_eq!(responses[2]["command"], "setBreakpoints");
        assert_eq!(responses[2]["success"], true);
        let bps = responses[2]["body"]["breakpoints"]
            .as_array()
            .expect("breakpoints array");
        assert_eq!(bps.len(), 3);
        assert_eq!(bps[0]["verified"], true);
        assert_eq!(bps[0]["line"], 2);
        assert_eq!(bps[1]["verified"], true);
        assert_eq!(bps[1]["line"], 4);
        assert_eq!(bps[2]["verified"], false);
        assert_eq!(bps[2]["line"], 99);

        // 4. configurationDone response
        assert_eq!(responses[3]["command"], "configurationDone");
        assert_eq!(responses[3]["success"], true);

        // 5. threads response
        assert_eq!(responses[4]["command"], "threads");
        assert_eq!(responses[4]["success"], true);
        let threads = responses[4]["body"]["threads"].as_array().expect("threads");
        assert_eq!(threads.len(), 1);
        assert_eq!(threads[0]["id"], 1);
        assert_eq!(threads[0]["name"], "main");

        // 6-8. stackTrace, scopes, variables
        assert_eq!(responses[5]["command"], "stackTrace");
        assert_eq!(responses[5]["success"], true);
        assert_eq!(responses[6]["command"], "scopes");
        assert_eq!(responses[6]["success"], true);
        assert_eq!(responses[7]["command"], "variables");
        assert_eq!(responses[7]["success"], true);

        // 9. disconnect response
        assert_eq!(responses[8]["command"], "disconnect");
        assert_eq!(responses[8]["success"], true);

        // Monotonic sequence numbers on all outgoing messages
        for (idx, msg) in responses.iter().enumerate() {
            assert_eq!(msg["seq"].as_u64(), Some((idx + 1) as u64));
        }
    }

    #[test]
    fn test_invalid_json_and_unknown_command_error_handling() {
        let mut session = DapSession::new();

        // 1. Completely invalid JSON
        let res_bad_json = session.handle_raw_message("{not valid json!!");
        assert_eq!(res_bad_json.len(), 1);
        assert_eq!(res_bad_json[0]["type"], "response");
        assert_eq!(res_bad_json[0]["success"], false);
        assert!(res_bad_json[0]["message"]
            .as_str()
            .expect("error message")
            .contains("Invalid JSON"));

        // 2. Valid JSON but missing required DAP fields
        let res_missing = session.handle_raw_message(r#"{"foo": "bar"}"#);
        assert_eq!(res_missing.len(), 1);
        assert_eq!(res_missing[0]["success"], false);

        // 3. Wrong message type (not a request)
        let res_wrong_type =
            session.handle_raw_message(r#"{"seq": 9, "type": "event", "command": "noop"}"#);
        assert_eq!(res_wrong_type.len(), 1);
        assert_eq!(res_wrong_type[0]["success"], false);
        assert_eq!(res_wrong_type[0]["request_seq"], 9);

        // 4. Unknown DAP command
        let res_unknown = session.handle_raw_message(
            r#"{"seq": 42, "type": "request", "command": "superSecretUnsupportedOp"}"#,
        );
        assert_eq!(res_unknown.len(), 1);
        assert_eq!(res_unknown[0]["type"], "response");
        assert_eq!(res_unknown[0]["request_seq"], 42);
        assert_eq!(res_unknown[0]["command"], "superSecretUnsupportedOp");
        assert_eq!(res_unknown[0]["success"], false);
        assert!(res_unknown[0]["message"]
            .as_str()
            .expect("msg")
            .contains("Unsupported DAP command"));

        // 5. Launch with missing program argument returns success: false cleanly
        let res_launch_missing = session.handle_raw_message(
            r#"{"seq": 43, "type": "request", "command": "launch", "arguments": {}}"#,
        );
        assert_eq!(res_launch_missing.len(), 1);
        assert_eq!(res_launch_missing[0]["success"], false);
        assert_eq!(res_launch_missing[0]["command"], "launch");
    }

    #[test]
    fn test_breakpoint_verification_against_real_ul_source() {
        let ul_source = "\
// Compute sum in U-Lang
fn add(a: i32, b: i32) -> i32 {
    return a + b;
}

fn main() {
    let total: i32 = add(20, 22);
    print(total);
}
";
        // Line map:
        // 1: // Compute sum in U-Lang       -> comment (unverified)
        // 2: fn add(a: i32, b: i32) -> i32 { -> code (verified)
        // 3:     return a + b;              -> code (verified)
        // 4: }                              -> code (verified)
        // 5:                                -> blank (unverified)
        // 6: fn main() {                    -> code (verified)
        // 7:     let total: i32 = add(20, 22); -> code (verified)
        // 8:     println(total);            -> code (verified)
        // 9: }                              -> code (verified)

        let mut next_id = 1;
        let bps = verify_breakpoints_in_source(
            ul_source,
            &[0, 1, 3, 5, 7, 10],
            Some("/proj/sum.ul"),
            &mut next_id,
        );

        assert_eq!(bps.len(), 6);

        assert!(!bps[0].verified, "line 0 must be unverified");
        assert!(bps[0].message.as_deref().unwrap_or("").contains("out of range"));

        assert!(!bps[1].verified, "comment line 1 must be unverified");
        assert!(bps[1].message.as_deref().unwrap_or("").contains("comment"));

        assert!(bps[2].verified, "line 3 (return a + b;) must be verified");
        assert_eq!(bps[2].line, 3);
        assert_eq!(
            bps[2].source.as_ref().and_then(|s| s.name.as_deref()),
            Some("sum.ul")
        );

        assert!(!bps[3].verified, "blank line 5 must be unverified");
        assert!(bps[3].message.as_deref().unwrap_or("").contains("blank"));

        assert!(bps[4].verified, "line 7 (let total...) must be verified");
        assert_eq!(bps[4].line, 7);

        assert!(!bps[5].verified, "line 10 (> 9) must be unverified");
        assert!(bps[5].message.as_deref().unwrap_or("").contains("out of range"));
    }

    #[test]
    fn test_gdb_mi_parsers() {
        let stop_out = MiCommandOutput {
            result_line: Some("^running".to_string()),
            stopped_line: Some(
                r#"*stopped,reason="breakpoint-hit",disp="keep",bkptno="1",thread-id="1""#
                    .to_string(),
            ),
            console_output: String::new(),
            target_output: "hello\n".to_string(),
        };
        assert_eq!(
            parse_mi_stop_outcome(&stop_out),
            MiStopOutcome::Stopped {
                reason: "breakpoint".to_string(),
                thread_id: 1,
                console_output: String::new(),
                target_output: "hello\n".to_string(),
            }
        );

        let frames_line = r#"^done,stack=[frame={level="0",addr="0x0001",func="main",file="demo.c",fullname="/tmp/demo.c",line="42"}]"#;
        let frames = parse_mi_stack_frames(frames_line);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].id, 0);
        assert_eq!(frames[0].name, "main");
        assert_eq!(frames[0].line, 42);
        assert_eq!(
            frames[0].source.as_ref().and_then(|s| s.path.as_deref()),
            Some("/tmp/demo.c")
        );

        let vars_line = r#"^done,locals=[{name="x",type="int32_t",value="42"},{name="msg",type="const char *",value="\"hi\""}]"#;
        let vars = parse_mi_variables(vars_line);
        assert_eq!(vars.len(), 2);
        assert_eq!(vars[0].name, "x");
        assert_eq!(vars[0].value, "42");
        assert_eq!(vars[0].var_type.as_deref(), Some("int32_t"));
        assert_eq!(vars[1].name, "msg");
        assert_eq!(vars[1].value, "\"hi\"");
    }

    #[test]
    fn test_launch_invalid_ul_reports_diagnostics_without_panicking() {
        let tmp_dir = create_temp_debug_dir().expect("create temp dir");
        let bad_ul = tmp_dir.join("broken.ul");
        std::fs::write(&bad_ul, "fn main() {\n    let x: i32 = \"not an int\";\n}\n")
            .expect("write bad ul");

        let mut session = DapSession::new();
        let launch_req = json!({
            "seq": 1,
            "type": "request",
            "command": "launch",
            "arguments": {
                "program": bad_ul.to_string_lossy()
            }
        });
        let responses = session.handle_raw_message(&launch_req.to_string());
        let _ = std::fs::remove_dir_all(&tmp_dir);

        assert!(responses.len() >= 2);
        assert_eq!(responses[0]["type"], "response");
        assert_eq!(responses[0]["command"], "launch");
        assert_eq!(responses[0]["success"], false);
        assert_eq!(responses[1]["type"], "event");
        assert_eq!(responses[1]["event"], "output");
        assert_eq!(responses[1]["body"]["category"], "stderr");
    }

    #[test]
    fn test_stepping_and_terminate_commands_without_gdb() {
        let mut session = DapSession::new();
        for (seq, cmd) in [(1, "continue"), (2, "next"), (3, "stepIn"), (4, "stepOut"), (5, "terminate")] {
            let req = json!({
                "seq": seq,
                "type": "request",
                "command": cmd,
                "arguments": { "threadId": 1 }
            });
            let out = session.handle_raw_message(&req.to_string());
            assert!(!out.is_empty(), "expected response for {}", cmd);
            assert_eq!(out[0]["type"], "response");
            assert_eq!(out[0]["command"], cmd);
            assert_eq!(out[0]["success"], true);
        }
    }

    #[test]
    fn test_launch_and_run_real_ul_program() {
        let tmp_dir = create_temp_debug_dir().expect("create temp dir");
        let ul_path = tmp_dir.join("hello_dap.ul");
        std::fs::write(
            &ul_path,
            "fn main() {\n    let a = 20;\n    let b = 22;\n    print(a + b);\n}\n",
        )
        .expect("write ul file");

        let mut session = DapSession::new();
        let init_out = session.handle_raw_message(
            &json!({"seq": 1, "type": "request", "command": "initialize"}).to_string(),
        );
        assert_eq!(init_out[0]["success"], true);

        let launch_out = session.handle_raw_message(
            &json!({
                "seq": 2,
                "type": "request",
                "command": "launch",
                "arguments": {
                    "program": ul_path.to_string_lossy(),
                    "noDebug": true
                }
            })
            .to_string(),
        );

        if find_debug_c_toolchain().is_ok() {
            assert_eq!(launch_out[0]["success"], true, "launch failed: {:?}", launch_out);

            let bp_out = session.handle_raw_message(
                &json!({
                    "seq": 3,
                    "type": "request",
                    "command": "setBreakpoints",
                    "arguments": {
                        "source": { "path": ul_path.to_string_lossy() },
                        "breakpoints": [{ "line": 4 }]
                    }
                })
                .to_string(),
            );
            assert_eq!(bp_out[0]["success"], true);
            assert_eq!(bp_out[0]["body"]["breakpoints"][0]["verified"], true);

            let cfg_out = session.handle_raw_message(
                &json!({"seq": 4, "type": "request", "command": "configurationDone"}).to_string(),
            );
            assert_eq!(cfg_out[0]["success"], true);

            let has_stdout_42 = cfg_out.iter().any(|m| {
                m["type"] == "event"
                    && m["event"] == "output"
                    && m["body"]["category"] == "stdout"
                    && m["body"]["output"]
                        .as_str()
                        .unwrap_or("")
                        .contains("42")
            });
            let has_exited_0 = cfg_out.iter().any(|m| {
                m["type"] == "event" && m["event"] == "exited" && m["body"]["exitCode"] == 0
            });
            let has_terminated = cfg_out
                .iter()
                .any(|m| m["type"] == "event" && m["event"] == "terminated");

            assert!(has_stdout_42, "expected stdout containing 42: {:?}", cfg_out);
            assert!(has_exited_0, "expected exited(0) event: {:?}", cfg_out);
            assert!(has_terminated, "expected terminated event: {:?}", cfg_out);
        } else {
            // Even without a host C compiler, launch must fail cleanly with success: false.
            assert_eq!(launch_out[0]["success"], false);
        }

        let _ = session.handle_raw_message(
            &json!({"seq": 5, "type": "request", "command": "disconnect"}).to_string(),
        );
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn test_parse_mi_evaluate_value() {
        assert_eq!(
            parse_mi_evaluate_value(r#"^done,value="42""#),
            Ok("42".to_string())
        );
        assert_eq!(
            parse_mi_evaluate_value(r#"^done,value="\"hello\"""#),
            Ok("\"hello\"".to_string())
        );
        let err = parse_mi_evaluate_value(r#"^error,msg="No symbol \"foo\" in current context.""#)
            .expect_err("expected MI error");
        assert!(err.contains("No symbol"));
    }

    #[test]
    fn test_select_debugger_backend() {
        // Auto mode on Linux/Windows prefers GDB -> LLDB-MI -> DirectFallback
        assert_eq!(
            select_debugger_backend_for_os(None, true, true, false),
            Ok(DebuggerBackendKind::GdbMi)
        );
        assert_eq!(
            select_debugger_backend_for_os(Some("auto"), false, true, false),
            Ok(DebuggerBackendKind::LldbMi)
        );
        assert_eq!(
            select_debugger_backend_for_os(Some("auto"), false, false, false),
            Ok(DebuggerBackendKind::DirectFallback)
        );
        // Auto mode on macOS prefers LLDB-MI -> GDB -> DirectFallback
        assert_eq!(
            select_debugger_backend_for_os(None, true, true, true),
            Ok(DebuggerBackendKind::LldbMi)
        );
        assert_eq!(
            select_debugger_backend_for_os(Some("auto"), true, false, true),
            Ok(DebuggerBackendKind::GdbMi)
        );
        // Explicit selections and error cases
        assert_eq!(
            select_debugger_backend_for_os(Some("lldb"), true, true, false),
            Ok(DebuggerBackendKind::LldbMi)
        );
        assert_eq!(
            select_debugger_backend_for_os(Some("direct"), true, true, false),
            Ok(DebuggerBackendKind::DirectFallback)
        );
        assert!(select_debugger_backend_for_os(Some("gdb"), false, true, false).is_err());
        assert!(select_debugger_backend_for_os(Some("lldb"), true, false, false).is_err());
        assert!(select_debugger_backend_for_os(Some("unknown"), true, true, false).is_err());
    }

    #[test]
    fn test_evaluate_request_error_handling() {
        let mut session = DapSession::new();
        // Missing expression
        let missing = session.handle_raw_message(
            &json!({
                "seq": 1,
                "type": "request",
                "command": "evaluate",
                "arguments": {}
            })
            .to_string(),
        );
        assert_eq!(missing[0]["command"], "evaluate");
        assert_eq!(missing[0]["success"], false);
        assert!(missing[0]["message"]
            .as_str()
            .unwrap_or("")
            .contains("expression"));

        // Valid expression when no MI debugger is attached returns a clean DAP error
        let no_dbg = session.handle_raw_message(
            &json!({
                "seq": 2,
                "type": "request",
                "command": "evaluate",
                "arguments": { "expression": "a + b", "frameId": 0 }
            })
            .to_string(),
        );
        assert_eq!(no_dbg[0]["command"], "evaluate");
        assert_eq!(no_dbg[0]["success"], false);
        assert!(no_dbg[0]["message"]
            .as_str()
            .unwrap_or("")
            .contains("debug session"));
    }

    #[test]
    fn test_format_u_debug_value_tuple_and_enum() {
        // Tuple values (typed and structural)
        assert_eq!(
            format_u_debug_value("{f0 = 10, f1 = 20}", Some("u_tup_i32_i32")),
            "(10, 20)"
        );
        assert_eq!(format_u_debug_value("{f0 = 10, f1 = 20}", None), "(10, 20)");
        assert_eq!(
            format_u_debug_value("{f0 = {f0 = 1, f1 = 2}, f1 = \"a, b\"}", None),
            "((1, 2), \"a, b\")"
        );

        // Tagged enum values (typed and structural)
        assert_eq!(
            format_u_debug_value("{tag = 0, data = {Some = 42}}", Some("u_enum_Option_i32")),
            "Option_i32(tag=0, data={Some = 42})"
        );
        assert_eq!(
            format_u_debug_value("{tag = 1}", Some("struct u_enum_Option_i32")),
            "Option_i32(tag=1)"
        );
        assert_eq!(
            format_u_debug_value("{tag = 2, val = 99}", None),
            "enum(tag=2, val=99)"
        );

        // Unrelated values are passed through unchanged
        assert_eq!(format_u_debug_value("42", Some("int32_t")), "42");
        assert_eq!(
            format_u_debug_value("{x = 1, y = 2}", Some("Point")),
            "{x = 1, y = 2}"
        );

        // Wired into MI variables and evaluate parsers
        let vars_line = r#"^done,locals=[{name="pair",type="u_tup_i32_i32",value="{f0 = 10, f1 = 20}"},{name="opt",type="u_enum_Option_i32",value="{tag = 0, data = {Some = 7}}"}]"#;
        let vars = parse_mi_variables(vars_line);
        assert_eq!(vars[0].value, "(10, 20)");
        assert_eq!(vars[1].value, "Option_i32(tag=0, data={Some = 7})");
        assert_eq!(
            parse_mi_evaluate_value(r#"^done,value="{f0 = 3, f1 = 4}""#),
            Ok("(3, 4)".to_string())
        );
    }

    #[test]
    fn test_conditional_breakpoint_storage_and_mi_formatting() {
        let mut session = DapSession::new();
        let src = "fn main() {\n    let x: i32 = 1;\n    let y: i32 = 2;\n    print(x + y);\n}\n";
        let path = "/workspace/cond.ul";
        session.set_source_override(path, src);

        let resp = session.handle_raw_message(
            &json!({
                "seq": 1,
                "type": "request",
                "command": "setBreakpoints",
                "arguments": {
                    "source": { "path": path },
                    "breakpoints": [
                        { "line": 2, "condition": "x > 5", "hitCondition": "3" },
                        { "line": 3, "condition": "msg == \"hi\"", "hitCondition": "  " },
                        { "line": 4, "condition": "" }
                    ]
                }
            })
            .to_string(),
        );
        assert_eq!(resp.len(), 1);
        assert_eq!(resp[0]["command"], "setBreakpoints");
        assert_eq!(resp[0]["success"], true);

        let key = normalize_path_key(path);
        let stored = session.breakpoints.get(&key).expect("stored breakpoints");
        assert_eq!(stored.len(), 3);
        assert_eq!(stored[0].condition.as_deref(), Some("x > 5"));
        assert_eq!(stored[0].hit_condition.as_deref(), Some("3"));
        assert_eq!(stored[1].condition.as_deref(), Some("msg == \"hi\""));
        assert_eq!(stored[1].hit_condition, None);
        assert_eq!(stored[2].condition, None);
        assert_eq!(stored[2].hit_condition, None);

        assert_eq!(
            format_mi_break_insert_command(r"C:\proj\main.c", 12, None),
            r#"-break-insert -f "C:/proj/main.c:12""#
        );
        assert_eq!(
            format_mi_break_insert_command(r"C:\proj\main.c", 12, Some("   ")),
            r#"-break-insert -f "C:/proj/main.c:12""#
        );
        assert_eq!(
            format_mi_break_insert_command(r"C:\proj\main.c", 12, Some("x > 5 && y != \"a\"")),
            r#"-break-insert -f -c "x > 5 && y != \"a\"" "C:/proj/main.c:12""#
        );
    }

    #[test]
    fn test_pause_without_active_mi_session() {
        let mut session = DapSession::new();
        let out = session.handle_raw_message(
            &json!({
                "seq": 10,
                "type": "request",
                "command": "pause",
                "arguments": { "threadId": 1 }
            })
            .to_string(),
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["type"], "response");
        assert_eq!(out[0]["request_seq"], 10);
        assert_eq!(out[0]["command"], "pause");
        assert_eq!(out[0]["success"], false);
        assert!(out[0]["message"]
            .as_str()
            .unwrap_or("")
            .contains("no active MI debug session"));
    }

    #[test]
    fn test_set_exception_breakpoints_response() {
        let mut session = DapSession::new();
        let empty = session.handle_raw_message(
            &json!({
                "seq": 1,
                "type": "request",
                "command": "setExceptionBreakpoints",
                "arguments": { "filters": [] }
            })
            .to_string(),
        );
        assert_eq!(empty.len(), 1);
        assert_eq!(empty[0]["type"], "response");
        assert_eq!(empty[0]["command"], "setExceptionBreakpoints");
        assert_eq!(empty[0]["success"], true);
        assert_eq!(empty[0]["body"]["breakpoints"], json!([]));

        let with_filter = session.handle_raw_message(
            &json!({
                "seq": 2,
                "type": "request",
                "command": "setExceptionBreakpoints",
                "arguments": { "filters": ["all"] }
            })
            .to_string(),
        );
        assert_eq!(with_filter.len(), 1);
        assert_eq!(with_filter[0]["success"], true);
        let bps = with_filter[0]["body"]["breakpoints"]
            .as_array()
            .expect("breakpoints array");
        assert_eq!(bps.len(), 1);
        assert_eq!(bps[0]["verified"], false);
        assert!(bps[0]["message"]
            .as_str()
            .unwrap_or("")
            .contains("not supported"));
    }

    #[test]
    fn test_attach_pid_validation_and_missing_backend() {
        assert!(parse_attach_process_id(&json!({})).is_err());
        assert!(parse_attach_process_id(&json!({ "processId": null })).is_err());
        assert!(parse_attach_process_id(&json!({ "processId": 0 })).is_err());
        assert!(parse_attach_process_id(&json!({ "processId": -5 })).is_err());
        assert!(parse_attach_process_id(&json!({ "processId": "abc" })).is_err());
        assert!(parse_attach_process_id(&json!({ "processId": "0" })).is_err());
        assert_eq!(parse_attach_process_id(&json!({ "processId": 1234 })), Ok(1234));
        assert_eq!(parse_attach_process_id(&json!({ "processId": "5678" })), Ok(5678));
        assert_eq!(parse_attach_process_id(&json!({ "pid": 42 })), Ok(42));

        let mut session = DapSession::new();
        let missing_pid = session.handle_raw_message(
            &json!({
                "seq": 1,
                "type": "request",
                "command": "attach",
                "arguments": {}
            })
            .to_string(),
        );
        assert_eq!(missing_pid[0]["command"], "attach");
        assert_eq!(missing_pid[0]["success"], false);
        assert!(missing_pid[0]["message"]
            .as_str()
            .unwrap_or("")
            .contains("processId"));

        let bad_pid = session.handle_raw_message(
            &json!({
                "seq": 2,
                "type": "request",
                "command": "attach",
                "arguments": { "processId": 0 }
            })
            .to_string(),
        );
        assert_eq!(bad_pid[0]["success"], false);
        assert!(bad_pid[0]["message"]
            .as_str()
            .unwrap_or("")
            .contains("positive integer"));

        let no_backend = session.handle_attach_with_backend(
            DapRequest {
                seq: 3,
                msg_type: "request".to_string(),
                command: "attach".to_string(),
                arguments: json!({ "processId": 1234 }),
            },
            false,
            false,
        );
        assert_eq!(no_backend.len(), 1);
        assert_eq!(no_backend[0]["command"], "attach");
        assert_eq!(no_backend[0]["success"], false);
        assert!(no_backend[0]["message"]
            .as_str()
            .unwrap_or("")
            .contains("no 'gdb' or 'lldb-mi'"));
    }
}
