//! Web / WebAssembly static app packager (PWA, ES module glue, Apache `.htaccess`).

use super::doctor;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const SENSITIVE_ENV_VARS: &[&str] = &[
    "UL_AI_API_KEY",
    "UL_ANDROID_STORE_PASS",
    "UL_ANDROID_KEY_PASS",
    "UL_KEYSTORE_PASS",
    "OPENAI_API_KEY",
    "GEMINI_API_KEY",
    "ANTHROPIC_API_KEY",
];

#[derive(Debug, Clone)]
pub struct WebPackageConfig {
    pub entry: PathBuf,
    pub out_dir: PathBuf,
    pub app_name: String,
    pub base_path: String,
    pub pwa: bool,
    pub apache_htaccess: bool,
    pub optimize: bool,
    pub custom_html: Option<PathBuf>,
    pub dev_reload: bool,
}

#[derive(Debug, Clone)]
pub struct WebPackageResult {
    pub out_dir: PathBuf,
    pub wasm_path: PathBuf,
    pub files_written: Vec<PathBuf>,
    pub wasm_bytes: usize,
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn parse_version_key(name: &str) -> Vec<u64> {
    name.split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<u64>().ok())
        .collect()
}

fn find_zig_in_dir(dir: &Path) -> Option<PathBuf> {
    if !dir.is_dir() {
        return None;
    }
    let zig_name = doctor::exe_name("zig");

    let direct = dir.join(&zig_name);
    if direct.is_file() {
        return Some(direct);
    }

    let bin = dir.join("bin").join(&zig_name);
    if bin.is_file() {
        return Some(bin);
    }

    // Check one level of versioned subdirectories (e.g. zig/zig-windows-x86_64-0.11.0/zig.exe).
    let entries = fs::read_dir(dir).ok()?;
    let mut candidates: Vec<(Vec<u64>, String, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let subdir = entry.path();
        if !subdir.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let exe = subdir.join(&zig_name);
        if exe.is_file() {
            candidates.push((parse_version_key(&name), name, exe));
        }
    }
    candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    candidates.pop().map(|(_, _, exe)| exe)
}

/// Locate the `zig` compiler executable via `ZIG_HOME`, `PATH`, or `./zig`
/// (including one level of versioned subdirectories).
pub fn find_zig_exe() -> Option<PathBuf> {
    if let Some(zig_home) = env::var_os("ZIG_HOME") {
        if !zig_home.is_empty() {
            let p = PathBuf::from(zig_home);
            if p.is_file() {
                return Some(p);
            }
            if let Some(found) = find_zig_in_dir(&p) {
                return Some(found);
            }
        }
    }

    if let Some(p) = doctor::find_in_path("zig") {
        return Some(p);
    }

    let local_zig_dir = Path::new(".").join("zig");
    if let Some(found) = find_zig_in_dir(&local_zig_dir) {
        return Some(found);
    }

    let local_file = Path::new(".").join(doctor::exe_name("zig"));
    if local_file.is_file() {
        return Some(local_file);
    }

    None
}

/// Normalize a web deployment base path so it always starts and ends with `/`.
pub fn normalize_base_path(base_path: &str) -> String {
    let cleaned = base_path.trim().replace('\\', "/");
    let segments: Vec<&str> = cleaned.split('/').filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        "/".to_string()
    } else {
        format!("/{}/", segments.join("/"))
    }
}

fn escape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn app_slug(app_name: &str) -> String {
    let mut slug = String::new();
    let mut last_dash = false;
    for ch in app_name.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !slug.is_empty() {
            slug.push('-');
            last_dash = true;
        }
    }
    let slug = slug.trim_matches('-').to_string();
    if slug.is_empty() {
        "u-app".to_string()
    } else {
        slug
    }
}

