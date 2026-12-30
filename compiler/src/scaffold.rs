// scaffold.rs — Project scaffolding for `ul new`
// MIT License — Copyright (c) 2025 Webcien and U contributors

use serde::Serialize;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

/// Supported project templates for `ul new`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum ProjectTemplate {
    Cli,
    Lib,
    WebApp,
    Gui,
    Embedded,
    Android,
    Ios,
}

impl ProjectTemplate {
    /// Parses a template name (`cli`, `lib`, `web-app`/`web`, `gui`, `embedded`, `android`, `ios`).
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "cli" => Ok(Self::Cli),
            "lib" => Ok(Self::Lib),
            "web-app" | "web" => Ok(Self::WebApp),
            "gui" => Ok(Self::Gui),
            "embedded" => Ok(Self::Embedded),
            "android" => Ok(Self::Android),
            "ios" => Ok(Self::Ios),
            other => Err(format!(
                "Unknown template '{}'. Valid templates: cli, lib, web-app (or web), gui, embedded, android, ios",
                other
            )),
        }
    }

    /// Returns the canonical template identifier.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Cli => "cli",
            Self::Lib => "lib",
            Self::WebApp => "web-app",
            Self::Gui => "gui",
            Self::Embedded => "embedded",
            Self::Android => "android",
            Self::Ios => "ios",
        }
    }

    /// Returns all supported templates in display order.
    pub fn all() -> &'static [ProjectTemplate] {
        &[
            Self::Cli,
            Self::Lib,
            Self::WebApp,
            Self::Gui,
            Self::Embedded,
            Self::Android,
            Self::Ios,
        ]
    }
}

/// Summary returned after successfully scaffolding a project directory.
#[derive(Debug, Clone, Serialize)]
pub struct ScaffoldResult {
    pub name: String,
    pub template: String,
    pub root: String,
    pub files_created: Vec<String>,
}

const RESERVED_NAMES: &[&str] = &[
    // Windows reserved device names
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
    // U-Lang reserved package / module identifiers
    "std", "core", "ul", "self", "super",
];

/// Validates a package name for safe filesystem creation and manifest compatibility.
///
/// Rules:
/// - Non-empty and at most 64 ASCII characters.
/// - Must not contain path separators (`/`, `\`), `..`, spaces, or uppercase letters.
/// - Must start with a lowercase ASCII letter (`a`–`z`).
/// - Remaining characters must be lowercase ASCII letters, digits, `-`, or `_`.
/// - Must not match a reserved OS device or U-Lang module name.
pub fn validate_package_name(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("Invalid package name: name must not be empty".to_string());
    }
    if name.len() > 64 {
        return Err(format!(
            "Invalid package name '{}': must be at most 64 characters",
            name
        ));
    }
    if name.contains('/') || name.contains('\\') {
        return Err(format!(
            "Invalid package name '{}': path separators ('/' or '\\') are not allowed",
            name
        ));
    }
    if name.contains("..") {
        return Err(format!(
            "Invalid package name '{}': parent-directory segments ('..') are not allowed",
            name
        ));
    }
    if name.chars().any(|c| c.is_whitespace()) {
        return Err(format!(
            "Invalid package name '{}': spaces and whitespace are not allowed",
            name
        ));
    }
    if name.chars().any(|c| c.is_ascii_uppercase()) {
        return Err(format!(
            "Invalid package name '{}': uppercase letters are not allowed; use lowercase ASCII (e.g. '{}')",
            name,
            name.to_ascii_lowercase()
        ));
    }

    let first = name.chars().next().unwrap();
    if !first.is_ascii_lowercase() {
        return Err(format!(
            "Invalid package name '{}': must start with a lowercase ASCII letter ('a'-'z')",
            name
        ));
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    {
        return Err(format!(
            "Invalid package name '{}': only lowercase ASCII letters, digits, '-', and '_' are allowed",
            name
        ));
    }
    if RESERVED_NAMES.contains(&name) {
        return Err(format!(
            "Invalid package name '{}': name is reserved by the OS or U-Lang",
            name
        ));
    }

    Ok(())
}

/// Scaffolds a new U-Lang project at `<base_dir or cwd>/<name>/`.
///
/// Refuses to overwrite an existing non-empty directory or non-directory path.
pub fn scaffold_project(
    name: &str,
    base_dir: Option<&Path>,
    template: ProjectTemplate,
) -> Result<ScaffoldResult, String> {
    validate_package_name(name)?;

    let base: PathBuf = match base_dir {
        Some(dir) => dir.to_path_buf(),
        None => env::current_dir()
            .map_err(|e| format!("Failed to determine current working directory: {}", e))?,
    };
    let root = base.join(name);

    if root.exists() {
        if !root.is_dir() {
            return Err(format!(
                "Cannot create project '{}': '{}' already exists and is not a directory",
                name,
                root.display()
            ));
        }
        let mut entries = fs::read_dir(&root).map_err(|e| {
            format!(
                "Failed to inspect existing directory '{}': {}",
                root.display(),
                e
            )
        })?;
        if entries.next().is_some() {
            return Err(format!(
                "Cannot create project '{}': directory '{}' already exists and is not empty",
                name,
                root.display()
            ));
        }
    } else {
        fs::create_dir_all(&root).map_err(|e| {
            format!(
                "Failed to create project directory '{}': {}",
                root.display(),
                e
            )
        })?;
    }

    let files = template_files(name, template);
    let mut files_created = Vec::with_capacity(files.len());

    for (rel_path, content) in files {
        let dest = root.join(&rel_path);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(|e| {
                format!("Failed to create directory '{}': {}", parent.display(), e)
            })?;
        }
        fs::write(&dest, content)
            .map_err(|e| format!("Failed to write '{}': {}", dest.display(), e))?;
        files_created.push(rel_path);
    }

    Ok(ScaffoldResult {
        name: name.to_string(),
        template: template.as_str().to_string(),
        root: root.display().to_string(),
        files_created,
    })
}

