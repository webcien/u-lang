//! U-Lang Compiler Library (`u_compiler`).
//!
//! Provides the full compilation pipeline (module loading, generic monomorphization,
//! 2-pass type checking, CFG borrow/ownership checking, concurrency checking,
//! constant folding, and ISO C99 / GUI / freestanding WASM codegen) as a reusable library.

pub mod ai_assistant;
pub mod ast;
pub mod codegen;
pub mod concurrency_checker;
pub mod diagnostics;
pub mod ed25519;
pub mod embedded;
pub mod error_codes;
pub mod formatter;
pub mod lexer;
pub mod linter;
pub mod lockfile;
pub mod macro_expander;
pub mod mcp;
pub mod module_loader;
pub mod monomorphize;
pub mod optimizer;
pub mod ownership_checker;
pub mod package_manager;
pub mod packager;
pub mod parser;
pub mod scaffold;
pub mod semver;
pub mod studio;
pub mod type_checker;

use diagnostics::Diagnostic;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct CompileOptions {
    pub enabled_features: HashSet<String>,
    pub target_os: String,
    pub optimize: bool,
}

impl Default for CompileOptions {
    fn default() -> Self {
        Self {
            enabled_features: HashSet::new(),
            target_os: ast::default_target_os().to_string(),
            optimize: false,
        }
    }
}

#[derive(Debug)]
pub struct CompileOutput {
    pub c_code: String,
    pub has_gui: bool,
    pub uses_async: bool,
    pub uses_actors: bool,
    pub uses_net: bool,
    pub uses_sync: bool,
}

fn make_loader(
    options: &CompileOptions,
    target_os_override: Option<&str>,
    package_roots: Option<HashMap<String, PathBuf>>,
) -> module_loader::ModuleLoader {
    let target_os = target_os_override.unwrap_or(&options.target_os);
    let loader = match package_roots {
        Some(roots) => module_loader::ModuleLoader::with_package_roots(Vec::new(), roots),
        None => module_loader::ModuleLoader::new(Vec::new()),
    };
    loader.with_cfg(options.enabled_features.clone(), target_os.to_string())
}

fn effective_wasm_target_os(options: &CompileOptions) -> &str {
    if options.target_os.is_empty() || options.target_os == ast::default_target_os() {
        "wasm"
    } else {
        options.target_os.as_str()
    }
}

/// Check an in-memory U source string with explicit compile options and package roots.
pub fn check_source_with_package_roots(
    source: &str,
    base_dir: Option<&Path>,
    options: &CompileOptions,
    package_roots: HashMap<String, PathBuf>,
) -> Result<(), Vec<Diagnostic>> {
    let mut loader = make_loader(options, None, Some(package_roots));
    let program = loader.load_source(source, base_dir)?;
    let program = monomorphize::Monomorphizer::new(loader.next_node_id()).monomorphize(program)?;
    let type_info = type_checker::TypeChecker::new().check(&program)?;
    let _drop_plan = ownership_checker::OwnershipChecker::new(&type_info).check(&program)?;
    concurrency_checker::ConcurrencyChecker::new(&type_info).check(&program)?;
    Ok(())
}

/// Check an in-memory U source string with conditional compilation options.
pub fn check_source_with_options(
    source: &str,
    base_dir: Option<&Path>,
    options: &CompileOptions,
) -> Result<(), Vec<Diagnostic>> {
    let mut loader = make_loader(options, None, None);
    let program = loader.load_source(source, base_dir)?;
    let program = monomorphize::Monomorphizer::new(loader.next_node_id()).monomorphize(program)?;
    let type_info = type_checker::TypeChecker::new().check(&program)?;
    let _drop_plan = ownership_checker::OwnershipChecker::new(&type_info).check(&program)?;
    concurrency_checker::ConcurrencyChecker::new(&type_info).check(&program)?;
    Ok(())
}