/// Generate the minimal ES module host glue matching `examples/wasm-browser/u-wasm-glue.js`.
pub fn generate_wasm_glue_js() -> String {
    r#"// Minimal ES module host glue for U-Lang freestanding WebAssembly modules.

const utf8Decoder = new TextDecoder("utf-8");

/**
 * Load, instantiate, and execute a U-Lang `.wasm` binary compiled with
 * `--target wasm32-freestanding`.
 *
 * @param {string | URL} url - Path or URL to the compiled `.wasm` file.
 * @param {(line: string) => void} [onLog] - Callback invoked for each `print(...)` call.
 * @returns {Promise<{ exitCode: number, instance: WebAssembly.Instance, exports: WebAssembly.Exports }>}
 */
export async function loadUWasm(url, onLog = (line) => console.log(line)) {
    let wasmMemory = null;

    const imports = {
        env: {
            /**
             * Host logging callback imported by U-Lang freestanding WASM runtime.
             * @param {number} ptr - Byte offset into linear memory.
             * @param {number} len - Byte length of UTF-8 message.
             */
            u_host_log(ptr, len) {
                if (!wasmMemory) {
                    return;
                }
                const bytes = new Uint8Array(wasmMemory.buffer, ptr >>> 0, len >>> 0);
                const text = utf8Decoder.decode(bytes);
                onLog(text);
            },
        },
    };

    const response = await fetch(url);
    if (!response.ok) {
        throw new Error(`Failed to fetch ${url}: ${response.status} ${response.statusText}`);
    }

    let result;
    if (
        typeof WebAssembly.instantiateStreaming === "function" &&
        (response.headers.get("content-type") || "").includes("application/wasm")
    ) {
        result = await WebAssembly.instantiateStreaming(response, imports);
    } else {
        const buffer = await response.arrayBuffer();
        result = await WebAssembly.instantiate(buffer, imports);
    }

    const { instance } = result;
    wasmMemory = instance.exports.memory;

    if (typeof instance.exports.u_main !== "function") {
        throw new Error("WASM module does not export u_main()");
    }

    const exitCode = instance.exports.u_main();
    return {
        exitCode,
        instance,
        exports: instance.exports,
    };
}
"#
    .to_string()
}

/// Generate a responsive dark/light-aware `index.html` host page for `app.wasm`.
pub fn generate_index_html(config: &WebPackageConfig) -> String {
    let title = escape_html(if config.app_name.trim().is_empty() {
        "U-Lang Web App"
    } else {
        config.app_name.trim()
    });
    let base = normalize_base_path(&config.base_path);
    let escaped_base = escape_html(&base);

    let pwa_head = if config.pwa {
        format!(
            "    <meta name=\"theme-color\" content=\"#0284c7\">\n    <link rel=\"manifest\" href=\"{escaped_base}manifest.webmanifest\">\n"
        )
    } else {
        String::new()
    };

    let pwa_script = if config.pwa {
        let sw_url = serde_json::to_string(&format!("{base}sw.js"))
            .unwrap_or_else(|_| "\"./sw.js\"".to_string());
        let sw_scope = serde_json::to_string(&base).unwrap_or_else(|_| "\"/\"".to_string());
        format!(
            r#"
        if ("serviceWorker" in navigator) {{
            window.addEventListener("load", () => {{
                navigator.serviceWorker.register({sw_url}, {{ scope: {sw_scope} }}).catch(() => {{}});
            }});
        }}
"#
        )
    } else {
        String::new()
    };

    let reload_script = if config.dev_reload {
        r#"
        (function watchReload() {
            let lastStamp = null;
            async function poll() {
                try {
                    const res = await fetch("/__ul_reload", { cache: "no-store" });
                    if (res.ok) {
                        const data = await res.json();
                        if (lastStamp === null) {
                            lastStamp = data.stamp;
                        } else if (data.stamp !== lastStamp) {
                            window.location.reload();
                            return;
                        }
                    }
                } catch (_) {
                    // Server restarting; retry next tick.
                }
                setTimeout(poll, 800);
            }
            poll();
        })();
"#
    } else {
        ""
    };

    format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
    <meta charset="UTF-8">
    <meta name="viewport" content="width=device-width, initial-scale=1.0">
    <title>{title}</title>
{pwa_head}    <style>
        :root {{
            color-scheme: light dark;
            --bg: #0f172a;
            --fg: #e2e8f0;
            --accent: #38bdf8;
            --btn-bg: #0284c7;
            --btn-hover: #0369a1;
            --muted: #94a3b8;
            --term-bg: #020617;
            --term-border: #1e293b;
            --term-fg: #a7f3d0;
            font-family: system-ui, -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
        }}
        @media (prefers-color-scheme: light) {{
            :root {{
                --bg: #f8fafc;
                --fg: #0f172a;
                --accent: #0284c7;
                --btn-bg: #0284c7;
                --btn-hover: #0369a1;
                --muted: #475569;
                --term-bg: #0f172a;
                --term-border: #cbd5e1;
                --term-fg: #a7f3d0;
            }}
        }}
        * {{
            box-sizing: border-box;
        }}
        body {{
            margin: 0;
            padding: clamp(1rem, 4vw, 2.5rem);
            background: var(--bg);
            color: var(--fg);
            display: flex;
            justify-content: center;
            min-height: 100vh;
        }}
        main {{
            width: 100%;
            max-width: 760px;
        }}
        h1 {{
            margin: 0 0 0.5rem 0;
            font-size: clamp(1.4rem, 3vw, 1.85rem);
            color: var(--accent);
        }}
        p {{
            margin: 0 0 1.25rem 0;
            color: var(--muted);
        }}
        .toolbar {{
            display: flex;
            flex-wrap: wrap;
            align-items: center;
            gap: 0.75rem 1rem;
            margin-bottom: 1rem;
        }}
        button {{
            background: var(--btn-bg);
            color: #ffffff;
            border: none;
            border-radius: 6px;
            padding: 0.55rem 1.1rem;
            font-size: 0.95rem;
            font-weight: 500;
            cursor: pointer;
        }}
        button:hover {{
            background: var(--btn-hover);
        }}
        #status {{
            font-size: 0.9rem;
            color: var(--muted);
        }}
        pre#output {{
            background: var(--term-bg);
            border: 1px solid var(--term-border);
            border-radius: 8px;
            padding: 1rem 1.25rem;
            min-height: 220px;
            margin: 0;
            white-space: pre-wrap;
            word-break: break-word;
            font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
            font-size: 0.95rem;
            line-height: 1.5;
            color: var(--term-fg);
            overflow-x: auto;
        }}
    </style>