fn template_files(name: &str, template: ProjectTemplate) -> Vec<(String, String)> {
    let gitignore = common_gitignore().to_string();

    match template {
        ProjectTemplate::Cli => vec![
            ("ul.toml".to_string(), cli_manifest(name)),
            ("src/main.ul".to_string(), cli_main_ul().to_string()),
            (".gitignore".to_string(), gitignore),
            ("README.md".to_string(), cli_readme(name)),
        ],
        ProjectTemplate::Lib => vec![
            ("ul.toml".to_string(), lib_manifest(name)),
            ("src/lib.ul".to_string(), lib_ul().to_string()),
            (".gitignore".to_string(), gitignore),
            ("README.md".to_string(), lib_readme(name)),
        ],
        ProjectTemplate::WebApp => vec![
            ("ul.toml".to_string(), web_manifest(name)),
            ("src/main.ul".to_string(), web_main_ul(name)),
            ("web/index.html".to_string(), web_index_html(name)),
            (".gitignore".to_string(), gitignore),
            ("README.md".to_string(), web_readme(name)),
        ],
        ProjectTemplate::Gui => vec![
            ("ul.toml".to_string(), gui_manifest(name)),
            ("src/main.ul".to_string(), gui_main_ul(name)),
            (".gitignore".to_string(), gitignore),
            ("README.md".to_string(), gui_readme(name)),
        ],
        ProjectTemplate::Embedded => vec![
            ("ul.toml".to_string(), embedded_manifest(name)),
            ("src/main.ul".to_string(), embedded_main_ul().to_string()),
            (".gitignore".to_string(), gitignore),
            ("README.md".to_string(), embedded_readme(name)),
        ],
        ProjectTemplate::Android => {
            let pkg_segment = android_pkg_segment(name);
            let main_activity_path =
                format!("src/dev/ulang/{pkg_segment}/MainActivity.java");
            vec![
                ("ul.toml".to_string(), android_manifest_toml(name, &pkg_segment)),
                ("src/main.ul".to_string(), android_main_ul().to_string()),
                (
                    "AndroidManifest.xml".to_string(),
                    android_manifest_xml(&pkg_segment),
                ),
                (
                    "res/values/strings.xml".to_string(),
                    android_strings_xml(name),
                ),
                (
                    main_activity_path,
                    android_main_activity_java(&pkg_segment),
                ),
                ("assets/index.html".to_string(), android_index_html(name)),
                (".gitignore".to_string(), android_gitignore().to_string()),
                ("README.md".to_string(), android_readme(name)),
            ]
        }
        ProjectTemplate::Ios => vec![
            ("ul.toml".to_string(), ios_manifest_toml(name)),
            ("src/main.ul".to_string(), ios_main_ul().to_string()),
            ("Package.swift".to_string(), ios_package_swift().to_string()),
            (
                "Sources/CUApp/include/u_bridge.h".to_string(),
                ios_bridge_h().to_string(),
            ),
            (
                "Sources/CUApp/include/module.modulemap".to_string(),
                ios_modulemap().to_string(),
            ),
            (
                "Sources/UApp/AppDelegate.swift".to_string(),
                ios_app_delegate_swift().to_string(),
            ),
            (".gitignore".to_string(), ios_gitignore().to_string()),
            ("README.md".to_string(), ios_readme(name)),
        ],
    }
}

fn app_id_segment(name: &str) -> String {
    name.replace('_', "-")
}

fn ul_identifier(name: &str) -> String {
    name.replace('-', "_")
}

fn android_pkg_segment(name: &str) -> String {
    let seg = ul_identifier(name);
    const JAVA_KEYWORDS: &[&str] = &[
        "abstract", "assert", "boolean", "break", "byte", "case", "catch", "char", "class",
        "const", "continue", "default", "do", "double", "else", "enum", "extends", "final",
        "finally", "float", "for", "goto", "if", "implements", "import", "instanceof", "int",
        "interface", "long", "native", "new", "package", "private", "protected", "public",
        "return", "short", "static", "strictfp", "super", "switch", "synchronized", "this",
        "throw", "throws", "transient", "try", "void", "volatile", "while",
    ];
    if JAVA_KEYWORDS.contains(&seg.as_str()) {
        format!("{seg}_app")
    } else {
        seg
    }
}

fn common_gitignore() -> &'static str {
    "target/\ndist/\n*.exe\n*.wasm\n*.o\n*.obj\n*.pdb\n*.keystore\n*.jks\n"
}

fn cli_manifest(name: &str) -> String {
    format!(
        r#"[package]
name = "{name}"
version = "0.1.0"
authors = []
edition = "2025"
description = "A U-Lang command-line application"
license = "MIT"

[dependencies]

[[bin]]
name = "{name}"
path = "src/main.ul"
"#
    )
}

fn cli_main_ul() -> &'static str {
    r#"import std.core;
import std.io;

fn greet(name: &String) -> String {
    let prefix = string_from("Hello, ");
    let suffix = string_from("!");
    let joined = string_concat(&prefix, name);
    return string_concat(&joined, &suffix);
}

fn main() {
    let target = string_from("U-Lang");
    let message = greet(&target);
    print(&message);
    let hint = string_from("Run `ul test` to execute unit tests.");
    eprintln(&hint);
}

fn test_greeting() {
    let target = string_from("World");
    let actual = greet(&target);
    let expected = string_from("Hello, World!");
    assert_true(string_eq(&actual, &expected), "greeting matches expected output");
}
"#
}

