//! U-Lang CLI (`ul`) — build, run, check, format, lint, and package management.

use clap::{Args, Parser as ClapParser, Subcommand};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use u_compiler::diagnostics::{apply_suggested_edits, Diagnostic, Severity, SuggestedEdit};
use u_compiler::error_codes;
use u_compiler::formatter::{Formatter, FormatterConfig};
use u_compiler::linter::{Linter, LinterConfig};
use u_compiler::package_manager::{Package, PackageManager};
use u_compiler::scaffold::{scaffold_project, ProjectTemplate};
use u_compiler::CompileOptions;

mod build_cache;
mod doc_gen;

#[derive(Args, Clone, Default)]
struct OutputFormatArgs {
    /// Emit machine-readable JSON output to stdout
    #[arg(long)]
    json: bool,

    /// Output message format (`text` or `json`)
    #[arg(long, value_name = "FORMAT")]
    message_format: Option<String>,
}

impl OutputFormatArgs {
    fn is_json(&self) -> Result<bool, String> {
        match self.message_format.as_deref() {
            None => Ok(self.json),
            Some(fmt) => match fmt.to_ascii_lowercase().as_str() {
                "json" => Ok(true),
                "text" | "human" => Ok(self.json),
                other => Err(format!(
                    "unsupported --message-format '{}' (expected 'text' or 'json')",
                    other
                )),
            },
        }
    }

    fn is_json_lenient(&self) -> bool {
        self.json
            || self
                .message_format
                .as_deref()
                .map(|f| f.eq_ignore_ascii_case("json"))
                .unwrap_or(false)
    }
}

fn count_diagnostics(diags: &[Diagnostic]) -> (usize, usize) {
    let errors = diags
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .count();
    let warnings = diags
        .iter()
        .filter(|d| d.severity == Severity::Warning)
        .count();
    (errors, warnings)
}

fn print_json<T: Serialize>(value: &T) -> Result<(), String> {
    let json = serde_json::to_string_pretty(value)
        .map_err(|e| format!("failed to serialize JSON output: {}", e))?;
    println!("{}", json);
    Ok(())
}

#[derive(ClapParser)]
#[command(name = "ul", version = env!("CARGO_PKG_VERSION"))]
#[command(about = "U: A safe, lightweight systems programming language")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Compile a `.ul` file (or project via `ul.toml`) to a native binary
    Build {
        /// Input `.ul` source file (defaults to `ul.toml` binary entry if omitted)
        file: Option<PathBuf>,

        /// Output binary (or C file when --no-link is set)
        #[arg(short, long)]
        output: Option<PathBuf>,

        /// Target triple (defaults to host native)
        #[arg(long)]
        target: Option<String>,

        /// Target CPU microarchitecture (e.g. x86-64-v3, x86-64-v4, native)
        #[arg(long, alias = "march")]
        cpu: Option<String>,

        /// Emit C code only without invoking the C compiler
        #[arg(long)]
        no_link: bool,

        /// Also save the generated `.c` file next to the output
        #[arg(long)]
        emit_c: bool,

        /// Emit textual LLVM IR (`.ll`) instead of linking via C
        #[arg(long)]
        emit_llvm: bool,

        /// Disable AST constant-folding optimizations
        #[arg(long)]
        no_opt: bool,

        /// Enable runtime heap-leak assertions (`-DU_CHECK_LEAKS`)
        #[arg(long)]
        check_leaks: bool,

        /// Build in release profile (`-O3`, honors `[profile.release]` in `ul.toml`)
        #[arg(long)]
        release: bool,

        /// Include DWARF debug symbols (`-g`, honors `[profile.dev]` in `ul.toml`)
        #[arg(long)]
        debug: bool,

        /// Require `ul.lock` to exist and strictly match all `ul.toml` dependencies
        #[arg(long)]
        locked: bool,

        /// Comma-separated list of features to activate
        #[arg(long, value_delimiter = ',')]
        features: Vec<String>,

        /// Do not activate the `default` feature in `ul.toml`
        #[arg(long)]
        no_default_features: bool,

        /// Disable the incremental build cache
        #[arg(long)]
        no_cache: bool,

        /// Static heap size in bytes for bare-metal freestanding targets (e.g. `4096` or `0`)
        #[arg(long)]
        heap_bytes: Option<usize>,

        /// Embedded build profile (e.g. `embedded-no-alloc` to forbid heap/async/actors)
        #[arg(long)]
        profile: Option<String>,

        /// Closure inline capture buffer size in bytes (`U_CLOSURE_ENV_BYTES`, e.g. `16` for RV32E)
        #[arg(long)]
        closure_env_bytes: Option<usize>,

        #[command(flatten)]
        output_format: OutputFormatArgs,
    },

    /// Compile a `.ul` file (or project via `ul.toml`) to a temporary binary and execute it
    Run {
        /// Input `.ul` source file (defaults to `ul.toml` binary entry if omitted)
        file: Option<PathBuf>,

        /// Enable runtime heap-leak assertions (`-DU_CHECK_LEAKS`)
        #[arg(long)]
        check_leaks: bool,

        /// Comma-separated list of features to activate
        #[arg(long, value_delimiter = ',')]
        features: Vec<String>,

        /// Do not activate the `default` feature in `ul.toml`
        #[arg(long)]
        no_default_features: bool,
    },

    /// Discover and run `fn test_*()` unit tests in a `.ul` file or directory (with `-DU_CHECK_LEAKS`)
    Test {
        /// Input `.ul` source file or directory (defaults to `ul.toml` lib/bin entry if omitted)
        file: Option<PathBuf>,

        /// Only run tests whose name contains this substring
        #[arg(long)]
        filter: Option<String>,

        /// Disable runtime heap-leak assertions during test execution
        #[arg(long)]
        no_check_leaks: bool,

        /// Comma-separated list of features to activate
        #[arg(long, value_delimiter = ',')]
        features: Vec<String>,

        /// Do not activate the `default` feature in `ul.toml`
        #[arg(long)]
        no_default_features: bool,

        #[command(flatten)]
        output_format: OutputFormatArgs,
    },

    /// Lex, parse, type-check, ownership-check, and concurrency-check a `.ul` file
    Check {
        /// Input `.ul` source file
        file: PathBuf,

        /// Comma-separated list of features to activate
        #[arg(long, value_delimiter = ',')]
        features: Vec<String>,

        /// Do not activate the `default` feature in `ul.toml`
        #[arg(long)]
        no_default_features: bool,

        /// Emit the lexer token stream for the input file and exit
        #[arg(long)]
        emit_tokens: bool,

        #[command(flatten)]
        output_format: OutputFormatArgs,
    },

    /// Format a `.ul` source file (or check formatting of a file/directory)
    Fmt {
        /// Input `.ul` source file or directory (directory supported with --check)
        file: PathBuf,

        /// Overwrite the file in place
        #[arg(long)]
        write: bool,

        /// Check formatting without modifying files (exit 1 if changes are needed)
        #[arg(long)]
        check: bool,

        #[command(flatten)]
        output_format: OutputFormatArgs,
    },

    /// Lint a `.ul` source file for style issues
    Lint {
        /// Input `.ul` source file
        file: PathBuf,

        #[command(flatten)]
        output_format: OutputFormatArgs,
    },

    /// Automatically apply suggested fixes from compiler checks and lint warnings
    Fix {
        /// Input `.ul` source file
        file: PathBuf,

        /// Preview edits without modifying the file
        #[arg(long)]
        dry_run: bool,

        #[command(flatten)]
        output_format: OutputFormatArgs,
    },

    /// Scaffold a new U-Lang project directory from a template
    New {
        /// Package / directory name (lowercase ASCII, digits, `-`, `_`)
        name: String,

        /// Project template (`cli`, `lib`, `web-app`/`web`, `gui`, `embedded`, `android`, `ios`)
        #[arg(long, default_value = "cli")]
        template: String,

        /// Parent directory where `<name>/` will be created (defaults to current directory)
        #[arg(long)]
        dir: Option<PathBuf>,

        #[command(flatten)]
        output_format: OutputFormatArgs,
    },

    /// Start the built-in Model Context Protocol (MCP) server over stdio
    Mcp,

    /// Remove the incremental build cache directory (`target/u-cache`)
    Clean {
        /// Project directory containing `target/u-cache` (defaults to current directory)
        #[arg(long)]
        dir: Option<PathBuf>,

        #[command(flatten)]
        output_format: OutputFormatArgs,
    },

    /// Explain a compiler error or warning code (e.g. `ul explain E0301`)
    Explain {
        /// Diagnostic code to explain (e.g. `E0301`, `W0202`)
        code: Option<String>,

        /// List all documented diagnostic codes
        #[arg(long)]
        list: bool,

        #[command(flatten)]
        output_format: OutputFormatArgs,
    },

    /// Generate Markdown, HTML, or JSON documentation from `.ul` source files
    Doc {
        /// Input `.ul` file or directory of `.ul` files
        input: PathBuf,

        /// Output file or directory (prints to stdout when omitted)
        #[arg(short, long)]
        out: Option<PathBuf>,

        /// Output format (`md`, `html`, or `json`)
        #[arg(long, default_value = "md")]
        format: String,
    },

    /// Start an interactive U-Lang REPL
    Repl,

    /// Profile build time, binary size, and runtime execution of a `.ul` file
    Profile {
        /// Input `.ul` source file
        input: PathBuf,

        /// Number of execution runs to measure
        #[arg(long, default_value_t = 3)]
        runs: usize,

        /// Disable AST constant-folding and C compiler optimizations
        #[arg(long)]
        no_opt: bool,
    },

    /// Manage U packages
    Pkg {
        #[command(subcommand)]
        subcommand: PkgCommands,
    },

    /// Inspect or manage app tooling and packaging environment
    App {
        #[command(subcommand)]
        subcommand: AppCommands,
    },

    /// Create and inspect Android signing keystores
    Keystore {
        #[command(subcommand)]
        subcommand: KeystoreCommands,
    },

    /// Package an app for a distribution target (`android-apk`, `android-aab`, `harmonyos-hap`, `web`, `windows`, `linux`, `macos`, `ios-sim`, or `ios`)
    Package {
        /// Target package format (`android-apk`, `android-aab`, `harmonyos-hap`, `web`, `windows`, `linux`, `macos`, `ios-sim`, or `ios`)
        #[arg(long)]
        target: String,

        /// App project directory (defaults to current directory)
        #[arg(long)]
        app_dir: Option<PathBuf>,

        /// Output package path (`.apk` for Android, directory for `web`/`windows`/`linux`)
        #[arg(long)]
        out: Option<PathBuf>,

        /// Entry `.ul` file (used by `web`/`windows`/`linux`; defaults to `ul.toml` `[app].entry` or `src/main.ul`)
        #[arg(long)]
        entry: Option<PathBuf>,

        /// Target CPU architecture (used by `linux`: `x86_64` or `aarch64`)
        #[arg(long)]
        arch: Option<String>,

        /// Application icon path (`.ico` for `windows`, `.png` for `linux`, `.icns` for Apple, `.png`/mipmap dir for Android)
        #[arg(long)]
        icon: Option<PathBuf>,

        /// Increment `android:versionCode` in `AndroidManifest.xml` before packaging (Android targets)
        #[arg(long)]
        bump_version_code: bool,

        /// Minimum OS version (used by Apple targets, e.g. `13.0` for macOS or `15.0` for iOS)
        #[arg(long)]
        min_os: Option<String>,

        /// Create a `.dmg` disk image (used by `--target macos`)
        #[arg(long)]
        dmg: bool,

        /// Apple `codesign` identity (used by Apple targets)
        #[arg(long)]
        sign_identity: Option<String>,

        /// Path to `.mobileprovision` file (used by `--target ios`)
        #[arg(long)]
        provisioning_profile: Option<PathBuf>,

        /// Notarytool keychain profile name for macOS notarization
        #[arg(long)]
        notarize_profile: Option<String>,

        /// Hide console window on Windows GUI apps (`-mwindows`)
        #[arg(long)]
        gui: bool,

        /// Create a `.zip` bundle alongside the `.exe` (used by `windows`)
        #[arg(long)]
        zip: bool,

        /// Optional Authenticode `.pfx` certificate path (used by `windows`)
        #[arg(long)]
        sign_pfx: Option<PathBuf>,

        /// Environment variable containing the Windows `.pfx` signing password (default: `UL_WIN_SIGN_PASS`)
        #[arg(long)]
        sign_pass_env: Option<String>,

        /// Stage/build a Debian `.deb` package (used by `linux`)
        #[arg(long)]
        deb: bool,

        /// Stage/build an `.AppImage` package (used by `linux`)
        #[arg(long)]
        appimage: bool,

        /// Build a `.tar.gz` archive (used by `linux`)
        #[arg(long)]
        tar_gz: bool,

        /// Public URL base path (used by `--target web`, e.g. `/` or `/app/`)
        #[arg(long)]
        base_path: Option<String>,

        /// Generate PWA manifest and offline service worker (used by `--target web`)
        #[arg(long)]
        pwa: bool,

        /// Generate Apache `.htaccess` with `application/wasm` MIME type (used by `--target web`)
        #[arg(long)]
        htaccess: bool,

        /// Custom `index.html` template to copy into web output (used by `--target web`)
        #[arg(long)]
        html: Option<PathBuf>,

        /// Disable optimization when compiling `.wasm` (used by `--target web`)
        #[arg(long)]
        no_opt: bool,

        /// Path to signing keystore (required with `--release`; defaults to debug.keystore in debug mode)
        #[arg(long)]
        keystore: Option<PathBuf>,

        /// Key alias inside the keystore
        #[arg(long)]
        alias: Option<String>,

        /// Environment variable containing the keystore password (default: `UL_ANDROID_STORE_PASS`)
        #[arg(long)]
        pass_env: Option<String>,

        /// Application / package identifier (e.g. `com.example.app`)
        #[arg(long)]
        package_id: Option<String>,

        /// Build a release-signed package (requires `--keystore` and password env var)
        #[arg(long)]
        release: bool,

        /// Android `.ul` build mode (`none`, `wasm`, or `native-so`; defaults to `ul.toml` `[app.android].ul_mode` or `none`)
        #[arg(long)]
        ul_mode: Option<String>,

        /// Output path relative to `app_dir` for compiled Android WASM asset (default: `assets/app.wasm`)
        #[arg(long)]
        wasm_out: Option<PathBuf>,

        /// Optional initial linear heap size in bytes for Android WASM builds
        #[arg(long)]
        heap_bytes: Option<usize>,

        /// Target Android ABIs for `native-so` mode (repeatable: `arm64-v8a`, `armeabi-v7a`, `x86_64`)
        #[arg(long = "abi")]
        abis: Vec<String>,

        /// Extra Android `<uses-permission>` entries to merge (repeatable)
        #[arg(long = "permission")]
        permissions: Vec<String>,

        /// Extra Android `<uses-feature>` entries to merge (repeatable)
        #[arg(long = "feature")]
        features: Vec<String>,

        /// Plugin directory containing `ul-plugin.toml` or direct manifest path (repeatable)
        #[arg(long = "plugin")]
        plugins: Vec<PathBuf>,

        /// Stage project and cross-compile native libs without running HAP assembly/signing (`harmonyos-hap`)
        #[arg(long)]
        stage_only: bool,

        /// Target OpenHarmony API version (`harmonyos-hap`; defaults to `ul.toml` `[app.harmonyos].api_version` or `24`)
        #[arg(long)]
        api_version: Option<u32>,

        /// Application signing certificate file `.cer` (`harmonyos-hap` local signing)
        #[arg(long)]
        cert: Option<PathBuf>,

        /// Signed Provision Profile file `.p7b` (`harmonyos-hap` local signing)
        #[arg(long)]
        profile: Option<PathBuf>,

        /// Environment variable containing the key password (`harmonyos-hap`; defaults to store password env var)
        #[arg(long)]
        key_pass_env: Option<String>,
    },

    /// Start a local development server with live reload (`--target web`)
    Dev {
        /// Development target (`web`)
        #[arg(long, default_value = "web")]
        target: String,

        /// App project or static dist directory (defaults to current directory)
        #[arg(long)]
        dir: Option<PathBuf>,

        /// Optional `.ul` entry file to build and watch for live reload
        #[arg(long)]
        entry: Option<PathBuf>,

        /// Host interface to bind
        #[arg(long, default_value = "127.0.0.1")]
        host: String,

        /// TCP port to listen on
        #[arg(long, default_value_t = 8080)]
        port: u16,

        /// Public URL base path (used when building `--entry`)
        #[arg(long)]
        base_path: Option<String>,

        /// Generate PWA manifest and offline service worker when building `--entry`
        #[arg(long)]
        pwa: bool,

        /// Generate Apache `.htaccess` when building `--entry`
        #[arg(long)]
        htaccess: bool,

        /// Custom `index.html` template when building `--entry`
        #[arg(long)]
        html: Option<PathBuf>,
    },

    /// AI-assisted coding commands (OpenAI-compatible cloud APIs or local Ollama/LM Studio)
    Ai {
        #[command(subcommand)]
        subcommand: AiCommands,
    },

    /// Launch U-Lang Studio (local Rust JSON-RPC backend + offline Simple/Pro WebView UI)
    Studio {
        /// Workspace root directory (defaults to current directory)
        #[arg(long)]
        dir: Option<PathBuf>,

        /// Local loopback port on `127.0.0.1` (`0` chooses a free port automatically)
        #[arg(long, default_value_t = 0)]
        port: u16,

        /// Do not auto-open the app window on startup
        #[arg(long)]
        no_open: bool,
    },

    /// Deploy a packaged app to a target device or emulator
    Deploy {
        /// Deployment target (`android` or `harmonyos`)
        #[arg(long)]
        target: String,

        /// Path to the `.apk` file to install and launch (used by `--target android`)
        #[arg(long)]
        apk: Option<PathBuf>,

        /// Path to the `.hap` file to install and launch (used by `--target harmonyos`)
        #[arg(long)]
        hap: Option<PathBuf>,

        /// Application / package identifier (`bundleName` for HarmonyOS) to launch after install
        #[arg(long)]
        package_id: Option<String>,

        /// Entry ability name to launch after install (used by `--target harmonyos`; default: `EntryAbility`)
        #[arg(long)]
        ability: Option<String>,
    },
}

#[derive(Subcommand)]
enum AppCommands {
    /// Check availability of external packaging tools (Java, Android SDK, Zig, etc.)
    Doctor,
}

