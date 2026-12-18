//! U-Lang Compiler Library (`u_compiler`).
//!
//! Provides the full compilation pipeline (module loading, generic monomorphization,
//! 2-pass type checking, CFG borrow/ownership checking, concurrency checking,
//! constant folding, and ISO C99 / GUI / freestanding WASM codegen) as a reusable library.

pub mod ast;
pub mod codegen;
pub mod concurrency_checker;
pub mod diagnostics;
pub mod formatter;
pub mod lexer;
pub mod linter;
pub mod lockfile;
pub mod module_loader;
pub mod monomorphize;
pub mod optimizer;
pub mod ownership_checker;
pub mod package_manager;
pub mod parser;
pub mod semver;
pub mod type_checker;

use diagnostics::Diagnostic;
use std::path::Path;

#[derive(Debug)]
pub struct CompileOutput {
    pub c_code: String,
    pub has_gui: bool,
    pub uses_async: bool,
    pub uses_actors: bool,
    pub uses_net: bool,
}

/// Check an in-memory U source string (resolving imports relative to `base_dir` if provided).
pub fn check_source_with_dir(source: &str, base_dir: Option<&Path>) -> Result<(), Vec<Diagnostic>> {
    let mut loader = module_loader::ModuleLoader::new(Vec::new());
    let program = loader.load_source(source, base_dir)?;
    let program = monomorphize::Monomorphizer::new(loader.next_node_id()).monomorphize(program)?;
    let type_info = type_checker::TypeChecker::new().check(&program)?;
    let _drop_plan = ownership_checker::OwnershipChecker::new(&type_info).check(&program)?;
    concurrency_checker::ConcurrencyChecker::new(&type_info).check(&program)?;
    Ok(())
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

/// Compile an in-memory U source string (with optional `base_dir`) to ISO C99.
pub fn compile_to_c_with_dir(
    source: &str,
    base_dir: Option<&Path>,
    optimize: bool,
) -> Result<CompileOutput, Vec<Diagnostic>> {
    let mut loader = module_loader::ModuleLoader::new(Vec::new());
    let program = loader.load_source(source, base_dir)?;
    let program = monomorphize::Monomorphizer::new(loader.next_node_id()).monomorphize(program)?;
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
    let c_code = codegen::c::CGenerator::new(&type_info, &drop_plan).generate(&program);
    Ok(CompileOutput {
        c_code,
        has_gui,
        uses_async,
        uses_actors,
        uses_net,
    })
}

/// Compile an in-memory U source string to ISO C99.
pub fn compile_to_c(source: &str, optimize: bool) -> Result<CompileOutput, Vec<Diagnostic>> {
    compile_to_c_with_dir(source, None, optimize)
}

/// Compile an in-memory U source string (with optional `base_dir`) to freestanding WASM32 C99 (zero libc).
pub fn compile_to_wasm_c_with_dir(
    source: &str,
    base_dir: Option<&Path>,
    optimize: bool,
) -> Result<CompileOutput, Vec<Diagnostic>> {
    let mut loader = module_loader::ModuleLoader::new(Vec::new());
    let program = loader.load_source(source, base_dir)?;
    let program = monomorphize::Monomorphizer::new(loader.next_node_id()).monomorphize(program)?;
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
    })
}

/// Compile an in-memory U source string to freestanding WASM32 C99.
pub fn compile_to_wasm_c(source: &str, optimize: bool) -> Result<CompileOutput, Vec<Diagnostic>> {
    compile_to_wasm_c_with_dir(source, None, optimize)
}

/// Discover all top-level zero-arg `fn test_*()` functions in `source` (optionally filtered by
/// substring `filter`), synthesize a test-runner `main()` that executes each test and reports
/// results, and compile the resulting harness to ISO C99.
pub fn compile_tests_to_c_with_dir(
    source: &str,
    base_dir: Option<&Path>,
    filter: Option<&str>,
) -> Result<(CompileOutput, Vec<String>), Vec<Diagnostic>> {
    let mut loader = module_loader::ModuleLoader::new(Vec::new());
    let mut program = loader.load_source(source, base_dir)?;
    let mut next_id = loader.next_node_id();
    let mut alloc_id = || {
        let id = next_id;
        next_id += 1;
        id
    };

    let mut test_names: Vec<String> = Vec::new();
    for decl in &program.declarations {
        if let ast::Declaration::Function(f) = decl {
            if f.name.starts_with("test_")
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
        module_id: 0,
        type_params: Vec::new(),
        params: Vec::new(),
        return_type: ast::Type::Void,
        body,
        span,
    }));

    let program = monomorphize::Monomorphizer::new(next_id).monomorphize(program)?;
    let type_info = type_checker::TypeChecker::new().check(&program)?;
    let drop_plan = ownership_checker::OwnershipChecker::new(&type_info).check(&program)?;
    concurrency_checker::ConcurrencyChecker::new(&type_info).check(&program)?;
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
    let c_code = codegen::c::CGenerator::new(&type_info, &drop_plan).generate(&program);
    Ok((
        CompileOutput {
            c_code,
            has_gui,
            uses_async,
            uses_actors,
            uses_net,
        },
        test_names,
    ))
}
