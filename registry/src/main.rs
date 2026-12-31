//! Hardened U Language Package Registry Server (`u-registry`).
//!
//! Security & integrity guarantees:
//! - Scoped Bearer token RBAC (`UL_REGISTRY_TOKENS_FILE`) with SHA-256 hashing & constant-time compare
//! - Legacy Bearer token fallback (`UL_REGISTRY_TOKEN` or `--token`) granting full scopes on `*`
//! - Immutable versions (`409 Conflict` on overwrite attempts) with yank/unyank support
//! - Per-IP fixed-window rate limiting (`UL_REGISTRY_RATE_LIMIT_PER_MIN`, `429 Too Many Requests`)
//! - Structured single-line JSON audit logs (`UL_REGISTRY_AUDIT_LOG` or `stderr`, never logs tokens)
//! - Graceful shutdown via `AtomicBool` flag and OS signal handlers
//! - Strict package name, semver, and relative file path validation (blocks path traversal)
//! - FIPS 180-4 SHA-256 verification and computation on every published bundle
//! - 8 MiB request body cap (`413 Payload Too Large`), 10s socket timeouts, and bounded concurrency

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use u_compiler::package_manager::{
    compute_bundle_sha256, safe_join_relative, sha256_hex, validate_package_name,
};

const MAX_BODY_BYTES: usize = 8 * 1024 * 1024; // 8 MiB
const MAX_ACTIVE_CONNS: usize = 64;
const DEFAULT_RATE_LIMIT_PER_MIN: u64 = 120;
const MAX_RATE_LIMIT_BUCKETS: usize = 16_384;
const ACCEPT_POLL_INTERVAL: Duration = Duration::from_millis(25);
const SHUTDOWN_DRAIN_TIMEOUT: Duration = Duration::from_secs(10);

static SHUTDOWN_REQUESTED: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokenScope {
    Publish,
    Yank,
    Admin,
}

impl TokenScope {
    fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "publish" => Some(Self::Publish),
            "yank" => Some(Self::Yank),
            "admin" => Some(Self::Admin),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
struct ScopedToken {
    token_sha256: String,
    user: String,
    scopes: Vec<TokenScope>,
    packages: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct RawScopedToken {
    token_sha256: String,
    #[serde(default)]
    user: String,
    #[serde(default)]
    scopes: Vec<String>,
    #[serde(default)]
    packages: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum TokensFile {
    List(Vec<RawScopedToken>),
    Map(BTreeMap<String, RawScopedToken>),
}

#[derive(Debug, PartialEq, Eq)]
enum AuthError {
    Unauthorized,
    Forbidden { actor: String },
}

struct RateWindow {
    window_start: Instant,
    count: u64,
}

struct RateLimiter {
    limit_per_min: u64,
    window: Duration,
    buckets: Mutex<HashMap<String, RateWindow>>,
}

impl RateLimiter {
    fn new(limit_per_min: u64) -> Self {
        Self::with_window(limit_per_min, Duration::from_secs(60))
    }

    fn with_window(limit_per_min: u64, window: Duration) -> Self {
        Self {
            limit_per_min,
            window,
            buckets: Mutex::new(HashMap::new()),
        }
    }

    fn check(&self, ip: &str) -> Result<(), u64> {
        self.check_at(ip, Instant::now())
    }

    fn check_at(&self, ip: &str, now: Instant) -> Result<(), u64> {
        if self.limit_per_min == 0 {
            return Ok(());
        }
        let mut buckets = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        if buckets.len() >= 256 {
            let window = self.window;
            buckets.retain(|_, w| now.duration_since(w.window_start) < window);
        }
        if let Some(entry) = buckets.get_mut(ip) {
            let elapsed = now.duration_since(entry.window_start);
            if elapsed >= self.window {
                entry.window_start = now;
                entry.count = 1;
                return Ok(());
            }
            if entry.count >= self.limit_per_min {
                let retry = self.window.saturating_sub(elapsed).as_secs().max(1);
                return Err(retry);
            }
            entry.count += 1;
            return Ok(());
        }
        if buckets.len() >= MAX_RATE_LIMIT_BUCKETS {
            let window = self.window;
            buckets.retain(|_, w| now.duration_since(w.window_start) < window);
            if buckets.len() >= MAX_RATE_LIMIT_BUCKETS {
                return Err(self.window.as_secs().max(1));
            }
        }
        buckets.insert(
            ip.to_string(),
            RateWindow {
                window_start: now,
                count: 1,
            },
        );
        Ok(())
    }

    #[cfg(test)]
    fn bucket_count(&self) -> usize {
        self.buckets.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

enum AuditSink {
    Stderr,
    File(PathBuf),
    #[cfg(test)]
    Buffer(Vec<String>),
}

struct AuditLogger {
    sink: Mutex<AuditSink>,
}

#[derive(Debug, Serialize)]
struct AuditRecord<'a> {
    ts: String,
    action: &'a str,
    actor: &'a str,
    pkg: &'a str,
    version: &'a str,
    status: u16,
    ip: &'a str,
}

impl AuditLogger {
    fn stderr() -> Self {
        Self {
            sink: Mutex::new(AuditSink::Stderr),
        }
    }

    fn file(path: PathBuf) -> Self {
        Self {
            sink: Mutex::new(AuditSink::File(path)),
        }
    }

    #[cfg(test)]
    fn buffer() -> Self {
        Self {
            sink: Mutex::new(AuditSink::Buffer(Vec::new())),
        }
    }

    fn log(&self, action: &str, actor: &str, pkg: &str, version: &str, status: u16, ip: &str) {
        let record = AuditRecord {
            ts: format_utc_timestamp(SystemTime::now()),
            action,
            actor,
            pkg,
            version,
            status,
            ip,
        };
        let line = match serde_json::to_string(&record) {
            Ok(s) => s,
            Err(_) => return,
        };
        let mut sink = self.sink.lock().unwrap_or_else(|e| e.into_inner());
        match &mut *sink {
            AuditSink::Stderr => {
                eprintln!("{}", line);
            }
            AuditSink::File(path) => {
                let res = OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&*path)
                    .and_then(|mut f| writeln!(f, "{}", line));
                if let Err(e) = res {
                    eprintln!("audit log write error ({}): {}", path.display(), e);
                    eprintln!("{}", line);
                }
            }
            #[cfg(test)]
            AuditSink::Buffer(buf) => {
                buf.push(line);
            }
        }
    }

    #[cfg(test)]
    fn entries(&self) -> Vec<String> {
        let sink = self.sink.lock().unwrap_or_else(|e| e.into_inner());
        match &*sink {
            AuditSink::Buffer(buf) => buf.clone(),
            _ => Vec::new(),
        }
    }
}

fn format_utc_timestamp(now: SystemTime) -> String {
    let secs = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let days = (secs / 86_400) as i64;
    let tod = secs % 86_400;
    let hour = tod / 3_600;
    let minute = (tod % 3_600) / 60;
    let second = tod % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        y, m, d, hour, minute, second
    )
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PackageBundle {
    name: String,
    version: String,
    #[serde(default)]
    manifest: String,
    #[serde(default)]
    files: HashMap<String, String>,
    #[serde(default)]
    sha256: Option<String>,
    #[serde(default)]
    yanked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PackageEntry {
    name: String,
    versions: Vec<String>,
    latest: Option<String>,
    description: Option<String>,
    keywords: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    yanked_versions: Vec<String>,
}

struct RegistryState {
    data_dir: PathBuf,
    auth_token: Option<String>,
    scoped_tokens: Vec<ScopedToken>,
    rate_limiter: Arc<RateLimiter>,
    audit: Arc<AuditLogger>,
    index: BTreeMap<String, PackageEntry>,
}

impl RegistryState {
    fn new(data_dir: PathBuf, auth_token: Option<String>) -> Self {
        Self {
            data_dir,
            auth_token,
            scoped_tokens: Vec::new(),
            rate_limiter: Arc::new(RateLimiter::new(DEFAULT_RATE_LIMIT_PER_MIN)),
            audit: Arc::new(AuditLogger::stderr()),
            index: BTreeMap::new(),
        }
    }

    fn load(data_dir: PathBuf, auth_token: Option<String>) -> Result<Self, String> {
        fs::create_dir_all(&data_dir)
            .map_err(|e| format!("Failed to create data dir {}: {}", data_dir.display(), e))?;

        let mut state = Self::new(data_dir, auth_token);
        let entries = fs::read_dir(&state.data_dir).map_err(|e| e.to_string())?;
        for entry in entries.flatten() {
            if !entry.path().is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if validate_package_name(&name).is_err() {
                continue;
            }
            let mut versions = Vec::new();
            let mut yanked_versions = Vec::new();
            let pkg_entries = match fs::read_dir(entry.path()) {
                Ok(it) => it,
                Err(_) => continue,
            };
            for ver_entry in pkg_entries.flatten() {
                let fname = ver_entry.file_name().to_string_lossy().to_string();
                if let Some(v) = fname.strip_suffix(".json") {
                    if is_valid_semver(v) {
                        versions.push(v.to_string());
                        if let Ok(raw) = fs::read_to_string(ver_entry.path()) {
                            if let Ok(bundle) = serde_json::from_str::<PackageBundle>(&raw) {
                                if bundle.yanked {
                                    yanked_versions.push(v.to_string());
                                }
                            }
                        }
                    }
                }
            }
            if versions.is_empty() {
                continue;
            }
            let mut pkg_entry = PackageEntry {
                name: name.clone(),
                versions,
                latest: None,
                description: None,
                keywords: Vec::new(),
                yanked_versions,
            };
            refresh_entry_metadata(&state.data_dir, &mut pkg_entry);

            state.index.insert(name, pkg_entry);
        }
        Ok(state)
    }

    fn has_any_auth(&self) -> bool {
        self.auth_token
            .as_deref()
            .map(|t| !t.is_empty())
            .unwrap_or(false)
            || !self.scoped_tokens.is_empty()
    }
}

fn refresh_entry_metadata(data_dir: &Path, entry: &mut PackageEntry) {
    entry.versions.sort_by(|a, b| version_cmp(a, b));
    entry.yanked_versions.sort_by(|a, b| version_cmp(a, b));
    entry.yanked_versions.dedup();
    entry.latest = entry
        .versions
        .iter()
        .rev()
        .find(|v| !entry.yanked_versions.iter().any(|y| y == *v))
        .cloned();

    let meta_source = entry
        .latest
        .as_deref()
        .or_else(|| entry.versions.last().map(String::as_str));
    if let Some(ver) = meta_source {
        let path = data_dir.join(&entry.name).join(format!("{}.json", ver));
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Ok(bundle) = serde_json::from_str::<PackageBundle>(&raw) {
                let (description, keywords) = parse_manifest_metadata(&bundle.manifest);
                entry.description = description;
                entry.keywords = keywords;
            }
        }
    }
}

fn parse_scoped_tokens(raw: &str) -> Result<Vec<ScopedToken>, String> {
    let parsed: TokensFile =
        serde_json::from_str(raw).map_err(|e| format!("Invalid tokens file JSON: {}", e))?;
    let mut out = Vec::new();
    match parsed {
        TokensFile::List(list) => {
            for (idx, item) in list.into_iter().enumerate() {
                let user = item.user.trim().to_string();
                if user.is_empty() {
                    return Err(format!("Token entry #{} is missing a non-empty 'user'", idx));
                }
                out.push(normalize_scoped_token(user, item)?);
            }
        }
        TokensFile::Map(map) => {
            for (key, item) in map {
                let user = if item.user.trim().is_empty() {
                    key.trim().to_string()
                } else {
                    item.user.trim().to_string()
                };
                if user.is_empty() {
                    return Err("Token map entry has empty username".to_string());
                }
                out.push(normalize_scoped_token(user, item)?);
            }
        }
    }
    Ok(out)
}

fn normalize_scoped_token(user: String, raw: RawScopedToken) -> Result<ScopedToken, String> {
    let hash = raw.token_sha256.trim().to_ascii_lowercase();
    if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!(
            "Token for user '{}' must have a 64-character hex 'token_sha256'",
            user
        ));
    }
    let mut scopes = Vec::with_capacity(raw.scopes.len());
    for s in &raw.scopes {
        match TokenScope::parse(s) {
            Some(scope) => {
                if !scopes.contains(&scope) {
                    scopes.push(scope);
                }
            }
            None => {
                return Err(format!(
                    "Invalid scope '{}' for user '{}' (expected publish, yank, or admin)",
                    s, user
                ));
            }
        }
    }
    let packages: Vec<String> = raw
        .packages
        .into_iter()
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .collect();
    Ok(ScopedToken {
        token_sha256: hash,
        user,
        scopes,
        packages,
    })
}

fn load_tokens_file(path: &Path) -> Result<Vec<ScopedToken>, String> {
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("Failed to read tokens file {}: {}", path.display(), e))?;
    parse_scoped_tokens(&raw)
}