#[derive(Subcommand)]
enum KeystoreCommands {
    /// Create a new signing keystore (reads password from `--pass-env` / `UL_ANDROID_STORE_PASS`)
    Create {
        /// Output keystore path
        #[arg(long)]
        out: PathBuf,

        /// Key alias inside the keystore
        #[arg(long, default_value = "ul-app")]
        alias: String,

        /// Distinguished name (`dname`) for the generated certificate
        #[arg(long, default_value = "CN=U-Lang App,O=Unknown,C=US")]
        dname: String,

        /// Environment variable containing the keystore password (default: `UL_ANDROID_STORE_PASS`)
        #[arg(long)]
        pass_env: Option<String>,
    },

    /// Display certificate and alias details for an existing keystore
    Info {
        /// Path to the keystore file
        #[arg(long)]
        ks: PathBuf,

        /// Environment variable containing the keystore password (default: `UL_ANDROID_STORE_PASS`)
        #[arg(long)]
        pass_env: Option<String>,
    },
}

#[derive(Subcommand)]
enum AiCommands {
    /// Explain a `.ul` file (including any compiler diagnostics)
    Explain {
        /// Input `.ul` source file
        file: PathBuf,

        /// Optional follow-up question
        #[arg(long)]
        question: Option<String>,

        /// Override OpenAI-compatible API endpoint
        #[arg(long)]
        endpoint: Option<String>,

        /// Override model name
        #[arg(long)]
        model: Option<String>,

        /// Environment variable name containing the API key (default: `UL_AI_API_KEY`)
        #[arg(long)]
        api_key_env: Option<String>,

        /// HTTP request timeout in seconds
        #[arg(long)]
        timeout: Option<u64>,
    },

    /// Diagnose and propose a validated fix for compiler errors in a `.ul` file
    Fix {
        /// Input `.ul` source file
        file: PathBuf,

        /// Overwrite the file only if the AI patch passes `ul check`
        #[arg(long)]
        apply: bool,

        /// Override OpenAI-compatible API endpoint
        #[arg(long)]
        endpoint: Option<String>,

        /// Override model name
        #[arg(long)]
        model: Option<String>,

        /// Environment variable name containing the API key (default: `UL_AI_API_KEY`)
        #[arg(long)]
        api_key_env: Option<String>,

        /// HTTP request timeout in seconds
        #[arg(long)]
        timeout: Option<u64>,
    },

    /// Generate U-Lang code from a natural-language prompt
    Gen {
        /// Description of the program or module to generate
        prompt: String,

        /// Optional output `.ul` file (written only if validation passes)
        #[arg(short, long)]
        out: Option<PathBuf>,

        /// Override OpenAI-compatible API endpoint
        #[arg(long)]
        endpoint: Option<String>,

        /// Override model name
        #[arg(long)]
        model: Option<String>,

        /// Environment variable name containing the API key (default: `UL_AI_API_KEY`)
        #[arg(long)]
        api_key_env: Option<String>,

        /// HTTP request timeout in seconds
        #[arg(long)]
        timeout: Option<u64>,
    },

    /// Generate `fn test_*()` unit tests for a `.ul` file
    Test {
        /// Input `.ul` source file
        file: PathBuf,

        /// Optional output `.ul` test file (written only if validation passes)
        #[arg(short, long)]
        out: Option<PathBuf>,

        /// Override OpenAI-compatible API endpoint
        #[arg(long)]
        endpoint: Option<String>,

        /// Override model name
        #[arg(long)]
        model: Option<String>,

        /// Environment variable name containing the API key (default: `UL_AI_API_KEY`)
        #[arg(long)]
        api_key_env: Option<String>,

        /// HTTP request timeout in seconds
        #[arg(long)]
        timeout: Option<u64>,
    },
}

#[derive(Subcommand)]
enum PkgCommands {
    Init { name: String },
    Install { package: String, version: Option<String> },
    Add { package: String, version: Option<String> },
    Search { query: String },
    Publish,
    Update,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let json_on_error = match &cli.command {
        Commands::Build { output_format, .. }
        | Commands::Test { output_format, .. }
        | Commands::Check { output_format, .. }
        | Commands::Fmt { output_format, .. }
        | Commands::Lint { output_format, .. }
        | Commands::Fix { output_format, .. }
        | Commands::New { output_format, .. }
        | Commands::Clean { output_format, .. }
        | Commands::Explain { output_format, .. } => output_format.is_json_lenient(),
        _ => false,
    };
    let result = match cli.command {
        Commands::Build {
            file,
            output,
            target,
            cpu,
            no_link,
            emit_c,
            emit_llvm,
            no_opt,
            check_leaks,
            release,
            debug,
            locked,
            features,
            no_default_features,
            no_cache,
            heap_bytes,
            profile,
            closure_env_bytes,
            output_format,
        } => output_format.is_json().and_then(|json_mode| {
            resolve_entry_file(file.as_deref()).and_then(|resolved| {
                let no_alloc = match profile.as_deref() {
                    None => false,
                    Some("embedded-no-alloc") => true,
                    Some(other) => {
                        return Err(format!(
                            "unsupported --profile '{}' (expected 'embedded-no-alloc')",
                            other
                        ));
                    }
                };
                if locked {
                    let start_dir = resolved.parent().unwrap_or_else(|| Path::new("."));
                    let manifest = u_compiler::package_manager::discover_manifest(start_dir)
                        .ok_or_else(|| "--locked requires a 'ul.toml' manifest".to_string())?;
                    PackageManager::new().verify_lockfile(&manifest)?;
                }
                let (prof_opt, prof_debug) = resolve_build_profile(&resolved, release, debug);
                let opt_level = if no_opt { 0 } else { prof_opt };
                cmd_build(
                    &resolved,
                    output.as_deref(),
                    target.as_deref(),
                    cpu.as_deref(),
                    no_link,
                    emit_c,
                    emit_llvm,
                    !no_opt && opt_level > 0,
                    opt_level,
                    prof_debug,
                    check_leaks,
                    &features,
                    no_default_features,
                    no_cache,
                    json_mode,
                    json_mode,
                    heap_bytes,
                    no_alloc,
                    closure_env_bytes,
                )
            })
        }),
        Commands::Run {
            file,
            check_leaks,
            features,
            no_default_features,
        } => resolve_entry_file(file.as_deref())
            .and_then(|resolved| cmd_run(&resolved, check_leaks, &features, no_default_features)),
        Commands::Test {
            file,
            filter,
            no_check_leaks,
            features,
            no_default_features,
            output_format,
        } => output_format.is_json().and_then(|json_mode| {
            resolve_test_file(file.as_deref()).and_then(|resolved| {
                cmd_test(
                    &resolved,
                    filter.as_deref(),
                    !no_check_leaks,
                    &features,
                    no_default_features,
                    json_mode,
                )
            })
        }),
        Commands::Check {
            file,
            features,
            no_default_features,
            emit_tokens,
            output_format,
        } => output_format.is_json().and_then(|json_mode| {
            cmd_check(&file, &features, no_default_features, emit_tokens, json_mode)
        }),
        Commands::Fmt {
            file,
            write,
            check,
            output_format,
        } => output_format
            .is_json()
            .and_then(|json_mode| cmd_fmt(&file, write, check, json_mode)),
        Commands::Lint {
            file,
            output_format,
        } => output_format
            .is_json()
            .and_then(|json_mode| cmd_lint(&file, json_mode)),
        Commands::Fix {
            file,
            dry_run,
            output_format,
        } => output_format
            .is_json()
            .and_then(|json_mode| cmd_fix(&file, dry_run, json_mode)),
        Commands::New {
            name,
            template,
            dir,
            output_format,
        } => output_format
            .is_json()
            .and_then(|json_mode| cmd_new(&name, &template, dir.as_deref(), json_mode)),
        Commands::Mcp => u_compiler::mcp::run_mcp_stdio().map(|()| ExitCode::SUCCESS),
        Commands::Clean { dir, output_format } => output_format
            .is_json()
            .and_then(|json_mode| cmd_clean(dir.as_deref(), json_mode)),
        Commands::Explain {
            code,
            list,
            output_format,
        } => output_format
            .is_json()
            .and_then(|json_mode| cmd_explain(code.as_deref(), list, json_mode)),
        Commands::Doc { input, out, format } => cmd_doc(&input, out.as_deref(), &format),
        Commands::Repl => cmd_repl(),
        Commands::Profile {
            input,
            runs,
            no_opt,
        } => cmd_profile(&input, runs, no_opt),
        Commands::Pkg { subcommand } => cmd_pkg(subcommand),
        Commands::App { subcommand } => cmd_app(subcommand),
        Commands::Keystore { subcommand } => cmd_keystore(subcommand),
        Commands::Package {
            target,
            app_dir,
            out,
            entry,
            arch,
            icon,
            bump_version_code,
            min_os,
            dmg,
            sign_identity,
            provisioning_profile,
            notarize_profile,
            gui,
            zip,
            sign_pfx,
            sign_pass_env,
            deb,
            appimage,
            tar_gz,
            base_path,
            pwa,
            htaccess,
            html,
            no_opt,
            keystore,
            alias,
            pass_env,
            package_id,
            release,
            ul_mode,
            wasm_out,
            heap_bytes,
            abis,
            permissions,
            features,
            plugins,
            stage_only,
            api_version,
            cert,
            profile,
            key_pass_env,
        } => cmd_package(
            &target,
            app_dir.as_deref(),
            out.as_deref(),
            entry.as_deref(),
            arch.as_deref(),
            icon.as_deref(),
            bump_version_code,
            min_os.as_deref(),
            dmg,
            sign_identity.as_deref(),
            provisioning_profile.as_deref(),
            notarize_profile.as_deref(),
            gui,
            zip,
            sign_pfx.as_deref(),
            sign_pass_env.as_deref(),
            deb,
            appimage,
            tar_gz,
            base_path.as_deref(),
            pwa,
            htaccess,
            html.as_deref(),
            no_opt,
            keystore.as_deref(),
            alias.as_deref(),
            pass_env.as_deref(),
            package_id.as_deref(),
            release,
            ul_mode.as_deref(),
            wasm_out.as_deref(),
            heap_bytes,
            &abis,
            &permissions,
            &features,
            &plugins,
            stage_only,
            api_version,
            cert.as_deref(),
            profile.as_deref(),
            key_pass_env.as_deref(),
        ),
        Commands::Dev {
            target,
            dir,
            entry,
            host,
            port,
            base_path,
            pwa,
            htaccess,
            html,
        } => cmd_dev(
            &target,
            dir.as_deref(),
            entry.as_deref(),
            &host,
            port,
            base_path.as_deref(),
            pwa,
            htaccess,
            html.as_deref(),
        ),
        Commands::Ai { subcommand } => cmd_ai(subcommand),
        Commands::Studio { dir, port, no_open } => cmd_studio(dir.as_deref(), port, no_open),
        Commands::Deploy {
            target,
            apk,
            hap,
            package_id,
            ability,
        } => cmd_deploy(
            &target,
            apk.as_deref(),
            hap.as_deref(),
            package_id.as_deref(),
            ability.as_deref(),
        ),
    };

    match result {
        Ok(code) => code,
        Err(msg) => {
            if json_on_error {
                let payload = serde_json::json!({
                    "ok": false,
                    "success": false,
                    "error": msg,
                    "diagnostics": []
                });
                let _ = print_json(&payload);
            } else {
                eprintln!("error: {}", msg);
            }
            ExitCode::FAILURE
        }
    }
}

fn resolve_entry_file(explicit: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(p) = explicit {
        return Ok(p.to_path_buf());
    }
    let manifest_path = Path::new("ul.toml");
    if !manifest_path.is_file() {
        return Err("no input file specified and no 'ul.toml' found in current directory".to_string());
    }
    let pm = PackageManager::new();
    let pkg = pm.read_manifest(manifest_path)?;
    if let Some(bin) = pkg.bin.first() {
        return Ok(PathBuf::from(&bin.path));
    }
    let default_main = PathBuf::from("src/main.ul");
    if default_main.is_file() {
        return Ok(default_main);
    }
    Err("ul.toml has no [[bin]] target and src/main.ul does not exist".to_string())
}

fn resolve_test_file(explicit: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(p) = explicit {
        return Ok(p.to_path_buf());
    }
    let manifest_path = Path::new("ul.toml");
    if manifest_path.is_file() {
        let pm = PackageManager::new();
        let pkg = pm.read_manifest(manifest_path)?;
        if let Some(lib) = pkg.lib {
            let p = PathBuf::from(&lib.path);
            if p.is_file() {
                return Ok(p);
            }
        }
        if let Some(bin) = pkg.bin.first() {
            return Ok(PathBuf::from(&bin.path));
        }
    }
    for cand in ["src/lib.ul", "src/main.ul"] {
        let p = PathBuf::from(cand);
        if p.is_file() {
            return Ok(p);
        }
    }
    if Path::new("tests").is_dir() {
        return Ok(PathBuf::from("tests"));
    }
    Err("no test file specified and no 'ul.toml' / src/lib.ul / src/main.ul found".to_string())
}

fn resolve_build_profile(file: &Path, release: bool, force_debug: bool) -> (u8, bool) {
    let default_opt = if release { 3 } else { 2 };
    let default_debug = force_debug;
    let start_dir = file.parent().unwrap_or_else(|| Path::new("."));
    let Some(manifest_path) = u_compiler::package_manager::discover_manifest(start_dir) else {
        return (default_opt, default_debug);
    };
    let Ok(pkg) = PackageManager::new().read_manifest(&manifest_path) else {
        return (default_opt, default_debug);
    };
    let prof = if release {
        pkg.profile.release
    } else {
        pkg.profile.dev
    };
    match prof {
        Some(cfg) => (
            cfg.opt_level.unwrap_or(default_opt).min(3),
            force_debug || cfg.debug.unwrap_or(default_debug),
        ),
        None => (default_opt, default_debug),
    }
}

struct ProjectContext {
    manifest_dir: Option<PathBuf>,
    manifest: Option<Package>,
    enabled_features: HashSet<String>,
    package_roots: Option<HashMap<String, PathBuf>>,
}

fn is_wasi_target(target: Option<&str>) -> bool {
    target
        .map(|t| t.to_ascii_lowercase().contains("wasi"))
        .unwrap_or(false)
}

fn is_freestanding_wasm_target(target: Option<&str>) -> bool {
    target
        .map(|t| {
            let lower = t.to_ascii_lowercase();
            lower.contains("wasm") && !lower.contains("wasi")
        })
        .unwrap_or(false)
}

fn normalize_zig_target_triple(target: &str) -> String {
    let lower = target.to_ascii_lowercase();
    if lower == "wasm32-wasi" || lower == "wasm32-wasip1" {
        "wasm32-wasi-musl".to_string()
    } else {
        target.to_string()
    }
}

fn validate_cpu_flag(cpu: &str) -> Result<(), String> {
    if cpu.is_empty() || cpu.starts_with('-') {
        return Err(format!("invalid --cpu value '{}'", cpu));
    }
    if !cpu
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '+' | '-'))
    {
        return Err(format!("invalid --cpu value '{}'", cpu));
    }
    Ok(())
}

fn cpu_flag_for_toolchain(cpu: &str, is_zig: bool) -> Result<String, String> {
    validate_cpu_flag(cpu)?;
    if is_zig {
        let normalized = match cpu {
            "x86-64-v2" => "x86_64_v2",
            "x86-64-v3" => "x86_64_v3",
            "x86-64-v4" => "x86_64_v4",
            "x86-64" => "x86_64",
            other => other,
        };
        Ok(format!("-mcpu={}", normalized))
    } else {
        let normalized = match cpu {
            "x86_64_v2" => "x86-64-v2",
            "x86_64_v3" => "x86-64-v3",
            "x86_64_v4" => "x86-64-v4",
            "x86_64" => "x86-64",
            other => other,
        };
        Ok(format!("-march={}", normalized))
    }
}

fn is_bare_metal_target(target: Option<&str>) -> bool {
    target
        .map(|t| {
            let lower = t.to_ascii_lowercase();
            lower.contains("none-elf")
                || lower.contains("freestanding")
                || lower.contains("unknown-elf")
        })
        .unwrap_or(false)
}

fn target_os_from_triple(target: Option<&str>) -> String {
    match target {
        Some(t) => {
            let lower = t.to_ascii_lowercase();
            if lower.contains("wasi") {
                "wasi".to_string()
            } else if lower.contains("wasm") {
                "wasm".to_string()
            } else if lower.contains("windows") || lower.contains("mingw") || lower.contains("msvc")
            {
                "windows".to_string()
            } else if lower.contains("darwin") || lower.contains("macos") || lower.contains("apple")
            {
                "macos".to_string()
            } else if lower.contains("linux") {
                "linux".to_string()
            } else if lower.contains("none-elf")
                || lower.contains("freestanding")
                || lower.contains("unknown-elf")
            {
                "freestanding".to_string()
            } else {
                u_compiler::ast::default_target_os().to_string()
            }
        }
        None => u_compiler::ast::default_target_os().to_string(),
    }
}

fn target_meta_from_triple(target: Option<&str>) -> (&'static str, &'static str, &'static str) {
    match target {
        Some(t) => {
            let lower = t.to_ascii_lowercase();
            if lower.starts_with("riscv32") {
                let env = if lower.contains("linux") {
                    "linux"
                } else {
                    "freestanding"
                };
                ("riscv32", "32", env)
            } else if lower.starts_with("riscv64") {
                let env = if lower.contains("linux") {
                    "linux"
                } else {
                    "freestanding"
                };
                ("riscv64", "64", env)
            } else if lower.contains("wasi") {
                ("wasm32", "32", "wasi")
            } else if lower.contains("wasm32") || lower.contains("wasm") {
                ("wasm32", "32", "wasm")
            } else if lower.starts_with("aarch64") || lower.starts_with("arm64") {
                let env = if lower.contains("linux") {
                    "linux"
                } else if lower.contains("apple") || lower.contains("darwin") {
                    "macos"
                } else {
                    u_compiler::ast::default_target_env()
                };
                ("aarch64", "64", env)
            } else if lower.starts_with("x86_64") || lower.starts_with("amd64") {
                let env = if lower.contains("windows") {
                    "windows"
                } else if lower.contains("linux") {
                    "linux"
                } else if lower.contains("apple") || lower.contains("darwin") {
                    "macos"
                } else {
                    u_compiler::ast::default_target_env()
                };
                ("x86_64", "64", env)
            } else {
                (
                    u_compiler::ast::default_target_arch(),
                    u_compiler::ast::default_target_pointer_width(),
                    u_compiler::ast::default_target_env(),
                )
            }
        }
        None => (
            u_compiler::ast::default_target_arch(),
            u_compiler::ast::default_target_pointer_width(),
            u_compiler::ast::default_target_env(),
        ),
    }
}

