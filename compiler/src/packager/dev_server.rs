//! Pure `std::net` HTTP/1.1 static dev server with optional live-rebuild polling.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAX_HEADER_LINES: usize = 128;
const WATCH_POLL_INTERVAL: Duration = Duration::from_millis(600);

#[derive(Debug, Clone)]
pub struct DevServerConfig {
    pub root_dir: PathBuf,
    pub host: String,
    pub port: u16,
    pub watch_entry: Option<PathBuf>,
    pub package_config: Option<super::web::WebPackageConfig>,
}

impl Default for DevServerConfig {
    fn default() -> Self {
        Self {
            root_dir: PathBuf::from("."),
            host: "127.0.0.1".to_string(),
            port: 8080,
            watch_entry: None,
            package_config: None,
        }
    }
}

/// Return the HTTP `Content-Type` header value for a static asset path.
pub fn mime_type_for(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("html") | Some("htm") => "text/html; charset=utf-8",
        Some("js") | Some("mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") | Some("map") => "application/json; charset=utf-8",
        Some("webmanifest") => "application/manifest+json; charset=utf-8",
        Some("wasm") => "application/wasm",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("ico") => "image/x-icon",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_val(bytes[i + 1])?;
            let lo = hex_val(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn has_windows_drive_prefix(segment: &str) -> bool {
    let b = segment.as_bytes();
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

/// Safely resolve a request target path inside `root`.
/// Rejects path traversal (`..`, `%2e%2e`), null bytes, backslashes, and Windows drive prefixes.
pub fn resolve_safe_path(root: &Path, request_path: &str) -> Option<PathBuf> {
    let raw_path = request_path
        .split(['?', '#'])
        .next()
        .unwrap_or("");
    let decoded = percent_decode(raw_path)?;

    if decoded.contains('\0') || decoded.contains('\\') {
        return None;
    }

    let mut rel = PathBuf::new();
    for segment in decoded.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." || has_windows_drive_prefix(segment) {
            return None;
        }
        rel.push(segment);
    }

    let mut candidate = if rel.as_os_str().is_empty() {
        root.join("index.html")
    } else {
        root.join(&rel)
    };

    if candidate.is_dir() {
        candidate = candidate.join("index.html");
    }

    // Double-check against any unexpected path components.
    if candidate.components().any(|c| matches!(c, Component::ParentDir)) {
        return None;
    }

    // Verify resolved path stays inside `root` (canonicalized when possible, lexical otherwise).
    if let (Ok(canon_root), Ok(canon_candidate)) =
        (fs::canonicalize(root), fs::canonicalize(&candidate))
    {
        if !canon_candidate.starts_with(&canon_root) {
            return None;
        }
        return Some(canon_candidate);
    }

    if let Ok(canon_root) = fs::canonicalize(root) {
        // Walk up to the deepest existing ancestor to ensure no symlink escapes `root`.
        let mut probe = candidate.as_path();
        while !probe.exists() {
            match probe.parent() {
                Some(parent) => probe = parent,
                None => return None,
            }
        }
        if let Ok(canon_probe) = fs::canonicalize(probe) {
            if !canon_probe.starts_with(&canon_root) {
                return None;
            }
        }
    }

    let norm_root = lexical_normalize(root);
    let norm_candidate = lexical_normalize(&candidate);
    if !norm_candidate.starts_with(&norm_root) {
        return None;
    }

    Some(candidate)
}

fn file_mtime_millis(path: &Path) -> Option<u64> {
    let meta = fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    let dur = modified.duration_since(UNIX_EPOCH).unwrap_or_default();
    Some(dur.as_millis() as u64)
}

fn max_mtime_in_dir(dir: &Path, max: &mut u64) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name == ".ul_web_build" {
            continue;
        }
        let path = entry.path();
        if let Ok(meta) = entry.metadata() {
            if meta.is_dir() {
                max_mtime_in_dir(&path, max);
            } else if let Ok(modified) = meta.modified() {
                let ms = modified
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis() as u64;
                if ms > *max {
                    *max = ms;
                }
            }
        }
    }
}

fn compute_reload_stamp(root_dir: &Path, watch_entry: Option<&Path>) -> u64 {
    let mut max = 0u64;
    max_mtime_in_dir(root_dir, &mut max);
    if let Some(entry) = watch_entry {
        if let Some(ms) = file_mtime_millis(entry) {
            if ms > max {
                max = ms;
            }
        }
    }
    max
}