/// Check an in-memory U source string (resolving imports relative to `base_dir` if provided).
pub fn check_source_with_dir(source: &str, base_dir: Option<&Path>) -> Result<(), Vec<Diagnostic>> {
    check_source_with_options(source, base_dir, &CompileOptions::default())
}

/// Check an in-memory U source string (with `std.*` imports automatically discovered).
pub fn check_source(source: &str) -> Result<(), Vec<Diagnostic>> {
    check_source_with_dir(source, None)
}

/// Check a `.ul` file on disk, resolving relative and `std.*` imports.
pub fn check_file(path: &Path) -> Result<(), Vec<Diagnostic>> {
    let mut loader = module_loader::ModuleLoader::new(Vec::new());
    let program = loader.load_file(path)?;
    let program = monomorphize::Monomorphizer::new(loader.next_node_id()).monomorphize(program)?;
    let type_info = type_checker::TypeChecker::new().check(&program)?;
    let _drop_plan = ownership_checker::OwnershipChecker::new(&type_info).check(&program)?;
    concurrency_checker::ConcurrencyChecker::new(&type_info).check(&program)?;
    Ok(())
}

fn compile_loaded_to_c(
    program: ast::Program,
    next_node_id: ast::NodeId,
    optimize: bool,
    source_file: Option<&str>,
) -> Result<CompileOutput, Vec<Diagnostic>> {
    let program = monomorphize::Monomorphizer::new(next_node_id).monomorphize(program)?;
    let type_info = type_checker::TypeChecker::new().check(&program)?;
    let drop_plan = ownership_checker::OwnershipChecker::new(&type_info).check(&program)?;
    concurrency_checker::ConcurrencyChecker::new(&type_info).check(&program)?;
    let program = if optimize {
        optimizer::Optimizer::new().optimize(program)
    } else {
        program
    };
    let has_gui = program
        .declarations
        .iter()
        .any(|d| matches!(d, ast::Declaration::UiBlock(_)));
    let uses_async = program
        .declarations
        .iter()
        .any(|d| matches!(d, ast::Declaration::Function(f) if f.is_async));
    let uses_actors = program
        .declarations
        .iter()
        .any(|d| matches!(d, ast::Declaration::Actor(_)));
    let uses_net = codegen::c::program_uses_net(&program);
    let uses_sync = codegen::c::program_uses_sync(&program);
    let mut gen = codegen::c::CGenerator::new(&type_info, &drop_plan);
    if let Some(src_path) = source_file {
        gen = gen.with_source_file(src_path);
    }
    let c_code = gen.generate(&program);
    Ok(CompileOutput {
        c_code,
        has_gui,
        uses_async,
        uses_actors,
        uses_net,
        uses_sync,
    })
}

/// Compile an in-memory U source string to ISO C99 with explicit options, optional package roots,
/// target `#[cfg]` metadata, and optional source file path for `#line` debug directives.
#[allow(clippy::too_many_arguments)]
pub fn compile_to_c_with_target_meta_and_source(
    source: &str,
    base_dir: Option<&Path>,
    options: &CompileOptions,
    package_roots: Option<HashMap<String, PathBuf>>,
    target_arch: &str,
    target_pointer_width: &str,
    target_env: &str,
    source_file: Option<&str>,
) -> Result<CompileOutput, Vec<Diagnostic>> {
    let mut loader = make_loader(options, None, package_roots).with_target_meta(
        target_arch.to_string(),
        target_pointer_width.to_string(),
        target_env.to_string(),
    );
    let program = loader.load_source(source, base_dir)?;
    compile_loaded_to_c(program, loader.next_node_id(), options.optimize, source_file)
}