fn cli_readme(name: &str) -> String {
    format!(
        r#"# {name}

A U-Lang command-line application.

## Quick Start

```sh
ul check src/main.ul
ul run src/main.ul
ul test src/main.ul
ul fmt --check src/main.ul
```
"#
    )
}

fn lib_manifest(name: &str) -> String {
    format!(
        r#"[package]
name = "{name}"
version = "0.1.0"
authors = []
edition = "2025"
description = "A U-Lang library package"
license = "MIT"

[dependencies]

[lib]
name = "{name}"
path = "src/lib.ul"
"#
    )
}

fn lib_ul() -> &'static str {
    r#"import std.core;

/// Adds two 32-bit signed integers.
pub fn add(a: i32, b: i32) -> i32 {
    return a + b;
}

fn test_add() {
    assert_eq_i32(add(2, 3), 5, "add 2 + 3");
}
"#
}

fn lib_readme(name: &str) -> String {
    format!(
        r#"# {name}

A U-Lang library package.

## Quick Start

```sh
ul check src/lib.ul
ul test src/lib.ul
ul fmt --check src/lib.ul
ul doc src/lib.ul --format md
```
"#
    )
}

fn web_manifest(name: &str) -> String {
    let app_id = app_id_segment(name);
    format!(
        r#"[package]
name = "{name}"
version = "0.1.0"
authors = []
edition = "2025"
description = "A U-Lang WebAssembly web application"
license = "MIT"

[dependencies]

[app]
display_name = "{name}"
id = "com.example.{app_id}"
entry = "src/main.ul"

[app.web]
base_path = "/"
pwa = false
mode = "wasm-ui"
"#
    )
}

fn web_main_ul(name: &str) -> String {
    format!(
        r#"fn fib(n: i32) -> i32 {{
    if n <= 1 {{
        return n;
    }}
    return fib(n - 1) + fib(n - 2);
}}

fn build_greeting(target: &String) -> String {{
    let prefix = string_from("Hello from ");
    let suffix = string_from(" on WebAssembly!");
    let joined = string_concat(&prefix, target);
    return string_concat(&joined, &suffix);
}}

fn main() {{
    let app = string_from("{name}");
    let message = build_greeting(&app);
    print(&message);
    var total: i32 = 0;
    for i in 1..8 {{
        total = total + fib(i);
    }}
    print(total);
}}
"#
    )
}

fn web_index_html(name: &str) -> String {
    format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
    <meta charset="UTF-8">
    <meta name="viewport" content="width=device-width, initial-scale=1.0">
    <title>{name}</title>
    <style>
        :root {{
            color-scheme: dark;
            font-family: system-ui, -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
        }}
        body {{
            margin: 0;
            padding: 2rem;
            background: #0f172a;
            color: #e2e8f0;
        }}
        main {{
            max-width: 720px;
            margin: 0 auto;
        }}
        button {{
            background: #2563eb;
            color: #ffffff;
            border: none;
            border-radius: 6px;
            padding: 0.5rem 1rem;
            cursor: pointer;
        }}
        pre#output {{
            margin-top: 1rem;
            padding: 1rem;
            background: #020617;
            border: 1px solid #1e293b;
            border-radius: 8px;
            min-height: 160px;
            white-space: pre-wrap;
        }}
    </style>
</head>
<body>
    <main>
        <h1>{name}</h1>
        <p>Freestanding WebAssembly module compiled with <code>--target wasm32-freestanding</code>.</p>
        <button id="run-btn" type="button">Run</button>
        <span id="status">Ready</span>
        <pre id="output"></pre>
    </main>
    <script type="module">
        const decoder = new TextDecoder("utf-8");
        const outputEl = document.getElementById("output");
        const statusEl = document.getElementById("status");
        const runBtn = document.getElementById("run-btn");

        async function runApp() {{
            outputEl.textContent = "";
            statusEl.textContent = "Loading {name}.wasm...";
            let wasmMemory = null;
            const imports = {{
                env: {{
                    u_host_log(ptr, len) {{
                        if (!wasmMemory) return;
                        const bytes = new Uint8Array(wasmMemory.buffer, ptr >>> 0, len >>> 0);
                        outputEl.textContent += decoder.decode(bytes) + "\n";
                    }},
                }},
            }};
            try {{
                const response = await fetch("./{name}.wasm");
                if (!response.ok) {{
                    throw new Error(`HTTP ${{response.status}} ${{response.statusText}}`);
                }}
                const buffer = await response.arrayBuffer();
                const {{ instance }} = await WebAssembly.instantiate(buffer, imports);
                wasmMemory = instance.exports.memory;
                if (typeof instance.exports.u_main !== "function") {{
                    throw new Error("WASM module does not export u_main()");
                }}
                const exitCode = instance.exports.u_main();
                statusEl.textContent = `Exited with code ${{exitCode}}`;
            }} catch (err) {{
                statusEl.textContent = "Failed to load module";
                outputEl.textContent = `Error: ${{err.message}}`;
            }}
        }}

        runBtn.addEventListener("click", runApp);
        runApp();
    </script>
</body>
</html>
"#
    )
}

fn web_readme(name: &str) -> String {
    format!(
        r#"# {name}

A U-Lang WebAssembly web application with a zero-CDN offline HTML loader shell.

## Quick Start

```sh
ul check src/main.ul
ul build --target wasm32-freestanding -o web/{name}.wasm src/main.ul
```

Serve `web/` over a local HTTP server to load `{name}.wasm` in a browser.
"#
    )
}

fn gui_manifest(name: &str) -> String {
    let app_id = app_id_segment(name);
    format!(
        r#"[package]
name = "{name}"
version = "0.1.0"
authors = []
edition = "2025"
description = "A U-Lang native GUI application"
license = "MIT"

[dependencies]

[app]
display_name = "{name}"
id = "com.example.{app_id}"
entry = "src/main.ul"
"#
    )
}