</head>
<body>
    <main>
        <h1>{title}</h1>
        <p>Powered by U-Lang freestanding WebAssembly (<code>app.wasm</code>).</p>
        <div class="toolbar">
            <button id="run-btn" type="button">Run</button>
            <span id="status">Loading app.wasm...</span>
        </div>
        <pre id="output" aria-live="polite"></pre>
    </main>

    <script type="module">
        import {{ loadUWasm }} from "./u-wasm-glue.js";

        const outputEl = document.getElementById("output");
        const statusEl = document.getElementById("status");
        const runBtn = document.getElementById("run-btn");

        async function runApp() {{
            outputEl.textContent = "";
            statusEl.textContent = "Running app.wasm...";
            try {{
                const {{ exitCode }} = await loadUWasm("./app.wasm", (line) => {{
                    outputEl.textContent += line + "\n";
                }});
                statusEl.textContent = `Exited with code ${{exitCode}}`;
            }} catch (err) {{
                statusEl.textContent = "Failed to run app.wasm";
                outputEl.textContent =
                    `Error: ${{err.message}}\n\n` +
                    `Serve this folder over HTTP (not file://) with application/wasm MIME type.`;
            }}
        }}

        runBtn.addEventListener("click", runApp);
        runApp();{pwa_script}{reload_script}
    </script>
</body>
</html>
"#
    )
}

/// Generate a valid PWA `manifest.webmanifest` JSON document.
pub fn generate_manifest_json(config: &WebPackageConfig) -> String {
    let base = normalize_base_path(&config.base_path);
    let name = if config.app_name.trim().is_empty() {
        "U-Lang Web App"
    } else {
        config.app_name.trim()
    };
    let manifest = serde_json::json!({
        "name": name,
        "short_name": name,
        "start_url": base,
        "scope": base,
        "display": "standalone",
        "background_color": "#0f172a",
        "theme_color": "#0284c7",
        "description": format!("{name} built with U-Lang WebAssembly"),
        "icons": []
    });
    let mut out = serde_json::to_string_pretty(&manifest).expect("manifest serialization");
    out.push('\n');
    out
}