fn llvm_layout_from_triple(target: Option<&str>) -> u_compiler::codegen::llvm::TargetLayout {
    match target {
        Some(t) => {
            let lower = t.to_ascii_lowercase();
            if lower.starts_with("riscv32") && lower.contains("linux") {
                u_compiler::codegen::llvm::TargetLayout::riscv32_linux()
            } else if lower.starts_with("riscv32") {
                u_compiler::codegen::llvm::TargetLayout::riscv32_freestanding()
            } else if lower.starts_with("riscv64") {
                u_compiler::codegen::llvm::TargetLayout::riscv64_linux()
            } else {
                u_compiler::codegen::llvm::TargetLayout::host_default()
            }
        }
        None => u_compiler::codegen::llvm::TargetLayout::host_default(),
    }
}

fn resolve_project_context(
    file: &Path,
    cli_features: &[String],
    no_default_features: bool,
    target: Option<&str>,
) -> Result<ProjectContext, String> {
    let start_dir = file.parent().unwrap_or_else(|| Path::new("."));
    if let Some(manifest_path) = u_compiler::package_manager::discover_manifest(start_dir) {
        let manifest = PackageManager::new().read_manifest(&manifest_path)?;
        let enabled_features =
            manifest.resolve_enabled_features(cli_features, no_default_features)?;
        let manifest_dir = manifest_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        let cache_dir = u_compiler::package_manager::default_cache_dir();
        let package_roots = manifest.resolve_dependency_roots_with_features(
            &manifest_dir,
            &cache_dir,
            target,
            &enabled_features,
        );
        Ok(ProjectContext {
            manifest_dir: Some(manifest_dir),
            manifest: Some(manifest),
            enabled_features,
            package_roots: Some(package_roots),
        })
    } else {
        let mut enabled_features = HashSet::new();
        for raw in cli_features {
            for part in raw.split(',') {
                let f = part.trim();
                if !f.is_empty() {
                    enabled_features.insert(f.to_string());
                }
            }
        }
        Ok(ProjectContext {
            manifest_dir: None,
            manifest: None,
            enabled_features,
            package_roots: None,
        })
    }
}

fn run_build_script(
    manifest_dir: &Path,
    manifest: &Package,
    enabled_features: &HashSet<String>,
    main_file: &Path,
    quiet: bool,
) -> Result<(), String> {
    let build_ul = manifest_dir.join("build.ul");
    if !build_ul.is_file() {
        return Ok(());
    }
    if let (Ok(canon_build), Ok(canon_main)) = (
        std::fs::canonicalize(&build_ul),
        std::fs::canonicalize(main_file),
    ) {
        if canon_build == canon_main {
            return Ok(());
        }
    }

    let source = std::fs::read_to_string(&build_ul)
        .map_err(|e| format!("failed to read build script '{}': {}", build_ul.display(), e))?;
    let display = build_ul.display().to_string();

    let cache_dir = u_compiler::package_manager::default_cache_dir();
    let build_dep_roots = manifest.resolve_build_dependency_roots(manifest_dir, &cache_dir);
    let options = CompileOptions {
        enabled_features: enabled_features.clone(),
        target_os: u_compiler::ast::default_target_os().to_string(),
        optimize: false,
    };

    let compiled = u_compiler::compile_to_c_with_package_roots(
        &source,
        Some(manifest_dir),
        &options,
        build_dep_roots,
    )
    .map_err(|diags| {
        let mut msg = format!("build script '{}' failed to compile:\n", display);
        for d in &diags {
            msg.push_str(&d.format_with_source(&display, Some(&source)));
        }
        msg
    })?;

    let tmp_dir = create_temp_build_dir()?;
    let tmp_c = tmp_dir.join("build_script.c");
    let bin_name = if cfg!(windows) {
        "build_script.exe"
    } else {
        "build_script"
    };
    let bin_path = tmp_dir.join(bin_name);
    std::fs::write(&tmp_c, &compiled.c_code)
        .map_err(|e| format!("failed to write temporary build script C file: {}", e))?;

    let cc_res = invoke_c_compiler(
        &tmp_c,
        &bin_path,
        None,
        1,
        false,
        false,
        compiled.has_gui,
        compiled.uses_async,
        compiled.uses_actors,
        compiled.uses_net,
        compiled.uses_sync,
        false,
        cfg!(windows),
        false,
        None,
    );
    if let Err(e) = cc_res {
        let _ = std::fs::remove_dir_all(&tmp_dir);
        return Err(format!("failed to compile build script '{}': {}", display, e));
    }

    if !quiet {
        println!("Running build script: {}", build_ul.display());
    }

    let abs_manifest_dir =
        std::fs::canonicalize(manifest_dir).unwrap_or_else(|_| manifest_dir.to_path_buf());
    let status = Command::new(&bin_path)
        .current_dir(manifest_dir)
        .env("UL_PACKAGE_NAME", &manifest.package.name)
        .env("UL_PACKAGE_VERSION", &manifest.package.version)
        .env("UL_MANIFEST_DIR", &abs_manifest_dir)
        .status()
        .map_err(|e| format!("failed to execute build script '{}': {}", display, e))?;

    let _ = std::fs::remove_dir_all(&tmp_dir);

    if !status.success() {
        let code = status
            .code()
            .map(|c| c.to_string())
            .unwrap_or_else(|| "signal".to_string());
        return Err(format!(
            "build script '{}' exited with status {}",
            display, code
        ));
    }
    Ok(())
}

fn format_token_text(token: &u_compiler::lexer::Token) -> String {
    let kind = u_compiler::lexer::token_kind_label(&token.kind);
    let prefix = format!(
        "{}:{} {}..{} {}",
        token.span.line, token.span.column, token.span.start, token.span.end, kind
    );
    match &token.kind {
        u_compiler::lexer::TokenKind::Ident(s) => format!("{}({})", prefix, s),
        u_compiler::lexer::TokenKind::Int(v) => format!("{}({})", prefix, v),
        u_compiler::lexer::TokenKind::Float(v) => format!("{}({})", prefix, v),
        u_compiler::lexer::TokenKind::Char(c) => format!("{}({:?})", prefix, c),
        u_compiler::lexer::TokenKind::Str(s) => format!("{}({:?})", prefix, s),
        u_compiler::lexer::TokenKind::FStr(s) => format!("{}(f{:?})", prefix, s),
        _ => prefix,
    }
}

fn cmd_check(
    file: &Path,
    cli_features: &[String],
    no_default_features: bool,
    emit_tokens: bool,
    json_mode: bool,
) -> Result<ExitCode, String> {
    let source = std::fs::read_to_string(file)
        .map_err(|e| format!("failed to read '{}': {}", file.display(), e))?;
    let display = file.display().to_string();

    if emit_tokens {
        match u_compiler::lexer::Lexer::new(&source).tokenize() {
            Ok(tokens) => {
                if json_mode {
                    let tokens_json: Vec<serde_json::Value> = tokens
                        .iter()
                        .map(|tok| {
                            serde_json::json!({
                                "kind": u_compiler::lexer::token_kind_label(&tok.kind),
                                "lexeme_or_value": u_compiler::lexer::token_value_json(&tok.kind),
                                "span": {
                                    "start": tok.span.start,
                                    "end": tok.span.end,
                                    "line": tok.span.line,
                                    "column": tok.span.column,
                                }
                            })
                        })
                        .collect();
                    let payload = serde_json::json!({
                        "ok": true,
                        "success": true,
                        "command": "check",
                        "file": display,
                        "error_count": 0,
                        "warning_count": 0,
                        "tokens": tokens_json,
                        "diagnostics": []
                    });
                    print_json(&payload)?;
                } else {
                    for tok in &tokens {
                        println!("{}", format_token_text(tok));
                    }
                }
                return Ok(ExitCode::SUCCESS);
            }
            Err(diag) => {
                if json_mode {
                    let payload = serde_json::json!({
                        "ok": false,
                        "success": false,
                        "command": "check",
                        "file": display,
                        "error_count": 1,
                        "warning_count": 0,
                        "tokens": [],
                        "diagnostics": [diag]
                    });
                    print_json(&payload)?;
                } else {
                    eprint!("{}", diag.format_with_source(&display, Some(&source)));
                }
                return Ok(ExitCode::FAILURE);
            }
        }
    }

    let ctx = resolve_project_context(file, cli_features, no_default_features, None)?;
    let options = CompileOptions {
        enabled_features: ctx.enabled_features,
        target_os: u_compiler::ast::default_target_os().to_string(),
        optimize: false,
    };
    let check_res = match ctx.package_roots {
        Some(roots) => u_compiler::check_source_with_package_roots(
            &source,
            file.parent(),
            &options,
            roots,
        ),
        None => u_compiler::check_source_with_options(&source, file.parent(), &options),
    };
    match check_res {
        Ok(()) => {
            if json_mode {
                let payload = serde_json::json!({
                    "ok": true,
                    "success": true,
                    "command": "check",
                    "file": display,
                    "error_count": 0,
                    "warning_count": 0,
                    "diagnostics": []
                });
                print_json(&payload)?;
            } else {
                println!("OK: {} passed all checks", display);
            }
            Ok(ExitCode::SUCCESS)
        }
        Err(diags) => {
            if json_mode {
                let (error_count, warning_count) = count_diagnostics(&diags);
                let payload = serde_json::json!({
                    "ok": false,
                    "success": false,
                    "command": "check",
                    "file": display,
                    "error_count": error_count,
                    "warning_count": warning_count,
                    "diagnostics": diags
                });
                print_json(&payload)?;
            } else {
                for d in &diags {
                    eprint!("{}", d.format_with_source(&display, Some(&source)));
                }
            }
            Ok(ExitCode::FAILURE)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn cmd_build(
    file: &Path,
    output: Option<&Path>,
    target: Option<&str>,
    cpu: Option<&str>,
    no_link: bool,
    emit_c: bool,
    emit_llvm: bool,
    optimize: bool,
    opt_level: u8,
    debug_info: bool,
    check_leaks: bool,
    cli_features: &[String],
    no_default_features: bool,
    no_cache: bool,
    quiet: bool,
    json_mode: bool,
    heap_bytes: Option<usize>,
    no_alloc: bool,
    closure_env_bytes: Option<usize>,
) -> Result<ExitCode, String> {
    let ctx = resolve_project_context(file, cli_features, no_default_features, target)?;
    if let (Some(manifest_dir), Some(manifest)) = (&ctx.manifest_dir, &ctx.manifest) {
        run_build_script(
            manifest_dir,
            manifest,
            &ctx.enabled_features,
            file,
            quiet || json_mode,
        )?;
    }

    let source = std::fs::read_to_string(file)
        .map_err(|e| format!("failed to read '{}': {}", file.display(), e))?;
    let display = file.display().to_string();

    if let Some(c) = cpu {
        validate_cpu_flag(c)?;
    }

    let is_wasi = is_wasi_target(target);
    let is_wasm_target = is_freestanding_wasm_target(target);
    let is_bare_metal = !is_wasm_target && !is_wasi && is_bare_metal_target(target);
    let is_windows_target = target
        .map(|t| t.contains("windows"))
        .unwrap_or(cfg!(windows));
    let target_os = target_os_from_triple(target);
    let (target_arch, target_ptr_width, target_env) = target_meta_from_triple(target);

    let stem = file
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty() && !s.starts_with('-'))
        .ok_or_else(|| format!("invalid input file name '{}'", file.display()))?;

    let emit_build_ok = |out_path: &Path, cached: bool| -> Result<(), String> {
        if json_mode {
            let payload = serde_json::json!({
                "ok": true,
                "success": true,
                "command": "build",
                "file": display,
                "output": out_path.display().to_string(),
                "cached": cached,
                "error_count": 0,
                "warning_count": 0,
                "diagnostics": []
            });
            print_json(&payload)?;
        }
        Ok(())
    };

    let emit_build_err = |diags: &[Diagnostic]| -> Result<(), String> {
        if json_mode {
            let (error_count, warning_count) = count_diagnostics(diags);
            let payload = serde_json::json!({
                "ok": false,
                "success": false,
                "command": "build",
                "file": display,
                "output": serde_json::Value::Null,
                "cached": false,
                "error_count": error_count,
                "warning_count": warning_count,
                "diagnostics": diags
            });
            print_json(&payload)?;
        } else {
            for d in diags {
                eprint!("{}", d.format_with_source(&display, Some(&source)));
            }
        }
        Ok(())
    };

    if emit_llvm {
        let options = CompileOptions {
            enabled_features: ctx.enabled_features,
            target_os,
            optimize,
        };
        let layout = llvm_layout_from_triple(target);
        let ll_code = match u_compiler::compile_to_llvm_ir_with_layout(
            &source,
            file.parent(),
            &options,
            layout,
            target_arch,
            target_ptr_width,
            target_env,
        ) {
            Ok(ir) => ir,
            Err(diags) => {
                emit_build_err(&diags)?;
                return Ok(ExitCode::FAILURE);
            }
        };
        let ll_out = output
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(format!("{}.ll", stem)));
        std::fs::write(&ll_out, &ll_code)
            .map_err(|e| format!("failed to write '{}': {}", ll_out.display(), e))?;
        if json_mode {
            emit_build_ok(&ll_out, false)?;
        } else {
            println!("Generated LLVM IR: {}", ll_out.display());
        }
        return Ok(ExitCode::SUCCESS);
    }

    let cache_key = if !no_cache {
        let input = build_cache::BuildCacheInput {
            root_file: file,
            source: &source,
            manifest_dir: ctx.manifest_dir.as_deref(),
            target,
            cpu,
            target_os: &target_os,
            is_wasm_target,
            is_windows_target,
            opt_level,
            optimize,
            debug_info,
            check_leaks,
            no_alloc,
            heap_bytes,
            closure_env_bytes,
            enabled_features: &ctx.enabled_features,
            package_roots: ctx.package_roots.as_ref(),
        };
        Some(build_cache::BuildCacheKey::compute(&input))
    } else {
        None
    };

    if no_link {
        let c_out = output
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(format!("{}.c", stem)));
        if let Some(key) = &cache_key {
            if let Some(cached_c) = key.lookup_cached_c() {
                std::fs::write(&c_out, &cached_c)
                    .map_err(|e| format!("failed to write '{}': {}", c_out.display(), e))?;
                if json_mode {
                    emit_build_ok(&c_out, true)?;
                } else {
                    println!("Generated C: {}", c_out.display());
                }
                return Ok(ExitCode::SUCCESS);
            }
        }
    }

    let bin_out = match output {
        Some(p) => p.to_path_buf(),
        None => {
            if is_wasm_target || is_wasi {
                PathBuf::from(format!("{}.wasm", stem))
            } else if is_windows_target {
                PathBuf::from(format!("{}.exe", stem))
            } else {
                PathBuf::from(stem)
            }
        }
    };

    if !no_link {
        if let Some(key) = &cache_key {
            let cached_bin = key.lookup_cached_bin();
            let cached_c = if emit_c { key.lookup_cached_c() } else { None };
            let cache_hit = cached_bin.is_some() && (!emit_c || cached_c.is_some());
            if cache_hit {
                if let Some(src_bin) = cached_bin {
                    if std::fs::copy(&src_bin, &bin_out).is_ok() {
                        if let Some(c_code) = cached_c {
                            let c_copy = bin_out.with_extension("c");
                            let _ = std::fs::write(&c_copy, c_code);
                        }
                        if json_mode {
                            emit_build_ok(&bin_out, true)?;
                        } else if !quiet {
                            println!("Built: {}", bin_out.display());
                        }
                        return Ok(ExitCode::SUCCESS);
                    }
                }
            }
        }
    }

    let options = CompileOptions {
        enabled_features: ctx.enabled_features,
        target_os,
        optimize,
    };
    let compiled = if is_bare_metal {
        let default_heap = if no_alloc { 0 } else { 4096 };
        let mut fs_cfg = u_compiler::codegen::wasm::FreestandingConfig::bare_metal(
            heap_bytes.unwrap_or(default_heap),
        );
        if let Some(env_bytes) = closure_env_bytes {
            fs_cfg.closure_env_bytes = env_bytes;
        }
        u_compiler::compile_to_freestanding_c_with_options(
            &source,
            file.parent(),
            &options,
            fs_cfg,
            target_arch,
            target_ptr_width,
            target_env,
            no_alloc,
        )
    } else {
        match (is_wasm_target, ctx.package_roots) {
            (true, Some(roots)) => u_compiler::compile_to_wasm_c_with_package_roots(
                &source,
                file.parent(),
                &options,
                roots,
            ),
            (true, None) => {
                u_compiler::compile_to_wasm_c_with_options(&source, file.parent(), &options)
            }
            (false, roots) => {
                let debug_source = if debug_info {
                    Some(display.as_str())
                } else {
                    None
                };
                u_compiler::compile_to_c_with_target_meta_and_source(
                    &source,
                    file.parent(),
                    &options,
                    roots,
                    target_arch,
                    target_ptr_width,
                    target_env,
                    debug_source,
                )
            }
        }
    };
    let compiled = match compiled {
        Ok(c) => c,
        Err(diags) => {
            emit_build_err(&diags)?;
            return Ok(ExitCode::FAILURE);
        }
    };

    if let Some(key) = &cache_key {
        key.store_c(&compiled.c_code);
    }

    if no_link {
        let c_out = output
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(format!("{}.c", stem)));
        std::fs::write(&c_out, &compiled.c_code)
            .map_err(|e| format!("failed to write '{}': {}", c_out.display(), e))?;
        if json_mode {
            emit_build_ok(&c_out, false)?;
        } else {
            println!("Generated C: {}", c_out.display());
        }
        return Ok(ExitCode::SUCCESS);
    }

    // Always write intermediate C in an isolated temporary directory (never pollute CWD)
    let tmp_dir = create_temp_build_dir()?;
    let tmp_c = tmp_dir.join(format!("{}.c", stem));
    std::fs::write(&tmp_c, &compiled.c_code)
        .map_err(|e| format!("failed to write temporary C file: {}", e))?;

    if emit_c {
        let c_copy = bin_out.with_extension("c");
        let _ = std::fs::write(&c_copy, &compiled.c_code);
    }

    let compile_res = invoke_c_compiler(
        &tmp_c,
        &bin_out,
        target,
        opt_level,
        debug_info,
        check_leaks,
        compiled.has_gui,
        compiled.uses_async,
        compiled.uses_actors,
        compiled.uses_net,
        compiled.uses_sync,
        is_wasm_target,
        is_windows_target,
        is_wasi,
        cpu,
    );
    let _ = std::fs::remove_dir_all(&tmp_dir);
    compile_res?;

    if let Some(key) = &cache_key {
        key.store_bin(&bin_out);
    }

    if json_mode {
        emit_build_ok(&bin_out, false)?;
    } else if !quiet {
        println!("Built: {}", bin_out.display());
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_run(
    file: &Path,
    check_leaks: bool,
    cli_features: &[String],
    no_default_features: bool,
) -> Result<ExitCode, String> {
    let tmp_dir = create_temp_build_dir()?;
    let bin_name = if cfg!(windows) { "u_run.exe" } else { "u_run" };
    let bin_path = tmp_dir.join(bin_name);

    let build_code = cmd_build(
        file,
        Some(&bin_path),
        None,
        None,
        false,
        false,
        false,
        true,
        2,
        false,
        check_leaks,
        cli_features,
        no_default_features,
        false,
        true,
        false,
        None,
        false,
        None,
    )?;
    if build_code != ExitCode::SUCCESS {
        let _ = std::fs::remove_dir_all(&tmp_dir);
        return Ok(build_code);
    }

    let mut run_cmd = Command::new(&bin_path);
    u_compiler::ai_assistant::sanitize_child_command(&mut run_cmd);
    let status = run_cmd
        .status()
        .map_err(|e| format!("failed to execute '{}': {}", bin_path.display(), e))?;

    let _ = std::fs::remove_dir_all(&tmp_dir);
    let code = status.code().unwrap_or(1);
    Ok(ExitCode::from(code.clamp(0, 255) as u8))
}

const TEST_SKIP_DIRS: &[&str] = &["target", ".git", "build", "node_modules"];

fn source_has_test_functions(source: &str) -> bool {
    if !source.contains("test_") && !source.contains("test") {
        return false;
    }
    let Ok(tokens) = u_compiler::lexer::Lexer::new(source).tokenize() else {
        return false;
    };
    let Ok(program) = u_compiler::parser::Parser::new(tokens).parse() else {
        return false;
    };
    program.declarations.iter().any(|decl| {
        matches!(
            decl,
            u_compiler::ast::Declaration::Function(f)
                if (f.is_test || f.name.starts_with("test_"))
                    && !f.is_ignore
                    && f.params.is_empty()
                    && f.type_params.is_empty()
                    && !f.is_async
                    && f.return_type == u_compiler::ast::Type::Void
        )
    })
}

fn collect_ul_test_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = std::fs::read_dir(dir)
        .map_err(|e| format!("failed to read directory '{}': {}", dir.display(), e))?;
    for entry in entries {
        let entry = entry
            .map_err(|e| format!("failed to read entry in '{}': {}", dir.display(), e))?;
        let path = entry.path();
        if path.is_dir() {
            let skip = path
                .file_name()
                .and_then(|n| n.to_str())
                .map(|n| TEST_SKIP_DIRS.contains(&n))
                .unwrap_or(false);
            if !skip {
                collect_ul_test_files(&path, out)?;
            }
        } else if path.extension().and_then(|e| e.to_str()) == Some("ul") {
            let source = std::fs::read_to_string(&path)
                .map_err(|e| format!("failed to read '{}': {}", path.display(), e))?;
            if source_has_test_functions(&source) {
                out.push(path);
            }
        }
    }
    Ok(())
}

