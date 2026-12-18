//! Hardened U Language Package Registry Server (`u-registry`).
//!
//! Security & integrity guarantees:
//! - Bearer token auth on `PUT`/`POST` (`UL_REGISTRY_TOKEN` or `--token`, constant-time compare)
//! - Immutable versions (`409 Conflict` on overwrite attempts)
//! - Strict package name, semver, and relative file path validation (blocks path traversal)
//! - FIPS 180-4 SHA-256 verification and computation on every published bundle
//! - 8 MiB request body cap (`413 Payload Too Large`), 10s socket timeouts, and bounded concurrency

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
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

struct Config {
    data_dir: PathBuf,
    auth_token: Option<String>,
    active_conns: AtomicUsize,
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut addr = "127.0.0.1:7878".to_string();
    let mut data_dir = PathBuf::from("registry-data");
    let mut auth_token = std::env::var("UL_REGISTRY_TOKEN").ok().filter(|s| !s.is_empty());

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
                println!("u-registry v{} — U Language package registry", env!("CARGO_PKG_VERSION"));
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

    if let Err(e) = fs::create_dir_all(&data_dir) {
        eprintln!("Failed to create data dir {}: {}", data_dir.display(), e);
        std::process::exit(1);
    }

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

    let config = Arc::new(Config {
        data_dir,
        auth_token,
        active_conns: AtomicUsize::new(0),
    });