/// Generate an offline-first Service Worker caching the core packaged assets.
pub fn generate_service_worker_js(config: &WebPackageConfig) -> String {
    let base = normalize_base_path(&config.base_path);
    let cache_name = format!("ul-{}-v1", app_slug(&config.app_name));
    let assets = vec![
        base.clone(),
        format!("{base}index.html"),
        format!("{base}app.wasm"),
        format!("{base}u-wasm-glue.js"),
        format!("{base}manifest.webmanifest"),
    ];
    let assets_json = serde_json::to_string_pretty(&assets).expect("asset list serialization");
    let cache_name_json = serde_json::to_string(&cache_name).expect("cache name serialization");

    format!(
        r#"// Offline-first Service Worker generated by U-Lang web packager.
const CACHE_NAME = {cache_name_json};
const PRECACHE_ASSETS = {assets_json};

self.addEventListener("install", (event) => {{
    event.waitUntil(
        caches.open(CACHE_NAME).then((cache) => cache.addAll(PRECACHE_ASSETS))
    );
    self.skipWaiting();
}});

self.addEventListener("activate", (event) => {{
    event.waitUntil(
        caches.keys().then((keys) =>
            Promise.all(
                keys
                    .filter((key) => key !== CACHE_NAME)
                    .map((key) => caches.delete(key))
            )
        )
    );
    self.clients.claim();
}});

self.addEventListener("fetch", (event) => {{
    const req = event.request;
    if (req.method !== "GET") {{
        return;
    }}
    const url = new URL(req.url);
    if (url.origin !== self.location.origin || url.pathname === "/__ul_reload") {{
        return;
    }}
    event.respondWith(
        caches.match(req).then((cached) => {{
            if (cached) {{
                return cached;
            }}
            return fetch(req).then((response) => {{
                if (response && response.ok && response.type === "basic") {{
                    const copy = response.clone();
                    caches.open(CACHE_NAME).then((cache) => cache.put(req, copy));
                }}
                return response;
            }});
        }})
    );
}});
"#
    )
}

/// Generate an Apache `.htaccess` tailored for hosting U-Lang WASM apps on shared hosting.
pub fn generate_apache_htaccess(config: &WebPackageConfig) -> String {
    let base = normalize_base_path(&config.base_path);
    format!(
        r#"# Generated by U-Lang web packager for Apache shared hosting.
Options -Indexes
DirectoryIndex index.html

AddType application/wasm .wasm
AddType application/manifest+json .webmanifest
AddType text/javascript .js .mjs

<IfModule mod_deflate.c>
    AddOutputFilterByType DEFLATE text/html text/css text/plain text/javascript application/javascript application/json application/manifest+json application/wasm
</IfModule>

<IfModule mod_headers.c>
    <FilesMatch "\.(html|webmanifest|js|mjs)$">
        Header set Cache-Control "no-cache"
    </FilesMatch>
    <FilesMatch "^sw\.js$">
        Header set Cache-Control "no-cache, no-store, must-revalidate"
    </FilesMatch>
    <FilesMatch "\.wasm$">
        Header set Cache-Control "public, max-age=31536000, immutable"
    </FilesMatch>
    Header always set X-Content-Type-Options "nosniff"
</IfModule>

<IfModule mod_rewrite.c>
    RewriteEngine On
    RewriteBase {base}
    RewriteCond %{{REQUEST_FILENAME}} !-f
    RewriteCond %{{REQUEST_FILENAME}} !-d
    RewriteRule . index.html [L]
</IfModule>
"#
    )
}

