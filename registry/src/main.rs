//! Hardened U Language Package Registry Server (`u-registry`).
//!
//! Security & integrity guarantees:
//! - Bearer token auth on `PUT`/`POST` (`UL_REGISTRY_TOKEN` or `--token`, constant-time compare)
//! - Immutable versions (`409 Conflict` on overwrite attempts)
//! - Strict package name, semver, and relative file path validation (blocks path traversal)
//! - FIPS 180-4 SHA-256 verification and computation on every published bundle
//! - 8 MiB request body cap (`413 Payload Too Large`), 10s socket timeouts, and bounded concurrency

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;
use u_compiler::package_manager::{
    compute_bundle_sha256, safe_join_relative, validate_package_name,
};

const MAX_BODY_BYTES: usize = 8 * 1024 * 1024; // 8 MiB
const MAX_ACTIVE_CONNS: usize = 64;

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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PackageEntry {
    name: String,
    versions: Vec<String>,
    latest: Option<String>,
    description: Option<String>,
    keywords: Vec<String>,
}

struct RegistryState {
    data_dir: PathBuf,
    auth_token: Option<String>,
    index: BTreeMap<String, PackageEntry>,
}

impl RegistryState {
    fn new(data_dir: PathBuf, auth_token: Option<String>) -> Self {
        Self {
            data_dir,
            auth_token,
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
            let pkg_entries = match fs::read_dir(entry.path()) {
                Ok(it) => it,
                Err(_) => continue,
            };
            for ver_entry in pkg_entries.flatten() {
                let fname = ver_entry.file_name().to_string_lossy().to_string();
                if let Some(v) = fname.strip_suffix(".json") {
                    if is_valid_semver(v) {
                        versions.push(v.to_string());
                    }
                }
            }
            if versions.is_empty() {
                continue;
            }
            versions.sort_by(|a, b| version_cmp(a, b));
            let latest = versions.last().cloned();
            let (description, keywords) = latest
                .as_deref()
                .and_then(|v| fs::read_to_string(entry.path().join(format!("{}.json", v))).ok())
                .and_then(|raw| serde_json::from_str::<PackageBundle>(&raw).ok())
                .map(|b| parse_manifest_metadata(&b.manifest))
                .unwrap_or((None, Vec::new()));

            state.index.insert(
                name.clone(),
                PackageEntry {
                    name,
                    versions,
                    latest,
                    description,
                    keywords,
                },
            );
        }
        Ok(state)
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut addr = "127.0.0.1:7878".to_string();
    let mut data_dir = PathBuf::from("registry-data");
    let mut auth_token = std::env::var("UL_REGISTRY_TOKEN")
        .ok()
        .filter(|s| !s.is_empty());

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
            "--help" | "-h" => {
                println!(
                    "u-registry v{} — U Language package registry",
                    env!("CARGO_PKG_VERSION")
                );
                println!("Usage: u-registry [--addr HOST:PORT] [--data-dir DIR] [--token SECRET]");
                return;
            }
            other => {
                eprintln!("Unknown argument: {}", other);
                std::process::exit(2);
            }
        }
        i += 1;
    }

    let state = match RegistryState::load(data_dir.clone(), auth_token.clone()) {
        Ok(s) => Arc::new(Mutex::new(s)),
        Err(e) => {
            eprintln!("{}", e);
            std::process::exit(1);
        }
    };

    let listener = match TcpListener::bind(&addr) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("Failed to bind {}: {}", addr, e);
            std::process::exit(1);
        }
    };

    println!("u-registry listening on http://{}", addr);
    println!("Data directory: {}", data_dir.display());
    if auth_token.is_none() {
        eprintln!("warning: UL_REGISTRY_TOKEN not set — publishing (PUT/POST) is disabled");
    }

    serve_listener(listener, state, None);
}