fn write_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    extra_headers: &[(&str, &str)],
    body: &[u8],
    head_only: bool,
) {
    let mut header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n",
        body.len()
    );
    for (k, v) in extra_headers {
        header.push_str(k);
        header.push_str(": ");
        header.push_str(v);
        header.push_str("\r\n");
    }
    header.push_str("\r\n");

    let _ = stream.write_all(header.as_bytes());
    if !head_only && !body.is_empty() {
        let _ = stream.write_all(body);
    }
    let _ = stream.flush();
}

fn handle_connection(mut stream: TcpStream, root_dir: &Path, watch_entry: Option<&Path>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));

    let request_line = {
        let mut reader = BufReader::new(&stream);
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        // Drain request headers (bounded to avoid unbounded memory usage).
        let mut count = 0;
        let mut hdr = String::new();
        while count < MAX_HEADER_LINES {
            hdr.clear();
            match reader.read_line(&mut hdr) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if hdr == "\r\n" || hdr == "\n" {
                        break;
                    }
                    count += 1;
                }
            }
        }
        line
    };

    let mut parts = request_line.split_whitespace();
    let (Some(method), Some(target), Some(_version)) =
        (parts.next(), parts.next(), parts.next())
    else {
        write_response(
            &mut stream,
            "400 Bad Request",
            "text/plain; charset=utf-8",
            &[],
            b"400 Bad Request\n",
            false,
        );
        return;
    };

    let head_only = match method {
        "GET" => false,
        "HEAD" => true,
        _ => {
            write_response(
                &mut stream,
                "405 Method Not Allowed",
                "text/plain; charset=utf-8",
                &[("Allow", "GET, HEAD")],
                b"405 Method Not Allowed\n",
                false,
            );
            return;
        }
    };

    let path_only = target.split(['?', '#']).next().unwrap_or("/");
    if path_only == "/__ul_reload" {
        let stamp = compute_reload_stamp(root_dir, watch_entry);
        let body = format!("{{\"stamp\":{stamp}}}");
        write_response(
            &mut stream,
            "200 OK",
            "application/json; charset=utf-8",
            &[],
            body.as_bytes(),
            head_only,
        );
        return;
    }

    let Some(resolved) = resolve_safe_path(root_dir, target) else {
        write_response(
            &mut stream,
            "403 Forbidden",
            "text/plain; charset=utf-8",
            &[],
            b"403 Forbidden\n",
            head_only,
        );
        return;
    };

    if !resolved.is_file() {
        write_response(
            &mut stream,
            "404 Not Found",
            "text/plain; charset=utf-8",
            &[],
            b"404 Not Found\n",
            head_only,
        );
        return;
    }

    match fs::read(&resolved) {
        Ok(bytes) => {
            let mime = mime_type_for(&resolved);
            write_response(&mut stream, "200 OK", mime, &[], &bytes, head_only);
        }
        Err(_) => {
            write_response(
                &mut stream,
                "500 Internal Server Error",
                "text/plain; charset=utf-8",
                &[],
                b"500 Internal Server Error\n",
                head_only,
            );
        }
    }
}

fn spawn_watcher(entry: PathBuf, pkg_cfg: super::web::WebPackageConfig) {
    thread::spawn(move || {
        let mut last_modified: Option<SystemTime> =
            fs::metadata(&entry).and_then(|m| m.modified()).ok();
        loop {
            thread::sleep(WATCH_POLL_INTERVAL);
            let current = fs::metadata(&entry).and_then(|m| m.modified()).ok();
            if current.is_some() && current != last_modified {
                last_modified = current;
                eprintln!("[ul dev] Change detected in {} — rebuilding...", entry.display());
                match super::web::package_web(&pkg_cfg) {
                    Ok(res) => {
                        eprintln!(
                            "[ul dev] Rebuild succeeded: {} ({} bytes)",
                            res.wasm_path.display(),
                            res.wasm_bytes
                        );
                    }
                    Err(err) => {
                        eprintln!("[ul dev] Rebuild failed:\n{err}");
                    }
                }
            }
        }
    });
}