/// Compile an in-memory U source string to ISO C99 with explicit options, optional package roots,
/// and target `#[cfg]` metadata (`target_arch`, `target_pointer_width`, `target_env`).
#[allow(clippy::too_many_arguments)]
pub fn compile_to_c_with_target_meta(
    source: &str,
    base_dir: Option<&Path>,
    options: &CompileOptions,
    package_roots: Option<HashMap<String, PathBuf>>,
    target_arch: &str,
    target_pointer_width: &str,
    target_env: &str,
) -> Result<CompileOutput, Vec<Diagnostic>> {
    compile_to_c_with_target_meta_and_source(
        source,
        base_dir,
        options,
        package_roots,
        target_arch,
        target_pointer_width,
        target_env,
        None,
    )
}

/// Compile an in-memory U source string to ISO C99 with explicit options and package roots.
pub fn compile_to_c_with_package_roots(
    source: &str,
    base_dir: Option<&Path>,
    options: &CompileOptions,
    package_roots: HashMap<String, PathBuf>,
) -> Result<CompileOutput, Vec<Diagnostic>> {
    let mut loader = make_loader(options, None, Some(package_roots));
    let program = loader.load_source(source, base_dir)?;
    compile_loaded_to_c(program, loader.next_node_id(), options.optimize, None)
}

/// Compile an in-memory U source string to ISO C99 with an explicit source file path for `#line`
/// debug mapping directives.
pub fn compile_to_c_with_source(
    source: &str,
    base_dir: Option<&Path>,
    options: &CompileOptions,
    source_file: Option<&str>,
) -> Result<CompileOutput, Vec<Diagnostic>> {
    let mut loader = make_loader(options, None, None);
    let program = loader.load_source(source, base_dir)?;
    compile_loaded_to_c(program, loader.next_node_id(), options.optimize, source_file)
}

/// Compile an in-memory U source string (with optional `base_dir`) to ISO C99 using `CompileOptions`.
pub fn compile_to_c_with_options(
    source: &str,
    base_dir: Option<&Path>,
    options: &CompileOptions,
) -> Result<CompileOutput, Vec<Diagnostic>> {
    compile_to_c_with_source(source, base_dir, options, None)
}

/// Compile an in-memory U source string (with optional `base_dir`) to ISO C99.
pub fn compile_to_c_with_dir(
    source: &str,
    base_dir: Option<&Path>,
    optimize: bool,
) -> Result<CompileOutput, Vec<Diagnostic>> {
    let options = CompileOptions {
        optimize,
        ..CompileOptions::default()
    };
    compile_to_c_with_options(source, base_dir, &options)
}

/// Compile an in-memory U source string to ISO C99.
pub fn compile_to_c(source: &str, optimize: bool) -> Result<CompileOutput, Vec<Diagnostic>> {
    compile_to_c_with_dir(source, None, optimize)
}

fn compile_loaded_to_wasm_c(
    program: ast::Program,
    next_node_id: ast::NodeId,
    optimize: bool,
) -> Result<CompileOutput, Vec<Diagnostic>> {
    let program = monomorphize::Monomorphizer::new(next_node_id).monomorphize(program)?;
    let type_info = type_checker::TypeChecker::new().check(&program)?;
    let drop_plan = ownership_checker::OwnershipChecker::new(&type_info).check(&program)?;
    concurrency_checker::ConcurrencyChecker::new(&type_info).check(&program)?;
    let program = if optimize {
        optimizer::Optimizer::new().optimize(program)
    } else {
        program
    };
    let c_code = codegen::wasm::WasmCGenerator::new(&type_info, &drop_plan).generate(&program);
    Ok(CompileOutput {
        c_code,
        has_gui: false,
        uses_async: false,
        uses_actors: false,
        uses_net: false,
        uses_sync: false,
    })
}

/// Compile an in-memory U source string to freestanding WASM32 C99 with explicit options and package roots.
pub fn compile_to_wasm_c_with_package_roots(
    source: &str,
    base_dir: Option<&Path>,
    options: &CompileOptions,
    package_roots: HashMap<String, PathBuf>,
) -> Result<CompileOutput, Vec<Diagnostic>> {
    let target_os = effective_wasm_target_os(options);
    let mut loader = make_loader(options, Some(target_os), Some(package_roots));
    let program = loader.load_source(source, base_dir)?;
    compile_loaded_to_wasm_c(program, loader.next_node_id(), options.optimize)
}