fn package_pattern_matches(pattern: &str, package: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    if let Some(prefix) = pattern.strip_suffix('*') {
        return package.starts_with(prefix);
    }
    pattern == package
}

fn write_file_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("bundle.json");
    let tmp_path = parent.join(format!(".{}.tmp.{}", file_name, std::process::id()));
    let mut file = fs::File::create(&tmp_path)?;
    file.write_all(data)?;
    file.sync_all()?;
    drop(file);
    if let Err(e) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }
    Ok(())
}

#[cfg(unix)]
fn install_signal_handlers() {
    const SIGINT: i32 = 2;
    const SIGTERM: i32 = 15;
    extern "C" {
        fn signal(sig: i32, handler: extern "C" fn(i32)) -> usize;
    }
    extern "C" fn on_signal(_sig: i32) {
        SHUTDOWN_REQUESTED.store(true, Ordering::SeqCst);
    }
    unsafe {
        signal(SIGINT, on_signal);
        signal(SIGTERM, on_signal);
    }
}

#[cfg(windows)]
fn install_signal_handlers() {
    extern "system" {
        fn SetConsoleCtrlHandler(
            handler: Option<extern "system" fn(u32) -> i32>,
            add: i32,
        ) -> i32;
    }
    extern "system" fn on_ctrl(_ctrl_type: u32) -> i32 {
        SHUTDOWN_REQUESTED.store(true, Ordering::SeqCst);
        1
    }
    unsafe {
        SetConsoleCtrlHandler(Some(on_ctrl), 1);
    }
}

#[cfg(not(any(unix, windows)))]
fn install_signal_handlers() {}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut addr = "127.0.0.1:7878".to_string();
    let mut data_dir = PathBuf::from("registry-data");
    let mut auth_token = std::env::var("UL_REGISTRY_TOKEN")
        .ok()
        .filter(|s| !s.is_empty());
    let mut tokens_file = std::env::var("UL_REGISTRY_TOKENS_FILE")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let mut audit_log = std::env::var("UL_REGISTRY_AUDIT_LOG")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let mut rate_limit_per_min = match std::env::var("UL_REGISTRY_RATE_LIMIT_PER_MIN") {
        Ok(v) if !v.trim().is_empty() => match v.trim().parse::<u64>() {
            Ok(n) => n,
            Err(_) => {
                eprintln!(
                    "warning: invalid UL_REGISTRY_RATE_LIMIT_PER_MIN='{}', using default {}",
                    v, DEFAULT_RATE_LIMIT_PER_MIN
                );
                DEFAULT_RATE_LIMIT_PER_MIN
            }
        },
        _ => DEFAULT_RATE_LIMIT_PER_MIN,
    };

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--addr" | "-a" => {
                if i + 1 < args.len() {
                    addr = args[i + 1].clone();
                    i += 1;
                }
            }
            "--data-dir" | "-d" => {
                if i + 1 < args.len() {
                    data_dir = PathBuf::from(&args[i + 1]);
                    i += 1;
                }
            }
            "--token" => {
                if i + 1 < args.len() {
                    auth_token = Some(args[i + 1].clone());
                    i += 1;
                }
            }
            "--tokens-file" => {
                if i + 1 < args.len() {
                    tokens_file = Some(PathBuf::from(&args[i + 1]));
                    i += 1;
                }
            }
            "--audit-log" => {
                if i + 1 < args.len() {
                    audit_log = Some(PathBuf::from(&args[i + 1]));
                    i += 1;
                }
            }
            "--rate-limit" => {
                if i + 1 < args.len() {
                    match args[i + 1].parse::<u64>() {
                        Ok(n) => rate_limit_per_min = n,
                        Err(_) => {
                            eprintln!("Invalid --rate-limit value: {}", args[i + 1]);
                            std::process::exit(2);
                        }
                    }
                    i += 1;
                }
            }
            "--help" | "-h" => {
                println!(
                    "u-registry v{} — U Language package registry",
                    env!("CARGO_PKG_VERSION")
                );
                println!(
                    "Usage: u-registry [--addr HOST:PORT] [--data-dir DIR] [--token SECRET] [--tokens-file FILE] [--audit-log FILE] [--rate-limit N]"
                );
                return;
            }
            other => {
                eprintln!("Unknown argument: {}", other);
                std::process::exit(2);
            }
        }
        i += 1;
    }

    let scoped_tokens = match &tokens_file {
        Some(path) => match load_tokens_file(path) {
            Ok(list) => list,
            Err(e) => {
                eprintln!("{}", e);
                std::process::exit(1);
            }
        },
        None => Vec::new(),
    };

    let mut initial_state = match RegistryState::load(data_dir.clone(), auth_token.clone()) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("{}", e);
            std::process::exit(1);
        }
    };
    let scoped_count = scoped_tokens.len();
    let has_any_auth = auth_token.as_deref().map(|t| !t.is_empty()).unwrap_or(false)
        || scoped_count > 0;
    initial_state.scoped_tokens = scoped_tokens;
    initial_state.rate_limiter = Arc::new(RateLimiter::new(rate_limit_per_min));
    initial_state.audit = match &audit_log {
        Some(path) => Arc::new(AuditLogger::file(path.clone())),
        None => Arc::new(AuditLogger::stderr()),
    };

    let state = Arc::new(Mutex::new(initial_state));

    let listener = match TcpListener::bind(&addr) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("Failed to bind {}: {}", addr, e);
            std::process::exit(1);
        }
    };

    SHUTDOWN_REQUESTED.store(false, Ordering::SeqCst);
    install_signal_handlers();

    println!("u-registry listening on http://{}", addr);
    println!("Data directory: {}", data_dir.display());
    println!(
        "Rate limit: {}",
        if rate_limit_per_min == 0 {
            "disabled".to_string()
        } else {
            format!("{} req/min/IP", rate_limit_per_min)
        }
    );
    if scoped_count > 0 {
        println!("Scoped tokens loaded: {}", scoped_count);
    }
    if let Some(path) = &audit_log {
        println!("Audit log: {}", path.display());
    }
    if !has_any_auth {
        eprintln!(
            "warning: neither UL_REGISTRY_TOKEN nor UL_REGISTRY_TOKENS_FILE is set — publishing and yanking are disabled"
        );
    }

    serve_listener_with_shutdown(listener, state, None, &SHUTDOWN_REQUESTED);
    println!("u-registry shut down cleanly");
}