/// Start the blocking HTTP/1.1 static dev server.
pub fn serve(config: DevServerConfig) -> Result<(), String> {
    let listener = TcpListener::bind((config.host.as_str(), config.port)).map_err(|e| {
        format!(
            "Failed to bind dev server on {}:{}: {e}",
            config.host, config.port
        )
    })?;

    let bound_port = listener
        .local_addr()
        .map(|a| a.port())
        .unwrap_or(config.port);
    println!("Serving {} at http://{}:{}/", config.root_dir.display(), config.host, bound_port);

    if let (Some(entry), Some(pkg_cfg)) = (config.watch_entry.clone(), config.package_config.clone())
    {
        spawn_watcher(entry, pkg_cfg);
    }

    let root_dir = config.root_dir;
    let watch_entry = config.watch_entry;

    for incoming in listener.incoming() {
        match incoming {
            Ok(stream) => {
                let root = root_dir.clone();
                let watch = watch_entry.clone();
                thread::spawn(move || {
                    handle_connection(stream, &root, watch.as_deref());
                });
            }
            Err(e) => {
                eprintln!("[ul dev] Connection error: {e}");
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mime_type_for_covers_web_assets() {
        assert_eq!(mime_type_for(Path::new("index.html")), "text/html; charset=utf-8");
        assert_eq!(mime_type_for(Path::new("app.js")), "text/javascript; charset=utf-8");
        assert_eq!(mime_type_for(Path::new("mod.mjs")), "text/javascript; charset=utf-8");
        assert_eq!(mime_type_for(Path::new("style.css")), "text/css; charset=utf-8");
        assert_eq!(mime_type_for(Path::new("data.json")), "application/json; charset=utf-8");
        assert_eq!(
            mime_type_for(Path::new("manifest.webmanifest")),
            "application/manifest+json; charset=utf-8"
        );
        assert_eq!(mime_type_for(Path::new("app.wasm")), "application/wasm");
        assert_eq!(mime_type_for(Path::new("APP.WASM")), "application/wasm");
        assert_eq!(mime_type_for(Path::new("icon.svg")), "image/svg+xml");
        assert_eq!(mime_type_for(Path::new("logo.png")), "image/png");
        assert_eq!(mime_type_for(Path::new("photo.jpg")), "image/jpeg");
        assert_eq!(mime_type_for(Path::new("favicon.ico")), "image/x-icon");
        assert_eq!(mime_type_for(Path::new("robots.txt")), "text/plain; charset=utf-8");
        assert_eq!(mime_type_for(Path::new("app.js.map")), "application/json; charset=utf-8");
        assert_eq!(
            mime_type_for(Path::new("blob.bin")),
            "application/octet-stream"
        );
    }

    #[test]
    fn resolve_safe_path_maps_root_and_strips_query() {
        let root = Path::new("/srv/app");
        assert_eq!(
            resolve_safe_path(root, "/"),
            Some(root.join("index.html"))
        );
        assert_eq!(
            resolve_safe_path(root, "/?v=1#top"),
            Some(root.join("index.html"))
        );
        assert_eq!(
            resolve_safe_path(root, "/app.wasm?t=123"),
            Some(root.join("app.wasm"))
        );
        assert_eq!(
            resolve_safe_path(root, "/assets/u-wasm-glue.js"),
            Some(root.join("assets").join("u-wasm-glue.js"))
        );
    }

    #[test]
    fn resolve_safe_path_rejects_traversal_and_unsafe_paths() {
        let root = Path::new("/srv/app");
        assert_eq!(resolve_safe_path(root, "/../../etc/passwd"), None);
        assert_eq!(resolve_safe_path(root, "/%2e%2e/etc/passwd"), None);
        assert_eq!(resolve_safe_path(root, "/%2E%2E/%2E%2E/secret"), None);
        assert_eq!(resolve_safe_path(root, "/sub/..%2f..%2fetc/passwd"), None);
        assert_eq!(resolve_safe_path(root, "/foo%00bar.wasm"), None);
        assert_eq!(resolve_safe_path(root, "/..\\windows\\win.ini"), None);
        assert_eq!(resolve_safe_path(root, "/C:/Windows/System32"), None);
        assert_eq!(resolve_safe_path(root, "/bad%ZZescape"), None);
    }

    #[test]
    fn resolve_safe_path_maps_directory_to_index_html() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let temp_root = std::env::temp_dir().join(format!("ul_dev_server_test_{stamp}"));
        let sub = temp_root.join("sub");
        fs::create_dir_all(&sub).unwrap();
        let index = sub.join("index.html");
        fs::write(&index, "<h1>ok</h1>").unwrap();

        let resolved = resolve_safe_path(&temp_root, "/sub/");
        assert_eq!(resolved, fs::canonicalize(&index).ok());

        let _ = fs::remove_dir_all(&temp_root);
    }
}