/// Compile a `.ul` entry file to freestanding `app.wasm` and emit static web hosting assets.
pub fn package_web(config: &WebPackageConfig) -> Result<WebPackageResult, String> {
    let src = fs::read_to_string(&config.entry).map_err(|e| {
        format!(
            "Failed to read entry file {}: {e}",
            config.entry.display()
        )
    })?;

    let filename = config.entry.display().to_string();
    let compiled = crate::compile_to_wasm_c_with_dir(&src, config.entry.parent(), config.optimize)
        .map_err(|diags| {
            diags
                .iter()
                .map(|d| d.format_with_source(&filename, Some(&src)))
                .collect::<Vec<_>>()
                .join("\n")
        })?;

    let zig = find_zig_exe().ok_or_else(|| {
        "zig compiler not found. Set ZIG_HOME, add zig to PATH, or place zig under ./zig/."
            .to_string()
    })?;

    fs::create_dir_all(&config.out_dir).map_err(|e| {
        format!(
            "Failed to create output directory {}: {e}",
            config.out_dir.display()
        )
    })?;

    let temp_dir = config.out_dir.join(".ul_web_build");
    if temp_dir.exists() {
        let _ = fs::remove_dir_all(&temp_dir);
    }
    fs::create_dir_all(&temp_dir).map_err(|e| {
        format!(
            "Failed to create temp build directory {}: {e}",
            temp_dir.display()
        )
    })?;
    let _temp_guard = TempDirGuard(temp_dir.clone());

    let temp_c = temp_dir.join("app.c");
    fs::write(&temp_c, &compiled.c_code).map_err(|e| {
        format!(
            "Failed to write generated WASM C file {}: {e}",
            temp_c.display()
        )
    })?;

    let wasm_path = config.out_dir.join("app.wasm");
    let mut cmd = Command::new(&zig);
    for var in SENSITIVE_ENV_VARS {
        cmd.env_remove(var);
    }
    cmd.arg("cc")
        .arg("-target")
        .arg("wasm32-freestanding")
        .arg("-std=c99")
        .arg("-nostdlib")
        .arg("-shared")
        .arg("-Wl,--export-dynamic")
        .arg(if config.optimize { "-O2" } else { "-O0" })
        .arg("-o")
        .arg(&wasm_path)
        .arg(&temp_c);

    let output = cmd
        .output()
        .map_err(|e| format!("Failed to invoke zig ({}): {e}", zig.display()))?;
    if !output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let mut msg = format!("zig cc wasm32 build failed (exit {:?})", output.status.code());
        if !stdout.trim().is_empty() {
            msg.push_str("\nstdout:\n");
            msg.push_str(stdout.trim());
        }
        if !stderr.trim().is_empty() {
            msg.push_str("\nstderr:\n");
            msg.push_str(stderr.trim());
        }
        return Err(msg);
    }

    let wasm_bytes = fs::metadata(&wasm_path)
        .map_err(|e| format!("Failed to stat {}: {e}", wasm_path.display()))?
        .len() as usize;

    let mut files_written = vec![wasm_path.clone()];

    let glue_path = config.out_dir.join("u-wasm-glue.js");
    fs::write(&glue_path, generate_wasm_glue_js())
        .map_err(|e| format!("Failed to write {}: {e}", glue_path.display()))?;
    files_written.push(glue_path);

    let index_path = config.out_dir.join("index.html");
    if let Some(custom_html) = &config.custom_html {
        fs::copy(custom_html, &index_path).map_err(|e| {
            format!(
                "Failed to copy custom HTML {} to {}: {e}",
                custom_html.display(),
                index_path.display()
            )
        })?;
    } else {
        fs::write(&index_path, generate_index_html(config))
            .map_err(|e| format!("Failed to write {}: {e}", index_path.display()))?;
    }
    files_written.push(index_path);

    if config.pwa {
        let manifest_path = config.out_dir.join("manifest.webmanifest");
        fs::write(&manifest_path, generate_manifest_json(config))
            .map_err(|e| format!("Failed to write {}: {e}", manifest_path.display()))?;
        files_written.push(manifest_path);

        let sw_path = config.out_dir.join("sw.js");
        fs::write(&sw_path, generate_service_worker_js(config))
            .map_err(|e| format!("Failed to write {}: {e}", sw_path.display()))?;
        files_written.push(sw_path);
    }

    if config.apache_htaccess {
        let htaccess_path = config.out_dir.join(".htaccess");
        fs::write(&htaccess_path, generate_apache_htaccess(config))
            .map_err(|e| format!("Failed to write {}: {e}", htaccess_path.display()))?;
        files_written.push(htaccess_path);
    }

    Ok(WebPackageResult {
        out_dir: config.out_dir.clone(),
        wasm_path,
        files_written,
        wasm_bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_config(pwa: bool, apache_htaccess: bool, dev_reload: bool) -> WebPackageConfig {
        WebPackageConfig {
            entry: PathBuf::from("main.ul"),
            out_dir: PathBuf::from("dist"),
            app_name: "Demo <App> & \"Friends\"".to_string(),
            base_path: "my-app".to_string(),
            pwa,
            apache_htaccess,
            optimize: true,
            custom_html: None,
            dev_reload,
        }
    }

    #[test]
    fn normalize_base_path_handles_edge_cases() {
        assert_eq!(normalize_base_path(""), "/");
        assert_eq!(normalize_base_path("   "), "/");
        assert_eq!(normalize_base_path("/"), "/");
        assert_eq!(normalize_base_path("///"), "/");
        assert_eq!(normalize_base_path("app"), "/app/");
        assert_eq!(normalize_base_path("/app"), "/app/");
        assert_eq!(normalize_base_path("app/"), "/app/");
        assert_eq!(normalize_base_path("/sub//path/"), "/sub/path/");
        assert_eq!(normalize_base_path(r"\sub\path\"), "/sub/path/");
    }

    #[test]
    fn index_html_escapes_app_name_and_toggles_pwa_and_reload() {
        let plain = generate_index_html(&sample_config(false, false, false));
        assert!(plain.contains("Demo &lt;App&gt; &amp; &quot;Friends&quot;"));
        assert!(!plain.contains("<App>"));
        assert!(plain.contains("./u-wasm-glue.js"));
        assert!(plain.contains("./app.wasm"));
        assert!(!plain.contains("manifest.webmanifest"));
        assert!(!plain.contains("serviceWorker"));
        assert!(!plain.contains("/__ul_reload"));

        let full = generate_index_html(&sample_config(true, false, true));
        assert!(full.contains("/my-app/manifest.webmanifest"));
        assert!(full.contains("/my-app/sw.js"));
        assert!(full.contains("serviceWorker"));
        assert!(full.contains("/__ul_reload"));
    }

    #[test]
    fn manifest_json_is_valid_and_uses_normalized_base_path() {
        let cfg = sample_config(true, false, false);
        let raw = generate_manifest_json(&cfg);
        let parsed: serde_json::Value =
            serde_json::from_str(&raw).expect("manifest.webmanifest must be valid JSON");
        assert_eq!(parsed["name"], "Demo <App> & \"Friends\"");
        assert_eq!(parsed["start_url"], "/my-app/");
        assert_eq!(parsed["scope"], "/my-app/");
        assert_eq!(parsed["display"], "standalone");
    }

    #[test]
    fn service_worker_precaches_core_assets() {
        let sw = generate_service_worker_js(&sample_config(true, false, false));
        assert!(sw.contains("/my-app/index.html"));
        assert!(sw.contains("/my-app/app.wasm"));
        assert!(sw.contains("/my-app/u-wasm-glue.js"));
        assert!(sw.contains("/my-app/manifest.webmanifest"));
        assert!(sw.contains("caches.open"));
        assert!(sw.contains("/__ul_reload"));
    }

    #[test]
    fn apache_htaccess_sets_wasm_mime_and_rewrite_base() {
        let htaccess = generate_apache_htaccess(&sample_config(false, true, false));
        assert!(htaccess.contains("AddType application/wasm .wasm"));
        assert!(htaccess.contains("mod_deflate.c"));
        assert!(htaccess.contains("Cache-Control"));
        assert!(htaccess.contains("RewriteBase /my-app/"));
    }

    #[test]
    fn wasm_glue_js_exports_load_u_wasm_with_streaming_and_host_log() {
        let glue = generate_wasm_glue_js();
        assert!(glue.contains("export async function loadUWasm"));
        assert!(glue.contains("WebAssembly.instantiateStreaming"));
        assert!(glue.contains("WebAssembly.instantiate("));
        assert!(glue.contains("u_host_log(ptr, len)"));
        assert!(glue.contains("exitCode"));
        assert!(glue.contains("instance.exports"));
    }
}