#[cfg(test)]
fn serve_listener(
    listener: TcpListener,
    state: Arc<Mutex<RegistryState>>,
    max_requests: Option<usize>,
) {
    let shutdown = AtomicBool::new(false);
    serve_listener_with_shutdown(listener, state, max_requests, &shutdown);
}

fn serve_listener_with_shutdown(
    listener: TcpListener,
    state: Arc<Mutex<RegistryState>>,
    max_requests: Option<usize>,
    shutdown: &AtomicBool,
) {
    if max_requests == Some(0) {
        return;
    }
    if let Err(e) = listener.set_nonblocking(true) {
        eprintln!("warning: could not set non-blocking listener: {}", e);
    }
    let active_conns = Arc::new(AtomicUsize::new(0));
    let mut handled: usize = 0;
    let mut handles: Vec<thread::JoinHandle<()>> = Vec::new();

    loop {
        if shutdown.load(Ordering::SeqCst) {
            break;
        }
        match listener.accept() {
            Ok((mut stream, peer_addr)) => {
                let _ = stream.set_nonblocking(false);
                let prev = active_conns.fetch_add(1, Ordering::SeqCst);
                if prev >= MAX_ACTIVE_CONNS {
                    active_conns.fetch_sub(1, Ordering::SeqCst);
                    let _ = respond_error(&mut stream, 503, "Too many concurrent connections");
                    continue;
                }
                let client_ip = peer_addr.ip().to_string();
                let st = Arc::clone(&state);
                let conns = Arc::clone(&active_conns);
                let handle = thread::spawn(move || {
                    let _ = handle_connection(stream, &st, &client_ip);
                    conns.fetch_sub(1, Ordering::SeqCst);
                });
                if let Some(limit) = max_requests {
                    handles.push(handle);
                    handled += 1;
                    if handled >= limit {
                        break;
                    }
                }
            }
            Err(ref e) if e.kind() == io::ErrorKind::WouldBlock => {
                thread::sleep(ACCEPT_POLL_INTERVAL);
            }
            Err(e) => {
                eprintln!("Accept error: {}", e);
                thread::sleep(ACCEPT_POLL_INTERVAL);
            }
        }
    }

    if max_requests.is_some() {
        for h in handles {
            let _ = h.join();
        }
    } else {
        let deadline = Instant::now() + SHUTDOWN_DRAIN_TIMEOUT;
        while active_conns.load(Ordering::SeqCst) > 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
    }
}

fn lock_state(state: &Arc<Mutex<RegistryState>>) -> MutexGuard<'_, RegistryState> {
    state.lock().unwrap_or_else(|e| e.into_inner())
}

struct Request {
    method: String,
    path: String,
    authorization: Option<String>,
    body: Vec<u8>,
}

enum ReadRequestErr {
    EmptyOrMalformed,
    PayloadTooLarge,
}