fn gui_main_ul(name: &str) -> String {
    let ui_ident = ul_identifier(name);
    format!(
        r##"fn ui_init() {{
    ui_set_state(0, "Count: 0");
    ui_set_state(1, "0");
}}

fn on_increment() {{
    let raw = ui_get_state(1);
    let current = str_parse_i64(&raw);
    let next = current + 1;
    let next_str = int_to_string(next);
    let prefix = string_from("Count: ");
    let label = string_concat(&prefix, &next_str);
    ui_set_state(1, &next_str);
    ui_set_state(0, &label);
}}

ui {ui_ident} {{
    Container {{
        title: "{name}",
        width: 480,
        height: 320,
        background: "#0F172A",
        padding: 24,
        child: Column {{
            spacing: 16,
            children: [
                Text {{
                    content: "Count: 0",
                    stateSlot: 0,
                    fontSize: 24,
                    color: "#F8FAFC"
                }},
                Button {{
                    label: "Increment",
                    width: 160,
                    height: 40,
                    color: "#2563EB",
                    onClick: on_increment
                }}
            ]
        }}
    }}
}}
"##
    )
}

fn gui_readme(name: &str) -> String {
    format!(
        r#"# {name}

A U-Lang native GUI application.

## Quick Start

```sh
ul check src/main.ul
ul run src/main.ul
ul fmt --check src/main.ul
```
"#
    )
}

fn embedded_manifest(name: &str) -> String {
    format!(
        r#"[package]
name = "{name}"
version = "0.1.0"
authors = []
edition = "2025"
description = "A U-Lang freestanding embedded application"
license = "MIT"

[dependencies]

[profile.release]
opt-level = 3
debug = false
"#
    )
}

fn embedded_main_ul() -> &'static str {
    r#"fn checksum_step(acc: u32, sample: u32) -> u32 {
    return (acc * (31 as u32)) + sample;
}

fn clamp_i32(value: i32, lo: i32, hi: i32) -> i32 {
    if value < lo {
        return lo;
    }
    if value > hi {
        return hi;
    }
    return value;
}

fn main() {
    var acc: u32 = 0 as u32;
    var i: i32 = 0;
    while i < 8 {
        let clamped = clamp_i32(i * 10, 0, 50);
        acc = checksum_step(acc, clamped as u32);
        i = i + 1;
    }
    let _result = acc;
}
"#
}

fn embedded_readme(name: &str) -> String {
    format!(
        r#"# {name}

A freestanding U-Lang embedded application compatible with `--profile embedded-no-alloc`.

## Quick Start

```sh
ul check src/main.ul
ul build --profile embedded-no-alloc --emit-c -o target/firmware.c src/main.ul
ul fmt --check src/main.ul
```
"#
    )
}

fn android_gitignore() -> &'static str {
    "build/\ntarget/\ndist/\n*.keystore\n*.jks\n*.apk\n*.aab\n*.wasm\n*.o\n*.obj\n*.pdb\n"
}

fn android_manifest_toml(name: &str, pkg_segment: &str) -> String {
    format!(
        r#"[package]
name = "{name}"
version = "0.1.0"
authors = []
edition = "2025"
description = "A U-Lang Android application"
license = "MIT"

[dependencies]

[app]
display_name = "{name}"
id = "dev.ulang.{pkg_segment}"
entry = "src/main.ul"

[app.android]
min_sdk = 24
target_sdk = 35
version_code = 1
"#
    )
}

fn android_main_ul() -> &'static str {
    r#"#[export]
pub fn add(a: i32, b: i32) -> i32 {
    return a + b;
}

fn main() {
    let result = add(2, 3);
    print(result);
}
"#
}

fn android_manifest_xml(pkg_segment: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<manifest xmlns:android="http://schemas.android.com/apk/res/android"
    package="dev.ulang.{pkg_segment}"
    android:versionCode="1"
    android:versionName="0.1.0">

    <uses-sdk android:minSdkVersion="24" android:targetSdkVersion="35" />

    <application
        android:allowBackup="false"
        android:label="@string/app_name"
        android:theme="@android:style/Theme.DeviceDefault.NoActionBar"
        android:hardwareAccelerated="true">
        <activity
            android:name=".MainActivity"
            android:exported="true"
            android:windowSoftInputMode="adjustResize"
            android:configChanges="orientation|screenSize|keyboardHidden">
            <intent-filter>
                <action android:name="android.intent.action.MAIN" />
                <category android:name="android.intent.category.LAUNCHER" />
            </intent-filter>
        </activity>
    </application>
</manifest>
"#
    )
}

fn android_strings_xml(name: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<resources>
    <string name="app_name">{name}</string>
</resources>
"#
    )
}

