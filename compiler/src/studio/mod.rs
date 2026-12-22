//! Phase 6 MVP — U-Lang Studio local loopback server.
//!
//! Serves the embedded Studio UI on `127.0.0.1` only, enforces a per-session
//! CSRF/auth token header (`X-UL-Studio-Token`) on `POST /rpc`, and serves
//! packaged web previews from `<workspace_root>/.ul-studio-preview/`.

pub mod rpc;
pub mod ui;

use crate::ai_assistant::sanitize_child_command;
use crate::packager::dev_server::{mime_type_for, resolve_safe_path};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

const MAX_HEADER_LINES: usize = 128;
const MAX_BODY_BYTES: usize = 4 * 1024 * 1024; // 4 MiB cap to guard against DoS
const TOKEN_HEADER: &str = "x-ul-studio-token";
const TOKEN_PLACEHOLDER: &str = "__UL_STUDIO_TOKEN__";
const PREVIEW_DIR_NAME: &str = ".ul-studio-preview";

/// Configuration for starting the U-Lang Studio loopback server.
#[derive(Debug, Clone)]
pub struct StudioConfig {
    pub workspace_root: PathBuf,
    pub port: u16,
    pub open_window: bool,
}

impl Default for StudioConfig {
    fn default() -> Self {
        Self {
            workspace_root: PathBuf::from("."),
            port: 0,
            open_window: true,
        }
    }
}

/// Start the blocking U-Lang Studio HTTP/1.1 server bound strictly to `127.0.0.1`.
pub fn serve_studio(config: StudioConfig) -> Result<(), String> {
    let workspace_root = fs::canonicalize(&config.workspace_root).unwrap_or_else(|_| {
        if config.workspace_root.as_os_str().is_empty() {
            PathBuf::from(".")
        } else {
            config.workspace_root.clone()
        }
    });
    if !workspace_root.is_dir() {
        return Err(format!(
            "Workspace root is not a directory: {}",
            workspace_root.display()
        ));
    }

    let listener = TcpListener::bind(("127.0.0.1", config.port)).map_err(|e| {
        format!(
            "Failed to bind U-Lang Studio on 127.0.0.1:{}: {e}",
            config.port
        )
    })?;
    let bound_port = listener
        .local_addr()
        .map(|addr| addr.port())
        .unwrap_or(config.port);
    let url = format!("http://127.0.0.1:{bound_port}/");

    let state = Arc::new(rpc::StudioState {
        workspace_root: workspace_root.clone(),
        session_token: rpc::generate_session_token(),
    });

    println!("U-Lang Studio running at {url}");
    println!("Workspace: {}", workspace_root.display());
    println!("Press Ctrl+C to stop.");

    if config.open_window {
        open_studio_window(&url);
    }

    for incoming in listener.incoming() {
        match incoming {
            Ok(stream) => {
                let state = Arc::clone(&state);
                thread::spawn(move || handle_connection(stream, &state));
            }
            Err(e) => {
                eprintln!("[ul studio] Connection error: {e}");
            }
        }
    }

    Ok(())
}

fn spawn_detached(mut cmd: Command) -> bool {
    sanitize_child_command(&mut cmd);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd.spawn().is_ok()
}