fn handle_connection(
    mut stream: TcpStream,
    state: &Arc<Mutex<RegistryState>>,
    client_ip: &str,
) -> std::io::Result<()> {
    let timeout = Duration::from_secs(10);
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let (rate_limiter, audit) = {
        let guard = lock_state(state);
        (Arc::clone(&guard.rate_limiter), Arc::clone(&guard.audit))
    };
    if let Err(retry_after) = rate_limiter.check(client_ip) {
        let retry_header = retry_after.to_string();
        let res = respond_error_with_headers(
            &mut stream,
            429,
            "Too many requests: rate limit exceeded",
            &[("Retry-After", &retry_header)],
        );
        // Half-close and drain unread request bytes so Windows clients receive the 429
        // cleanly instead of hitting TCP RST when the socket closes.
        let _ = stream.shutdown(std::net::Shutdown::Write);
        let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
        let mut drain = [0u8; 4096];
        let _ = stream.read(&mut drain);
        return res;
    }

    let req = match read_request(&mut stream) {
        Ok(r) => r,
        Err(ReadRequestErr::PayloadTooLarge) => {
            return respond_error(&mut stream, 413, "Payload exceeds 8 MiB limit");
        }
        Err(ReadRequestErr::EmptyOrMalformed) => return Ok(()),
    };

    let (raw_path, query) = match req.path.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (req.path.as_str(), None),
    };
    let segments: Vec<&str> = raw_path.trim_matches('/').split('/').collect();

    match (req.method.as_str(), segments.as_slice()) {
        ("GET", ["health"]) => {
            let count = lock_state(state).index.len();
            respond_serialize(
                &mut stream,
                200,
                &serde_json::json!({ "status": "ok", "packages": count }),
            )
        }
        ("GET", ["api", "v1", "packages"]) => {
            let packages: Vec<PackageEntry> = lock_state(state).index.values().cloned().collect();
            respond_serialize(&mut stream, 200, &packages)
        }
        ("GET", ["api", "v1", "search"]) => {
            let q = extract_query_param(query, "q").unwrap_or_default();
            let q_lower = q.to_lowercase();
            let matches: Vec<PackageEntry> = lock_state(state)
                .index
                .values()
                .filter(|entry| {
                    if q_lower.is_empty() {
                        return true;
                    }
                    entry.name.to_lowercase().contains(&q_lower)
                        || entry
                            .description
                            .as_deref()
                            .map(|d| d.to_lowercase().contains(&q_lower))
                            .unwrap_or(false)
                        || entry
                            .keywords
                            .iter()
                            .any(|kw| kw.to_lowercase().contains(&q_lower))
                })
                .cloned()
                .collect();
            respond_serialize(&mut stream, 200, &matches)
        }
        ("GET", ["api", "v1", "packages", name]) => {
            if validate_package_name(name).is_err() {
                return respond_error(&mut stream, 400, "Invalid package name");
            }
            let entry = lock_state(state).index.get(*name).cloned();
            match entry {
                Some(meta) => respond_serialize(&mut stream, 200, &meta),
                None => respond_error(&mut stream, 404, "Package not found"),
            }
        }
        ("GET", ["api", "v1", "packages", name, version]) => {
            if validate_package_name(name).is_err() || !is_valid_semver(version) {
                return respond_error(&mut stream, 400, "Invalid package name or version");
            }
            let file = lock_state(state)
                .data_dir
                .join(name)
                .join(format!("{}.json", version));
            match fs::read_to_string(&file) {
                Ok(body) => respond_raw(&mut stream, 200, "application/json", body.as_bytes()),
                Err(_) => respond_error(&mut stream, 404, "Version not found"),
            }
        }
        ("POST", ["api", "v1", "packages", name, version, op @ ("yank" | "unyank")]) => {
            let target_yanked = *op == "yank";
            let action = *op;
            let actor = {
                let guard = lock_state(state);
                authorize_request(
                    &guard,
                    req.authorization.as_deref(),
                    TokenScope::Yank,
                    name,
                )
            };
            let actor = match actor {
                Ok(a) => a,
                Err(AuthError::Unauthorized) => {
                    audit.log("auth_failure", "anonymous", name, version, 401, client_ip);
                    return respond_error(
                        &mut stream,
                        401,
                        "Unauthorized: valid Bearer token required",
                    );
                }
                Err(AuthError::Forbidden { actor }) => {
                    audit.log("auth_failure", &actor, name, version, 403, client_ip);
                    return respond_error(
                        &mut stream,
                        403,
                        "Forbidden: token lacks required scope or package permission",
                    );
                }
            };
            if validate_package_name(name).is_err() || !is_valid_semver(version) {
                audit.log(action, &actor, name, version, 400, client_ip);
                return respond_error(&mut stream, 400, "Invalid package name or version");
            }
            let outcome = {
                let mut guard = lock_state(state);
                let file = guard
                    .data_dir
                    .join(name)
                    .join(format!("{}.json", version));
                if !file.exists() {
                    Err((404u16, "Version not found".to_string()))
                } else {
                    match fs::read_to_string(&file) {
                        Err(e) => Err((500u16, format!("Read error: {}", e))),
                        Ok(raw) => match serde_json::from_str::<PackageBundle>(&raw) {
                            Err(e) => Err((500u16, format!("Corrupt bundle JSON: {}", e))),
                            Ok(mut bundle) => {
                                bundle.yanked = target_yanked;
                                match serde_json::to_vec_pretty(&bundle) {
                                    Err(e) => Err((500u16, format!("Serialize error: {}", e))),
                                    Ok(data) => match write_file_atomic(&file, &data) {
                                        Err(e) => Err((500u16, format!("Write error: {}", e))),
                                        Ok(()) => {
                                            let data_dir = guard.data_dir.clone();
                                            if let Some(entry) = guard.index.get_mut(*name) {
                                                if target_yanked {
                                                    if !entry
                                                        .yanked_versions
                                                        .iter()
                                                        .any(|v| v.as_str() == *version)
                                                    {
                                                        entry
                                                            .yanked_versions
                                                            .push((*version).to_string());
                                                    }
                                                } else {
                                                    entry
                                                        .yanked_versions
                                                        .retain(|v| v.as_str() != *version);
                                                }
                                                refresh_entry_metadata(&data_dir, entry);
                                            }
                                            Ok(())
                                        }
                                    },
                                }
                            }
                        },
                    }
                }
            };
            match outcome {
                Ok(()) => {
                    audit.log(action, &actor, name, version, 200, client_ip);
                    let status_text = if target_yanked {
                        format!("yanked {} {}", name, version)
                    } else {
                        format!("unyanked {} {}", name, version)
                    };
                    respond_serialize(
                        &mut stream,
                        200,
                        &serde_json::json!({
                            "status": status_text,
                            "yanked": target_yanked
                        }),
                    )
                }
                Err((code, msg)) => {
                    audit.log(action, &actor, name, version, code, client_ip);
                    respond_error(&mut stream, code, &msg)
                }
            }
        }
        ("PUT", ["api", "v1", "packages", name, version])
        | ("POST", ["api", "v1", "packages", name, version]) => {
            let actor = {
                let guard = lock_state(state);
                authorize_request(
                    &guard,
                    req.authorization.as_deref(),
                    TokenScope::Publish,
                    name,
                )
            };
            let actor = match actor {
                Ok(a) => a,
                Err(AuthError::Unauthorized) => {
                    audit.log("auth_failure", "anonymous", name, version, 401, client_ip);
                    return respond_error(
                        &mut stream,
                        401,
                        "Unauthorized: valid Bearer token required",
                    );
                }
                Err(AuthError::Forbidden { actor }) => {
                    audit.log("auth_failure", &actor, name, version, 403, client_ip);
                    return respond_error(
                        &mut stream,
                        403,
                        "Forbidden: token lacks required scope or package permission",
                    );
                }
            };
            if validate_package_name(name).is_err() || !is_valid_semver(version) {
                audit.log("publish", &actor, name, version, 400, client_ip);
                return respond_error(&mut stream, 400, "Invalid package name or version");
            }
            let mut bundle: PackageBundle = match serde_json::from_slice(&req.body) {
                Ok(b) => b,
                Err(e) => {
                    audit.log("publish", &actor, name, version, 400, client_ip);
                    return respond_error(&mut stream, 400, &format!("Invalid bundle: {}", e));
                }
            };
            if bundle.name != *name || bundle.version != *version {
                audit.log("publish", &actor, name, version, 400, client_ip);
                return respond_error(&mut stream, 400, "Bundle name/version does not match URL");
            }

            // Newly published versions cannot start yanked
            bundle.yanked = false;

            // Validate every relative path in bundle.files against path traversal
            let dummy_root = Path::new("pkg");
            for rel in bundle.files.keys() {
                if let Err(e) = safe_join_relative(dummy_root, rel) {
                    audit.log("publish", &actor, name, version, 400, client_ip);
                    return respond_error(&mut stream, 400, &e);
                }
            }

            // Compute and verify SHA-256 digest
            let computed = compute_bundle_sha256(&bundle.manifest, &bundle.files);
            if let Some(provided) = &bundle.sha256 {
                if !constant_time_eq(provided.as_bytes(), computed.as_bytes()) {
                    audit.log("publish", &actor, name, version, 400, client_ip);
                    return respond_error(&mut stream, 400, "Bundle SHA-256 mismatch");
                }
            } else {
                bundle.sha256 = Some(computed);
            }

            let (description, keywords) = parse_manifest_metadata(&bundle.manifest);
            let data = match serde_json::to_vec_pretty(&bundle) {
                Ok(d) => d,
                Err(e) => {
                    audit.log("publish", &actor, name, version, 500, client_ip);
                    return respond_error(&mut stream, 500, &format!("Serialize error: {}", e));
                }
            };

            let publish_err: Option<(u16, String)> = {
                let mut guard = lock_state(state);
                let dir = guard.data_dir.join(name);
                if let Err(e) = fs::create_dir_all(&dir) {
                    Some((500, format!("Storage error: {}", e)))
                } else {
                    let file = dir.join(format!("{}.json", version));
                    if file.exists() {
                        Some((
                            409,
                            "Version already published (published versions are immutable)"
                                .to_string(),
                        ))
                    } else if let Err(e) = write_file_atomic(&file, &data) {
                        Some((500, format!("Write error: {}", e)))
                    } else {
                        let entry = guard
                            .index
                            .entry((*name).to_string())
                            .or_insert_with(|| PackageEntry {
                                name: (*name).to_string(),
                                versions: Vec::new(),
                                latest: None,
                                description: None,
                                keywords: Vec::new(),
                                yanked_versions: Vec::new(),
                            });
                        if !entry.versions.iter().any(|v| v.as_str() == *version) {
                            entry.versions.push((*version).to_string());
                        }
                        entry.versions.sort_by(|a, b| version_cmp(a, b));
                        entry.latest = entry
                            .versions
                            .iter()
                            .rev()
                            .find(|v| !entry.yanked_versions.iter().any(|y| y == *v))
                            .cloned();
                        let is_latest = entry.latest.as_deref() == Some(*version);
                        if is_latest {
                            if description.is_some() {
                                entry.description = description;
                            }
                            if !keywords.is_empty() {
                                entry.keywords = keywords;
                            }
                        } else {
                            if entry.description.is_none() && description.is_some() {
                                entry.description = description;
                            }
                            if entry.keywords.is_empty() && !keywords.is_empty() {
                                entry.keywords = keywords;
                            }
                        }
                        None
                    }
                }
            };
            if let Some((code, msg)) = publish_err {
                audit.log("publish", &actor, name, version, code, client_ip);
                return respond_error(&mut stream, code, &msg);
            }

            audit.log("publish", &actor, name, version, 201, client_ip);
            println!("Published {} {}", name, version);
            respond_serialize(
                &mut stream,
                201,
                &serde_json::json!({ "status": format!("published {} {}", name, version) }),
            )
        }
        _ => respond_error(&mut stream, 404, "Not found"),
    }
}

fn authorize_request(
    state: &RegistryState,
    header: Option<&str>,
    required_scope: TokenScope,
    package_name: &str,
) -> Result<String, AuthError> {
    if !state.has_any_auth() {
        return Err(AuthError::Unauthorized);
    }
    let provided = match header.and_then(|h| h.strip_prefix("Bearer ")) {
        Some(tok) => {
            let trimmed = tok.trim();
            if trimmed.is_empty() {
                return Err(AuthError::Unauthorized);
            }
            trimmed
        }
        None => return Err(AuthError::Unauthorized),
    };
    let provided_hash = sha256_hex(provided.as_bytes());

    // Constant-time scan across all scoped tokens (no early exit on hash match)
    let mut matched_user: Option<String> = None;
    let mut authorized = false;
    for entry in &state.scoped_tokens {
        if constant_time_eq(entry.token_sha256.as_bytes(), provided_hash.as_bytes()) {
            let scope_ok = entry.scopes.contains(&TokenScope::Admin)
                || entry.scopes.contains(&required_scope);
            let pkg_ok = entry
                .packages
                .iter()
                .any(|pat| package_pattern_matches(pat, package_name));
            if scope_ok && pkg_ok {
                authorized = true;
                matched_user = Some(entry.user.clone());
            } else if !authorized && matched_user.is_none() {
                matched_user = Some(entry.user.clone());
            }
        }
    }
    if authorized {
        return Ok(matched_user.unwrap_or_else(|| "scoped-token".to_string()));
    }

    // Legacy UL_REGISTRY_TOKEN grants full scopes on all packages
    if let Some(expected) = &state.auth_token {
        if !expected.is_empty() {
            let expected_hash = sha256_hex(expected.as_bytes());
            if constant_time_eq(expected_hash.as_bytes(), provided_hash.as_bytes()) {
                return Ok("legacy-token".to_string());
            }
        }
    }

    if let Some(actor) = matched_user {
        Err(AuthError::Forbidden { actor })
    } else {
        Err(AuthError::Unauthorized)
    }
}