/// Compile an in-memory U source string (with optional `base_dir`) to freestanding WASM32 C99 (zero libc)
/// using `CompileOptions` (default `target_os` is `"wasm"`).
pub fn compile_to_wasm_c_with_options(
    source: &str,
    base_dir: Option<&Path>,
    options: &CompileOptions,
) -> Result<CompileOutput, Vec<Diagnostic>> {
    let target_os = effective_wasm_target_os(options);
    let mut loader = make_loader(options, Some(target_os), None);
    let program = loader.load_source(source, base_dir)?;
    compile_loaded_to_wasm_c(program, loader.next_node_id(), options.optimize)
}

/// Compile an in-memory U source string (with optional `base_dir`) to freestanding WASM32 C99 (zero libc).
pub fn compile_to_wasm_c_with_dir(
    source: &str,
    base_dir: Option<&Path>,
    optimize: bool,
) -> Result<CompileOutput, Vec<Diagnostic>> {
    let options = CompileOptions {
        target_os: "wasm".to_string(),
        optimize,
        ..CompileOptions::default()
    };
    compile_to_wasm_c_with_options(source, base_dir, &options)
}

/// Compile an in-memory U source string to freestanding WASM32 C99.
pub fn compile_to_wasm_c(source: &str, optimize: bool) -> Result<CompileOutput, Vec<Diagnostic>> {
    compile_to_wasm_c_with_dir(source, None, optimize)
}

/// Compile an in-memory U source string to freestanding bare-metal or WASM32 C99 using an
/// explicit [`codegen::wasm::FreestandingConfig`] and target `#[cfg]` metadata.
#[allow(clippy::too_many_arguments)]
pub fn compile_to_freestanding_c_with_options(
    source: &str,
    base_dir: Option<&Path>,
    options: &CompileOptions,
    config: codegen::wasm::FreestandingConfig,
    target_arch: &str,
    target_pointer_width: &str,
    target_env: &str,
    no_alloc: bool,
) -> Result<CompileOutput, Vec<Diagnostic>> {
    let mut loader = make_loader(options, Some(options.target_os.as_str()), None).with_target_meta(
        target_arch.to_string(),
        target_pointer_width.to_string(),
        target_env.to_string(),
    );
    let program = loader.load_source(source, base_dir)?;
    let program = monomorphize::Monomorphizer::new(loader.next_node_id()).monomorphize(program)?;
    let type_info = type_checker::TypeChecker::new().check(&program)?;
    if no_alloc {
        embedded::check_no_alloc(&program)?;
    }
    let drop_plan = ownership_checker::OwnershipChecker::new(&type_info).check(&program)?;
    concurrency_checker::ConcurrencyChecker::new(&type_info).check(&program)?;
    let program = if options.optimize {
        optimizer::Optimizer::new().optimize(program)
    } else {
        program
    };
    let c_code =
        codegen::wasm::WasmCGenerator::with_config(&type_info, &drop_plan, config).generate(&program);
    Ok(CompileOutput {
        c_code,
        has_gui: false,
        uses_async: false,
        uses_actors: false,
        uses_net: false,
        uses_sync: false,
    })
}