fn android_main_activity_java(pkg_segment: &str) -> String {
    format!(
        r##"package dev.ulang.{pkg_segment};

import android.annotation.SuppressLint;
import android.app.Activity;
import android.graphics.Color;
import android.net.Uri;
import android.os.Bundle;
import android.view.Window;
import android.webkit.WebResourceRequest;
import android.webkit.WebResourceResponse;
import android.webkit.WebSettings;
import android.webkit.WebView;
import android.webkit.WebViewClient;

import java.io.ByteArrayInputStream;
import java.io.IOException;
import java.io.InputStream;
import java.util.Collections;
import java.util.Locale;

public class MainActivity extends Activity {{
    private static final String ASSET_HOST = "appassets.androidplatform.net";
    private static final String ASSET_PREFIX = "/assets/";
    private static final String ENTRY_URL = "https://" + ASSET_HOST + ASSET_PREFIX + "index.html";

    private WebView webView;

    @SuppressLint("SetJavaScriptEnabled")
    @Override
    protected void onCreate(Bundle savedInstanceState) {{
        super.onCreate(savedInstanceState);

        Window window = getWindow();
        window.setStatusBarColor(Color.parseColor("#0f172a"));
        window.setNavigationBarColor(Color.parseColor("#0f172a"));

        webView = new WebView(this);
        webView.setBackgroundColor(Color.parseColor("#0f172a"));
        WebSettings settings = webView.getSettings();
        settings.setJavaScriptEnabled(true);
        settings.setDomStorageEnabled(true);
        settings.setAllowFileAccess(false);
        settings.setAllowContentAccess(false);
        settings.setLoadWithOverviewMode(true);
        settings.setUseWideViewPort(true);
        settings.setTextZoom(100);

        webView.setWebViewClient(new WebViewClient() {{
            @Override
            public WebResourceResponse shouldInterceptRequest(WebView view, WebResourceRequest request) {{
                Uri uri = request.getUrl();
                if (uri == null || !ASSET_HOST.equalsIgnoreCase(uri.getHost())) {{
                    return null;
                }}
                String path = uri.getPath();
                if (path == null) {{
                    return notFound();
                }}
                if (path.startsWith(ASSET_PREFIX)) {{
                    path = path.substring(ASSET_PREFIX.length());
                }} else if (path.startsWith("/")) {{
                    path = path.substring(1);
                }}
                if (path.isEmpty() || path.contains("..")) {{
                    return notFound();
                }}
                try {{
                    InputStream stream = getAssets().open(path);
                    String mime = mimeTypeFor(path);
                    String encoding = isTextMime(mime) ? "utf-8" : null;
                    return new WebResourceResponse(
                            mime,
                            encoding,
                            200,
                            "OK",
                            Collections.emptyMap(),
                            stream
                    );
                }} catch (IOException e) {{
                    return notFound();
                }}
            }}
        }});

        webView.loadUrl(ENTRY_URL);
        setContentView(webView);
    }}

    private static String mimeTypeFor(String path) {{
        String lower = path.toLowerCase(Locale.ROOT);
        if (lower.endsWith(".wasm")) return "application/wasm";
        if (lower.endsWith(".html") || lower.endsWith(".htm")) return "text/html";
        if (lower.endsWith(".js") || lower.endsWith(".mjs")) return "application/javascript";
        if (lower.endsWith(".css")) return "text/css";
        if (lower.endsWith(".json")) return "application/json";
        if (lower.endsWith(".svg")) return "image/svg+xml";
        if (lower.endsWith(".png")) return "image/png";
        return "application/octet-stream";
    }}

    private static boolean isTextMime(String mime) {{
        return mime.startsWith("text/")
                || "application/javascript".equals(mime)
                || "application/json".equals(mime)
                || "image/svg+xml".equals(mime);
    }}

    private static WebResourceResponse notFound() {{
        return new WebResourceResponse(
                "text/plain",
                "utf-8",
                404,
                "Not Found",
                Collections.emptyMap(),
                new ByteArrayInputStream(new byte[0])
        );
    }}

    @Override
    public void onBackPressed() {{
        if (webView != null && webView.canGoBack()) {{
            webView.goBack();
        }} else {{
            super.onBackPressed();
        }}
    }}
}}
"##
    )
}

fn android_index_html(name: &str) -> String {
    format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
    <meta charset="UTF-8">
    <meta name="viewport" content="width=device-width, initial-scale=1.0, viewport-fit=cover">
    <title>{name}</title>
    <style>
        :root {{
            color-scheme: dark;
            font-family: system-ui, -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif;
        }}
        * {{
            box-sizing: border-box;
        }}
        body {{
            margin: 0;
            min-height: 100vh;
            padding: 1.5rem;
            background: #0f172a;
            color: #e2e8f0;
            display: flex;
            align-items: center;
            justify-content: center;
        }}
        main {{
            width: 100%;
            max-width: 420px;
            background: #1e293b;
            border: 1px solid #334155;
            border-radius: 16px;
            padding: 1.5rem;
            text-align: center;
        }}
        h1 {{
            margin: 0 0 0.5rem;
            font-size: 1.5rem;
        }}
        p {{
            margin: 0 0 1.25rem;
            color: #94a3b8;
            font-size: 0.95rem;
        }}
        #result {{
            padding: 1rem;
            background: #020617;
            border: 1px solid #334155;
            border-radius: 12px;
            font-size: 1.25rem;
            font-weight: 600;
            min-height: 3.5rem;
            display: flex;
            align-items: center;
            justify-content: center;
        }}
        #status {{
            margin-top: 0.75rem;
            font-size: 0.85rem;
            color: #94a3b8;
        }}
    </style>
</head>
<body>
    <main>
        <h1>{name}</h1>
        <p>Powered by U-Lang &amp; WebAssembly</p>
        <div id="result">Loading...</div>
        <div id="status">Initializing app.wasm</div>
    </main>
    <script type="module">
        const decoder = new TextDecoder("utf-8");
        const resultEl = document.getElementById("result");
        const statusEl = document.getElementById("status");

        async function start() {{
            let wasmMemory = null;
            const imports = {{
                env: {{
                    u_host_log(ptr, len) {{
                        if (!wasmMemory) return;
                        const bytes = new Uint8Array(wasmMemory.buffer, ptr >>> 0, len >>> 0);
                        console.log(decoder.decode(bytes));
                    }},
                }},
            }};
            try {{
                const response = await fetch("./app.wasm");
                if (!response.ok) {{
                    throw new Error(`HTTP ${{response.status}} ${{response.statusText}}`);
                }}
                const buffer = await response.arrayBuffer();
                const {{ instance }} = await WebAssembly.instantiate(buffer, imports);
                wasmMemory = instance.exports.memory;
                if (typeof instance.exports.add !== "function") {{
                    throw new Error("app.wasm does not export add(i32, i32)");
                }}
                const sum = instance.exports.add(2, 3);
                resultEl.textContent = `add(2, 3) = ${{sum}}`;
                statusEl.textContent = "Ready";
            }} catch (err) {{
                resultEl.textContent = "Error";
                statusEl.textContent = err.message;
            }}
        }}

        start();
    </script>