fn discover_ul_test_files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    if dir.is_file() {
        return Ok(vec![dir.to_path_buf()]);
    }
    if dir.is_dir() {
        let mut files = Vec::new();
        collect_ul_test_files(dir, &mut files)?;
        files.sort();
        return Ok(files);
    }
    Err(format!("test target '{}' does not exist", dir.display()))
}

struct SingleTestRun {
    ok: bool,
    total: usize,
    passed: usize,
    failed: usize,
    error_count: usize,
    warning_count: usize,
    compile_failed: bool,
    payload: serde_json::Value,
}

fn run_single_test_file(
    file: &Path,
    filter: Option<&str>,
    check_leaks: bool,
    cli_features: &[String],
    no_default_features: bool,
    json_mode: bool,
    capture_output: bool,
    skip_empty_output: bool,
) -> Result<SingleTestRun, String> {
    let source = std::fs::read_to_string(file)
        .map_err(|e| format!("failed to read '{}': {}", file.display(), e))?;
    let display = file.display().to_string();

    let ctx = resolve_project_context(file, cli_features, no_default_features, None)?;
    let options = CompileOptions {
        enabled_features: ctx.enabled_features,
        target_os: u_compiler::ast::default_target_os().to_string(),
        optimize: false,
    };

    let compiled_res = match ctx.package_roots {
        Some(roots) => u_compiler::compile_tests_to_c_with_package_roots(
            &source,
            file.parent(),
            filter,
            &options,
            roots,
        ),
        None => {
            u_compiler::compile_tests_to_c_with_options(&source, file.parent(), filter, &options)
        }
    };
    let (compiled, tests) = match compiled_res {
        Ok(res) => res,
        Err(diags) => {
            let (error_count, warning_count) = count_diagnostics(&diags);
            if !json_mode {
                for d in &diags {
                    eprint!("{}", d.format_with_source(&display, Some(&source)));
                }
            }
            let payload = serde_json::json!({
                "ok": false,
                "success": false,
                "command": "test",
                "file": display,
                "total": 0,
                "passed": 0,
                "failed": 0,
                "tests": [],
                "error_count": error_count,
                "warning_count": warning_count,
                "diagnostics": diags
            });
            return Ok(SingleTestRun {
                ok: false,
                total: 0,
                passed: 0,
                failed: 0,
                error_count,
                warning_count,
                compile_failed: true,
                payload,
            });
        }
    };

    if tests.is_empty() {
        if !json_mode && !skip_empty_output {
            println!("running 0 test(s) from {}", display);
            println!("test result: ok. 0 passed; 0 failed");
        }
        let payload = serde_json::json!({
            "ok": true,
            "success": true,
            "command": "test",
            "file": display,
            "total": 0,
            "passed": 0,
            "failed": 0,
            "tests": [],
            "error_count": 0,
            "warning_count": 0,
            "diagnostics": []
        });
        return Ok(SingleTestRun {
            ok: true,
            total: 0,
            passed: 0,
            failed: 0,
            error_count: 0,
            warning_count: 0,
            compile_failed: false,
            payload,
        });
    }

    if !json_mode {
        println!("running {} test(s) from {}", tests.len(), display);
    }

    let tmp_dir = create_temp_build_dir()?;
    let tmp_c = tmp_dir.join("u_test_harness.c");
    let bin_name = if cfg!(windows) {
        "u_test_harness.exe"
    } else {
        "u_test_harness"
    };
    let bin_path = tmp_dir.join(bin_name);
    std::fs::write(&tmp_c, &compiled.c_code)
        .map_err(|e| format!("failed to write temporary test C file: {}", e))?;

    let cc_res = invoke_c_compiler(
        &tmp_c,
        &bin_path,
        None,
        1,
        true,
        check_leaks,
        compiled.has_gui,
        compiled.uses_async,
        compiled.uses_actors,
        compiled.uses_net,
        compiled.uses_sync,
        false,
        cfg!(windows),
        false,
        None,
    );
    if let Err(e) = cc_res {
        let _ = std::fs::remove_dir_all(&tmp_dir);
        return Err(e);
    }

    let mut test_cmd = Command::new(&bin_path);
    u_compiler::ai_assistant::sanitize_child_command(&mut test_cmd);
    if capture_output {
        let output = test_cmd
            .output()
            .map_err(|e| format!("failed to run test harness '{}': {}", bin_path.display(), e))?;
        let _ = std::fs::remove_dir_all(&tmp_dir);
        let stdout_str = String::from_utf8_lossy(&output.stdout);
        let stderr_str = String::from_utf8_lossy(&output.stderr);
        if !json_mode {
            print!("{}", stdout_str);
            eprint!("{}", stderr_str);
        }
        let ok = output.status.success();
        let mut passed_names: HashSet<String> = HashSet::new();
        for line in stdout_str.lines() {
            if let Some(rest) = line.strip_prefix("test ") {
                if let Some(name) = rest.strip_suffix(" ... ok") {
                    passed_names.insert(name.to_string());
                }
            }
        }
        let test_results: Vec<serde_json::Value> = tests
            .iter()
            .map(|name| {
                let status = if passed_names.contains(name) || ok {
                    "ok"
                } else {
                    "failed"
                };
                serde_json::json!({ "name": name, "status": status })
            })
            .collect();
        let passed = test_results
            .iter()
            .filter(|t| t["status"] == "ok")
            .count();
        let failed = tests.len().saturating_sub(passed);
        let payload = serde_json::json!({
            "ok": ok,
            "success": ok,
            "command": "test",
            "file": display,
            "total": tests.len(),
            "passed": passed,
            "failed": failed,
            "tests": test_results,
            "stdout": stdout_str.as_ref(),
            "stderr": stderr_str.as_ref(),
            "error_count": 0,
            "warning_count": 0,
            "diagnostics": []
        });
        Ok(SingleTestRun {
            ok,
            total: tests.len(),
            passed,
            failed,
            error_count: 0,
            warning_count: 0,
            compile_failed: false,
            payload,
        })
    } else {
        let status = test_cmd
            .status()
            .map_err(|e| format!("failed to run test harness '{}': {}", bin_path.display(), e))?;
        let _ = std::fs::remove_dir_all(&tmp_dir);
        let ok = status.success();
        Ok(SingleTestRun {
            ok,
            total: tests.len(),
            passed: if ok { tests.len() } else { 0 },
            failed: if ok { 0 } else { tests.len() },
            error_count: 0,
            warning_count: 0,
            compile_failed: false,
            payload: serde_json::Value::Null,
        })
    }
}