/// Compile an in-memory U source string to textual LLVM IR (`.ll`) with an explicit
/// [`codegen::llvm::TargetLayout`] and target `#[cfg]` metadata.
#[allow(clippy::too_many_arguments)]
pub fn compile_to_llvm_ir_with_layout(
    source: &str,
    base_dir: Option<&Path>,
    options: &CompileOptions,
    layout: codegen::llvm::TargetLayout,
    target_arch: &str,
    target_pointer_width: &str,
    target_env: &str,
) -> Result<String, Vec<Diagnostic>> {
    let mut loader = make_loader(options, Some(options.target_os.as_str()), None).with_target_meta(
        target_arch.to_string(),
        target_pointer_width.to_string(),
        target_env.to_string(),
    );
    let program = loader.load_source(source, base_dir)?;
    let program = monomorphize::Monomorphizer::new(loader.next_node_id()).monomorphize(program)?;
    let type_info = type_checker::TypeChecker::new().check(&program)?;
    let _drop_plan = ownership_checker::OwnershipChecker::new(&type_info).check(&program)?;
    concurrency_checker::ConcurrencyChecker::new(&type_info).check(&program)?;
    let program = if options.optimize {
        optimizer::Optimizer::new().optimize(program)
    } else {
        program
    };
    Ok(codegen::llvm::LlvmGenerator::with_target_layout(&type_info, layout).generate(&program))
}

fn compile_loaded_to_llvm_ir(
    program: ast::Program,
    next_node_id: ast::NodeId,
    optimize: bool,
) -> Result<String, Vec<Diagnostic>> {
    let program = monomorphize::Monomorphizer::new(next_node_id).monomorphize(program)?;
    let type_info = type_checker::TypeChecker::new().check(&program)?;
    let _drop_plan = ownership_checker::OwnershipChecker::new(&type_info).check(&program)?;
    concurrency_checker::ConcurrencyChecker::new(&type_info).check(&program)?;
    let program = if optimize {
        optimizer::Optimizer::new().optimize(program)
    } else {
        program
    };
    Ok(codegen::llvm::LlvmGenerator::new(&type_info).generate(&program))
}

/// Compile an in-memory U source string (with optional `base_dir`) to textual LLVM IR (`.ll`)
/// using `CompileOptions`.
pub fn compile_to_llvm_ir_with_options(
    source: &str,
    base_dir: Option<&Path>,
    options: &CompileOptions,
) -> Result<String, Vec<Diagnostic>> {
    let mut loader = make_loader(options, None, None);
    let program = loader.load_source(source, base_dir)?;
    compile_loaded_to_llvm_ir(program, loader.next_node_id(), options.optimize)
}

/// Compile an in-memory U source string (with optional `base_dir`) to textual LLVM IR (`.ll`).
pub fn compile_to_llvm_ir_with_dir(
    source: &str,
    base_dir: Option<&Path>,
    optimize: bool,
) -> Result<String, Vec<Diagnostic>> {
    let options = CompileOptions {
        optimize,
        ..CompileOptions::default()
    };
    compile_to_llvm_ir_with_options(source, base_dir, &options)
}

/// Compile an in-memory U source string to textual LLVM IR (`.ll`).
pub fn compile_to_llvm_ir(source: &str, optimize: bool) -> Result<String, Vec<Diagnostic>> {
    compile_to_llvm_ir_with_dir(source, None, optimize)
}