</body>
</html>
"#
    )
}

fn android_readme(name: &str) -> String {
    format!(
        r#"# {name}

A U-Lang Android application hosting a freestanding WebAssembly module inside an offline `WebView`.

Functions marked `#[export]` in `src/main.ul` are exported directly from `assets/app.wasm` with no manual C bridge file required.

## Quick Start

```sh
ul check src/main.ul
ul build --target wasm32-freestanding -o assets/app.wasm src/main.ul
ul package --target android-apk
ul deploy --target android
```

## Notes

- Requires the Android SDK (`ANDROID_HOME` or `ANDROID_SDK_ROOT`) and a Java JDK (`JAVA_HOME`) for APK packaging.
- Never commit signing keystores (`*.keystore`, `*.jks`) to version control.
"#
    )
}

fn ios_gitignore() -> &'static str {
    "build/\n.build/\ntarget/\ndist/\n*.ipa\n*.xcframework\n*.o\n*.obj\n*.pdb\n"
}

fn ios_manifest_toml(name: &str) -> String {
    let app_id = app_id_segment(name);
    format!(
        r#"[package]
name = "{name}"
version = "0.1.0"
authors = []
edition = "2025"
description = "A U-Lang iOS application"
license = "MIT"

[dependencies]

[app]
display_name = "{name}"
id = "dev.ulang.{app_id}"
entry = "src/main.ul"

[app.ios]
bundle_id = "dev.ulang.{app_id}"
min_ios = "15.0"
"#
    )
}

fn ios_main_ul() -> &'static str {
    r#"#[export]
pub fn app_version() -> i32 {
    return 1;
}

fn main() {
    let version = app_version();
    print(version);
}
"#
}

fn ios_package_swift() -> &'static str {
    r#"// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "UApp",
    platforms: [
        .iOS(.v15)
    ],
    products: [
        .library(name: "UApp", targets: ["UApp"])
    ],
    targets: [
        .target(
            name: "CUApp",
            publicHeadersPath: "include"
        ),
        .target(
            name: "UApp",
            dependencies: ["CUApp"]
        )
    ]
)
"#
}

fn ios_bridge_h() -> &'static str {
    r#"#ifndef U_BRIDGE_H
#define U_BRIDGE_H

#ifdef __cplusplus
extern "C" {
#endif

int u_ios_start(void);
int app_version(void);

#ifdef __cplusplus
}
#endif

#endif /* U_BRIDGE_H */
"#
}

fn ios_modulemap() -> &'static str {
    r#"module CUApp {
    header "u_bridge.h"
    export *
}
"#
}

fn ios_app_delegate_swift() -> &'static str {
    r#"import UIKit
import CUApp

@main
class AppDelegate: UIResponder, UIApplicationDelegate {
    var window: UIWindow?

    func application(
        _ application: UIApplication,
        didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]?
    ) -> Bool {
        let controller = UIViewController()
        controller.view.backgroundColor = UIColor(
            red: 0.059, green: 0.090, blue: 0.165, alpha: 1.0
        )

        let label = UILabel()
        label.translatesAutoresizingMaskIntoConstraints = false
        label.textColor = .white
        label.textAlignment = .center
        label.numberOfLines = 0
        label.text = "Starting U-Lang runtime..."
        controller.view.addSubview(label)

        NSLayoutConstraint.activate([
            label.centerXAnchor.constraint(equalTo: controller.view.centerXAnchor),
            label.centerYAnchor.constraint(equalTo: controller.view.centerYAnchor),
            label.leadingAnchor.constraint(greaterThanOrEqualTo: controller.view.leadingAnchor, constant: 24),
            label.trailingAnchor.constraint(lessThanOrEqualTo: controller.view.trailingAnchor, constant: -24)
        ])

        let win = UIWindow(frame: UIScreen.main.bounds)
        win.rootViewController = controller
        win.makeKeyAndVisible()
        self.window = win

        DispatchQueue.global(qos: .userInitiated).async {
            let exitCode = u_ios_start()
            let version = app_version()
            DispatchQueue.main.async {
                label.text = "U-Lang ready (v\(version), exit \(exitCode))"
            }
        }

        return true
    }
}
"#
}