    for stream in listener.incoming() {
        match stream {
            Ok(mut stream) => {
                let prev = config.active_conns.fetch_add(1, Ordering::SeqCst);
                if prev >= MAX_ACTIVE_CONNS {
                    config.active_conns.fetch_sub(1, Ordering::SeqCst);
                    let _ = respond_error(&mut stream, 503, "Too many concurrent connections");
                    continue;
                }
                let cfg = Arc::clone(&config);
                thread::spawn(move || {
                    let _ = handle_connection(stream, &cfg);
                    cfg.active_conns.fetch_sub(1, Ordering::SeqCst);
                });
            }
            Err(e) => eprintln!("Accept error: {}", e),
        }
    }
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

fn handle_connection(mut stream: TcpStream, cfg: &Config) -> std::io::Result<()> {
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

    let path = req.path.split('?').next().unwrap_or("").to_string();
    let segments: Vec<&str> = path.trim_matches('/').split('/').collect();

    match (req.method.as_str(), segments.as_slice()) {
        ("GET", ["health"]) => respond_json(&mut stream, 200, &json_status("ok")),
        ("GET", ["api", "v1", "packages"]) => match list_packages(cfg) {
            Ok(v) => respond_value(&mut stream, 200, &v),
            Err(e) => respond_error(&mut stream, 500, &e),
        },
        ("GET", ["api", "v1", "packages", name]) => {
            if validate_package_name(name).is_err() {
                return respond_error(&mut stream, 400, "Invalid package name");
            }
            match package_meta(cfg, name) {
                Ok(Some(v)) => respond_value(&mut stream, 200, &v),
                Ok(None) => respond_error(&mut stream, 404, "Package not found"),
                Err(e) => respond_error(&mut stream, 500, &e),
            }
        }
        ("GET", ["api", "v1", "packages", name, version]) => {
            if validate_package_name(name).is_err() || !is_valid_semver(version) {
                return respond_error(&mut stream, 400, "Invalid package name or version");
            }
            let file = cfg.data_dir.join(name).join(format!("{}.json", version));
            match fs::read_to_string(&file) {
                Ok(body) => respond_raw(&mut stream, 200, "application/json", body.as_bytes()),
                Err(_) => respond_error(&mut stream, 404, "Version not found"),
            }
        }
        ("PUT", ["api", "v1", "packages", name, version])
        | ("POST", ["api", "v1", "packages", name, version]) => {
            if !is_authorized(cfg, req.authorization.as_deref()) {
                return respond_error(&mut stream, 401, "Unauthorized: valid Bearer token required");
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

            let dir = cfg.data_dir.join(name);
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
            let data = match serde_json::to_vec_pretty(&bundle) {
                Ok(d) => d,
                Err(e) => return respond_error(&mut stream, 500, &format!("Serialize error: {}", e)),
            };
            if let Err(e) = fs::write(&file, data) {
                return respond_error(&mut stream, 500, &format!("Write error: {}", e));
            }
            println!("Published {} {}", name, version);
            respond_json(
                &mut stream,
                201,
                &json_status(&format!("published {} {}", name, version)),
            )
        }
        _ => respond_error(&mut stream, 404, "Not found"),
    }
}

fn is_authorized(cfg: &Config, header: Option<&str>) -> bool {
    let expected = match &cfg.auth_token {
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
    let cloned = stream.try_clone().map_err(|_| ReadRequestErr::EmptyOrMalformed)?;
    let mut reader = BufReader::new(cloned);

    let mut request_line = String::new();
    let n = reader
        .read_line(&mut request_line)
        .map_err(|_| ReadRequestErr::EmptyOrMalformed)?;
    if n == 0 || request_line.len() > 8192 {
        return Err(ReadRequestErr::EmptyOrMalformed);
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().ok_or(ReadRequestErr::EmptyOrMalformed)?.to_string();
    let path = parts.next().ok_or(ReadRequestErr::EmptyOrMalformed)?.to_string();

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
                content_length = val.parse().map_err(|_| ReadRequestErr::EmptyOrMalformed)?;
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

fn is_valid_semver(v: &str) -> bool {
    let parts: Vec<&str> = v.split('.').collect();
    parts.len() == 3 && parts.iter().all(|p| !p.is_empty() && p.parse::<u32>().is_ok())
}

fn list_packages(cfg: &Config) -> Result<serde_json::Value, String> {
    let mut packages = Vec::new();
    let entries = fs::read_dir(&cfg.data_dir).map_err(|e| e.to_string())?;
    for entry in entries.flatten() {
        if !entry.path().is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if let Ok(Some(meta)) = package_meta(cfg, &name) {
            packages.push(meta);
        }
    }
    Ok(serde_json::json!({ "packages": packages }))
}

fn package_meta(cfg: &Config, name: &str) -> Result<Option<serde_json::Value>, String> {
    let dir = cfg.data_dir.join(name);
    if !dir.is_dir() {
        return Ok(None);
    }
    let mut versions: Vec<String> = Vec::new();
    let entries = fs::read_dir(&dir).map_err(|e| e.to_string())?;
    for entry in entries.flatten() {
        let fname = entry.file_name().to_string_lossy().to_string();
        if let Some(v) = fname.strip_suffix(".json") {
            versions.push(v.to_string());
        }
    }
    if versions.is_empty() {
        return Ok(None);
    }
    versions.sort_by(|a, b| version_cmp(a, b));
    let latest = versions.last().cloned();
    Ok(Some(serde_json::json!({
        "name": name,
        "versions": versions,
        "latest": latest,
    })))
}

fn version_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let pa: Vec<u64> = a.split('.').filter_map(|s| s.parse().ok()).collect();
    let pb: Vec<u64> = b.split('.').filter_map(|s| s.parse().ok()).collect();
    pa.cmp(&pb)
}

fn json_status(msg: &str) -> Vec<u8> {
    serde_json::json!({ "status": msg }).to_string().into_bytes()
}

fn respond_error(stream: &mut TcpStream, code: u16, msg: &str) -> std::io::Result<()> {
    let body = serde_json::json!({ "error": msg }).to_string();
    respond_raw(stream, code, "application/json", body.as_bytes())
}

fn respond_json(stream: &mut TcpStream, code: u16, body: &[u8]) -> std::io::Result<()> {
    respond_raw(stream, code, "application/json", body)
}

fn respond_value(
    stream: &mut TcpStream,
    code: u16,
    value: &serde_json::Value,
) -> std::io::Result<()> {
    let body = value.to_string();
    respond_raw(stream, code, "application/json", body.as_bytes())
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

    #[test]
    fn test_auth_and_constant_time_eq() {
        let cfg = Config {
            data_dir: PathBuf::from("."),
            auth_token: Some("secret-token-123".to_string()),
            active_conns: AtomicUsize::new(0),
        };
        assert!(is_authorized(&cfg, Some("Bearer secret-token-123")));
        assert!(!is_authorized(&cfg, Some("Bearer wrong-token")));
        assert!(!is_authorized(&cfg, None));

        let no_auth = Config {
            data_dir: PathBuf::from("."),
            auth_token: None,
            active_conns: AtomicUsize::new(0),
        };
        assert!(!is_authorized(&no_auth, Some("Bearer anything")));
    }

    #[test]
    fn test_semver_validation() {
        assert!(is_valid_semver("0.1.0"));
        assert!(is_valid_semver("1.2.3"));
        assert!(!is_valid_semver("../evil"));
        assert!(!is_valid_semver("1.0"));
    }
}
