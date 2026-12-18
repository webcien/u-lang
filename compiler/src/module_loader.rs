//! Module loader for `import` declarations (`import "rel.ul";` and `import std.math;`).
//!
//! Resolves imports recursively with cycle detection, deduplication, and
//! globally unique AST `NodeId`s across merged modules.

use crate::ast::{Declaration, ImportDecl, NodeId, Program};
use crate::diagnostics::Diagnostic;
use crate::lexer::Lexer;
use crate::parser::Parser;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub struct ModuleLoader {
    search_dirs: Vec<PathBuf>,
    visited: HashSet<PathBuf>,
    visiting: HashSet<PathBuf>,
    next_id: NodeId,
}

impl ModuleLoader {
    pub fn new(extra_search_dirs: Vec<PathBuf>) -> Self {
        let mut search_dirs = extra_search_dirs;
        if let Some(stdlib) = discover_stdlib_dir() {
            search_dirs.push(stdlib);
        }
        Self {
            search_dirs,
            visited: HashSet::new(),
            visiting: HashSet::new(),
            next_id: 1,
        }
    }

    pub fn next_node_id(&self) -> NodeId {
        self.next_id
    }

    /// Parse a root source string (with optional base directory for relative imports)
    /// and merge all imported declarations in dependency order.
    pub fn load_source(
        &mut self,
        source: &str,
        base_dir: Option<&Path>,
    ) -> Result<Program, Vec<Diagnostic>> {
        let tokens = Lexer::new(source).tokenize().map_err(|d| vec![d])?;
        let mut parser = Parser::with_start_id(tokens, self.next_id);
        let root_prog = parser.parse().map_err(|d| vec![d])?;
        self.next_id = parser.next_node_id();

        let mut merged = Vec::new();
        for decl in root_prog.declarations {
            match decl {
                Declaration::Import(imp) => {
                    let resolved = self.resolve_import_path(&imp, base_dir)?;
                    self.load_file_into(&resolved, &imp, &mut merged)?;
                }
                other => merged.push(other),
            }
        }
        Ok(Program {
            declarations: merged,
        })
    }

    /// Load a root `.ul` file from disk and resolve all transitive imports.
    pub fn load_file(&mut self, entry_file: &Path) -> Result<Program, Vec<Diagnostic>> {
        let canonical = std::fs::canonicalize(entry_file).map_err(|e| {
            vec![Diagnostic::error(
                "E0010",
                format!("failed to open '{}': {}", entry_file.display(), e),
                None,
            )]
        })?;
        self.visiting.insert(canonical.clone());
        let source = std::fs::read_to_string(&canonical).map_err(|e| {
            vec![Diagnostic::error(
                "E0010",
                format!("failed to read '{}': {}", canonical.display(), e),
                None,
            )]
        })?;
        let base_dir = canonical.parent();
        let prog = self.load_source(&source, base_dir)?;
        self.visiting.remove(&canonical);
        self.visited.insert(canonical);
        Ok(prog)
    }

    fn load_file_into(
        &mut self,
        path: &Path,
        imp: &ImportDecl,
        out: &mut Vec<Declaration>,
    ) -> Result<(), Vec<Diagnostic>> {
        let canonical = std::fs::canonicalize(path).map_err(|e| {
            vec![Diagnostic::error(
                "E0011",
                format!(
                    "cannot resolve import '{}' ({}): {}",
                    imp.path,
                    path.display(),
                    e
                ),
                Some(imp.span),
            )]
        })?;

        if self.visited.contains(&canonical) {
            return Ok(());
        }
        if !self.visiting.insert(canonical.clone()) {
            return Err(vec![Diagnostic::error(
                "E0012",
                format!("circular import detected for '{}'", imp.path),
                Some(imp.span),
            )]);
        }

        let source = std::fs::read_to_string(&canonical).map_err(|e| {
            vec![Diagnostic::error(
                "E0011",
                format!("failed to read imported module '{}': {}", imp.path, e),
                Some(imp.span),
            )]
        })?;

        let tokens = Lexer::new(&source).tokenize().map_err(|d| vec![d])?;
        let mut parser = Parser::with_start_id(tokens, self.next_id);
        let prog = parser.parse().map_err(|d| vec![d])?;
        self.next_id = parser.next_node_id();

        let dir = canonical.parent();
        for decl in prog.declarations {
            match decl {
                Declaration::Import(nested_imp) => {
                    let nested_path = self.resolve_import_path(&nested_imp, dir)?;
                    self.load_file_into(&nested_path, &nested_imp, out)?;
                }
                other => out.push(other),
            }
        }

        self.visiting.remove(&canonical);
        self.visited.insert(canonical);
        Ok(())
    }

    fn resolve_import_path(
        &self,
        imp: &ImportDecl,
        base_dir: Option<&Path>,
    ) -> Result<PathBuf, Vec<Diagnostic>> {
        if imp.is_std {
            // `std.math` -> `<stdlib>/math.ul`
            let rel = imp
                .path
                .strip_prefix("std.")
                .unwrap_or(&imp.path)
                .replace('.', std::path::MAIN_SEPARATOR_STR);
            let filename = format!("{}.ul", rel);
            for dir in &self.search_dirs {
                let candidate = dir.join(&filename);
                if candidate.is_file() {
                    return Ok(candidate);
                }
            }
            return Err(vec![Diagnostic::error(
                "E0011",
                format!("standard library module '{}' not found", imp.path),
                Some(imp.span),
            )]);
        }

        // Relative file import or dotted local module
        let rel = if imp.path.ends_with(".ul") {
            imp.path.clone()
        } else {
            format!(
                "{}.ul",
                imp.path.replace('.', std::path::MAIN_SEPARATOR_STR)
            )
        };

        if let Some(base) = base_dir {
            let candidate = base.join(&rel);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
        for dir in &self.search_dirs {
            let candidate = dir.join(&rel);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }

        Err(vec![Diagnostic::error(
            "E0011",
            format!("imported module '{}' not found", imp.path),
            Some(imp.span),
        )])
    }
}

/// Locate the `stdlib/` directory (env `UL_STDLIB_DIR`, relative to cargo manifest, or exe).
pub fn discover_stdlib_dir() -> Option<PathBuf> {
    if let Ok(env_dir) = std::env::var("UL_STDLIB_DIR") {
        let p = PathBuf::from(env_dir);
        if p.is_dir() {
            return Some(p);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors().skip(1).take(5) {
            let cand = ancestor.join("stdlib");
            if cand.is_dir() {
                return Some(cand);
            }
        }
    }
    let cwd_cand = PathBuf::from("stdlib");
    if cwd_cand.is_dir() {
        return Some(cwd_cand);
    }
    let parent_cand = PathBuf::from("../stdlib");
    if parent_cand.is_dir() {
        return Some(parent_cand);
    }
    None
}
