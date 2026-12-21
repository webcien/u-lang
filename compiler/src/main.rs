//! U-Lang CLI (`ul`) — build, run, check, format, lint, and package management.

use clap::{Parser as ClapParser, Subcommand};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use u_compiler::formatter::{Formatter, FormatterConfig};
use u_compiler::linter::{Linter, LinterConfig};
use u_compiler::package_manager::{Package, PackageManager};
use u_compiler::CompileOptions;

mod build_cache;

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

    /// Discover and run `fn test_*()` unit tests in a `.ul` file (with `-DU_CHECK_LEAKS`)
    Test {
        /// Input `.ul` source file (defaults to `ul.toml` lib/bin entry if omitted)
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
    },

    /// Format a `.ul` source file
    Fmt {
        /// Input `.ul` source file
        file: PathBuf,

        /// Overwrite the file in place
        #[arg(long)]
        write: bool,
    },

    /// Lint a `.ul` source file for style issues
    Lint {
        /// Input `.ul` source file
        file: PathBuf,
    },

    /// Manage U packages
    Pkg {
        #[command(subcommand)]
        subcommand: PkgCommands,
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
    let result = match cli.command {
        Commands::Build {
            file,
            output,
            target,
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
        } => resolve_entry_file(file.as_deref()).and_then(|resolved| {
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
                false,
            )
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
        } => resolve_test_file(file.as_deref()).and_then(|resolved| {
            cmd_test(
                &resolved,
                filter.as_deref(),
                !no_check_leaks,
                &features,
                no_default_features,
            )
        }),
        Commands::Check {
            file,
            features,
            no_default_features,
        } => cmd_check(&file, &features, no_default_features),
        Commands::Fmt { file, write } => cmd_fmt(&file, write),
        Commands::Lint { file } => cmd_lint(&file),
        Commands::Pkg { subcommand } => cmd_pkg(subcommand),
    };

    match result {
        Ok(code) => code,
        Err(msg) => {
            eprintln!("error: {}", msg);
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

fn target_os_from_triple(target: Option<&str>) -> String {
    match target {
        Some(t) => {
            let lower = t.to_ascii_lowercase();
            if lower.contains("wasm") {
                "wasm".to_string()
            } else if lower.contains("windows") || lower.contains("mingw") || lower.contains("msvc")
            {
                "windows".to_string()
            } else if lower.contains("darwin") || lower.contains("macos") || lower.contains("apple")
            {
                "macos".to_string()
            } else if lower.contains("linux") {
                "linux".to_string()
            } else {
                u_compiler::ast::default_target_os().to_string()
            }
        }
        None => u_compiler::ast::default_target_os().to_string(),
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
        false,
        cfg!(windows),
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

fn cmd_check(
    file: &Path,
    cli_features: &[String],
    no_default_features: bool,
) -> Result<ExitCode, String> {
    let source = std::fs::read_to_string(file)
        .map_err(|e| format!("failed to read '{}': {}", file.display(), e))?;
    let display = file.display().to_string();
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
            println!("OK: {} passed all checks", display);
            Ok(ExitCode::SUCCESS)
        }
        Err(diags) => {
            for d in &diags {
                eprint!("{}", d.format_with_source(&display, Some(&source)));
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
) -> Result<ExitCode, String> {
    let ctx = resolve_project_context(file, cli_features, no_default_features, target)?;
    if let (Some(manifest_dir), Some(manifest)) = (&ctx.manifest_dir, &ctx.manifest) {
        run_build_script(manifest_dir, manifest, &ctx.enabled_features, file, quiet)?;
    }

    let source = std::fs::read_to_string(file)
        .map_err(|e| format!("failed to read '{}': {}", file.display(), e))?;
    let display = file.display().to_string();

    let is_wasm_target = target.map(|t| t.contains("wasm")).unwrap_or(false);
    let is_windows_target = target
        .map(|t| t.contains("windows"))
        .unwrap_or(cfg!(windows));
    let target_os = target_os_from_triple(target);

    let stem = file
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty() && !s.starts_with('-'))
        .ok_or_else(|| format!("invalid input file name '{}'", file.display()))?;

    if emit_llvm {
        let options = CompileOptions {
            enabled_features: ctx.enabled_features,
            target_os,
            optimize,
        };
        let ll_code = match u_compiler::compile_to_llvm_ir_with_options(
            &source,
            file.parent(),
            &options,
        ) {
            Ok(ir) => ir,
            Err(diags) => {
                for d in &diags {
                    eprint!("{}", d.format_with_source(&display, Some(&source)));
                }
                return Ok(ExitCode::FAILURE);
            }
        };
        let ll_out = output
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(format!("{}.ll", stem)));
        std::fs::write(&ll_out, &ll_code)
            .map_err(|e| format!("failed to write '{}': {}", ll_out.display(), e))?;
        println!("Generated LLVM IR: {}", ll_out.display());
        return Ok(ExitCode::SUCCESS);
    }

    let cache_key = if !no_cache {
        let input = build_cache::BuildCacheInput {
            root_file: file,
            source: &source,
            manifest_dir: ctx.manifest_dir.as_deref(),
            target,
            target_os: &target_os,
            is_wasm_target,
            is_windows_target,
            opt_level,
            optimize,
            debug_info,
            check_leaks,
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
                println!("Generated C: {}", c_out.display());
                return Ok(ExitCode::SUCCESS);
            }
        }
    }

    let bin_out = match output {
        Some(p) => p.to_path_buf(),
        None => {
            if is_wasm_target {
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
                        if !quiet {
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
    let compiled = match (is_wasm_target, ctx.package_roots) {
        (true, Some(roots)) => u_compiler::compile_to_wasm_c_with_package_roots(
            &source,
            file.parent(),
            &options,
            roots,
        ),
        (true, None) => {
            u_compiler::compile_to_wasm_c_with_options(&source, file.parent(), &options)
        }
        (false, Some(roots)) => {
            u_compiler::compile_to_c_with_package_roots(&source, file.parent(), &options, roots)
        }
        (false, None) => u_compiler::compile_to_c_with_options(&source, file.parent(), &options),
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

    if let Some(key) = &cache_key {
        key.store_c(&compiled.c_code);
    }

    if no_link {
        let c_out = output
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(format!("{}.c", stem)));
        std::fs::write(&c_out, &compiled.c_code)
            .map_err(|e| format!("failed to write '{}': {}", c_out.display(), e))?;
        println!("Generated C: {}", c_out.display());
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
        is_wasm_target,
        is_windows_target,
    );
    let _ = std::fs::remove_dir_all(&tmp_dir);
    compile_res?;

    if let Some(key) = &cache_key {
        key.store_bin(&bin_out);
    }

    if !quiet {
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
    )?;
    if build_code != ExitCode::SUCCESS {
        let _ = std::fs::remove_dir_all(&tmp_dir);
        return Ok(build_code);
    }

    let status = Command::new(&bin_path)
        .status()
        .map_err(|e| format!("failed to execute '{}': {}", bin_path.display(), e))?;

    let _ = std::fs::remove_dir_all(&tmp_dir);
    let code = status.code().unwrap_or(1);
    Ok(ExitCode::from(code.clamp(0, 255) as u8))
}

fn cmd_test(
    file: &Path,
    filter: Option<&str>,
    check_leaks: bool,
    cli_features: &[String],
    no_default_features: bool,
) -> Result<ExitCode, String> {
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
            for d in &diags {
                eprint!("{}", d.format_with_source(&display, Some(&source)));
            }
            return Ok(ExitCode::FAILURE);
        }
    };

    println!("running {} test(s) from {}", tests.len(), display);
    if tests.is_empty() {
        println!("test result: ok. 0 passed; 0 failed");
        return Ok(ExitCode::SUCCESS);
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
        false,
        cfg!(windows),
    );
    if let Err(e) = cc_res {
        let _ = std::fs::remove_dir_all(&tmp_dir);
        return Err(e);
    }

    let status = Command::new(&bin_path)
        .status()
        .map_err(|e| format!("failed to run test harness '{}': {}", bin_path.display(), e))?;

    let _ = std::fs::remove_dir_all(&tmp_dir);
    if status.success() {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::FAILURE)
    }
}

fn cmd_fmt(file: &Path, write: bool) -> Result<ExitCode, String> {
    let source = std::fs::read_to_string(file)
        .map_err(|e| format!("failed to read '{}': {}", file.display(), e))?;
    let formatted = Formatter::new(FormatterConfig::default()).format(&source);
    if write {
        std::fs::write(file, formatted)
            .map_err(|e| format!("failed to write '{}': {}", file.display(), e))?;
        println!("Formatted: {}", file.display());
    } else {
        print!("{}", formatted);
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_lint(file: &Path) -> Result<ExitCode, String> {
    let source = std::fs::read_to_string(file)
        .map_err(|e| format!("failed to read '{}': {}", file.display(), e))?;
    let display = file.display().to_string();
    let program = u_compiler::lexer::Lexer::new(&source)
        .tokenize()
        .ok()
        .and_then(|t| u_compiler::parser::Parser::new(t).parse().ok());
    let bag = Linter::new(LinterConfig::default()).lint(&source, program.as_ref());
    if bag.is_empty() {
        println!("OK: no lint issues in {}", display);
        Ok(ExitCode::SUCCESS)
    } else {
        eprint!("{}", bag.format_all(&display, Some(&source)));
        Ok(ExitCode::FAILURE)
    }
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
    is_wasm_target: bool,
    is_windows_target: bool,
) -> Result<(), String> {
    let effective_target = if is_wasm_target {
        Some("wasm32-freestanding")
    } else {
        target
    };
    let toolchain = find_c_toolchain(effective_target)?;
    let (cc_exe, prefix_args) = match &toolchain {
        CToolchain::Zig(zig) => {
            let mut prefix = vec!["cc".to_string()];
            if let Some(t) = effective_target {
                if t.starts_with('-') {
                    return Err(format!("invalid target triple '{}'", t));
                }
                prefix.push("-target".to_string());
                prefix.push(t.to_string());
            }
            (zig.as_path(), prefix)
        }
        CToolchain::NativeCc(cc) => (cc.as_path(), Vec::new()),
    };

    let opt_flag = format!("-O{}", opt_level.min(3));
    let mut flags = vec![
        "-std=c99".to_string(),
        opt_flag,
        "-Wall".to_string(),
        "-Wextra".to_string(),
    ];
    if debug_info && !is_wasm_target {
        flags.push("-g".to_string());
    }

    let mut c_files = vec![c_file.to_path_buf()];

    if is_wasm_target {
        flags.push("-nostdlib".to_string());
        flags.push("-shared".to_string());
        flags.push("-Wl,--export-dynamic".to_string());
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
        if (uses_async || uses_actors) && !is_windows_target {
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
    use super::partition_c_flags;

    #[test]
    fn test_partition_c_flags_separates_compile_and_link() {
        let flags: Vec<String> = vec![
            "-std=c99",
            "-O2",
            "-Wall",
            "-Wextra",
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
}