fn compile_loaded_tests_to_c(
    mut program: ast::Program,
    mut next_id: ast::NodeId,
    filter: Option<&str>,
    optimize: bool,
) -> Result<(CompileOutput, Vec<String>), Vec<Diagnostic>> {
    let mut alloc_id = || {
        let id = next_id;
        next_id += 1;
        id
    };

    let mut test_names: Vec<String> = Vec::new();
    for decl in &program.declarations {
        if let ast::Declaration::Function(f) = decl {
            if (f.is_test || f.name.starts_with("test_"))
                && !f.is_ignore
                && f.params.is_empty()
                && f.type_params.is_empty()
                && !f.is_async
                && f.return_type == ast::Type::Void
                && filter.map(|flt| f.name.contains(flt)).unwrap_or(true)
            {
                test_names.push(f.name.clone());
            }
        }
    }

    // Remove any existing `fn main()` so the test harness owns the entry point.
    program
        .declarations
        .retain(|d| !matches!(d, ast::Declaration::Function(f) if f.name == "main"));

    // Synthesize `fn main()` calling each discovered `test_*()` and printing pass lines.
    let span = diagnostics::Span::default();
    let mut body = Vec::new();
    for tname in &test_names {
        let call_expr = ast::Expression {
            id: alloc_id(),
            kind: ast::ExprKind::Call {
                callee: tname.clone(),
                type_args: Vec::new(),
                args: Vec::new(),
            },
            span,
        };
        body.push(ast::Statement {
            id: alloc_id(),
            kind: ast::StmtKind::Expr(call_expr),
            span,
        });
        let ok_msg = ast::Expression {
            id: alloc_id(),
            kind: ast::ExprKind::Literal(ast::Literal::Str(format!("test {} ... ok", tname))),
            span,
        };
        let print_call = ast::Expression {
            id: alloc_id(),
            kind: ast::ExprKind::Call {
                callee: "print".to_string(),
                type_args: Vec::new(),
                args: vec![ok_msg],
            },
            span,
        };
        body.push(ast::Statement {
            id: alloc_id(),
            kind: ast::StmtKind::Expr(print_call),
            span,
        });
    }
    let summary_msg = ast::Expression {
        id: alloc_id(),
        kind: ast::ExprKind::Literal(ast::Literal::Str(format!(
            "test result: ok. {} passed; 0 failed",
            test_names.len()
        ))),
        span,
    };
    body.push(ast::Statement {
        id: alloc_id(),
        kind: ast::StmtKind::Expr(ast::Expression {
            id: alloc_id(),
            kind: ast::ExprKind::Call {
                callee: "print".to_string(),
                type_args: Vec::new(),
                args: vec![summary_msg],
            },
            span,
        }),
        span,
    });

    program.declarations.push(ast::Declaration::Function(ast::FunctionDecl {
        id: alloc_id(),
        name: "main".to_string(),
        is_async: false,
        is_pub: false,
        is_export: false,
        export_name: None,
        is_no_mangle: false,
        is_test: false,
        is_ignore: false,
        module_id: 0,
        type_params: Vec::new(),
        params: Vec::new(),
        return_type: ast::Type::Void,
        body,
        span,
    }));

    let output = compile_loaded_to_c(program, next_id, optimize, None)?;
    Ok((output, test_names))
}

/// Discover and compile `fn test_*()` functions with explicit options and package roots.
pub fn compile_tests_to_c_with_package_roots(
    source: &str,
    base_dir: Option<&Path>,
    filter: Option<&str>,
    options: &CompileOptions,
    package_roots: HashMap<String, PathBuf>,
) -> Result<(CompileOutput, Vec<String>), Vec<Diagnostic>> {
    let mut loader = make_loader(options, None, Some(package_roots));
    let program = loader.load_source(source, base_dir)?;
    compile_loaded_tests_to_c(program, loader.next_node_id(), filter, options.optimize)
}

/// Discover all top-level zero-arg `fn test_*()` functions in `source` using `CompileOptions`.
pub fn compile_tests_to_c_with_options(
    source: &str,
    base_dir: Option<&Path>,
    filter: Option<&str>,
    options: &CompileOptions,
) -> Result<(CompileOutput, Vec<String>), Vec<Diagnostic>> {
    let mut loader = make_loader(options, None, None);
    let program = loader.load_source(source, base_dir)?;
    compile_loaded_tests_to_c(program, loader.next_node_id(), filter, options.optimize)
}

/// Discover all top-level zero-arg `fn test_*()` functions in `source` (optionally filtered by
/// substring `filter`), synthesize a test-runner `main()` that executes each test and reports
/// results, and compile the resulting harness to ISO C99.
pub fn compile_tests_to_c_with_dir(
    source: &str,
    base_dir: Option<&Path>,
    filter: Option<&str>,
) -> Result<(CompileOutput, Vec<String>), Vec<Diagnostic>> {
    compile_tests_to_c_with_options(source, base_dir, filter, &CompileOptions::default())
}