fn open_studio_window(url: &str) {
    #[cfg(target_os = "windows")]
    {
        let app_arg = format!("--app={url}");
        let browser_candidates = [
            "msedge",
            r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
            r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
            "chrome",
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
        ];
        for candidate in browser_candidates {
            let mut cmd = Command::new(candidate);
            cmd.arg(&app_arg);
            if spawn_detached(cmd) {
                return;
            }
        }
        let mut fallback = Command::new("cmd");
        fallback.args(["/c", "start", "", url]);
        let _ = spawn_detached(fallback);
    }

    #[cfg(target_os = "macos")]
    {
        let mut cmd = Command::new("open");
        cmd.arg(url);
        let _ = spawn_detached(cmd);
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let app_arg = format!("--app={url}");
        for candidate in ["google-chrome", "chromium", "chromium-browser", "microsoft-edge"] {
            let mut cmd = Command::new(candidate);
            cmd.arg(&app_arg);
            if spawn_detached(cmd) {
                return;
            }
        }
        let mut fallback = Command::new("xdg-open");
        fallback.arg(url);
        let _ = spawn_detached(fallback);
    }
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
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n",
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

fn handle_connection(mut stream: TcpStream, state: &rpc::StudioState) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));

    let mut reader = match stream.try_clone() {
        Ok(s) => BufReader::new(s),
        Err(_) => return,
    };

    let mut request_line = String::new();
    match reader.read_line(&mut request_line) {
        Ok(0) | Err(_) => return,
        Ok(_) => {}
    }

    let mut parts = request_line.split_whitespace();
    let (Some(method), Some(target), Some(_version)) = (parts.next(), parts.next(), parts.next())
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

    let mut content_length: usize = 0;
    let mut provided_token: Option<String> = None;
    let mut header_count = 0usize;
    let mut line = String::new();

    loop {
        if header_count >= MAX_HEADER_LINES {
            write_response(
                &mut stream,
                "431 Request Header Fields Too Large",
                "text/plain; charset=utf-8",
                &[],
                b"431 Request Header Fields Too Large\n",
                false,
            );
            return;
        }
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {
                if line == "\r\n" || line == "\n" {
                    break;
                }
                header_count += 1;
                if let Some((name, value)) = line.split_once(':') {
                    let lower_name = name.trim().to_ascii_lowercase();
                    let val = value.trim();
                    if lower_name == "content-length" {
                        match val.parse::<usize>() {
                            Ok(n) if n <= MAX_BODY_BYTES => content_length = n,
                            Ok(_) => {
                                write_response(
                                    &mut stream,
                                    "413 Payload Too Large",
                                    "application/json; charset=utf-8",
                                    &[],
                                    br#"{"id":null,"ok":false,"error":"Request body exceeds 4 MiB limit"}"#,
                                    false,
                                );
                                return;
                            }
                            Err(_) => {
                                write_response(
                                    &mut stream,
                                    "400 Bad Request",
                                    "text/plain; charset=utf-8",
                                    &[],
                                    b"Invalid Content-Length header\n",
                                    false,
                                );
                                return;
                            }
                        }
                    } else if lower_name == TOKEN_HEADER {
                        provided_token = Some(val.to_string());
                    }
                }
            }
        }
    }

    let path_only = target.split(['?', '#']).next().unwrap_or("/");

    if path_only == "/" {
        if method != "GET" && method != "HEAD" {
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
        let html = ui::studio_index_html().replace(TOKEN_PLACEHOLDER, &state.session_token);
        write_response(
            &mut stream,
            "200 OK",
            "text/html; charset=utf-8",
            &[],
            html.as_bytes(),
            method == "HEAD",
        );
        return;
    }

    if path_only == "/rpc" {
        if method != "POST" {
            write_response(
                &mut stream,
                "405 Method Not Allowed",
                "text/plain; charset=utf-8",
                &[("Allow", "POST")],
                b"405 Method Not Allowed\n",
                false,
            );
            return;
        }
        let authorized = provided_token
            .as_deref()
            .map(|tok| rpc::constant_time_eq(tok, &state.session_token))
            .unwrap_or(false);
        if !authorized {
            write_response(
                &mut stream,
                "403 Forbidden",
                "application/json; charset=utf-8",
                &[],
                br#"{"id":null,"ok":false,"error":"Forbidden: invalid or missing X-UL-Studio-Token"}"#,
                false,
            );
            return;
        }

        let mut body_buf = vec![0u8; content_length];
        if content_length > 0 && reader.read_exact(&mut body_buf).is_err() {
            write_response(
                &mut stream,
                "400 Bad Request",
                "application/json; charset=utf-8",
                &[],
                br#"{"id":null,"ok":false,"error":"Failed to read request body"}"#,
                false,
            );
            return;
        }

        let body_str = match std::str::from_utf8(&body_buf) {
            Ok(s) => s,
            Err(_) => {
                write_response(
                    &mut stream,
                    "400 Bad Request",
                    "application/json; charset=utf-8",
                    &[],
                    br#"{"id":null,"ok":false,"error":"Request body must be valid UTF-8"}"#,
                    false,
                );
                return;
            }
        };

        let response_json = rpc::handle_rpc(state, body_str);
        write_response(
            &mut stream,
            "200 OK",
            "application/json; charset=utf-8",
            &[],
            response_json.as_bytes(),
            false,
        );
        return;
    }

    if path_only == "/preview" || path_only.starts_with("/preview/") {
        if method != "GET" && method != "HEAD" {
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
        let sub_target = target
            .strip_prefix("/preview")
            .unwrap_or("/");
        let sub_target = if sub_target.is_empty() { "/" } else { sub_target };
        let preview_root = state.workspace_root.join(PREVIEW_DIR_NAME);
        serve_preview_file(&mut stream, &preview_root, sub_target, method == "HEAD");
        return;
    }

    write_response(
        &mut stream,
        "404 Not Found",
        "text/plain; charset=utf-8",
        &[],
        b"404 Not Found\n",
        method == "HEAD",
    );
}

fn serve_preview_file(
    stream: &mut TcpStream,
    preview_root: &Path,
    sub_target: &str,
    head_only: bool,
) {
    let Some(resolved) = resolve_safe_path(preview_root, sub_target) else {
        write_response(
            stream,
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
            stream,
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
            write_response(stream, "200 OK", mime, &[], &bytes, head_only);
        }
        Err(_) => {
            write_response(
                stream,
                "500 Internal Server Error",
                "text/plain; charset=utf-8",
                &[],
                b"500 Internal Server Error\n",
                head_only,
            );
        }
    }
}