fn cmd_test(
    file: &Path,
    filter: Option<&str>,
    check_leaks: bool,
    cli_features: &[String],
    no_default_features: bool,
    json_mode: bool,
) -> Result<ExitCode, String> {
    if !file.is_dir() {
        let res = run_single_test_file(
            file,
            filter,
            check_leaks,
            cli_features,
            no_default_features,
            json_mode,
            json_mode,
            false,
        )?;
        if json_mode {
            print_json(&res.payload)?;
        }
        return Ok(if res.ok {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        });
    }

    let discovered = discover_ul_test_files(file)?;
    let dir_display = file.display().to_string();
    if discovered.is_empty() {
        if json_mode {
            let payload = serde_json::json!({
                "ok": true,
                "success": true,
                "command": "test",
                "directory": dir_display,
                "files_run": 0,
                "total": 0,
                "passed": 0,
                "failed": 0,
                "files": [],
                "error_count": 0,
                "warning_count": 0,
                "diagnostics": []
            });
            print_json(&payload)?;
        } else {
            println!("running 0 test(s) across 0 file(s) in {}", dir_display);
            println!("test result: ok. 0 passed; 0 failed; 0 file(s)");
        }
        return Ok(ExitCode::SUCCESS);
    }

    let mut all_ok = true;
    let mut files_run = 0usize;
    let mut file_errors = 0usize;
    let mut total_tests = 0usize;
    let mut total_passed = 0usize;
    let mut total_failed = 0usize;
    let mut total_errors = 0usize;
    let mut total_warnings = 0usize;
    let mut file_reports: Vec<serde_json::Value> = Vec::new();

    for path in &discovered {
        let path_display = path.display().to_string();
        match run_single_test_file(
            path,
            filter,
            check_leaks,
            cli_features,
            no_default_features,
            json_mode,
            true,
            true,
        ) {
            Ok(res) => {
                if filter.is_some() && res.total == 0 && !res.compile_failed {
                    continue;
                }
                files_run += 1;
                total_tests += res.total;
                total_passed += res.passed;
                total_failed += res.failed;
                total_errors += res.error_count;
                total_warnings += res.warning_count;
                if !res.ok {
                    all_ok = false;
                    if res.compile_failed {
                        file_errors += 1;
                    }
                }
                if json_mode {
                    file_reports.push(res.payload);
                }
            }
            Err(msg) => {
                all_ok = false;
                files_run += 1;
                file_errors += 1;
                total_errors += 1;
                if json_mode {
                    file_reports.push(serde_json::json!({
                        "ok": false,
                        "success": false,
                        "command": "test",
                        "file": path_display,
                        "total": 0,
                        "passed": 0,
                        "failed": 0,
                        "tests": [],
                        "error": msg,
                        "error_count": 1,
                        "warning_count": 0,
                        "diagnostics": []
                    }));
                } else {
                    eprintln!("error: {}: {}", path_display, msg);
                }
            }
        }
    }

    if json_mode {
        let payload = serde_json::json!({
            "ok": all_ok,
            "success": all_ok,
            "command": "test",
            "directory": dir_display,
            "files_run": files_run,
            "total": total_tests,
            "passed": total_passed,
            "failed": total_failed,
            "files": file_reports,
            "error_count": total_errors,
            "warning_count": total_warnings
        });
        print_json(&payload)?;
    } else if file_errors > 0 {
        println!(
            "test result: FAILED. {} passed; {} failed; {} file error(s); {} file(s)",
            total_passed, total_failed, file_errors, files_run
        );
    } else {
        let status = if all_ok { "ok" } else { "FAILED" };
        println!(
            "test result: {}. {} passed; {} failed; {} file(s)",
            status, total_passed, total_failed, files_run
        );
    }

    Ok(if all_ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

fn cmd_fmt(file: &Path, write: bool, check: bool, json_mode: bool) -> Result<ExitCode, String> {
    if check {
        let mut files = Vec::new();
        if file.is_dir() {
            collect_ul_files(file, &mut files)?;
            files.sort();
            if files.is_empty() {
                return Err(format!("no .ul files found in '{}'", file.display()));
            }
        } else {
            files.push(file.to_path_buf());
        }

        let formatter = Formatter::new(FormatterConfig::default());
        let mut unformatted: Vec<String> = Vec::new();
        for path in &files {
            let source = std::fs::read_to_string(path)
                .map_err(|e| format!("failed to read '{}': {}", path.display(), e))?;
            let formatted = formatter.format(&source);
            if formatted != source {
                unformatted.push(path.display().to_string());
            }
        }

        let ok = unformatted.is_empty();
        if json_mode {
            let payload = serde_json::json!({
                "ok": ok,
                "success": ok,
                "command": "fmt",
                "checked": files.len(),
                "unformatted": unformatted
            });
            print_json(&payload)?;
        } else if ok {
            println!("OK: {} file(s) already formatted", files.len());
        } else {
            for p in &unformatted {
                eprintln!("Would reformat: {}", p);
            }
        }
        return Ok(if ok {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        });
    }

    if file.is_dir() {
        return Err(format!(
            "'{}' is a directory; pass --check to verify formatting across a directory",
            file.display()
        ));
    }

    let source = std::fs::read_to_string(file)
        .map_err(|e| format!("failed to read '{}': {}", file.display(), e))?;
    let formatted = Formatter::new(FormatterConfig::default()).format(&source);
    if write {
        std::fs::write(file, formatted)
            .map_err(|e| format!("failed to write '{}': {}", file.display(), e))?;
        if json_mode {
            let payload = serde_json::json!({
                "ok": true,
                "success": true,
                "command": "fmt",
                "file": file.display().to_string(),
                "written": true
            });
            print_json(&payload)?;
        } else {
            println!("Formatted: {}", file.display());
        }
    } else {
        print!("{}", formatted);
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_lint(file: &Path, json_mode: bool) -> Result<ExitCode, String> {
    let source = std::fs::read_to_string(file)
        .map_err(|e| format!("failed to read '{}': {}", file.display(), e))?;
    let display = file.display().to_string();
    let program = u_compiler::lexer::Lexer::new(&source)
        .tokenize()
        .ok()
        .and_then(|t| u_compiler::parser::Parser::new(t).parse().ok());
    let bag = Linter::new(LinterConfig::default()).lint(&source, program.as_ref());
    if bag.is_empty() {
        if json_mode {
            let payload = serde_json::json!({
                "ok": true,
                "success": true,
                "command": "lint",
                "file": display,
                "error_count": 0,
                "warning_count": 0,
                "diagnostics": []
            });
            print_json(&payload)?;
        } else {
            println!("OK: no lint issues in {}", display);
        }
        Ok(ExitCode::SUCCESS)
    } else {
        if json_mode {
            let diags = bag.diagnostics();
            let (error_count, warning_count) = count_diagnostics(diags);
            let payload = serde_json::json!({
                "ok": false,
                "success": false,
                "command": "lint",
                "file": display,
                "error_count": error_count,
                "warning_count": warning_count,
                "diagnostics": diags
            });
            print_json(&payload)?;
        } else {
            eprint!("{}", bag.format_all(&display, Some(&source)));
        }
        Ok(ExitCode::FAILURE)
    }
}

fn cmd_new(
    name: &str,
    template: &str,
    dir: Option<&Path>,
    json_mode: bool,
) -> Result<ExitCode, String> {
    let tpl = ProjectTemplate::parse(template)?;
    let res = scaffold_project(name, dir, tpl)?;
    if json_mode {
        let payload = serde_json::json!({
            "ok": true,
            "success": true,
            "command": "new",
            "name": res.name,
            "template": res.template,
            "root": res.root,
            "files_created": res.files_created,
        });
        print_json(&payload)?;
    } else {
        println!("Created {} project at {}", res.template, res.root);
        for rel in &res.files_created {
            println!("  created {}", rel);
        }
        let entry = if tpl == ProjectTemplate::Lib {
            "src/lib.ul"
        } else {
            "src/main.ul"
        };
        println!("Next step:\n  cd {} && ul check {}", res.name, entry);
    }
    Ok(ExitCode::SUCCESS)
}

fn is_valid_edit_span(source: &str, edit: &SuggestedEdit) -> bool {
    let s = edit.span.start;
    let e = edit.span.end;
    s <= e && e <= source.len() && source.is_char_boundary(s) && source.is_char_boundary(e)
}

fn edits_conflict(a: &SuggestedEdit, b: &SuggestedEdit) -> bool {
    let (earlier, later) = if (a.span.start, a.span.end) <= (b.span.start, b.span.end) {
        (a, b)
    } else {
        (b, a)
    };
    earlier.span.end > later.span.start || earlier.span.start == later.span.start
}

fn partition_non_overlapping_edits(
    source: &str,
    candidates: Vec<SuggestedEdit>,
) -> (Vec<SuggestedEdit>, Vec<SuggestedEdit>) {
    let mut accepted: Vec<SuggestedEdit> = Vec::new();
    let mut skipped: Vec<SuggestedEdit> = Vec::new();
    for edit in candidates {
        if !is_valid_edit_span(source, &edit)
            || accepted.iter().any(|existing| edits_conflict(existing, &edit))
        {
            skipped.push(edit);
        } else {
            accepted.push(edit);
        }
    }
    (accepted, skipped)
}

fn cmd_fix(file: &Path, dry_run: bool, json_mode: bool) -> Result<ExitCode, String> {
    let source = std::fs::read_to_string(file)
        .map_err(|e| format!("failed to read '{}': {}", file.display(), e))?;
    let display = file.display().to_string();

    let ctx = resolve_project_context(file, &[], false, None)?;
    let options = CompileOptions {
        enabled_features: ctx.enabled_features,
        target_os: u_compiler::ast::default_target_os().to_string(),
        optimize: false,
    };

    let mut all_diagnostics: Vec<Diagnostic> = Vec::new();
    let check_res = match ctx.package_roots {
        Some(roots) => u_compiler::check_source_with_package_roots(
            &source,
            file.parent(),
            &options,
            roots,
        ),
        None => u_compiler::check_source_with_options(&source, file.parent(), &options),
    };
    if let Err(diags) = check_res {
        all_diagnostics.extend(diags);
    }

    let program = u_compiler::lexer::Lexer::new(&source)
        .tokenize()
        .ok()
        .and_then(|t| u_compiler::parser::Parser::new(t).parse().ok());
    let lint_bag = Linter::new(LinterConfig::default()).lint(&source, program.as_ref());
    all_diagnostics.extend(lint_bag.into_vec());

    let candidates: Vec<SuggestedEdit> = all_diagnostics
        .into_iter()
        .flat_map(|d| d.suggestions)
        .collect();
    let (applied, skipped) = partition_non_overlapping_edits(&source, candidates);

    if !dry_run && !applied.is_empty() {
        let updated = apply_suggested_edits(&source, &applied)?;
        std::fs::write(file, updated)
            .map_err(|e| format!("failed to write '{}': {}", file.display(), e))?;
    }

    if json_mode {
        let payload = serde_json::json!({
            "ok": true,
            "file": display,
            "dry_run": dry_run,
            "applied_count": applied.len(),
            "skipped_count": skipped.len(),
            "applied": applied,
            "skipped": skipped,
        });
        print_json(&payload)?;
    } else if applied.is_empty() {
        println!("No auto-fixable issues found in {}", display);
        if !skipped.is_empty() {
            println!("Skipped {} conflicting edit(s).", skipped.len());
        }
    } else {
        let verb = if dry_run { "Would apply" } else { "Applied" };
        println!("{} {} fix(es) in {}:", verb, applied.len(), display);
        for edit in &applied {
            println!("  line {}: {}", edit.span.line, edit.description);
        }
        if !skipped.is_empty() {
            println!("Skipped {} conflicting edit(s):", skipped.len());
            for edit in &skipped {
                println!("  line {}: {}", edit.span.line, edit.description);
            }
        }
    }

    Ok(ExitCode::SUCCESS)
}

fn cmd_clean(dir: Option<&Path>, json_mode: bool) -> Result<ExitCode, String> {
    let discovered_dir = if dir.is_none() {
        u_compiler::package_manager::discover_manifest(Path::new("."))
            .and_then(|p| p.parent().map(PathBuf::from))
    } else {
        None
    };
    let project_dir = dir.or(discovered_dir.as_deref());
    let cache_dir = build_cache::default_cache_dir(project_dir);
    let existed = cache_dir.exists();
    if existed {
        std::fs::remove_dir_all(&cache_dir).map_err(|e| {
            format!(
                "failed to remove build cache '{}': {}",
                cache_dir.display(),
                e
            )
        })?;
    }
    if json_mode {
        let payload = serde_json::json!({
            "ok": true,
            "success": true,
            "command": "clean",
            "cache_dir": cache_dir.display().to_string(),
            "removed": existed
        });
        print_json(&payload)?;
    } else if existed {
        println!("Cleaned build cache: {}", cache_dir.display());
    } else {
        println!("Build cache already clean: {}", cache_dir.display());
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_explain(code: Option<&str>, list: bool, json_mode: bool) -> Result<ExitCode, String> {
    if list {
        let codes = error_codes::all_codes();
        if json_mode {
            print_json(&codes)?;
        } else {
            for info in codes {
                println!("{}  {}", info.code, info.title);
            }
        }
        return Ok(ExitCode::SUCCESS);
    }

    let Some(raw_code) = code else {
        return Err("missing diagnostic code (usage: ul explain <CODE> or ul explain --list)".to_string());
    };

    match error_codes::explain_code(raw_code) {
        Some(info) => {
            if json_mode {
                print_json(info)?;
            } else {
                println!("{} - {}", info.code, info.title);
                println!("\n{}\n", info.explanation);
                println!("Example (triggers {}):\n", info.code);
                for line in info.bad_example.lines() {
                    println!("  {}", line);
                }
                println!("\nFixed:\n");
                for line in info.fixed_example.lines() {
                    println!("  {}", line);
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        None => {
            let msg = format!(
                "unknown diagnostic code '{}' (run 'ul explain --list' to see all documented codes)",
                raw_code
            );
            if json_mode {
                let payload = serde_json::json!({
                    "ok": false,
                    "success": false,
                    "command": "explain",
                    "code": raw_code,
                    "error": msg
                });
                print_json(&payload)?;
            } else {
                eprintln!("error: {}", msg);
            }
            Ok(ExitCode::FAILURE)
        }
    }
}

fn collect_ul_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = std::fs::read_dir(dir)
        .map_err(|e| format!("failed to read directory '{}': {}", dir.display(), e))?;
    for entry in entries {
        let entry = entry
            .map_err(|e| format!("failed to read entry in '{}': {}", dir.display(), e))?;
        let path = entry.path();
        if path.is_dir() {
            collect_ul_files(&path, out)?;
        } else if path.extension().and_then(|e| e.to_str()) == Some("ul") {
            out.push(path);
        }
    }
    Ok(())
}

fn cmd_doc(input: &Path, out: Option<&Path>, format: &str) -> Result<ExitCode, String> {
    let (doc_format, ext) = match format.to_ascii_lowercase().as_str() {
        "md" | "markdown" => (doc_gen::DocFormat::Markdown, "md"),
        "html" | "htm" => (doc_gen::DocFormat::Html, "html"),
        "json" => (doc_gen::DocFormat::Json, "json"),
        other => {
            return Err(format!(
                "unsupported doc format '{}' (expected 'md', 'html', or 'json')",
                other
            ));
        }
    };

    if input.is_dir() {
        let mut files = Vec::new();
        collect_ul_files(input, &mut files)?;
        files.sort();
        if files.is_empty() {
            return Err(format!("no .ul files found in '{}'", input.display()));
        }

        if doc_format == doc_gen::DocFormat::Json {
            let mut modules = Vec::with_capacity(files.len());
            for file in &files {
                let source = std::fs::read_to_string(file)
                    .map_err(|e| format!("failed to read '{}': {}", file.display(), e))?;
                let display = file.display().to_string();
                let module_name = file
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("module");
                let module_doc =
                    match doc_gen::extract_module_doc(&source, module_name, Some(&display)) {
                        Ok(doc) => doc,
                        Err(diags) => {
                            for d in &diags {
                                eprint!("{}", d.format_with_source(&display, Some(&source)));
                            }
                            return Ok(ExitCode::FAILURE);
                        }
                    };
                modules.push(module_doc);
            }
            let rendered = doc_gen::render_modules_json(&modules);
            if let Some(out_path) = out {
                let dest = if out_path.is_dir()
                    || out_path.extension().and_then(|e| e.to_str()) != Some("json")
                {
                    std::fs::create_dir_all(out_path).map_err(|e| {
                        format!(
                            "failed to create output directory '{}': {}",
                            out_path.display(),
                            e
                        )
                    })?;
                    out_path.join("index.json")
                } else {
                    if let Some(parent) = out_path.parent() {
                        if !parent.as_os_str().is_empty() {
                            std::fs::create_dir_all(parent).map_err(|e| {
                                format!(
                                    "failed to create output directory '{}': {}",
                                    parent.display(),
                                    e
                                )
                            })?;
                        }
                    }
                    out_path.to_path_buf()
                };
                std::fs::write(&dest, &rendered)
                    .map_err(|e| format!("failed to write '{}': {}", dest.display(), e))?;
                println!("Generated docs: {}", dest.display());
            } else {
                print!("{}", rendered);
            }
            return Ok(ExitCode::SUCCESS);
        }

        if let Some(out_dir) = out {
            std::fs::create_dir_all(out_dir).map_err(|e| {
                format!(
                    "failed to create output directory '{}': {}",
                    out_dir.display(),
                    e
                )
            })?;
        }

        for file in &files {
            let source = std::fs::read_to_string(file)
                .map_err(|e| format!("failed to read '{}': {}", file.display(), e))?;
            let display = file.display().to_string();
            let module_name = file
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("module");
            let rendered = match doc_gen::generate_docs(&source, module_name, doc_format) {
                Ok(doc) => doc,
                Err(diags) => {
                    for d in &diags {
                        eprint!("{}", d.format_with_source(&display, Some(&source)));
                    }
                    return Ok(ExitCode::FAILURE);
                }
            };

            if let Some(out_dir) = out {
                let rel = file.strip_prefix(input).unwrap_or(file.as_path());
                let dest = out_dir.join(rel).with_extension(ext);
                if let Some(parent) = dest.parent() {
                    if !parent.as_os_str().is_empty() {
                        std::fs::create_dir_all(parent).map_err(|e| {
                            format!(
                                "failed to create output directory '{}': {}",
                                parent.display(),
                                e
                            )
                        })?;
                    }
                }
                std::fs::write(&dest, &rendered)
                    .map_err(|e| format!("failed to write '{}': {}", dest.display(), e))?;
                println!("Generated docs: {}", dest.display());
            } else {
                println!("{}", rendered);
            }
        }
        Ok(ExitCode::SUCCESS)
    } else {
        let source = std::fs::read_to_string(input)
            .map_err(|e| format!("failed to read '{}': {}", input.display(), e))?;
        let display = input.display().to_string();
        let module_name = input
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("module");
        let rendered = if doc_format == doc_gen::DocFormat::Json {
            match doc_gen::extract_module_doc(&source, module_name, Some(&display)) {
                Ok(doc) => doc_gen::render_modules_json(&[doc]),
                Err(diags) => {
                    for d in &diags {
                        eprint!("{}", d.format_with_source(&display, Some(&source)));
                    }
                    return Ok(ExitCode::FAILURE);
                }
            }
        } else {
            match doc_gen::generate_docs(&source, module_name, doc_format) {
                Ok(doc) => doc,
                Err(diags) => {
                    for d in &diags {
                        eprint!("{}", d.format_with_source(&display, Some(&source)));
                    }
                    return Ok(ExitCode::FAILURE);
                }
            }
        };

        if let Some(out_path) = out {
            if let Some(parent) = out_path.parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent).map_err(|e| {
                        format!(
                            "failed to create output directory '{}': {}",
                            parent.display(),
                            e
                        )
                    })?;
                }
            }
            std::fs::write(out_path, &rendered)
                .map_err(|e| format!("failed to write '{}': {}", out_path.display(), e))?;
            println!("Generated docs: {}", out_path.display());
        } else {
            print!("{}", rendered);
        }
        Ok(ExitCode::SUCCESS)
    }
}

fn is_repl_declaration(line: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "fn ",
        "pub fn ",
        "async fn ",
        "pub async fn ",
        "type ",
        "pub type ",
        "struct ",
        "pub struct ",
        "enum ",
        "pub enum ",
        "trait ",
        "pub trait ",
        "impl ",
        "const ",
        "pub const ",
        "import ",
        "macro_rules!",
    ];
    PREFIXES.iter().any(|p| line.starts_with(p))
}

fn looks_like_repl_expr(line: &str) -> bool {
    if line.ends_with(';') || line.ends_with('}') {
        return false;
    }
    const STMT_PREFIXES: &[&str] = &[
        "let ",
        "var ",
        "if ",
        "while ",
        "for ",
        "match ",
        "return ",
        "break",
        "continue",
        "unsafe ",
        "print(",
        "println(",
    ];
    !STMT_PREFIXES.iter().any(|p| line.starts_with(p))
}

fn build_repl_source(decls: &[String], stmts: &[String], extra_stmt: Option<&str>) -> String {
    let mut src = String::new();
    for d in decls {
        src.push_str(d);
        src.push('\n');
    }
    src.push_str("fn main() {\n");
    for s in stmts {
        src.push_str("    ");
        src.push_str(s);
        src.push('\n');
    }
    if let Some(extra) = extra_stmt {
        src.push_str("    ");
        src.push_str(extra);
        src.push('\n');
    }
    src.push_str("}\n");
    src
}

fn run_repl_source(source: &str) -> Result<(), String> {
    let options = CompileOptions::default();
    let compiled = u_compiler::compile_to_c_with_options(source, None, &options).map_err(|diags| {
        let mut msg = String::new();
        for d in &diags {
            msg.push_str(&d.format_with_source("<repl>", Some(source)));
        }
        msg
    })?;

    let tmp_dir = create_temp_build_dir()?;
    let tmp_c = tmp_dir.join("repl.c");
    let bin_name = if cfg!(windows) { "repl.exe" } else { "repl" };
    let bin_path = tmp_dir.join(bin_name);
    std::fs::write(&tmp_c, &compiled.c_code)
        .map_err(|e| format!("failed to write temporary REPL C file: {}", e))?;

    let cc_res = invoke_c_compiler(
        &tmp_c,
        &bin_path,
        None,
        0,
        false,
        false,
        compiled.has_gui,
        compiled.uses_async,
        compiled.uses_actors,
        compiled.uses_net,
        compiled.uses_sync,
        false,
        cfg!(windows),
        false,
        None,
    );
    if let Err(e) = cc_res {
        let _ = std::fs::remove_dir_all(&tmp_dir);
        return Err(e);
    }

    let mut repl_cmd = Command::new(&bin_path);
    u_compiler::ai_assistant::sanitize_child_command(&mut repl_cmd);
    let status_res = repl_cmd.status();
    let _ = std::fs::remove_dir_all(&tmp_dir);
    let status = status_res.map_err(|e| format!("failed to execute REPL binary: {}", e))?;
    if !status.success() {
        if let Some(code) = status.code() {
            eprintln!("(exited with status {})", code);
        }
    }
    Ok(())
}

fn cmd_repl() -> Result<ExitCode, String> {
    use std::io::{self, BufRead, Write};

    println!("U-Lang REPL — type :help for commands, :quit to exit");
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    let mut decls: Vec<String> = Vec::new();
    let mut stmts: Vec<String> = Vec::new();

    loop {
        print!("ul> ");
        let _ = stdout.flush();
        let mut line = String::new();
        let bytes = stdin
            .lock()
            .read_line(&mut line)
            .map_err(|e| format!("failed to read from stdin: {}", e))?;
        if bytes == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        match trimmed {
            ":quit" | ":exit" => break,
            ":help" => {
                println!("REPL commands:");
                println!("  :help         Show this help message");
                println!("  :show         Show accumulated declarations and statements");
                println!("  :clear        Clear accumulated state");
                println!("  :quit, :exit  Exit the REPL");
                continue;
            }
            ":clear" => {
                decls.clear();
                stmts.clear();
                println!("Cleared REPL state.");
                continue;
            }
            ":show" => {
                if decls.is_empty() && stmts.is_empty() {
                    println!("(empty)");
                } else {
                    if !decls.is_empty() {
                        println!("// declarations");
                        for d in &decls {
                            println!("{}", d);
                        }
                    }
                    if !stmts.is_empty() {
                        println!("// statements");
                        for s in &stmts {
                            println!("{}", s);
                        }
                    }
                }
                continue;
            }
            other if other.starts_with(':') => {
                eprintln!("unknown REPL command '{}' (try :help)", other);
                continue;
            }
            _ => {}
        }

        if is_repl_declaration(trimmed) {
            decls.push(trimmed.to_string());
            let source = build_repl_source(&decls, &stmts, None);
            if let Err(err) = u_compiler::check_source(&source) {
                decls.pop();
                for d in &err {
                    eprint!("{}", d.format_with_source("<repl>", Some(&source)));
                }
            }
            continue;
        }

        if looks_like_repl_expr(trimmed) {
            let wrapped = format!("print({});", trimmed);
            let wrapped_src = build_repl_source(&decls, &stmts, Some(&wrapped));
            if u_compiler::check_source(&wrapped_src).is_ok() {
                if let Err(err) = run_repl_source(&wrapped_src) {
                    eprint!("{}", err);
                }
                continue;
            }
        }

        let stmt_src = build_repl_source(&decls, &stmts, Some(trimmed));
        match run_repl_source(&stmt_src) {
            Ok(()) => stmts.push(trimmed.to_string()),
            Err(err) => eprint!("{}", err),
        }
    }

    Ok(ExitCode::SUCCESS)
}

fn cmd_profile(input: &Path, runs: usize, no_opt: bool) -> Result<ExitCode, String> {
    use std::time::Instant;

    let runs = runs.max(1);
    let source = std::fs::read_to_string(input)
        .map_err(|e| format!("failed to read '{}': {}", input.display(), e))?;
    let display = input.display().to_string();
    let ctx = resolve_project_context(input, &[], false, None)?;
    let optimize = !no_opt;
    let opt_level = if no_opt { 0 } else { 2 };

    let options = CompileOptions {
        enabled_features: ctx.enabled_features,
        target_os: u_compiler::ast::default_target_os().to_string(),
        optimize,
    };

    let t_fe = Instant::now();
    let compiled = match ctx.package_roots {
        Some(roots) => {
            u_compiler::compile_to_c_with_package_roots(&source, input.parent(), &options, roots)
        }
        None => u_compiler::compile_to_c_with_options(&source, input.parent(), &options),
    };
    let compiled = match compiled {
        Ok(c) => c,
        Err(diags) => {
            for d in &diags {
                eprint!("{}", d.format_with_source(&display, Some(&source)));
            }
            return Ok(ExitCode::FAILURE);
        }
    };
    let codegen_ms = t_fe.elapsed().as_secs_f64() * 1000.0;

    let tmp_dir = create_temp_build_dir()?;
    let tmp_c = tmp_dir.join("profile.c");
    let bin_name = if cfg!(windows) {
        "profile.exe"
    } else {
        "profile"
    };
    let bin_path = tmp_dir.join(bin_name);
    std::fs::write(&tmp_c, &compiled.c_code)
        .map_err(|e| format!("failed to write temporary C file: {}", e))?;

    let t_cc = Instant::now();
    let cc_res = invoke_c_compiler(
        &tmp_c,
        &bin_path,
        None,
        opt_level,
        false,
        false,
        compiled.has_gui,
        compiled.uses_async,
        compiled.uses_actors,
        compiled.uses_net,
        compiled.uses_sync,
        false,
        cfg!(windows),
        false,
        None,
    );
    let cc_ms = t_cc.elapsed().as_secs_f64() * 1000.0;
    if let Err(e) = cc_res {
        let _ = std::fs::remove_dir_all(&tmp_dir);
        return Err(e);
    }

    let bin_size = std::fs::metadata(&bin_path).map(|m| m.len()).unwrap_or(0);

    let mut run_times_ms = Vec::with_capacity(runs);
    for _ in 0..runs {
        let t_run = Instant::now();
        let mut prof_cmd = Command::new(&bin_path);
        u_compiler::ai_assistant::sanitize_child_command(&mut prof_cmd);
        let status = prof_cmd
            .stdout(std::process::Stdio::null())
            .status()
            .map_err(|e| {
                let _ = std::fs::remove_dir_all(&tmp_dir);
                format!("failed to execute '{}': {}", bin_path.display(), e)
            })?;
        let elapsed_ms = t_run.elapsed().as_secs_f64() * 1000.0;
        if !status.success() {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err(format!(
                "program exited with non-zero status {:?} during profiling",
                status.code()
            ));
        }
        run_times_ms.push(elapsed_ms);
    }

    let _ = std::fs::remove_dir_all(&tmp_dir);

    let min_ms = run_times_ms
        .iter()
        .copied()
        .fold(f64::INFINITY, f64::min);
    let max_ms = run_times_ms
        .iter()
        .copied()
        .fold(f64::NEG_INFINITY, f64::max);
    let avg_ms = run_times_ms.iter().sum::<f64>() / run_times_ms.len() as f64;

    println!(
        "Profile: {} (opt: {}, runs: {})",
        display,
        if optimize { "on" } else { "off" },
        runs
    );
    println!("  Front-end + codegen  : {:.2} ms", codegen_ms);
    println!("  C compile + link     : {:.2} ms", cc_ms);
    println!("  Total build time     : {:.2} ms", codegen_ms + cc_ms);
    println!(
        "  Binary size          : {} bytes ({:.2} KB)",
        bin_size,
        bin_size as f64 / 1024.0
    );
    println!(
        "  Runtime (min/avg/max): {:.2} / {:.2} / {:.2} ms",
        min_ms, avg_ms, max_ms
    );

    Ok(ExitCode::SUCCESS)
}

fn cmd_pkg(subcommand: PkgCommands) -> Result<ExitCode, String> {
    let pm = PackageManager::new();
    let res = match subcommand {
        PkgCommands::Init { name } => pm.init(&name, Path::new(".")),
        PkgCommands::Install { package, version } => pm.install(&package, version.as_deref()),
        PkgCommands::Add { package, version } => pm
            .add_dependency(Path::new("ul.toml"), &package, version.as_deref())
            .map(|ver| {
                println!("Added {} ({}) to ul.toml and ul.lock", package, ver);
            }),
        PkgCommands::Search { query } => pm.search(&query).map(|results| {
            if results.is_empty() {
                println!("No packages matched '{}'", query);
            } else {
                for r in results {
                    let ver = r.latest.unwrap_or_else(|| "0.0.0".to_string());
                    if r.description.is_empty() {
                        println!("{} ({})", r.name, ver);
                    } else {
                        println!("{} ({}) - {}", r.name, ver, r.description);
                    }
                }
            }
        }),
        PkgCommands::Publish => pm.publish(Path::new("ul.toml")),
        PkgCommands::Update => pm.update(Path::new("ul.toml")),
    };
    res?;
    Ok(ExitCode::SUCCESS)
}

const DEFAULT_STORE_PASS_ENV: &str = "UL_ANDROID_STORE_PASS";
const FALLBACK_STORE_PASS_ENV: &str = "UL_KEYSTORE_PASS";

fn read_store_password_optional(pass_env: Option<&str>) -> Option<String> {
    if let Some(var) = pass_env {
        return std::env::var(var).ok().filter(|v| !v.is_empty());
    }
    std::env::var(DEFAULT_STORE_PASS_ENV)
        .ok()
        .filter(|v| !v.is_empty())
        .or_else(|| {
            std::env::var(FALLBACK_STORE_PASS_ENV)
                .ok()
                .filter(|v| !v.is_empty())
        })
}

fn read_store_password_required(pass_env: Option<&str>) -> Result<String, String> {
    if let Some(val) = read_store_password_optional(pass_env) {
        return Ok(val);
    }
    match pass_env {
        Some(var) => Err(format!(
            "keystore password environment variable '{}' is not set or empty",
            var
        )),
        None => Err(format!(
            "keystore password not found: set '{}' (or '{}') or pass --pass-env <VAR>",
            DEFAULT_STORE_PASS_ENV, FALLBACK_STORE_PASS_ENV
        )),
    }
}

fn cmd_app(subcommand: AppCommands) -> Result<ExitCode, String> {
    match subcommand {
        AppCommands::Doctor => {
            let checks = u_compiler::packager::doctor::detect_tools();
            let report = u_compiler::packager::doctor::format_doctor_report(&checks);
            print!("{}", report);
            if !report.ends_with('\n') {
                println!();
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn cmd_keystore(subcommand: KeystoreCommands) -> Result<ExitCode, String> {
    match subcommand {
        KeystoreCommands::Create {
            out,
            alias,
            dname,
            pass_env,
        } => {
            let store_pass = read_store_password_required(pass_env.as_deref())?;
            u_compiler::packager::android::create_keystore(&out, &alias, &store_pass, &dname)?;
            println!("Created keystore: {} (alias: {})", out.display(), alias);
            Ok(ExitCode::SUCCESS)
        }
        KeystoreCommands::Info { ks, pass_env } => {
            let store_pass = read_store_password_required(pass_env.as_deref())?;
            let info = u_compiler::packager::android::keystore_info(&ks, &store_pass)?;
            print!("{}", info);
            if !info.ends_with('\n') {
                println!();
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn load_manifest_if_present(start_dir: &Path) -> Option<Package> {
    let manifest_path = u_compiler::package_manager::discover_manifest(start_dir)?;
    PackageManager::new().read_manifest(&manifest_path).ok()
}

fn resolve_web_package_config(
    app_dir: &Path,
    out_dir: &Path,
    entry: Option<&Path>,
    base_path: Option<&str>,
    pwa: bool,
    htaccess: bool,
    html: Option<&Path>,
    no_opt: bool,
    dev_reload: bool,
) -> Result<u_compiler::packager::web::WebPackageConfig, String> {
    let manifest = load_manifest_if_present(app_dir);
    let app_cfg = manifest.as_ref().and_then(|m| m.app.as_ref());
    let web_cfg = app_cfg.and_then(|a| a.web.as_ref());

    let entry_path = if let Some(e) = entry {
        e.to_path_buf()
    } else if let Some(e) = app_cfg.and_then(|a| a.entry.as_deref()) {
        app_dir.join(e)
    } else if app_dir.join("src/main.ul").is_file() {
        app_dir.join("src/main.ul")
    } else if app_dir.join("main.ul").is_file() {
        app_dir.join("main.ul")
    } else {
        return Err(format!(
            "no entry .ul file found in '{}' (pass --entry <file.ul> or set [app].entry in ul.toml)",
            app_dir.display()
        ));
    };

    let app_name = app_cfg
        .and_then(|a| a.display_name.clone())
        .or_else(|| manifest.as_ref().map(|m| m.package.name.clone()))
        .or_else(|| {
            entry_path
                .file_stem()
                .and_then(|s| s.to_str())
                .map(str::to_string)
        })
        .unwrap_or_else(|| "U-Lang App".to_string());

    let resolved_base = base_path
        .map(str::to_string)
        .or_else(|| web_cfg.and_then(|w| w.base_path.clone()))
        .unwrap_or_else(|| "/".to_string());

    let resolved_pwa = pwa || web_cfg.and_then(|w| w.pwa).unwrap_or(false);

    Ok(u_compiler::packager::web::WebPackageConfig {
        entry: entry_path,
        out_dir: out_dir.to_path_buf(),
        app_name,
        base_path: resolved_base,
        pwa: resolved_pwa,
        apache_htaccess: htaccess,
        optimize: !no_opt,
        custom_html: html.map(PathBuf::from),
        dev_reload,
    })
}

struct DesktopAppMeta {
    entry_path: PathBuf,
    app_name: String,
    app_id: String,
    pkg_name: String,
    version: String,
    description: String,
    maintainer: String,
}

fn resolve_desktop_meta(
    app_dir: &Path,
    entry: Option<&Path>,
    package_id: Option<&str>,
) -> Result<DesktopAppMeta, String> {
    let manifest = load_manifest_if_present(app_dir);
    let app_cfg = manifest.as_ref().and_then(|m| m.app.as_ref());

    let entry_path = if let Some(e) = entry {
        e.to_path_buf()
    } else if let Some(e) = app_cfg.and_then(|a| a.entry.as_deref()) {
        app_dir.join(e)
    } else if app_dir.join("src/main.ul").is_file() {
        app_dir.join("src/main.ul")
    } else if app_dir.join("main.ul").is_file() {
        app_dir.join("main.ul")
    } else {
        return Err(format!(
            "no entry .ul file found in '{}' (pass --entry <file.ul> or set [app].entry in ul.toml)",
            app_dir.display()
        ));
    };

    let pkg_name = manifest
        .as_ref()
        .map(|m| m.package.name.clone())
        .or_else(|| {
            entry_path
                .file_stem()
                .and_then(|s| s.to_str())
                .map(str::to_string)
        })
        .unwrap_or_else(|| "u-lang-app".to_string());
    let app_name = app_cfg
        .and_then(|a| a.display_name.clone())
        .unwrap_or_else(|| pkg_name.clone());
    let app_id = package_id
        .map(str::to_string)
        .or_else(|| app_cfg.and_then(|a| a.id.clone()))
        .unwrap_or_else(|| format!("dev.ulang.{}", pkg_name.replace('-', "")));
    let version = manifest
        .as_ref()
        .map(|m| m.package.version.clone())
        .unwrap_or_else(|| "1.0.0".to_string());
    let description = manifest
        .as_ref()
        .map(|m| m.package.description.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("{app_name} built with U-Lang"));
    let maintainer = manifest
        .as_ref()
        .and_then(|m| m.package.authors.first().cloned())
        .unwrap_or_else(|| "U-Lang Developer <dev@example.com>".to_string());

    Ok(DesktopAppMeta {
        entry_path,
        app_name,
        app_id,
        pkg_name,
        version,
        description,
        maintainer,
    })
}

#[allow(clippy::too_many_arguments)]
fn cmd_package(
    target: &str,
    app_dir: Option<&Path>,
    out: Option<&Path>,
    entry: Option<&Path>,
    arch: Option<&str>,
    icon: Option<&Path>,
    bump_version_code: bool,
    min_os: Option<&str>,
    dmg: bool,
    sign_identity: Option<&str>,
    provisioning_profile: Option<&Path>,
    notarize_profile: Option<&str>,
    gui: bool,
    zip: bool,
    sign_pfx: Option<&Path>,
    sign_pass_env: Option<&str>,
    deb: bool,
    appimage: bool,
    tar_gz: bool,
    base_path: Option<&str>,
    pwa: bool,
    htaccess: bool,
    html: Option<&Path>,
    no_opt: bool,
    keystore: Option<&Path>,
    alias: Option<&str>,
    pass_env: Option<&str>,
    package_id: Option<&str>,
    release: bool,
    ul_mode: Option<&str>,
    wasm_out: Option<&Path>,
    heap_bytes: Option<usize>,
    cli_abis: &[String],
    cli_permissions: &[String],
    cli_features: &[String],
    cli_plugins: &[PathBuf],
    stage_only: bool,
    api_version: Option<u32>,
    cert: Option<&Path>,
    profile: Option<&Path>,
    key_pass_env: Option<&str>,
) -> Result<ExitCode, String> {
    let app_dir = app_dir
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));

    match target {
        "android-apk" | "android-aab" => {}
        "harmonyos-hap" | "harmonyos" => {
            let manifest = load_manifest_if_present(&app_dir);
            let harmony_config = manifest
                .as_ref()
                .and_then(|m| m.app.as_ref())
                .and_then(|a| a.harmonyos.clone());
            let meta = resolve_desktop_meta(&app_dir, entry, package_id)?;
            let out_dir = out
                .map(PathBuf::from)
                .unwrap_or_else(|| app_dir.join("dist-harmonyos"));
            let parsed_abis = if cli_abis.is_empty() {
                vec![u_compiler::packager::harmonyos::HarmonyAbi::Arm64V8a]
            } else {
                cli_abis
                    .iter()
                    .map(|a| u_compiler::packager::harmonyos::HarmonyAbi::parse(a))
                    .collect::<Result<Vec<_>, _>>()?
            };
            let signing = match (keystore, cert, profile) {
                (Some(ks), Some(cer), Some(prof)) => {
                    Some(u_compiler::packager::harmonyos::HarmonySigningOptions {
                        keystore_file: ks.to_path_buf(),
                        cert_file: cer.to_path_buf(),
                        profile_file: prof.to_path_buf(),
                        key_alias: alias.unwrap_or("ul-app").to_string(),
                        store_pass_env: pass_env
                            .unwrap_or(u_compiler::packager::harmonyos::DEFAULT_STORE_PASS_ENV)
                            .to_string(),
                        key_pass_env: key_pass_env.map(str::to_string),
                        sign_alg: u_compiler::packager::harmonyos::DEFAULT_SIGN_ALG.to_string(),
                        sign_code: true,
                    })
                }
                (None, None, None) => None,
                _ => {
                    return Err(
                        "HarmonyOS local signing requires all of --keystore, --cert, and --profile."
                            .to_string(),
                    );
                }
            };
            let version_code = u_compiler::packager::harmonyos::DEFAULT_VERSION_CODE;
            let opts = u_compiler::packager::harmonyos::HarmonyOptions {
                entry: meta.entry_path,
                app_dir,
                out_dir,
                app_name: meta.app_name,
                bundle_name: package_id.map(str::to_string),
                version: meta.version,
                version_code,
                api_version,
                abis: parsed_abis,
                optimize: !no_opt,
                release,
                stage_only,
                harmony_config,
                signing,
            };
            let res = u_compiler::packager::harmonyos::package_harmonyos(&opts)?;
            println!(
                "Packaged HarmonyOS project: {} (bundle: {}, API {}, {} native lib(s), signed: {})",
                res.staging_dir.display(),
                res.bundle_name,
                res.api_version,
                res.native_libs.len(),
                res.signed
            );
            for lib in &res.native_libs {
                println!("native lib: {}", lib.display());
            }
            if let Some(ref hap) = res.signed_hap_path.as_ref().or(res.hap_path.as_ref()) {
                println!("HAP: {}", hap.display());
            }
            for note in &res.notes {
                println!("note: {}", note);
            }
            return Ok(ExitCode::SUCCESS);
        }
        "macos" | "ios-sim" | "ios" => {
            let meta = resolve_desktop_meta(&app_dir, entry, package_id)?;
            let apple_target = u_compiler::packager::apple::AppleTarget::parse(target)?;
            let default_min = match apple_target {
                u_compiler::packager::apple::AppleTarget::Macos => "13.0",
                _ => "15.0",
            };
            let out_dir = out
                .map(PathBuf::from)
                .unwrap_or_else(|| app_dir.join(format!("dist-{target}")));
            let cfg = u_compiler::packager::apple::ApplePackageConfig {
                entry: meta.entry_path,
                out_dir,
                app_name: meta.app_name,
                bundle_id: meta.app_id,
                version: meta.version,
                min_os: min_os.unwrap_or(default_min).to_string(),
                icon_icns: icon.map(PathBuf::from),
                target: apple_target,
                optimize: !no_opt,
                sign_identity: sign_identity.map(str::to_string),
                provisioning_profile: provisioning_profile.map(PathBuf::from),
                create_dmg: dmg,
                notarize_profile: notarize_profile.map(str::to_string),
            };
            let res = u_compiler::packager::apple::package_apple(&cfg)?;
            println!(
                "Packaged Apple bundle ({target}): {} (signed: {})",
                res.bundle_path.display(),
                res.signed
            );
            if let Some(a) = &res.archive_path {
                println!("Archive: {}", a.display());
            }
            for note in &res.notes {
                println!("note: {}", note);
            }
            return Ok(ExitCode::SUCCESS);
        }
        "web" => {
            let out_dir = out.map(PathBuf::from).unwrap_or_else(|| app_dir.join("dist"));
            let cfg = resolve_web_package_config(
                &app_dir,
                &out_dir,
                entry,
                base_path,
                pwa,
                htaccess,
                html,
                no_opt,
                false,
            )?;
            let res = u_compiler::packager::web::package_web(&cfg)?;
            println!(
                "Packaged web app: {} (app.wasm: {} bytes, {} file(s))",
                res.out_dir.display(),
                res.wasm_bytes,
                res.files_written.len()
            );
            return Ok(ExitCode::SUCCESS);
        }
        "windows" => {
            let meta = resolve_desktop_meta(&app_dir, entry, package_id)?;
            let out_dir = out
                .map(PathBuf::from)
                .unwrap_or_else(|| app_dir.join("dist-windows"));
            let cfg = u_compiler::packager::windows::WindowsPackageConfig {
                entry: meta.entry_path,
                out_dir,
                app_name: meta.app_name,
                app_id: meta.app_id,
                version: meta.version,
                icon_ico: icon.map(PathBuf::from),
                gui_subsystem: gui,
                optimize: !no_opt,
                sign_pfx: sign_pfx.map(PathBuf::from),
                sign_pass_env: sign_pass_env.map(str::to_string),
                create_zip: zip,
            };
            let res = u_compiler::packager::windows::package_windows(&cfg)?;
            println!(
                "Packaged Windows app: {} ({} bytes, signed: {})",
                res.exe_path.display(),
                res.exe_bytes,
                res.signed
            );
            if let Some(zp) = &res.zip_path {
                println!("ZIP bundle: {}", zp.display());
            }
            for note in &res.notes {
                println!("note: {}", note);
            }
            return Ok(ExitCode::SUCCESS);
        }
        "linux" => {
            let meta = resolve_desktop_meta(&app_dir, entry, package_id)?;
            let linux_arch = match arch {
                Some(a) => u_compiler::packager::linux::LinuxArch::parse(a)?,
                None => u_compiler::packager::linux::LinuxArch::X86_64,
            };
            let out_dir = out
                .map(PathBuf::from)
                .unwrap_or_else(|| app_dir.join("dist-linux"));
            let cfg = u_compiler::packager::linux::LinuxPackageConfig {
                entry: meta.entry_path,
                out_dir,
                app_name: meta.app_name,
                package_name: meta.pkg_name,
                version: meta.version,
                description: meta.description,
                maintainer: meta.maintainer,
                categories: "Utility;".to_string(),
                icon_png: icon.map(PathBuf::from),
                arch: linux_arch,
                optimize: !no_opt,
                format_deb: deb,
                format_appimage: appimage,
                format_tar_gz: tar_gz,
            };
            let res = u_compiler::packager::linux::package_linux(&cfg)?;
            println!(
                "Packaged Linux app ({}): {} ({} bytes)",
                linux_arch.zig_target(),
                res.binary_path.display(),
                res.binary_bytes
            );
            println!("Desktop entry: {}", res.desktop_path.display());
            if let Some(p) = &res.deb_path {
                println!("DEB: {}", p.display());
            }
            if let Some(p) = &res.appimage_path {
                println!("AppImage: {}", p.display());
            }
            if let Some(p) = &res.tar_gz_path {
                println!("tar.gz: {}", p.display());
            }
            for note in &res.notes {
                println!("note: {}", note);
            }
            return Ok(ExitCode::SUCCESS);
        }
        other => {
            return Err(format!(
                "unsupported package target '{}' (expected 'android-apk', 'android-aab', 'harmonyos-hap', 'web', 'windows', 'linux', 'macos', 'ios-sim', or 'ios')",
                other
            ));
        }
    }

    if let Some(icon_src) = icon {
        let copied = u_compiler::packager::android::install_mipmap_icons(&app_dir, icon_src)?;
        println!("Installed {} mipmap icon file(s).", copied.len());
    }
    if bump_version_code {
        let manifest_path = app_dir.join("AndroidManifest.xml");
        let new_code =
            u_compiler::packager::android::bump_manifest_version_code(&manifest_path)?;
        println!("Bumped android:versionCode to {new_code}.");
    }

    let is_aab = target == "android-aab";
    let out_apk = out.map(PathBuf::from).unwrap_or_else(|| {
        let ext = if is_aab { "aab" } else { "apk" };
        let name = if release {
            format!("app-release.{ext}")
        } else {
            format!("app-debug.{ext}")
        };
        app_dir.join(name)
    });

    let (keystore_path, key_alias, store_pass, auto_create_debug_keystore) = if release {
        let ks = keystore.ok_or_else(|| {
            "--release requires --keystore <path> and a keystore password env var".to_string()
        })?;
        let pass = read_store_password_required(pass_env)?;
        let alias = alias.unwrap_or("ul-app").to_string();
        (ks.to_path_buf(), alias, pass, false)
    } else if let Some(ks) = keystore {
        let pass = read_store_password_required(pass_env)?;
        let alias = alias.unwrap_or("androiddebugkey").to_string();
        (ks.to_path_buf(), alias, pass, false)
    } else {
        let ks = app_dir.join("debug.keystore");
        let pass = if pass_env.is_some() {
            read_store_password_required(pass_env)?
        } else {
            read_store_password_optional(None).unwrap_or_else(|| "android".to_string())
        };
        let alias = alias.unwrap_or("androiddebugkey").to_string();
        (ks, alias, pass, true)
    };

    let key_pass = std::env::var("UL_ANDROID_KEY_PASS")
        .ok()
        .filter(|v| !v.is_empty());

    let manifest = load_manifest_if_present(&app_dir);
    let manifest_app = manifest.as_ref().and_then(|m| m.app.as_ref());
    let manifest_android = manifest_app.and_then(|a| a.android.as_ref());
    if let Some(android_cfg) = manifest_android {
        android_cfg.validate()?;
    }

    let effective_ul_mode = if let Some(m) = ul_mode {
        u_compiler::packager::android::AndroidUlMode::parse(m)?
    } else if let Some(m) = manifest_android.and_then(|a| a.ul_mode.as_deref()) {
        u_compiler::packager::android::AndroidUlMode::parse(m)?
    } else {
        u_compiler::packager::android::AndroidUlMode::None
    };

    let effective_entry = entry
        .map(Path::to_path_buf)
        .or_else(|| manifest_app.and_then(|a| a.entry.as_deref()).map(PathBuf::from));
    let effective_wasm_out = wasm_out
        .map(Path::to_path_buf)
        .or_else(|| manifest_android.and_then(|a| a.wasm_out.as_deref()).map(PathBuf::from));
    let effective_heap_bytes = heap_bytes.or_else(|| manifest_android.and_then(|a| a.heap_bytes));
    let effective_min_sdk = manifest_android.and_then(|a| a.min_sdk).unwrap_or(24);
    let effective_package_id = package_id
        .map(str::to_string)
        .or_else(|| manifest_app.and_then(|a| a.id.clone()));

    let mut effective_abis = if !cli_abis.is_empty() {
        cli_abis.to_vec()
    } else {
        manifest_android
            .map(|a| a.abis.clone())
            .unwrap_or_default()
    };
    effective_abis.dedup();

    let mut effective_permissions = manifest_android
        .map(|a| a.permissions.clone())
        .unwrap_or_default();
    for p in cli_permissions {
        if !effective_permissions.contains(p) {
            effective_permissions.push(p.clone());
        }
    }

    let mut effective_features = manifest_android
        .map(|a| a.features.clone())
        .unwrap_or_default();
    for f in cli_features {
        if !effective_features.contains(f) {
            effective_features.push(f.clone());
        }
    }

    let mut effective_plugins: Vec<PathBuf> = manifest_android
        .map(|a| a.plugins.iter().map(PathBuf::from).collect())
        .unwrap_or_default();
    for pl in cli_plugins {
        if !effective_plugins.contains(pl) {
            effective_plugins.push(pl.clone());
        }
    }

    let build_opts = u_compiler::packager::android::AndroidBuildOptions {
        ul_mode: effective_ul_mode,
        entry_ul: effective_entry,
        wasm_out: effective_wasm_out,
        heap_bytes: effective_heap_bytes,
        abis: effective_abis,
        min_sdk: effective_min_sdk,
        release,
        permissions: effective_permissions,
        features: effective_features,
        plugin_paths: effective_plugins,
    };

    let cfg = u_compiler::packager::android::AndroidPackageConfig {
        app_dir,
        out_apk,
        keystore: keystore_path,
        key_alias,
        store_pass,
        key_pass,
        package_id: effective_package_id,
        auto_create_debug_keystore,
    };

    let summary = if is_aab {
        u_compiler::packager::android::package_android_aab_with_options(&cfg, &build_opts)?
    } else {
        u_compiler::packager::android::package_android_apk_with_options(&cfg, &build_opts)?
    };
    if is_aab {
        if let Some(aab) = &summary.artifact_path {
            println!("Packaged AAB: {} (signed: {})", aab.display(), summary.signed);
        } else if let Some(staging) = &summary.staging_dir {
            println!("Staged AAB base module: {}", staging.display());
        }
    } else if let Some(apk) = &summary.artifact_path {
        println!("Packaged: {}", apk.display());
    }
    if !summary.plugins_loaded.is_empty() {
        println!("Plugins loaded: {}", summary.plugins_loaded.join(", "));
    }
    if summary.permissions_merged > 0 {
        println!("Permissions/features merged: {}", summary.permissions_merged);
    }
    if summary.java_sources_staged > 0 {
        println!("Plugin Java sources staged: {}", summary.java_sources_staged);
    }
    if let Some(wasm) = &summary.wasm_output {
        println!("WASM asset built: {}", wasm.display());
    }
    if !summary.native_sos.is_empty() {
        println!("Native .so built: {} ABI(s)", summary.native_sos.len());
    }
    for note in &summary.notes {
        println!("note: {}", note);
    }
    Ok(ExitCode::SUCCESS)
}

fn resolve_ai_config(
    start_dir: &Path,
    endpoint: Option<&str>,
    model: Option<&str>,
    api_key_env: Option<&str>,
    timeout: Option<u64>,
) -> u_compiler::ai_assistant::AiRequestConfig {
    let mut cfg = load_manifest_if_present(start_dir)
        .and_then(|m| m.ai)
        .map(|ai| u_compiler::ai_assistant::AiRequestConfig::from_manifest_config(&ai))
        .unwrap_or_default();
    if let Some(ep) = endpoint {
        cfg.endpoint = ep.trim_end_matches('/').to_string();
    }
    if let Some(m) = model {
        cfg.model = m.to_string();
    }
    if let Some(env_name) = api_key_env {
        cfg.api_key_env = env_name.to_string();
    }
    if let Some(secs) = timeout {
        cfg.timeout_secs = secs;
    }
    cfg
}

#[allow(clippy::too_many_arguments)]
fn cmd_dev(
    target: &str,
    dir: Option<&Path>,
    entry: Option<&Path>,
    host: &str,
    port: u16,
    base_path: Option<&str>,
    pwa: bool,
    htaccess: bool,
    html: Option<&Path>,
) -> Result<ExitCode, String> {
    if target != "web" {
        return Err(format!(
            "unsupported dev target '{}' (expected 'web')",
            target
        ));
    }
    let app_dir = dir
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let (root_dir, watch_entry, package_config) = if let Some(entry_path) = entry {
        let out_dir = app_dir.join("dist");
        let pkg_cfg = resolve_web_package_config(
            &app_dir,
            &out_dir,
            Some(entry_path),
            base_path,
            pwa,
            htaccess,
            html,
            true,
            true,
        )?;
        let res = u_compiler::packager::web::package_web(&pkg_cfg)?;
        println!(
            "Built web app: {} (app.wasm: {} bytes)",
            res.out_dir.display(),
            res.wasm_bytes
        );
        (out_dir, Some(pkg_cfg.entry.clone()), Some(pkg_cfg))
    } else {
        (app_dir, None, None)
    };

    let server_cfg = u_compiler::packager::dev_server::DevServerConfig {
        root_dir,
        host: host.to_string(),
        port,
        watch_entry,
        package_config,
    };
    u_compiler::packager::dev_server::serve(server_cfg)?;
    Ok(ExitCode::SUCCESS)
}

fn cmd_ai(subcommand: AiCommands) -> Result<ExitCode, String> {
    match subcommand {
        AiCommands::Explain {
            file,
            question,
            endpoint,
            model,
            api_key_env,
            timeout,
        } => {
            let start = file.parent().unwrap_or_else(|| Path::new("."));
            let cfg = resolve_ai_config(
                start,
                endpoint.as_deref(),
                model.as_deref(),
                api_key_env.as_deref(),
                timeout,
            );
            let text =
                u_compiler::ai_assistant::explain_file(&cfg, &file, question.as_deref())?;
            println!("{}", text);
            Ok(ExitCode::SUCCESS)
        }
        AiCommands::Fix {
            file,
            apply,
            endpoint,
            model,
            api_key_env,
            timeout,
        } => {
            let start = file.parent().unwrap_or_else(|| Path::new("."));
            let cfg = resolve_ai_config(
                start,
                endpoint.as_deref(),
                model.as_deref(),
                api_key_env.as_deref(),
                timeout,
            );
            let res = u_compiler::ai_assistant::fix_file(&cfg, &file, apply)?;
            if res.already_ok {
                println!("OK: '{}' already passes ul check (no AI call needed).", file.display());
                return Ok(ExitCode::SUCCESS);
            }
            if !res.diff.is_empty() {
                println!("{}", res.diff);
            }
            if res.validated {
                if res.applied {
                    println!("Applied validated fix to '{}'.", file.display());
                } else {
                    println!("Fix validated with ul check (re-run with --apply to write changes).");
                }
                Ok(ExitCode::SUCCESS)
            } else {
                eprintln!("Proposed fix did not pass ul check:\n{}", res.validation_errors);
                Ok(ExitCode::FAILURE)
            }
        }
        AiCommands::Gen {
            prompt,
            out,
            endpoint,
            model,
            api_key_env,
            timeout,
        } => {
            let start = out
                .as_deref()
                .and_then(|p| p.parent())
                .unwrap_or_else(|| Path::new("."));
            let cfg = resolve_ai_config(
                start,
                endpoint.as_deref(),
                model.as_deref(),
                api_key_env.as_deref(),
                timeout,
            );
            let res = u_compiler::ai_assistant::generate_code(&cfg, &prompt, out.as_deref())?;
            if let Some(path) = &res.written_to {
                println!("Generated and validated: {}", path.display());
            } else {
                println!("{}", res.source);
            }
            if res.validated {
                Ok(ExitCode::SUCCESS)
            } else {
                eprintln!("Generated code did not pass ul check:\n{}", res.validation_errors);
                Ok(ExitCode::FAILURE)
            }
        }
        AiCommands::Test {
            file,
            out,
            endpoint,
            model,
            api_key_env,
            timeout,
        } => {
            let start = file.parent().unwrap_or_else(|| Path::new("."));
            let cfg = resolve_ai_config(
                start,
                endpoint.as_deref(),
                model.as_deref(),
                api_key_env.as_deref(),
                timeout,
            );
            let res = u_compiler::ai_assistant::generate_tests(&cfg, &file, out.as_deref())?;
            if let Some(path) = &res.written_to {
                println!("Generated and validated tests: {}", path.display());
            } else {
                println!("{}", res.source);
            }
            if res.validated {
                Ok(ExitCode::SUCCESS)
            } else {
                eprintln!("Generated tests did not pass ul check:\n{}", res.validation_errors);
                Ok(ExitCode::FAILURE)
            }
        }
    }
}

fn cmd_studio(dir: Option<&Path>, port: u16, no_open: bool) -> Result<ExitCode, String> {
    let workspace_root = dir
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let config = u_compiler::studio::StudioConfig {
        workspace_root,
        port,
        open_window: !no_open,
    };
    u_compiler::studio::serve_studio(config)?;
    Ok(ExitCode::SUCCESS)
}

fn cmd_deploy(
    target: &str,
    apk: Option<&Path>,
    hap: Option<&Path>,
    package_id: Option<&str>,
    ability: Option<&str>,
) -> Result<ExitCode, String> {
    match target {
        "android" => {
            let apk_path = apk.ok_or_else(|| {
                "Missing required --apk <path> for --target android.".to_string()
            })?;
            u_compiler::packager::android::deploy_android_apk(apk_path, package_id)?;
            println!("Deployed: {}", apk_path.display());
            Ok(ExitCode::SUCCESS)
        }
        "harmonyos" | "harmonyos-hap" => {
            let hap_path = hap.or(apk).ok_or_else(|| {
                "Missing required --hap <path> for --target harmonyos.".to_string()
            })?;
            let bundle_name = package_id.ok_or_else(|| {
                "Missing required --package-id <bundleName> for --target harmonyos.".to_string()
            })?;
            let res =
                u_compiler::packager::harmonyos::deploy_harmonyos(hap_path, bundle_name, ability)?;
            println!(
                "Deployed HarmonyOS HAP: {} ({}/{})",
                res.hap_path.display(),
                res.bundle_name,
                res.ability_name
            );
            println!("logs: {}", res.hilog_hint);
            Ok(ExitCode::SUCCESS)
        }
        other => Err(format!(
            "unsupported deploy target '{}' (expected 'android' or 'harmonyos')",
            other
        )),
    }
}

fn create_temp_build_dir() -> Result<PathBuf, String> {
    let base = std::env::temp_dir();
    let pid = std::process::id();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = base.join(format!("u-lang-build-{}-{}", pid, nanos));
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("failed to create temp build directory: {}", e))?;
    Ok(dir)
}

enum CToolchain {
    Zig(PathBuf),
    NativeCc(PathBuf),
}

fn find_c_toolchain(cross_target: Option<&str>) -> Result<CToolchain, String> {
    if let Ok(custom) = std::env::var("UL_CC") {
        if !custom.trim().is_empty() {
            return Ok(CToolchain::NativeCc(PathBuf::from(custom)));
        }
    }

    // Prefer zig cc when cross-compiling or available
    if let Some(zig) = find_zig_executable() {
        return Ok(CToolchain::Zig(zig));
    }

    if cross_target.is_some() {
        return Err(
            "cross-compilation requires 'zig' on PATH (or set UL_CC for a custom cross compiler)"
                .to_string(),
        );
    }

    // Fallback to system C compiler for host-native builds
    for candidate in &["gcc", "clang", "cc"] {
        if Command::new(candidate)
            .arg("--version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
        {
            return Ok(CToolchain::NativeCc(PathBuf::from(candidate)));
        }
    }

    Err("no C compiler found: install 'zig', 'gcc', or 'clang' (or set UL_CC)".to_string())
}

fn find_zig_executable() -> Option<PathBuf> {
    if let Ok(env_zig) = std::env::var("ZIG_EXE") {
        let p = PathBuf::from(env_zig);
        if p.is_file() {
            return Some(p);
        }
    }
    if Command::new("zig")
        .arg("version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
    {
        return Some(PathBuf::from("zig"));
    }
    // Check bundled repo-local `zig/zig-*/zig(.exe)` relative to executable ancestors
    let exe_name = if cfg!(windows) { "zig.exe" } else { "zig" };
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors().skip(1).take(5) {
            let zig_dir = ancestor.join("zig");
            if let Ok(entries) = std::fs::read_dir(&zig_dir) {
                for entry in entries.flatten() {
                    let cand = entry.path().join(exe_name);
                    if cand.is_file() {
                        return Some(cand);
                    }
                }
            }
        }
    }
    None
}

fn find_gui_runtime_dir() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("UL_RUNTIME_DIR") {
        let cand = PathBuf::from(dir).join("gui");
        if cand.join("u_gui.h").is_file() && cand.join("u_gui_native.c").is_file() {
            return Some(cand);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors().skip(1).take(5) {
            let cand = ancestor.join("runtime").join("gui");
            if cand.join("u_gui.h").is_file() && cand.join("u_gui_native.c").is_file() {
                return Some(cand);
            }
        }
    }
    None
}

fn is_link_flag(flag: &str) -> bool {
    flag.starts_with("-l")
        || flag.starts_with("-L")
        || flag.starts_with("-Wl,")
        || flag == "-pthread"
        || flag == "-shared"
        || flag == "-nostdlib"
}

fn partition_c_flags(flags: &[String]) -> (Vec<String>, Vec<String>) {
    let mut compile_flags = Vec::new();
    let mut link_flags = Vec::new();
    for flag in flags {
        if is_link_flag(flag) {
            link_flags.push(flag.clone());
        } else {
            compile_flags.push(flag.clone());
        }
    }
    (compile_flags, link_flags)
}

fn run_c_command(mut cmd: Command, context: &str) -> Result<(), String> {
    let output = cmd
        .output()
        .map_err(|e| format!("failed to invoke C compiler ({}): {}", context, e))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        return Err(format!(
            "C compiler failed ({}):\n{}{}",
            context, stdout, stderr
        ));
    }
    Ok(())
}

fn compile_c_units_parallel(
    cc_exe: &Path,
    prefix_args: &[String],
    compile_flags: &[String],
    c_files: &[PathBuf],
    obj_dir: &Path,
    link_flags: &[String],
    out_path: &Path,
) -> Result<(), String> {
    if c_files.len() <= 1 {
        let mut cmd = Command::new(cc_exe);
        cmd.args(prefix_args)
            .args(compile_flags)
            .args(c_files)
            .args(link_flags)
            .arg("-o")
            .arg(out_path);
        return run_c_command(cmd, "compile+link");
    }

    let obj_paths: Vec<PathBuf> = c_files
        .iter()
        .enumerate()
        .map(|(idx, _)| obj_dir.join(format!("{}.o", idx)))
        .collect();

    let results: Vec<Result<(), String>> = std::thread::scope(|scope| {
        let handles: Vec<_> = c_files
            .iter()
            .zip(obj_paths.iter())
            .map(|(src, obj)| {
                scope.spawn(move || {
                    let mut cmd = Command::new(cc_exe);
                    cmd.args(prefix_args)
                        .args(compile_flags)
                        .arg("-c")
                        .arg(src)
                        .arg("-o")
                        .arg(obj);
                    let label = format!("compile {}", src.display());
                    run_c_command(cmd, &label)
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| {
                h.join()
                    .unwrap_or_else(|_| Err("C compilation thread panicked".to_string()))
            })
            .collect()
    });

    let errors: Vec<String> = results.into_iter().filter_map(Result::err).collect();
    if !errors.is_empty() {
        return Err(errors.join("\n"));
    }

    let mut link_cmd = Command::new(cc_exe);
    link_cmd
        .args(prefix_args)
        .args(&obj_paths)
        .args(link_flags)
        .arg("-o")
        .arg(out_path);
    run_c_command(link_cmd, "link")
}

#[allow(clippy::too_many_arguments)]
fn invoke_c_compiler(
    c_file: &Path,
    bin_out: &Path,
    target: Option<&str>,
    opt_level: u8,
    debug_info: bool,
    check_leaks: bool,
    has_gui: bool,
    uses_async: bool,
    uses_actors: bool,
    uses_net: bool,
    uses_sync: bool,
    is_wasm_target: bool,
    is_windows_target: bool,
    is_wasi_target: bool,
    cpu: Option<&str>,
) -> Result<(), String> {
    let effective_target = if is_wasm_target {
        Some("wasm32-freestanding")
    } else {
        target
    };
    let toolchain = find_c_toolchain(effective_target)?;
    let is_zig = matches!(toolchain, CToolchain::Zig(_));
    let (cc_exe, prefix_args) = match &toolchain {
        CToolchain::Zig(zig) => {
            let mut prefix = vec!["cc".to_string()];
            if let Some(t) = effective_target {
                if t.starts_with('-') {
                    return Err(format!("invalid target triple '{}'", t));
                }
                prefix.push("-target".to_string());
                prefix.push(normalize_zig_target_triple(t));
            }
            (zig.as_path(), prefix)
        }
        CToolchain::NativeCc(cc) => (cc.as_path(), Vec::new()),
    };

    let is_msvc = matches!(
        &toolchain,
        CToolchain::NativeCc(cc)
            if cc
                .file_stem()
                .and_then(|s| s.to_str())
                .map(|s| s.eq_ignore_ascii_case("cl"))
                .unwrap_or(false)
    );
    let opt_flag = format!("-O{}", opt_level.min(3));
    let mut flags = vec![
        "-std=c99".to_string(),
        opt_flag,
        "-Wall".to_string(),
        "-Wextra".to_string(),
    ];
    if !is_msvc {
        // Prevent implicit FMA contraction (e.g. zig cc -O3 defaults to -ffp-contract=fast)
        // so floating-point results match IEEE-754 rounding across backends.
        flags.push("-ffp-contract=off".to_string());
    }
    if !debug_info && !check_leaks && opt_level >= 2 {
        flags.push("-DNDEBUG".to_string());
    }
    if let Some(c) = cpu {
        flags.push(cpu_flag_for_toolchain(c, is_zig)?);
    }
    if debug_info && !is_wasm_target {
        flags.push("-g".to_string());
    }

    let mut c_files = vec![c_file.to_path_buf()];

    if is_wasm_target {
        flags.push("-nostdlib".to_string());
        flags.push("-shared".to_string());
        flags.push("-Wl,--export-dynamic".to_string());
    } else if is_wasi_target {
        if check_leaks {
            flags.push("-DU_CHECK_LEAKS".to_string());
        }
    } else {
        if check_leaks {
            flags.push("-DU_CHECK_LEAKS".to_string());
        }
        if has_gui {
            let gui_dir = find_gui_runtime_dir().ok_or_else(|| {
                "GUI runtime not found (expected runtime/gui/u_gui.h & u_gui_native.c; set UL_RUNTIME_DIR)"
                    .to_string()
            })?;
            flags.push(format!("-I{}", gui_dir.display()));
            c_files.push(gui_dir.join("u_gui_native.c"));
            if is_windows_target {
                flags.push("-lgdi32".to_string());
                flags.push("-luser32".to_string());
            } else {
                flags.push("-ldl".to_string());
            }
        }
        if (uses_async || uses_actors || uses_sync) && !is_windows_target {
            flags.push("-pthread".to_string());
        }
        if uses_net && is_windows_target {
            flags.push("-lws2_32".to_string());
        }
    }

    let (compile_flags, link_flags) = partition_c_flags(&flags);
    let obj_dir = c_file.parent().unwrap_or_else(|| Path::new("."));
    compile_c_units_parallel(
        cc_exe,
        &prefix_args,
        &compile_flags,
        &c_files,
        obj_dir,
        &link_flags,
        bin_out,
    )
}

#[cfg(test)]
mod tests {
    use super::{
        apply_suggested_edits, cpu_flag_for_toolchain, discover_ul_test_files,
        is_freestanding_wasm_target, is_wasi_target, normalize_zig_target_triple,
        partition_c_flags, partition_non_overlapping_edits, target_meta_from_triple,
        target_os_from_triple, validate_cpu_flag, SuggestedEdit,
    };

    #[test]
    fn test_partition_c_flags_separates_compile_and_link() {
        let flags: Vec<String> = vec![
            "-std=c99",
            "-O2",
            "-Wall",
            "-Wextra",
            "-mcpu=x86_64_v3",
            "-march=x86-64-v3",
            "-g",
            "-DU_CHECK_LEAKS",
            "-Iruntime/gui",
            "-lgdi32",
            "-luser32",
            "-L/usr/lib",
            "-pthread",
            "-Wl,--export-dynamic",
            "-shared",
            "-nostdlib",
        ]
        .into_iter()
        .map(String::from)
        .collect();

        let (compile_flags, link_flags) = partition_c_flags(&flags);

        assert_eq!(
            compile_flags,
            vec![
                "-std=c99",
                "-O2",
                "-Wall",
                "-Wextra",
                "-mcpu=x86_64_v3",
                "-march=x86-64-v3",
                "-g",
                "-DU_CHECK_LEAKS",
                "-Iruntime/gui",
            ]
        );
        assert_eq!(
            link_flags,
            vec![
                "-lgdi32",
                "-luser32",
                "-L/usr/lib",
                "-pthread",
                "-Wl,--export-dynamic",
                "-shared",
                "-nostdlib",
            ]
        );
    }

    #[test]
    fn test_is_wasi_and_freestanding_wasm_target() {
        assert!(is_wasi_target(Some("wasm32-wasi")));
        assert!(is_wasi_target(Some("wasm32-wasip1")));
        assert!(is_wasi_target(Some("wasm32-wasi-musl")));
        assert!(is_wasi_target(Some("WASM32-WASI")));
        assert!(!is_wasi_target(Some("wasm32-unknown-unknown")));
        assert!(!is_wasi_target(Some("wasm32-freestanding")));
        assert!(!is_wasi_target(Some("x86_64-unknown-linux-gnu")));
        assert!(!is_wasi_target(None));

        assert!(!is_freestanding_wasm_target(Some("wasm32-wasi")));
        assert!(!is_freestanding_wasm_target(Some("wasm32-wasip1")));
        assert!(!is_freestanding_wasm_target(Some("wasm32-wasi-musl")));
        assert!(is_freestanding_wasm_target(Some("wasm32-unknown-unknown")));
        assert!(is_freestanding_wasm_target(Some("wasm32-freestanding")));
        assert!(is_freestanding_wasm_target(Some("WASM32")));
        assert!(!is_freestanding_wasm_target(Some("x86_64-unknown-linux-gnu")));
        assert!(!is_freestanding_wasm_target(None));
    }

    #[test]
    fn test_normalize_zig_target_triple() {
        assert_eq!(normalize_zig_target_triple("wasm32-wasi"), "wasm32-wasi-musl");
        assert_eq!(
            normalize_zig_target_triple("wasm32-wasip1"),
            "wasm32-wasi-musl"
        );
        assert_eq!(
            normalize_zig_target_triple("WASM32-WASI"),
            "wasm32-wasi-musl"
        );
        assert_eq!(
            normalize_zig_target_triple("wasm32-wasi-musl"),
            "wasm32-wasi-musl"
        );
        assert_eq!(
            normalize_zig_target_triple("wasm32-freestanding"),
            "wasm32-freestanding"
        );
        assert_eq!(
            normalize_zig_target_triple("x86_64-unknown-linux-gnu"),
            "x86_64-unknown-linux-gnu"
        );
    }

    #[test]
    fn test_target_os_and_meta_wasi_vs_wasm() {
        assert_eq!(target_os_from_triple(Some("wasm32-wasi")), "wasi");
        assert_eq!(target_os_from_triple(Some("wasm32-wasip1")), "wasi");
        assert_eq!(target_os_from_triple(Some("wasm32-wasi-musl")), "wasi");
        assert_eq!(target_os_from_triple(Some("wasm32-unknown-unknown")), "wasm");
        assert_eq!(target_os_from_triple(Some("wasm32-freestanding")), "wasm");

        assert_eq!(
            target_meta_from_triple(Some("wasm32-wasi")),
            ("wasm32", "32", "wasi")
        );
        assert_eq!(
            target_meta_from_triple(Some("wasm32-wasip1")),
            ("wasm32", "32", "wasi")
        );
        assert_eq!(
            target_meta_from_triple(Some("wasm32-unknown-unknown")),
            ("wasm32", "32", "wasm")
        );
        assert_eq!(
            target_meta_from_triple(Some("wasm32-freestanding")),
            ("wasm32", "32", "wasm")
        );
    }

    #[test]
    fn test_cpu_flag_for_toolchain_zig_and_cc() {
        // Zig normalizes hyphenated x86-64 microarch levels to underscores
        assert_eq!(
            cpu_flag_for_toolchain("x86-64", true).unwrap(),
            "-mcpu=x86_64"
        );
        assert_eq!(
            cpu_flag_for_toolchain("x86-64-v2", true).unwrap(),
            "-mcpu=x86_64_v2"
        );
        assert_eq!(
            cpu_flag_for_toolchain("x86-64-v3", true).unwrap(),
            "-mcpu=x86_64_v3"
        );
        assert_eq!(
            cpu_flag_for_toolchain("x86-64-v4", true).unwrap(),
            "-mcpu=x86_64_v4"
        );
        assert_eq!(
            cpu_flag_for_toolchain("x86_64_v3", true).unwrap(),
            "-mcpu=x86_64_v3"
        );
        assert_eq!(
            cpu_flag_for_toolchain("x86_64_v4", true).unwrap(),
            "-mcpu=x86_64_v4"
        );
        assert_eq!(
            cpu_flag_for_toolchain("native", true).unwrap(),
            "-mcpu=native"
        );
        assert_eq!(
            cpu_flag_for_toolchain("generic+avx2", true).unwrap(),
            "-mcpu=generic+avx2"
        );

        // GCC/Clang normalizes underscored x86_64 microarch levels to hyphens
        assert_eq!(
            cpu_flag_for_toolchain("x86_64", false).unwrap(),
            "-march=x86-64"
        );
        assert_eq!(
            cpu_flag_for_toolchain("x86_64_v2", false).unwrap(),
            "-march=x86-64-v2"
        );
        assert_eq!(
            cpu_flag_for_toolchain("x86_64_v3", false).unwrap(),
            "-march=x86-64-v3"
        );
        assert_eq!(
            cpu_flag_for_toolchain("x86_64_v4", false).unwrap(),
            "-march=x86-64-v4"
        );
        assert_eq!(
            cpu_flag_for_toolchain("x86-64-v3", false).unwrap(),
            "-march=x86-64-v3"
        );
        assert_eq!(
            cpu_flag_for_toolchain("x86-64-v4", false).unwrap(),
            "-march=x86-64-v4"
        );
        assert_eq!(
            cpu_flag_for_toolchain("native", false).unwrap(),
            "-march=native"
        );
    }

    #[test]
    fn test_cpu_flag_rejects_injection() {
        for bad in ["", "-foo", "--target=bar", "x86-64-v3 -O0", "native;ls", "a/b", "cpu=v3"] {
            assert!(
                validate_cpu_flag(bad).is_err(),
                "expected '{}' to be rejected",
                bad
            );
            assert!(cpu_flag_for_toolchain(bad, true).is_err());
            assert!(cpu_flag_for_toolchain(bad, false).is_err());
        }
    }

    #[test]
    fn test_partition_non_overlapping_edits() {
        use u_compiler::diagnostics::Span;

        let src = "let x = 1;   \nfor i in items {}";
        let edit_ws = SuggestedEdit {
            span: Span::new(10, 13, 1, 11),
            replacement: String::new(),
            description: "remove trailing whitespace".to_string(),
        };
        let edit_ws_dup = SuggestedEdit {
            span: Span::new(11, 13, 1, 12),
            replacement: String::new(),
            description: "overlapping whitespace".to_string(),
        };
        let edit_borrow = SuggestedEdit {
            span: Span::new(23, 23, 2, 10),
            replacement: "&".to_string(),
            description: "borrow Vec".to_string(),
        };
        let edit_borrow_dup = SuggestedEdit {
            span: Span::new(23, 23, 2, 10),
            replacement: "&".to_string(),
            description: "duplicate borrow Vec".to_string(),
        };
        let edit_oob = SuggestedEdit {
            span: Span::new(900, 905, 9, 1),
            replacement: "x".to_string(),
            description: "out of bounds".to_string(),
        };

        let (applied, skipped) = partition_non_overlapping_edits(
            src,
            vec![edit_ws, edit_ws_dup, edit_borrow, edit_borrow_dup, edit_oob],
        );
        assert_eq!(applied.len(), 2);
        assert_eq!(skipped.len(), 3);
        let updated = apply_suggested_edits(src, &applied).expect("apply non-overlapping edits");
        assert_eq!(updated, "let x = 1;\nfor i in &items {}");
    }

    #[test]
    fn test_discover_ul_test_files_recursion_skip_sort_and_passthrough() {
        let unique = format!(
            "u_test_discover_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let root = std::env::temp_dir().join(unique);
        let nested = root.join("nested");
        let target_dir = root.join("target");
        let git_dir = root.join(".git");
        let build_dir = root.join("build");
        let node_modules_dir = root.join("node_modules");

        std::fs::create_dir_all(&nested).unwrap();
        std::fs::create_dir_all(&target_dir).unwrap();
        std::fs::create_dir_all(&git_dir).unwrap();
        std::fs::create_dir_all(&build_dir).unwrap();
        std::fs::create_dir_all(&node_modules_dir).unwrap();

        let file_z = root.join("z_test.ul");
        let file_a = nested.join("a_test.ul");
        let file_no_test = root.join("helper.ul");
        let file_comment_only = root.join("comment_only.ul");
        let file_target = target_dir.join("ignored_test.ul");
        let file_git = git_dir.join("ignored_test.ul");
        let file_build = build_dir.join("ignored_test.ul");
        let file_nm = node_modules_dir.join("ignored_test.ul");

        std::fs::write(&file_z, "fn test_zeta() {}\n").unwrap();
        std::fs::write(&file_a, "fn test_alpha() {}\n").unwrap();
        std::fs::write(&file_no_test, "fn main() {}\nfn test_with_arg(x: i32) {}\n").unwrap();
        std::fs::write(&file_comment_only, "// fn test_commented() {}\nfn main() {}\n").unwrap();
        std::fs::write(&file_target, "fn test_target() {}\n").unwrap();
        std::fs::write(&file_git, "fn test_git() {}\n").unwrap();
        std::fs::write(&file_build, "fn test_build() {}\n").unwrap();
        std::fs::write(&file_nm, "fn test_nm() {}\n").unwrap();

        let discovered = discover_ul_test_files(&root).unwrap();
        let mut expected = vec![file_a.clone(), file_z.clone()];
        expected.sort();
        assert_eq!(discovered, expected);

        let passthrough = discover_ul_test_files(&file_no_test).unwrap();
        assert_eq!(passthrough, vec![file_no_test.clone()]);

        let _ = std::fs::remove_dir_all(&root);
    }
}