fn ios_readme(name: &str) -> String {
    format!(
        r#"# {name}

A U-Lang iOS application scaffold with a Swift Package Manager host wrapper (`CUApp` + `UApp`).

## Platform Support

- **Any OS (Windows, Linux, macOS):** project staging, `ul check`, `ul fmt`, and C99 emission work locally.
- **macOS with Xcode / `xcodebuild`:** required to compile `.xcframework` slices, run on the iOS Simulator, and sign/export `.ipa` archives.

## Quick Start

```sh
ul check src/main.ul
ul build --emit-c -o build/u_app.c src/main.ul
ul package --target ios-sim
ul package --target ios
```
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexer::Lexer;
    use crate::package_manager::{validate_manifest_secrets, Package};
    use crate::parser::Parser;
    use crate::type_checker::TypeChecker;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(label: &str) -> Self {
            let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = env::temp_dir().join(format!(
                "u_lang_scaffold_test_{}_{}_{}",
                label,
                std::process::id(),
                seq
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn validate_package_name_accepts_valid_names() {
        for valid in ["hello", "my-app", "my_app_2", "a", "app123", "x-y_z"] {
            assert!(
                validate_package_name(valid).is_ok(),
                "expected '{}' to be valid",
                valid
            );
        }
    }

    #[test]
    fn validate_package_name_rejects_invalid_names() {
        let invalid = [
            "",
            "Uppercase",
            "MyApp",
            "../foo",
            "a/b",
            "a\\b",
            "123abc",
            "my app",
            "-leading",
            "_leading",
            "foo..bar",
            "con",
            "nul",
            "std",
            "core",
            "ul",
        ];
        // Build owned list separately to avoid temporary lifetime issues.
        let too_long = "a".repeat(65);
        for name in invalid.iter().copied().chain(std::iter::once(too_long.as_str())) {
            let err = validate_package_name(name).expect_err(&format!(
                "expected '{}' to be rejected",
                name
            ));
            assert!(!err.is_empty(), "error message should not be empty");
        }
    }

    #[test]
    fn template_parse_accepts_all_names_and_rejects_unknown() {
        assert_eq!(ProjectTemplate::parse("cli").unwrap(), ProjectTemplate::Cli);
        assert_eq!(ProjectTemplate::parse("lib").unwrap(), ProjectTemplate::Lib);
        assert_eq!(
            ProjectTemplate::parse("web-app").unwrap(),
            ProjectTemplate::WebApp
        );
        assert_eq!(
            ProjectTemplate::parse("web").unwrap(),
            ProjectTemplate::WebApp
        );
        assert_eq!(ProjectTemplate::parse("gui").unwrap(), ProjectTemplate::Gui);
        assert_eq!(
            ProjectTemplate::parse("embedded").unwrap(),
            ProjectTemplate::Embedded
        );
        assert_eq!(
            ProjectTemplate::parse("android").unwrap(),
            ProjectTemplate::Android
        );
        assert_eq!(ProjectTemplate::parse("ios").unwrap(), ProjectTemplate::Ios);
        assert_eq!(
            ProjectTemplate::parse(" WEB-APP ").unwrap(),
            ProjectTemplate::WebApp
        );
        assert_eq!(
            ProjectTemplate::parse(" ANDROID ").unwrap(),
            ProjectTemplate::Android
        );
        assert!(ProjectTemplate::parse("unknown").is_err());
        assert!(ProjectTemplate::parse("").is_err());

        for tpl in ProjectTemplate::all() {
            assert_eq!(ProjectTemplate::parse(tpl.as_str()).unwrap(), *tpl);
        }
    }

    #[test]
    fn scaffold_all_templates_produce_valid_manifests_and_sources() {
        for tpl in ProjectTemplate::all() {
            let guard = TempDirGuard::new(tpl.as_str());
            let pkg_name = format!("demo-{}", tpl.as_str());
            let res = scaffold_project(&pkg_name, Some(guard.path()), *tpl)
                .unwrap_or_else(|e| panic!("scaffold {:?} failed: {}", tpl, e));

            assert_eq!(res.name, pkg_name);
            assert_eq!(res.template, tpl.as_str());

            let root = PathBuf::from(&res.root);
            assert!(root.is_dir());
            assert!(!res.files_created.is_empty());

            for rel in &res.files_created {
                assert!(
                    root.join(rel).is_file(),
                    "missing scaffolded file '{}' for {:?}",
                    rel,
                    tpl
                );
            }

            let manifest_raw = fs::read_to_string(root.join("ul.toml")).expect("read ul.toml");
            validate_manifest_secrets(&manifest_raw)
                .unwrap_or_else(|e| panic!("secret check failed for {:?}: {}", tpl, e));
            let parsed: Package = toml::from_str(&manifest_raw)
                .unwrap_or_else(|e| panic!("failed to parse ul.toml for {:?}: {}", tpl, e));
            assert_eq!(parsed.package.name, pkg_name);
            assert_eq!(parsed.package.version, "0.1.0");

            match tpl {
                ProjectTemplate::Cli => {
                    assert_eq!(parsed.bin.len(), 1);
                    let src = fs::read_to_string(root.join("src/main.ul")).unwrap();
                    assert!(!src.contains("return 0;"));
                    assert!(!src.contains("println!"));
                    assert!(src.contains("fn test_greeting()"));
                }
                ProjectTemplate::Lib => {
                    assert!(parsed.lib.is_some());
                    let src = fs::read_to_string(root.join("src/lib.ul")).unwrap();
                    assert!(src.contains("pub fn add("));
                    assert!(src.contains("fn test_add()"));
                }
                ProjectTemplate::WebApp => {
                    assert!(parsed
                        .app
                        .as_ref()
                        .and_then(|a| a.web.as_ref())
                        .is_some());
                    let src = fs::read_to_string(root.join("src/main.ul")).unwrap();
                    assert!(!src.contains("return 0;"));
                    let html = fs::read_to_string(root.join("web/index.html")).unwrap();
                    assert!(!html.contains("http://"));
                    assert!(!html.contains("https://"));
                    assert!(html.contains(&format!("{}.wasm", pkg_name)));
                }
                ProjectTemplate::Gui => {
                    assert!(parsed.app.is_some());
                    let src = fs::read_to_string(root.join("src/main.ul")).unwrap();
                    assert!(src.contains("ui demo_gui {"));
                    assert!(src.contains("fn ui_init()"));
                    assert!(src.contains("stateSlot: 0"));
                    assert!(src.contains("ui_set_state("));
                    assert!(!src.contains("return 0;"));
                }
                ProjectTemplate::Embedded => {
                    let src = fs::read_to_string(root.join("src/main.ul")).unwrap();
                    assert!(!src.contains("return 0;"));
                    for forbidden in [
                        "String", "Vec<", "Box<", "HashMap<", "Future<", "f\"", "async ",
                        "actor ", "dyn ",
                    ] {
                        assert!(
                            !src.contains(forbidden),
                            "embedded template must not contain '{}'",
                            forbidden
                        );
                    }
                }
                ProjectTemplate::Android => {
                    let android_cfg = parsed
                        .app
                        .as_ref()
                        .and_then(|a| a.android.as_ref())
                        .expect("expected [app.android]");
                    assert_eq!(android_cfg.min_sdk, Some(24));
                    assert_eq!(android_cfg.target_sdk, Some(35));
                    assert_eq!(android_cfg.version_code, Some(1));

                    let pkg_seg = android_pkg_segment(&pkg_name);
                    let src = fs::read_to_string(root.join("src/main.ul")).unwrap();
                    assert!(!src.contains("return 0;"));
                    assert!(!src.contains("wasm_exports.c"));
                    assert!(src.contains("#[export]"));
                    assert!(src.contains("pub fn add(a: i32, b: i32) -> i32"));
                    let tokens = Lexer::new(&src).tokenize().expect("tokenize android main.ul");
                    let program = Parser::new(tokens).parse().expect("parse android main.ul");
                    TypeChecker::new()
                        .check(&program)
                        .expect("type-check android main.ul");

                    let manifest_xml =
                        fs::read_to_string(root.join("AndroidManifest.xml")).unwrap();
                    assert!(manifest_xml.contains(&format!("package=\"dev.ulang.{}\"", pkg_seg)));
                    assert!(manifest_xml.contains("android:exported=\"true\""));
                    assert!(!manifest_xml.contains("@mipmap/ic_launcher"));

                    let java_path =
                        root.join(format!("src/dev/ulang/{}/MainActivity.java", pkg_seg));
                    let java = fs::read_to_string(java_path).unwrap();
                    assert!(java.contains(&format!("package dev.ulang.{};", pkg_seg)));
                    assert!(java.contains("appassets.androidplatform.net"));
                    assert!(java.contains("application/wasm"));
                    assert!(java.contains("setAllowFileAccess(false)"));
                    assert!(java.contains("setAllowContentAccess(false)"));

                    let html = fs::read_to_string(root.join("assets/index.html")).unwrap();
                    assert!(!html.contains("http://"));
                    assert!(!html.contains("https://"));
                    assert!(html.contains("./app.wasm"));
                    assert!(html.contains(".add(2, 3)"));

                    let gitignore = fs::read_to_string(root.join(".gitignore")).unwrap();
                    for pattern in ["*.keystore", "*.jks", "build/", "target/", "*.apk", "*.aab"] {
                        assert!(gitignore.contains(pattern));
                    }
                }
                ProjectTemplate::Ios => {
                    let ios_cfg = parsed
                        .app
                        .as_ref()
                        .and_then(|a| a.ios.as_ref())
                        .expect("expected [app.ios]");
                    assert_eq!(
                        ios_cfg.bundle_id.as_deref(),
                        Some(format!("dev.ulang.{}", app_id_segment(&pkg_name)).as_str())
                    );
                    assert_eq!(ios_cfg.min_ios.as_deref(), Some("15.0"));

                    let src = fs::read_to_string(root.join("src/main.ul")).unwrap();
                    assert!(!src.contains("return 0;"));
                    assert!(src.contains("#[export]"));
                    assert!(src.contains("pub fn app_version() -> i32"));
                    let tokens = Lexer::new(&src).tokenize().expect("tokenize ios main.ul");
                    let program = Parser::new(tokens).parse().expect("parse ios main.ul");
                    TypeChecker::new()
                        .check(&program)
                        .expect("type-check ios main.ul");

                    let swift_pkg = fs::read_to_string(root.join("Package.swift")).unwrap();
                    assert!(swift_pkg.contains("swift-tools-version: 5.9"));
                    assert!(swift_pkg.contains(".iOS(.v15)"));
                    assert!(swift_pkg.contains("\"CUApp\""));
                    assert!(swift_pkg.contains("\"UApp\""));

                    let bridge =
                        fs::read_to_string(root.join("Sources/CUApp/include/u_bridge.h")).unwrap();
                    assert!(bridge.contains("int u_ios_start(void);"));

                    let modulemap =
                        fs::read_to_string(root.join("Sources/CUApp/include/module.modulemap"))
                            .unwrap();
                    assert!(modulemap.contains("module CUApp"));
                    assert!(modulemap.contains("header \"u_bridge.h\""));

                    let delegate =
                        fs::read_to_string(root.join("Sources/UApp/AppDelegate.swift")).unwrap();
                    assert!(delegate.contains("DispatchQueue.global("));
                    assert!(delegate.contains("u_ios_start()"));
                    assert!(delegate.contains("DispatchQueue.main.async"));

                    let gitignore = fs::read_to_string(root.join(".gitignore")).unwrap();
                    for pattern in ["build/", ".build/", "target/", "*.ipa", "*.xcframework"] {
                        assert!(gitignore.contains(pattern));
                    }
                }
            }
        }
    }

    #[test]
    fn scaffold_refuses_non_empty_dir_and_allows_empty_dir() {
        let guard = TempDirGuard::new("overwrite");
        let target = guard.path().join("my-app");
        fs::create_dir_all(&target).unwrap();

        // Empty directory is allowed.
        let empty_ok = scaffold_project("my-app", Some(guard.path()), ProjectTemplate::Cli);
        assert!(empty_ok.is_ok());

        // Non-empty directory must be rejected without modifying existing files.
        let marker = target.join("existing.txt");
        fs::write(&marker, "keep").unwrap();
        let err = scaffold_project("my-app", Some(guard.path()), ProjectTemplate::Lib)
            .expect_err("expected refusal for non-empty directory");
        assert!(err.contains("not empty"));
        assert_eq!(fs::read_to_string(&marker).unwrap(), "keep");
    }
}