fn serve_listener(
    listener: TcpListener,
    state: Arc<Mutex<RegistryState>>,
    max_requests: Option<usize>,
) {
    if max_requests == Some(0) {
        return;
    }
    let active_conns = Arc::new(AtomicUsize::new(0));
    let mut handled: usize = 0;
    let mut handles: Vec<thread::JoinHandle<()>> = Vec::new();

    for stream in listener.incoming() {
        match stream {
            Ok(mut stream) => {
                let prev = active_conns.fetch_add(1, Ordering::SeqCst);
                if prev >= MAX_ACTIVE_CONNS {
                    active_conns.fetch_sub(1, Ordering::SeqCst);
                    let _ = respond_error(&mut stream, 503, "Too many concurrent connections");
                    continue;
                }
                let st = Arc::clone(&state);
                let conns = Arc::clone(&active_conns);
                let handle = thread::spawn(move || {
                    let _ = handle_connection(stream, &st);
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
            Err(e) => eprintln!("Accept error: {}", e),
        }
    }

    for h in handles {
        let _ = h.join();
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
) -> std::io::Result<()> {
    let timeout = Duration::from_secs(10);
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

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
        ("PUT", ["api", "v1", "packages", name, version])
        | ("POST", ["api", "v1", "packages", name, version]) => {
            {
                let guard = lock_state(state);
                if !is_authorized(&guard, req.authorization.as_deref()) {
                    return respond_error(
                        &mut stream,
                        401,
                        "Unauthorized: valid Bearer token required",
                    );
                }
            }
            if validate_package_name(name).is_err() || !is_valid_semver(version) {
                return respond_error(&mut stream, 400, "Invalid package name or version");
            }
            let mut bundle: PackageBundle = match serde_json::from_slice(&req.body) {
                Ok(b) => b,
                Err(e) => return respond_error(&mut stream, 400, &format!("Invalid bundle: {}", e)),
            };
            if bundle.name != *name || bundle.version != *version {
                return respond_error(&mut stream, 400, "Bundle name/version does not match URL");
            }

            // Validate every relative path in bundle.files against path traversal
            let dummy_root = Path::new("pkg");
            for rel in bundle.files.keys() {
                if let Err(e) = safe_join_relative(dummy_root, rel) {
                    return respond_error(&mut stream, 400, &e);
                }
            }

            // Compute and verify SHA-256 digest
            let computed = compute_bundle_sha256(&bundle.manifest, &bundle.files);
            if let Some(provided) = &bundle.sha256 {
                if !constant_time_eq(provided.as_bytes(), computed.as_bytes()) {
                    return respond_error(&mut stream, 400, "Bundle SHA-256 mismatch");
                }
            } else {
                bundle.sha256 = Some(computed);
            }

            let (description, keywords) = parse_manifest_metadata(&bundle.manifest);
            let data = match serde_json::to_vec_pretty(&bundle) {
                Ok(d) => d,
                Err(e) => {
                    return respond_error(&mut stream, 500, &format!("Serialize error: {}", e));
                }
            };

            {
                let mut guard = lock_state(state);
                let dir = guard.data_dir.join(name);
                if let Err(e) = fs::create_dir_all(&dir) {
                    return respond_error(&mut stream, 500, &format!("Storage error: {}", e));
                }
                let file = dir.join(format!("{}.json", version));
                if file.exists() {
                    return respond_error(
                        &mut stream,
                        409,
                        "Version already published (published versions are immutable)",
                    );
                }
                if let Err(e) = fs::write(&file, &data) {
                    return respond_error(&mut stream, 500, &format!("Write error: {}", e));
                }

                let entry = guard
                    .index
                    .entry((*name).to_string())
                    .or_insert_with(|| PackageEntry {
                        name: (*name).to_string(),
                        versions: Vec::new(),
                        latest: None,
                        description: None,
                        keywords: Vec::new(),
                    });
                if !entry.versions.iter().any(|v| v.as_str() == *version) {
                    entry.versions.push((*version).to_string());
                }
                entry.versions.sort_by(|a, b| version_cmp(a, b));
                entry.latest = entry.versions.last().cloned();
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
            }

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

fn is_authorized(state: &RegistryState, header: Option<&str>) -> bool {
    let expected = match &state.auth_token {
        Some(t) if !t.is_empty() => t,
        _ => return false,
    };
    let provided = match header.and_then(|h| h.strip_prefix("Bearer ")) {
        Some(tok) => tok.trim(),
        None => return false,
    };
    constant_time_eq(expected.as_bytes(), provided.as_bytes())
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
    let reason = match code {
        200 => "OK",
        201 => "Created",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        409 => "Conflict",
        413 => "Payload Too Large",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "OK",
    };
    let header = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        code,
        reason,
        content_type,
        body.len()
    );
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
        };
        (
            serde_json::to_vec(&bundle).expect("serialize bundle"),
            sha256,
        )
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
}