#[cfg(test)]
fn is_authorized(state: &RegistryState, header: Option<&str>) -> bool {
    let provided = match header.and_then(|h| h.strip_prefix("Bearer ")) {
        Some(tok) if !tok.trim().is_empty() => tok.trim(),
        _ => return false,
    };
    let provided_hash = sha256_hex(provided.as_bytes());
    let mut matched = false;
    for entry in &state.scoped_tokens {
        if constant_time_eq(entry.token_sha256.as_bytes(), provided_hash.as_bytes()) {
            matched = true;
        }
    }
    if let Some(expected) = &state.auth_token {
        if !expected.is_empty() {
            let expected_hash = sha256_hex(expected.as_bytes());
            if constant_time_eq(expected_hash.as_bytes(), provided_hash.as_bytes()) {
                matched = true;
            }
        }
    }
    matched
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn read_request(stream: &mut TcpStream) -> Result<Request, ReadRequestErr> {
    let cloned = stream
        .try_clone()
        .map_err(|_| ReadRequestErr::EmptyOrMalformed)?;
    let mut reader = BufReader::new(cloned);

    let mut request_line = String::new();
    let n = reader
        .read_line(&mut request_line)
        .map_err(|_| ReadRequestErr::EmptyOrMalformed)?;
    if n == 0 || request_line.len() > 8192 {
        return Err(ReadRequestErr::EmptyOrMalformed);
    }
    let mut parts = request_line.split_whitespace();
    let method = parts
        .next()
        .ok_or(ReadRequestErr::EmptyOrMalformed)?
        .to_string();
    let path = parts
        .next()
        .ok_or(ReadRequestErr::EmptyOrMalformed)?
        .to_string();

    let mut content_length: usize = 0;
    let mut authorization: Option<String> = None;
    let mut header_count = 0usize;
    loop {
        header_count += 1;
        if header_count > 128 {
            return Err(ReadRequestErr::EmptyOrMalformed);
        }
        let mut line = String::new();
        let n = reader
            .read_line(&mut line)
            .map_err(|_| ReadRequestErr::EmptyOrMalformed)?;
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim();
            if key == "content-length" {
                content_length = val
                    .parse()
                    .map_err(|_| ReadRequestErr::EmptyOrMalformed)?;
                if content_length > MAX_BODY_BYTES {
                    return Err(ReadRequestErr::PayloadTooLarge);
                }
            } else if key == "authorization" {
                authorization = Some(val.to_string());
            }
        }
    }

    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        reader
            .read_exact(&mut body)
            .map_err(|_| ReadRequestErr::EmptyOrMalformed)?;
    }

    Ok(Request {
        method,
        path,
        authorization,
        body,
    })
}

