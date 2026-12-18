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
    let c_code = codegen::c::CGenerator::new(&type_info, &drop_plan).generate(&program);
    Ok(CompileOutput {
        c_code,
        has_gui,
        uses_async,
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
    })
}

/// Compile an in-memory U source string to freestanding WASM32 C99.
pub fn compile_to_wasm_c(source: &str, optimize: bool) -> Result<CompileOutput, Vec<Diagnostic>> {
    compile_to_wasm_c_with_dir(source, None, optimize)
}