fn parse_semver(v: &str) -> Option<(u64, u64, u64, bool, String)> {
    if v.is_empty() || v.contains('/') || v.contains('\\') || v.contains("..") {
        return None;
    }
    let (core, pre) = match v.split_once('-') {
        Some((c, p)) => {
            if p.is_empty() {
                return None;
            }
            for ident in p.split('.') {
                if ident.is_empty()
                    || !ident
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                {
                    return None;
                }
            }
            (c, p.to_string())
        }
        None => (v, String::new()),
    };

    let mut parts = core.split('.');
    let parse_num = |s: &str| -> Option<u64> {
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        s.parse::<u64>().ok()
    };
    let major = parse_num(parts.next()?)?;
    let minor = parse_num(parts.next()?)?;
    let patch = parse_num(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    let pre_is_empty = pre.is_empty();
    Some((major, minor, patch, pre_is_empty, pre))
}

fn is_valid_semver(v: &str) -> bool {
    parse_semver(v).is_some()
}

fn compare_prerelease(a: &str, b: &str) -> std::cmp::Ordering {
    let mut ia = a.split('.');
    let mut ib = b.split('.');
    loop {
        match (ia.next(), ib.next()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (Some(pa), Some(pb)) => {
                let ord = match (pa.parse::<u64>(), pb.parse::<u64>()) {
                    (Ok(na), Ok(nb)) => na.cmp(&nb),
                    (Ok(_), Err(_)) => std::cmp::Ordering::Less,
                    (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
                    (Err(_), Err(_)) => pa.cmp(pb),
                };
                if ord != std::cmp::Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

fn version_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    match (parse_semver(a), parse_semver(b)) {
        (Some((ma, mia, pa, ea, prea)), Some((mb, mib, pb, eb, preb))) => (ma, mia, pa, ea)
            .cmp(&(mb, mib, pb, eb))
            .then_with(|| compare_prerelease(&prea, &preb)),
        (Some(_), None) => std::cmp::Ordering::Greater,
        (None, Some(_)) => std::cmp::Ordering::Less,
        (None, None) => a.cmp(b),
    }
}

fn extract_query_param(query: Option<&str>, key: &str) -> Option<String> {
    let q = query?;
    for pair in q.split('&') {
        let (k, v) = match pair.split_once('=') {
            Some((k, v)) => (k, v),
            None => (pair, ""),
        };
        if k == key {
            return Some(url_decode(v));
        }
    }
    None
}

fn url_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Safely extract `description` and `keywords` from a `ul.toml` manifest's `[package]` section
/// without requiring external TOML parser dependencies.
fn parse_manifest_metadata(manifest: &str) -> (Option<String>, Vec<String>) {
    let mut description: Option<String> = None;
    let mut keywords: Vec<String> = Vec::new();
    let mut in_package_section = true;

    let mut lines = manifest.lines();
    while let Some(raw_line) = lines.next() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') {
            let header = trimmed.split('#').next().unwrap_or("").trim();
            if header.ends_with(']') {
                in_package_section = header == "[package]";
                continue;
            }
        }
        if !in_package_section {
            continue;
        }
        let Some((raw_key, raw_val)) = trimmed.split_once('=') else {
            continue;
        };
        let key = raw_key.trim();
        let val = raw_val.trim();
        if key == "description" {
            if let Some((desc, _)) = parse_toml_string(val) {
                if !desc.is_empty() {
                    description = Some(desc);
                }
            }
        } else if key == "keywords" && val.starts_with('[') {
            let mut buf = val.to_string();
            while !has_unquoted_closing_bracket(&buf) {
                match lines.next() {
                    Some(next_line) => {
                        buf.push('\n');
                        buf.push_str(next_line);
                    }
                    None => break,
                }
            }
            keywords = parse_toml_string_array(&buf);
        }
    }

    (description, keywords)
}

fn parse_toml_string(input: &str) -> Option<(String, &str)> {
    let mut chars = input.char_indices();
    let (_, quote) = chars.next()?;
    if quote == '"' {
        let mut out = String::new();
        let mut escaped = false;
        for (idx, ch) in chars {
            if escaped {
                match ch {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    'n' => out.push('\n'),
                    'r' => out.push('\r'),
                    't' => out.push('\t'),
                    other => out.push(other),
                }
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                return Some((out, &input[idx + 1..]));
            } else {
                out.push(ch);
            }
        }
        None
    } else if quote == '\'' {
        for (idx, ch) in chars {
            if ch == '\'' {
                return Some((input[1..idx].to_string(), &input[idx + 1..]));
            }
        }
        None
    } else {
        None
    }
}

fn has_unquoted_closing_bracket(s: &str) -> bool {
    let mut in_double = false;
    let mut in_single = false;
    let mut in_comment = false;
    let mut escaped = false;
    for ch in s.chars() {
        if in_comment {
            if ch == '\n' {
                in_comment = false;
            }
            continue;
        }
        if in_double {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
        } else if in_single {
            if ch == '\'' {
                in_single = false;
            }
        } else {
            match ch {
                '"' => in_double = true,
                '\'' => in_single = true,
                '#' => in_comment = true,
                ']' => return true,
                _ => {}
            }
        }
    }
    false
}

fn parse_toml_string_array(input: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut rest = match input.trim_start().strip_prefix('[') {
        Some(r) => r,
        None => return result,
    };

    while !rest.is_empty() {
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        let first = rest.as_bytes()[0];
        if first == b']' {
            break;
        } else if first == b',' {
            rest = &rest[1..];
        } else if first == b'#' {
            match rest.find('\n') {
                Some(nl) => rest = &rest[nl + 1..],
                None => break,
            }
        } else if first == b'"' || first == b'\'' {
            match parse_toml_string(rest) {
                Some((s, next)) => {
                    if !s.is_empty() {
                        result.push(s);
                    }
                    rest = next;
                }
                None => break,
            }
        } else {
            let ch_len = rest.chars().next().map(|c| c.len_utf8()).unwrap_or(1);
            rest = &rest[ch_len..];
        }
    }

    result
}

fn respond_error(stream: &mut TcpStream, code: u16, msg: &str) -> std::io::Result<()> {
    respond_serialize(stream, code, &serde_json::json!({ "error": msg }))
}

fn respond_error_with_headers(
    stream: &mut TcpStream,
    code: u16,
    msg: &str,
    extra_headers: &[(&str, &str)],
) -> std::io::Result<()> {
    let body = serde_json::to_vec(&serde_json::json!({ "error": msg }))
        .unwrap_or_else(|_| b"{\"error\":\"Serialization error\"}".to_vec());
    respond_raw_with_headers(stream, code, "application/json", extra_headers, &body)
}

fn respond_serialize<T: Serialize>(
    stream: &mut TcpStream,
    code: u16,
    value: &T,
) -> std::io::Result<()> {
    let body = serde_json::to_vec(value)
        .unwrap_or_else(|_| b"{\"error\":\"Serialization error\"}".to_vec());
    respond_raw(stream, code, "application/json", &body)
}

fn respond_raw(
    stream: &mut TcpStream,
    code: u16,
    content_type: &str,
    body: &[u8],
) -> std::io::Result<()> {
    respond_raw_with_headers(stream, code, content_type, &[], body)
}

fn respond_raw_with_headers(
    stream: &mut TcpStream,
    code: u16,
    content_type: &str,
    extra_headers: &[(&str, &str)],
    body: &[u8],
) -> std::io::Result<()> {
    let reason = match code {
        200 => "OK",
        201 => "Created",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "OK",
    };
    let mut header = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\n",
        code,
        reason,
        content_type,
        body.len()
    );
    for (k, v) in extra_headers {
        header.push_str(k);
        header.push_str(": ");
        header.push_str(v);
        header.push_str("\r\n");
    }
    header.push_str("Connection: close\r\n\r\n");
    stream.write_all(header.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::SocketAddr;

    struct TempDirGuard(PathBuf);

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn make_temp_dir(prefix: &str) -> TempDirGuard {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let id = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "u-registry-{}-{}-{}",
            prefix,
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        TempDirGuard(dir)
    }

    fn send_http_request(
        addr: SocketAddr,
        method: &str,
        path: &str,
        auth: Option<&str>,
        body: Option<&[u8]>,
    ) -> (u16, String) {
        let mut stream = TcpStream::connect(addr).expect("connect to test registry");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("set read timeout");
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .expect("set write timeout");

        let payload = body.unwrap_or(&[]);
        let mut req = format!(
            "{} {} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {}\r\nConnection: close\r\n",
            method,
            path,
            payload.len()
        );
        if let Some(token) = auth {
            req.push_str(&format!("Authorization: {}\r\n", token));
        }
        if body.is_some() {
            req.push_str("Content-Type: application/json\r\n");
        }
        req.push_str("\r\n");

        stream.write_all(req.as_bytes()).expect("write headers");
        if !payload.is_empty() {
            stream.write_all(payload).expect("write body");
        }
        stream.flush().expect("flush request");

        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).expect("read response");
        let text = String::from_utf8_lossy(&raw).into_owned();
        let (headers, resp_body) = text
            .split_once("\r\n\r\n")
            .expect("valid HTTP response with header separator");
        let status_line = headers.lines().next().expect("status line");
        let status: u16 = status_line
            .split_whitespace()
            .nth(1)
            .expect("status code")
            .parse()
            .expect("numeric status code");
        (status, resp_body.to_string())
    }

    fn make_bundle(name: &str, version: &str, manifest: &str, main_src: &str) -> (Vec<u8>, String) {
        let mut files = HashMap::new();
        files.insert("src/main.ul".to_string(), main_src.to_string());
        let sha256 = compute_bundle_sha256(manifest, &files);
        let bundle = PackageBundle {
            name: name.to_string(),
            version: version.to_string(),
            manifest: manifest.to_string(),
            files,
            sha256: Some(sha256.clone()),
            yanked: false,
        };
        (
            serde_json::to_vec(&bundle).expect("serialize bundle"),
            sha256,
        )
    }

    fn send_http_request_with_headers(
        addr: SocketAddr,
        method: &str,
        path: &str,
        auth: Option<&str>,
        body: Option<&[u8]>,
    ) -> (u16, String, String) {
        let mut stream = TcpStream::connect(addr).expect("connect to test registry");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("set read timeout");
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .expect("set write timeout");

        let payload = body.unwrap_or(&[]);
        let mut req = format!(
            "{} {} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {}\r\nConnection: close\r\n",
            method,
            path,
            payload.len()
        );
        if let Some(token) = auth {
            req.push_str(&format!("Authorization: {}\r\n", token));
        }
        if body.is_some() {
            req.push_str("Content-Type: application/json\r\n");
        }
        req.push_str("\r\n");

        stream.write_all(req.as_bytes()).expect("write headers");
        if !payload.is_empty() {
            stream.write_all(payload).expect("write body");
        }
        stream.flush().expect("flush request");

        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).expect("read response");
        let text = String::from_utf8_lossy(&raw).into_owned();
        let (headers, resp_body) = text
            .split_once("\r\n\r\n")
            .expect("valid HTTP response with header separator");
        let status_line = headers.lines().next().expect("status line");
        let status: u16 = status_line
            .split_whitespace()
            .nth(1)
            .expect("status code")
            .parse()
            .expect("numeric status code");
        (status, headers.to_string(), resp_body.to_string())
    }

    #[test]
    fn test_auth_and_constant_time_eq() {
        let state = RegistryState::new(PathBuf::from("."), Some("secret-token-123".to_string()));
        assert!(is_authorized(&state, Some("Bearer secret-token-123")));
        assert!(!is_authorized(&state, Some("Bearer wrong-token")));
        assert!(!is_authorized(&state, None));

        let no_auth = RegistryState::new(PathBuf::from("."), None);
        assert!(!is_authorized(&no_auth, Some("Bearer anything")));
    }

    #[test]
    fn test_semver_validation() {
        assert!(is_valid_semver("0.1.0"));
        assert!(is_valid_semver("1.2.3"));
        assert!(is_valid_semver("1.0.0-alpha.1"));
        assert!(!is_valid_semver("../evil"));
        assert!(!is_valid_semver("1.0"));
        assert!(!is_valid_semver("1.0.0-"));
        assert!(!is_valid_semver("+1.0.0"));
    }

    #[test]
    fn test_semver_sorting_and_metadata_parsing() {
        let mut versions = vec![
            "1.2.0".to_string(),
            "1.10.0".to_string(),
            "1.0.0".to_string(),
            "1.0.0-alpha.10".to_string(),
            "1.0.0-alpha.2".to_string(),
            "1.0.0-alpha.1".to_string(),
        ];
        versions.sort_by(|a, b| version_cmp(a, b));
        assert_eq!(
            versions,
            vec![
                "1.0.0-alpha.1",
                "1.0.0-alpha.2",
                "1.0.0-alpha.10",
                "1.0.0",
                "1.2.0",
                "1.10.0",
            ]
        );

        let manifest = r#"
[package]
name = "demo"
version = "1.2.0"
description = "A \"fast\" helper library" # inline comment
keywords = [
    "cli tool", # keyword comment
    "utils",
]

[dependencies]
description = "ignored section"
"#;
        let (desc, keywords) = parse_manifest_metadata(manifest);
        assert_eq!(desc.as_deref(), Some("A \"fast\" helper library"));
        assert_eq!(keywords, vec!["cli tool", "utils"]);
        assert_eq!(url_decode("hello%20world+test"), "hello world test");
    }

    #[test]
    fn test_live_http_registry_end_to_end() {
        let temp = make_temp_dir("e2e");
        let token = "test-registry-secret".to_string();
        let state = Arc::new(Mutex::new(
            RegistryState::load(temp.0.clone(), Some(token.clone())).expect("load state"),
        ));
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
        let addr = listener.local_addr().expect("local addr");

        let server_handle = thread::spawn(move || {
            serve_listener(listener, state, Some(16));
        });

        let valid_auth = format!("Bearer {}", token);
        let demo_manifest_120 = r#"[package]
name = "demo"
version = "1.2.0"
description = "Initial demo library"
keywords = ["demo"]
"#;
        let demo_manifest_1100 = r#"[package]
name = "demo"
version = "1.10.0"
description = "A fast helper library"
keywords = ["cli tool", "utilities"]
"#;
        let alpha_manifest = r#"[package]
name = "alpha"
version = "1.0.0"
description = "Alpha core package"
keywords = ["core"]
"#;

        let (bundle_120, expected_sha_120) = make_bundle(
            "demo",
            "1.2.0",
            demo_manifest_120,
            "fn main() { print(\"demo 1.2.0\"); }\n",
        );
        let (bundle_1100, _) = make_bundle(
            "demo",
            "1.10.0",
            demo_manifest_1100,
            "fn main() { print(\"demo 1.10.0\"); }\n",
        );
        let (bundle_alpha_pre, _) = make_bundle(
            "alpha",
            "1.0.0-alpha.1",
            alpha_manifest,
            "fn main() { print(\"alpha pre\"); }\n",
        );
        let (bundle_alpha_rel, _) = make_bundle(
            "alpha",
            "1.0.0",
            alpha_manifest,
            "fn main() { print(\"alpha rel\"); }\n",
        );

        // 1. GET /health -> 200 with status ok & 0 packages
        let (status, body) = send_http_request(addr, "GET", "/health", None, None);
        assert_eq!(status, 200);
        assert!(body.contains("\"status\":\"ok\""), "body: {}", body);
        let health: serde_json::Value = serde_json::from_str(&body).expect("health json");
        assert_eq!(health["status"], "ok");
        assert_eq!(health["packages"], 0);

        // 2. PUT without Bearer token -> 401
        let (status, _) = send_http_request(
            addr,
            "PUT",
            "/api/v1/packages/demo/1.2.0",
            None,
            Some(&bundle_120),
        );
        assert_eq!(status, 401);

        // 3. PUT with wrong Bearer token -> 401
        let (status, _) = send_http_request(
            addr,
            "PUT",
            "/api/v1/packages/demo/1.2.0",
            Some("Bearer wrong-token"),
            Some(&bundle_120),
        );
        assert_eq!(status, 401);

        // 4. PUT demo 1.2.0 with valid Bearer token -> 201
        let (status, _) = send_http_request(
            addr,
            "PUT",
            "/api/v1/packages/demo/1.2.0",
            Some(&valid_auth),
            Some(&bundle_120),
        );
        assert_eq!(status, 201);

        // 5. PUT demo 1.10.0 with valid Bearer token -> 201
        let (status, _) = send_http_request(
            addr,
            "PUT",
            "/api/v1/packages/demo/1.10.0",
            Some(&valid_auth),
            Some(&bundle_1100),
        );
        assert_eq!(status, 201);

        // 6. Re-publishing demo 1.2.0 -> 409 Conflict
        let (status, _) = send_http_request(
            addr,
            "PUT",
            "/api/v1/packages/demo/1.2.0",
            Some(&valid_auth),
            Some(&bundle_120),
        );
        assert_eq!(status, 409);

        // 7. GET /api/v1/packages/demo -> latest must be 1.10.0 (SemVer > lexicographical)
        let (status, body) = send_http_request(addr, "GET", "/api/v1/packages/demo", None, None);
        assert_eq!(status, 200);
        let demo_meta: PackageEntry = serde_json::from_str(&body).expect("demo meta json");
        assert_eq!(demo_meta.name, "demo");
        assert_eq!(demo_meta.versions, vec!["1.2.0", "1.10.0"]);
        assert_eq!(demo_meta.latest.as_deref(), Some("1.10.0"));
        assert_eq!(
            demo_meta.description.as_deref(),
            Some("A fast helper library")
        );
        assert_eq!(demo_meta.keywords, vec!["cli tool", "utilities"]);

        // 8. GET /api/v1/packages/demo/1.2.0 -> 200 with matching SHA-256 bundle
        let (status, body) =
            send_http_request(addr, "GET", "/api/v1/packages/demo/1.2.0", None, None);
        assert_eq!(status, 200);
        let fetched: PackageBundle = serde_json::from_str(&body).expect("bundle json");
        assert_eq!(fetched.name, "demo");
        assert_eq!(fetched.version, "1.2.0");
        assert_eq!(fetched.sha256.as_deref(), Some(expected_sha_120.as_str()));
        assert_eq!(
            compute_bundle_sha256(&fetched.manifest, &fetched.files),
            expected_sha_120
        );

        // 9. PUT alpha 1.0.0-alpha.1 -> 201
        let (status, _) = send_http_request(
            addr,
            "PUT",
            "/api/v1/packages/alpha/1.0.0-alpha.1",
            Some(&valid_auth),
            Some(&bundle_alpha_pre),
        );
        assert_eq!(status, 201);

        // 10. PUT alpha 1.0.0 -> 201 (release > prerelease)
        let (status, _) = send_http_request(
            addr,
            "PUT",
            "/api/v1/packages/alpha/1.0.0",
            Some(&valid_auth),
            Some(&bundle_alpha_rel),
        );
        assert_eq!(status, 201);

        // 11. GET /api/v1/packages -> lexicographically sorted JSON array
        let (status, body) = send_http_request(addr, "GET", "/api/v1/packages", None, None);
        assert_eq!(status, 200);
        let all_pkgs: Vec<PackageEntry> = serde_json::from_str(&body).expect("packages array");
        assert_eq!(all_pkgs.len(), 2);
        assert_eq!(all_pkgs[0].name, "alpha");
        assert_eq!(all_pkgs[0].versions, vec!["1.0.0-alpha.1", "1.0.0"]);
        assert_eq!(all_pkgs[0].latest.as_deref(), Some("1.0.0"));
        assert_eq!(all_pkgs[1].name, "demo");
        assert_eq!(all_pkgs[1].latest.as_deref(), Some("1.10.0"));

        // 12. GET /api/v1/search?q=demo -> 200 containing "demo"
        let (status, body) =
            send_http_request(addr, "GET", "/api/v1/search?q=demo", None, None);
        assert_eq!(status, 200);
        let results: Vec<PackageEntry> = serde_json::from_str(&body).expect("search json");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].name, "demo");

        // 13. GET /api/v1/search?q=fast%20helper -> matches description (URL %20 decode)
        let (status, body) =
            send_http_request(addr, "GET", "/api/v1/search?q=fast%20helper", None, None);
        assert_eq!(status, 200);
        let results: Vec<PackageEntry> = serde_json::from_str(&body).expect("search desc json");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].name, "demo");

        // 14. GET /api/v1/search?q=cli+tool -> matches keyword (URL + decode)
        let (status, body) =
            send_http_request(addr, "GET", "/api/v1/search?q=cli+tool", None, None);
        assert_eq!(status, 200);
        let results: Vec<PackageEntry> = serde_json::from_str(&body).expect("search kw json");
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].name, "demo");

        // 15. GET /api/v1/search?q= -> empty query returns all packages
        let (status, body) = send_http_request(addr, "GET", "/api/v1/search?q=", None, None);
        assert_eq!(status, 200);
        let results: Vec<PackageEntry> = serde_json::from_str(&body).expect("search all json");
        assert_eq!(results.len(), 2);

        // 16. GET /health -> packages count reflects published packages
        let (status, body) = send_http_request(addr, "GET", "/health", None, None);
        assert_eq!(status, 200);
        let health: serde_json::Value = serde_json::from_str(&body).expect("health json");
        assert_eq!(health["status"], "ok");
        assert_eq!(health["packages"], 2);

        server_handle.join().expect("server thread exited cleanly");

        // Verify disk reload preserves index, SemVer latest, and manifest metadata
        let reloaded = RegistryState::load(temp.0.clone(), None).expect("reload state");
        assert_eq!(reloaded.index.len(), 2);
        assert_eq!(reloaded.index["demo"].latest.as_deref(), Some("1.10.0"));
        assert_eq!(
            reloaded.index["demo"].description.as_deref(),
            Some("A fast helper library")
        );
        assert_eq!(reloaded.index["alpha"].latest.as_deref(), Some("1.0.0"));
    }

    #[test]
    fn test_scoped_tokens_rbac_and_legacy_fallback() {
        let pub_secret = "tok-publish-acme-001";
        let yank_secret = "tok-yank-all-002";
        let admin_secret = "tok-admin-003";
        let legacy_secret = "tok-legacy-004";

        let list_json = serde_json::json!([
            {
                "token_sha256": sha256_hex(pub_secret.as_bytes()).to_ascii_uppercase(),
                "user": "ci-bot",
                "scopes": ["publish"],
                "packages": ["acme-*", "exact-pkg"]
            },
            {
                "token_sha256": sha256_hex(yank_secret.as_bytes()),
                "user": "release-mgr",
                "scopes": ["yank"],
                "packages": ["*"]
            }
        ])
        .to_string();

        let map_json = serde_json::json!({
            "ops-admin": {
                "token_sha256": sha256_hex(admin_secret.as_bytes()),
                "scopes": ["admin"],
                "packages": ["*"]
            }
        })
        .to_string();

        let mut tokens = parse_scoped_tokens(&list_json).expect("parse list format");
        tokens.extend(parse_scoped_tokens(&map_json).expect("parse map format"));

        let mut state = RegistryState::new(PathBuf::from("."), Some(legacy_secret.to_string()));
        state.scoped_tokens = tokens;

        // Scoped publish matches prefix and exact package name
        assert_eq!(
            authorize_request(
                &state,
                Some(&format!("Bearer {}", pub_secret)),
                TokenScope::Publish,
                "acme-core"
            ),
            Ok("ci-bot".to_string())
        );
        assert_eq!(
            authorize_request(
                &state,
                Some(&format!("Bearer {}", pub_secret)),
                TokenScope::Publish,
                "exact-pkg"
            ),
            Ok("ci-bot".to_string())
        );
        // Wrong package prefix -> 403 Forbidden
        assert_eq!(
            authorize_request(
                &state,
                Some(&format!("Bearer {}", pub_secret)),
                TokenScope::Publish,
                "other-pkg"
            ),
            Err(AuthError::Forbidden {
                actor: "ci-bot".to_string()
            })
        );
        // Wrong scope -> 403 Forbidden
        assert_eq!(
            authorize_request(
                &state,
                Some(&format!("Bearer {}", pub_secret)),
                TokenScope::Yank,
                "acme-core"
            ),
            Err(AuthError::Forbidden {
                actor: "ci-bot".to_string()
            })
        );

        // Yank scope allowed on * for yank, rejected for publish
        assert_eq!(
            authorize_request(
                &state,
                Some(&format!("Bearer {}", yank_secret)),
                TokenScope::Yank,
                "any-pkg"
            ),
            Ok("release-mgr".to_string())
        );
        assert_eq!(
            authorize_request(
                &state,
                Some(&format!("Bearer {}", yank_secret)),
                TokenScope::Publish,
                "any-pkg"
            ),
            Err(AuthError::Forbidden {
                actor: "release-mgr".to_string()
            })
        );

        // Admin map entry grants publish, yank, and admin on *
        assert_eq!(
            authorize_request(
                &state,
                Some(&format!("Bearer {}", admin_secret)),
                TokenScope::Publish,
                "anything"
            ),
            Ok("ops-admin".to_string())
        );
        assert_eq!(
            authorize_request(
                &state,
                Some(&format!("Bearer {}", admin_secret)),
                TokenScope::Yank,
                "anything"
            ),
            Ok("ops-admin".to_string())
        );

        // Legacy token fallback grants full scopes on *
        assert_eq!(
            authorize_request(
                &state,
                Some(&format!("Bearer {}", legacy_secret)),
                TokenScope::Publish,
                "legacy-pkg"
            ),
            Ok("legacy-token".to_string())
        );
        assert_eq!(
            authorize_request(
                &state,
                Some(&format!("Bearer {}", legacy_secret)),
                TokenScope::Yank,
                "legacy-pkg"
            ),
            Ok("legacy-token".to_string())
        );

        // Unknown / missing token -> 401 Unauthorized
        assert_eq!(
            authorize_request(
                &state,
                Some("Bearer not-valid"),
                TokenScope::Publish,
                "acme-core"
            ),
            Err(AuthError::Unauthorized)
        );
        assert_eq!(
            authorize_request(&state, None, TokenScope::Publish, "acme-core"),
            Err(AuthError::Unauthorized)
        );

        // Reject invalid scope and bad hash length
        assert!(parse_scoped_tokens(
            r#"[{"token_sha256":"abcd","user":"bad","scopes":["publish"],"packages":["*"]}]"#
        )
        .is_err());
        assert!(parse_scoped_tokens(&format!(
            r#"[{{"token_sha256":"{}","user":"bad","scopes":["super"],"packages":["*"]}}]"#,
            sha256_hex(b"x")
        ))
        .is_err());
    }

    #[test]
    fn test_rate_limiter_window_and_reset() {
        let limiter = RateLimiter::with_window(2, Duration::from_secs(60));
        let t0 = Instant::now();

        assert_eq!(limiter.check_at("10.0.0.1", t0), Ok(()));
        assert_eq!(limiter.check_at("10.0.0.1", t0 + Duration::from_secs(10)), Ok(()));
        let retry = limiter
            .check_at("10.0.0.1", t0 + Duration::from_secs(20))
            .expect_err("third request in window must be rate limited");
        assert!(retry >= 1 && retry <= 60);

        // Independent IP is unaffected
        assert_eq!(limiter.check_at("10.0.0.2", t0 + Duration::from_secs(20)), Ok(()));
        assert_eq!(limiter.bucket_count(), 2);

        // Window reset allows requests again
        assert_eq!(limiter.check_at("10.0.0.1", t0 + Duration::from_secs(61)), Ok(()));

        // Disabled limiter always allows
        let disabled = RateLimiter::with_window(0, Duration::from_secs(60));
        for _ in 0..10 {
            assert_eq!(disabled.check_at("10.0.0.1", t0), Ok(()));
        }

        // HTTP 429 includes Retry-After header
        let temp = make_temp_dir("ratelimit");
        let mut st = RegistryState::load(temp.0.clone(), None).expect("load");
        st.rate_limiter = Arc::new(RateLimiter::with_window(1, Duration::from_secs(60)));
        let state = Arc::new(Mutex::new(st));
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let handle = thread::spawn(move || serve_listener(listener, state, Some(2)));

        let (s1, _, _) = send_http_request_with_headers(addr, "GET", "/health", None, None);
        assert_eq!(s1, 200);
        let (s2, headers2, _) = send_http_request_with_headers(addr, "GET", "/health", None, None);
        assert_eq!(s2, 429);
        assert!(
            headers2.to_ascii_lowercase().contains("retry-after:"),
            "missing Retry-After header: {}",
            headers2
        );
        handle.join().expect("server exited");
    }

    #[test]
    fn test_yank_unyank_persistence_and_audit_log_redaction() {
        let temp = make_temp_dir("yank");
        let pub_secret = "super-secret-publish-token-xyz";
        let yank_secret = "super-secret-yank-token-abc";

        let audit = Arc::new(AuditLogger::buffer());
        let mut st = RegistryState::load(temp.0.clone(), None).expect("load");
        st.scoped_tokens = vec![
            ScopedToken {
                token_sha256: sha256_hex(pub_secret.as_bytes()),
                user: "publisher".to_string(),
                scopes: vec![TokenScope::Publish],
                packages: vec!["lib-*".to_string()],
            },
            ScopedToken {
                token_sha256: sha256_hex(yank_secret.as_bytes()),
                user: "yanker".to_string(),
                scopes: vec![TokenScope::Yank],
                packages: vec!["lib-*".to_string()],
            },
        ];
        st.audit = Arc::clone(&audit);
        let state = Arc::new(Mutex::new(st));

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_srv = Arc::clone(&shutdown);
        let server_handle = thread::spawn(move || {
            serve_listener_with_shutdown(listener, state, None, &shutdown_srv);
        });

        let pub_auth = format!("Bearer {}", pub_secret);
        let yank_auth = format!("Bearer {}", yank_secret);

        let (b1, _) = make_bundle(
            "lib-a",
            "1.0.0",
            "[package]\nname = \"lib-a\"\nversion = \"1.0.0\"\ndescription = \"v1\"\n",
            "fn main() {}\n",
        );
        let (b2, _) = make_bundle(
            "lib-a",
            "2.0.0",
            "[package]\nname = \"lib-a\"\nversion = \"2.0.0\"\ndescription = \"v2\"\n",
            "fn main() {}\n",
        );

        assert_eq!(
            send_http_request(addr, "PUT", "/api/v1/packages/lib-a/1.0.0", Some(&pub_auth), Some(&b1)).0,
            201
        );
        assert_eq!(
            send_http_request(addr, "PUT", "/api/v1/packages/lib-a/2.0.0", Some(&pub_auth), Some(&b2)).0,
            201
        );

        // Publish token cannot yank -> 403
        assert_eq!(
            send_http_request(addr, "POST", "/api/v1/packages/lib-a/2.0.0/yank", Some(&pub_auth), None).0,
            403
        );
        // Invalid token -> 401
        assert_eq!(
            send_http_request(addr, "POST", "/api/v1/packages/lib-a/2.0.0/yank", Some("Bearer wrong-secret-tok"), None).0,
            401
        );

        // Yank 2.0.0 -> 200; latest falls back to 1.0.0
        let (s, body) = send_http_request(
            addr,
            "POST",
            "/api/v1/packages/lib-a/2.0.0/yank",
            Some(&yank_auth),
            None,
        );
        assert_eq!(s, 200);
        let v: serde_json::Value = serde_json::from_str(&body).expect("yank resp");
        assert_eq!(v["yanked"], true);

        let (s, body) = send_http_request(addr, "GET", "/api/v1/packages/lib-a", None, None);
        assert_eq!(s, 200);
        let meta: PackageEntry = serde_json::from_str(&body).expect("meta");
        assert_eq!(meta.latest.as_deref(), Some("1.0.0"));
        assert_eq!(meta.yanked_versions, vec!["2.0.0"]);
        assert_eq!(meta.description.as_deref(), Some("v1"));

        // Exact version download of yanked 2.0.0 still succeeds for ul.lock reproducibility
        let (s, body) = send_http_request(addr, "GET", "/api/v1/packages/lib-a/2.0.0", None, None);
        assert_eq!(s, 200);
        let fetched: PackageBundle = serde_json::from_str(&body).expect("bundle");
        assert!(fetched.yanked);

        // Persistence check on reload while 2.0.0 is yanked
        let reloaded = RegistryState::load(temp.0.clone(), None).expect("reload");
        assert_eq!(reloaded.index["lib-a"].latest.as_deref(), Some("1.0.0"));
        assert_eq!(reloaded.index["lib-a"].yanked_versions, vec!["2.0.0"]);

        // Unyank 2.0.0 -> 200; latest returns to 2.0.0
        let (s, body) = send_http_request(
            addr,
            "POST",
            "/api/v1/packages/lib-a/2.0.0/unyank",
            Some(&yank_auth),
            None,
        );
        assert_eq!(s, 200);
        let v: serde_json::Value = serde_json::from_str(&body).expect("unyank resp");
        assert_eq!(v["yanked"], false);

        let (s, body) = send_http_request(addr, "GET", "/api/v1/packages/lib-a", None, None);
        assert_eq!(s, 200);
        let meta: PackageEntry = serde_json::from_str(&body).expect("meta");
        assert_eq!(meta.latest.as_deref(), Some("2.0.0"));
        assert!(meta.yanked_versions.is_empty());

        // Trigger graceful shutdown flag and verify server exits cleanly
        shutdown.store(true, Ordering::SeqCst);
        server_handle.join().expect("graceful shutdown completed");

        // Verify structured audit records and absence of plaintext tokens
        let entries = audit.entries();
        assert!(entries.len() >= 6, "expected audit entries, got {}", entries.len());
        let mut actions = Vec::new();
        for line in &entries {
            assert!(!line.contains(pub_secret), "plaintext publish token leaked in audit log!");
            assert!(!line.contains(yank_secret), "plaintext yank token leaked in audit log!");
            assert!(!line.contains("wrong-secret-tok"), "plaintext bad token leaked in audit log!");
            let obj: serde_json::Value = serde_json::from_str(line).expect("valid audit json");
            for field in ["ts", "action", "actor", "pkg", "version", "status", "ip"] {
                assert!(obj.get(field).is_some(), "missing field '{}' in {}", field, line);
            }
            actions.push(obj["action"].as_str().unwrap_or("").to_string());
        }
        assert!(actions.contains(&"publish".to_string()));
        assert!(actions.contains(&"yank".to_string()));
        assert!(actions.contains(&"unyank".to_string()));
        assert!(actions.contains(&"auth_failure".to_string()));
    }
}
