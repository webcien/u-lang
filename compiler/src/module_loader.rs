//! Module loader for `import` declarations (`import "rel.ul";` and `import std.math;`).
//!
//! Resolves imports recursively with cycle detection, deduplication, and
//! globally unique AST `NodeId`s across merged modules.

use crate::ast::{
    ConstDecl, Declaration, ExprKind, Expression, FormatPart, FunctionDecl, ImportDecl,
    MatchPattern, NodeId, Program, Statement, StmtKind, TuplePattern, Widget, WidgetValue,
};
use crate::diagnostics::Diagnostic;
use crate::lexer::Lexer;
use crate::parser::Parser;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub struct ModuleLoader {
    search_dirs: Vec<PathBuf>,
    package_roots: HashMap<String, PathBuf>,
    auto_discover_packages: bool,
    enabled_features: HashSet<String>,
    target_os: String,
    target_arch: String,
    target_pointer_width: String,
    target_env: String,
    cfg_explicit: bool,
    visited: HashSet<PathBuf>,
    visiting: HashSet<PathBuf>,
    next_id: NodeId,
    next_module_id: usize,
    macros: HashMap<String, crate::macro_expander::MacroDef>,
}

impl ModuleLoader {
    pub fn new(extra_search_dirs: Vec<PathBuf>) -> Self {
        let mut loader = Self::with_package_roots(extra_search_dirs, HashMap::new());
        loader.auto_discover_packages = true;
        loader
    }

    pub fn with_package_roots(
        extra_search_dirs: Vec<PathBuf>,
        package_roots: HashMap<String, PathBuf>,
    ) -> Self {
        let mut search_dirs = extra_search_dirs;
        if let Some(stdlib) = discover_stdlib_dir() {
            search_dirs.push(stdlib);
        }
        Self {
            search_dirs,
            package_roots,
            auto_discover_packages: false,
            enabled_features: HashSet::new(),
            target_os: crate::ast::default_target_os().to_string(),
            target_arch: crate::ast::default_target_arch().to_string(),
            target_pointer_width: crate::ast::default_target_pointer_width().to_string(),
            target_env: crate::ast::default_target_env().to_string(),
            cfg_explicit: false,
            visited: HashSet::new(),
            visiting: HashSet::new(),
            next_id: 1,
            next_module_id: 1,
            macros: HashMap::new(),
        }
    }

    pub fn with_cfg(mut self, features: HashSet<String>, target_os: impl Into<String>) -> Self {
        self.enabled_features = features;
        self.target_os = target_os.into();
        if self.target_os == "wasm" && self.target_env == crate::ast::default_target_env() {
            self.target_env = "wasm".to_string();
        }
        self.cfg_explicit = true;
        self
    }

    pub fn with_target_meta(
        mut self,
        target_arch: String,
        target_pointer_width: String,
        target_env: String,
    ) -> Self {
        self.target_arch = target_arch;
        self.target_pointer_width = target_pointer_width;
        self.target_env = target_env;
        self
    }

    pub fn next_node_id(&self) -> NodeId {
        self.next_id
    }

    fn maybe_discover_packages(&mut self, base_dir: Option<&Path>) {
        if !self.auto_discover_packages || !self.package_roots.is_empty() {
            return;
        }
        let Some(dir) = base_dir else {
            return;
        };
        let Some(manifest_path) = crate::package_manager::discover_manifest(dir) else {
            return;
        };
        let Ok(content) = std::fs::read_to_string(&manifest_path) else {
            return;
        };
        let Ok(pkg) = toml::from_str::<crate::package_manager::Package>(&content) else {
            return;
        };
        let manifest_dir = manifest_path.parent().unwrap_or_else(|| Path::new("."));
        let cache_dir = crate::package_manager::default_cache_dir();
        let roots = if self.cfg_explicit {
            pkg.resolve_dependency_roots_with_features(
                manifest_dir,
                &cache_dir,
                None,
                &self.enabled_features,
            )
        } else {
            pkg.resolve_dependency_roots(manifest_dir, &cache_dir, None)
        };
        if !roots.is_empty() {
            self.package_roots = roots;
        }
    }

    fn lookup_package_root(&self, pkg_name: &str) -> Option<&PathBuf> {
        if let Some(root) = self.package_roots.get(pkg_name) {
            return Some(root);
        }
        let hyphenated = pkg_name.replace('_', "-");
        if let Some(root) = self.package_roots.get(&hyphenated) {
            return Some(root);
        }
        let underscored = pkg_name.replace('-', "_");
        if let Some(root) = self.package_roots.get(&underscored) {
            return Some(root);
        }
        let normalized = pkg_name.replace('-', "_");
        self.package_roots
            .iter()
            .find(|(k, _)| k.replace('-', "_") == normalized)
            .map(|(_, v)| v)
    }

    /// Parse a root source string (with optional base directory for relative imports)
    /// and merge all imported declarations in dependency order.
    pub fn load_source(
        &mut self,
        source: &str,
        base_dir: Option<&Path>,
    ) -> Result<Program, Vec<Diagnostic>> {
        self.maybe_discover_packages(base_dir);
        self.macros.clear();
        let tokens = Lexer::new(source).tokenize().map_err(|d| vec![d])?;
        let tokens = crate::macro_expander::expand_tokens(tokens, &mut self.macros)?;
        let mut parser = Parser::with_start_id(tokens, self.next_id)
            .with_cfg(self.enabled_features.clone(), self.target_os.clone())
            .with_target_meta(
                self.target_arch.clone(),
                self.target_pointer_width.clone(),
                self.target_env.clone(),
            );
        let root_prog = parser.parse().map_err(|d| vec![d])?;
        self.next_id = parser.next_node_id();

        let mut merged = Vec::new();
        let mut decl_module_ids = Vec::new();
        for decl in root_prog.declarations {
            match decl {
                Declaration::Import(imp) => {
                    let resolved = self.resolve_import_path(&imp, base_dir)?;
                    self.load_file_into(&resolved, &imp, &mut merged, &mut decl_module_ids)?;
                }
                other => {
                    decl_module_ids.push(0);
                    merged.push(other);
                }
            }
        }
        isolate_colliding_private_symbols(&mut merged, &decl_module_ids);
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
        self.maybe_discover_packages(base_dir);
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
        out_module_ids: &mut Vec<usize>,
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
        let tokens = crate::macro_expander::expand_tokens(tokens, &mut self.macros)?;
        let mut parser = Parser::with_start_id(tokens, self.next_id)
            .with_cfg(self.enabled_features.clone(), self.target_os.clone())
            .with_target_meta(
                self.target_arch.clone(),
                self.target_pointer_width.clone(),
                self.target_env.clone(),
            );
        let prog = parser.parse().map_err(|d| vec![d])?;
        self.next_id = parser.next_node_id();

        let this_module_id = self.next_module_id;
        self.next_module_id += 1;

        let dir = canonical.parent();
        for decl in prog.declarations {
            match decl {
                Declaration::Import(nested_imp) => {
                    let nested_path = self.resolve_import_path(&nested_imp, dir)?;
                    self.load_file_into(&nested_path, &nested_imp, out, out_module_ids)?;
                }
                mut other => {
                    stamp_decl_module(&mut other, this_module_id);
                    out_module_ids.push(this_module_id);
                    out.push(other);
                }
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

        // Package dependency imports (`import my_lib;` or `import my_lib.math;`)
        if !imp.path.ends_with(".ul") {
            let mut parts = imp.path.split('.');
            if let Some(pkg_name) = parts.next() {
                if let Some(root_dir) = self.lookup_package_root(pkg_name) {
                    let rest: Vec<&str> = parts.collect();
                    if rest.is_empty() {
                        let candidates = [
                            root_dir.join("lib.ul"),
                            root_dir.join(format!("{}.ul", pkg_name)),
                            root_dir.join(format!("{}.ul", pkg_name.replace('_', "-"))),
                            root_dir.join("src").join("lib.ul"),
                        ];
                        for cand in candidates {
                            if cand.is_file() {
                                return Ok(cand);
                            }
                        }
                    } else {
                        let mut sub_rel = PathBuf::new();
                        for (idx, seg) in rest.iter().enumerate() {
                            if idx + 1 == rest.len() {
                                sub_rel.push(format!("{}.ul", seg));
                            } else {
                                sub_rel.push(seg);
                            }
                        }
                        let candidates = [
                            root_dir.join(&sub_rel),
                            root_dir.join("src").join(&sub_rel),
                        ];
                        for cand in candidates {
                            if cand.is_file() {
                                return Ok(cand);
                            }
                        }
                    }
                }
            }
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

fn stamp_decl_module(decl: &mut Declaration, module_id: usize) {
    match decl {
        Declaration::Const(c) => c.module_id = module_id,
        Declaration::Function(f) => f.module_id = module_id,
        Declaration::Struct(s) => s.module_id = module_id,
        Declaration::Enum(e) => e.module_id = module_id,
        Declaration::Trait(t) => t.module_id = module_id,
        Declaration::Impl(imp) => {
            imp.module_id = module_id;
            for m in &mut imp.methods {
                m.module_id = module_id;
            }
        }
        Declaration::Actor(a) => {
            a.module_id = module_id;
            for m in &mut a.methods {
                m.module_id = module_id;
            }
        }
        _ => {}
    }
}

fn is_manglable_private_fn(f: &FunctionDecl) -> bool {
    f.module_id > 0
        && !f.is_pub
        && !f.is_export
        && !f.is_no_mangle
        && !f.is_test
        && f.name != "main"
}

fn is_manglable_private_const(c: &ConstDecl) -> bool {
    c.module_id > 0 && !c.is_pub
}

fn unique_mangled_name(module_id: usize, name: &str, occupied: &mut HashSet<String>) -> String {
    let base = format!("__u_m{}_{}", module_id, name);
    if occupied.insert(base.clone()) {
        return base;
    }
    let mut suffix = 1usize;
    loop {
        let cand = format!("{}_{}", base, suffix);
        if occupied.insert(cand.clone()) {
            return cand;
        }
        suffix += 1;
    }
}

/// Isolate private top-level functions and constants in imported non-root modules
/// whenever their name collides with a declaration in another module.
///
/// Non-colliding symbols and all root / `pub` / `#[export]` / `#[no_mangle]` /
/// `#[test]` / `main` / `extern "C"` symbols keep their original names.
fn isolate_colliding_private_symbols(declarations: &mut [Declaration], decl_module_ids: &[usize]) {
    let mut all_names: HashSet<String> = HashSet::new();
    let mut name_modules: HashMap<String, HashSet<usize>> = HashMap::new();

    for decl in declarations.iter() {
        match decl {
            Declaration::Const(c) => {
                all_names.insert(c.name.clone());
                name_modules
                    .entry(c.name.clone())
                    .or_default()
                    .insert(c.module_id);
            }
            Declaration::Function(f) => {
                all_names.insert(f.name.clone());
                name_modules
                    .entry(f.name.clone())
                    .or_default()
                    .insert(f.module_id);
            }
            Declaration::ExternBlock(eb) => {
                for ef in &eb.functions {
                    all_names.insert(ef.name.clone());
                    name_modules
                        .entry(ef.name.clone())
                        .or_default()
                        .insert(usize::MAX);
                }
            }
            _ => {}
        }
    }

    let colliding_names: HashSet<String> = name_modules
        .into_iter()
        .filter_map(|(name, mods)| (mods.len() > 1).then_some(name))
        .collect();

    if colliding_names.is_empty() {
        return;
    }

    let mut fn_renames_by_mod: HashMap<usize, HashMap<String, String>> = HashMap::new();
    let mut const_renames_by_mod: HashMap<usize, HashMap<String, String>> = HashMap::new();

    for decl in declarations.iter_mut() {
        match decl {
            Declaration::Function(f)
                if is_manglable_private_fn(f) && colliding_names.contains(&f.name) =>
            {
                let mod_map = fn_renames_by_mod.entry(f.module_id).or_default();
                let new_name = mod_map
                    .entry(f.name.clone())
                    .or_insert_with(|| unique_mangled_name(f.module_id, &f.name, &mut all_names))
                    .clone();
                f.name = new_name;
            }
            Declaration::Const(c)
                if is_manglable_private_const(c) && colliding_names.contains(&c.name) =>
            {
                let mod_map = const_renames_by_mod.entry(c.module_id).or_default();
                let new_name = mod_map
                    .entry(c.name.clone())
                    .or_insert_with(|| unique_mangled_name(c.module_id, &c.name, &mut all_names))
                    .clone();
                c.name = new_name;
            }
            _ => {}
        }
    }

    if fn_renames_by_mod.is_empty() && const_renames_by_mod.is_empty() {
        return;
    }

    let empty_map: HashMap<String, String> = HashMap::new();
    for (decl, &mod_id) in declarations.iter_mut().zip(decl_module_ids.iter()) {
        if mod_id == 0 {
            continue;
        }
        let fn_renames = fn_renames_by_mod.get(&mod_id).unwrap_or(&empty_map);
        let const_renames = const_renames_by_mod.get(&mod_id).unwrap_or(&empty_map);
        if fn_renames.is_empty() && const_renames.is_empty() {
            continue;
        }

        let mut rewriter = ModuleRewriter::new(fn_renames, const_renames);
        match decl {
            Declaration::Const(c) => {
                rewriter.rewrite_expr(&mut c.value);
            }
            Declaration::Function(f) => {
                rewriter.rewrite_fn_body(f, &[]);
            }
            Declaration::Trait(t) => {
                for m in &mut t.methods {
                    if let Some(body) = &mut m.body {
                        let params: Vec<String> = m.params.iter().map(|p| p.name.clone()).collect();
                        rewriter.rewrite_scoped_stmts(body, &params);
                    }
                }
            }
            Declaration::Impl(imp) => {
                for m in &mut imp.methods {
                    rewriter.rewrite_fn_body(m, &[]);
                }
            }
            Declaration::Actor(a) => {
                let mut state_names = Vec::with_capacity(a.state_vars.len());
                for sv in &mut a.state_vars {
                    rewriter.rewrite_expr(&mut sv.initializer);
                    state_names.push(sv.name.clone());
                }
                for m in &mut a.methods {
                    rewriter.rewrite_fn_body(m, &state_names);
                }
            }
            Declaration::UiBlock(ui) => {
                rewriter.rewrite_widget(&mut ui.root);
            }
            _ => {}
        }
    }
}

struct ModuleRewriter<'a> {
    fn_renames: &'a HashMap<String, String>,
    const_renames: &'a HashMap<String, String>,
    scopes: Vec<HashSet<String>>,
}

impl<'a> ModuleRewriter<'a> {
    fn new(
        fn_renames: &'a HashMap<String, String>,
        const_renames: &'a HashMap<String, String>,
    ) -> Self {
        Self {
            fn_renames,
            const_renames,
            scopes: Vec::new(),
        }
    }

    fn is_shadowed(&self, name: &str) -> bool {
        self.scopes.iter().rev().any(|s| s.contains(name))
    }

    fn rewrite_call_callee(&self, name: &mut String) {
        if !self.is_shadowed(name) {
            if let Some(new_name) = self.fn_renames.get(name.as_str()) {
                *name = new_name.clone();
            }
        }
    }

    fn rewrite_ident(&self, name: &mut String) {
        if !self.is_shadowed(name) {
            if let Some(new_name) = self.const_renames.get(name.as_str()) {
                *name = new_name.clone();
            } else if let Some(new_name) = self.fn_renames.get(name.as_str()) {
                *name = new_name.clone();
            }
        }
    }

    fn rewrite_fn_body(&mut self, func: &mut FunctionDecl, extra_locals: &[String]) {
        let mut initial: Vec<String> = Vec::with_capacity(extra_locals.len() + func.params.len());
        initial.extend_from_slice(extra_locals);
        for p in &func.params {
            initial.push(p.name.clone());
        }
        self.rewrite_scoped_stmts(&mut func.body, &initial);
    }

    fn rewrite_scoped_stmts(&mut self, stmts: &mut [Statement], initial_locals: &[String]) {
        let mut scope = HashSet::new();
        for name in initial_locals {
            scope.insert(name.clone());
        }
        self.scopes.push(scope);
        for stmt in stmts {
            self.rewrite_stmt(stmt);
        }
        self.scopes.pop();
    }

    fn rewrite_stmt(&mut self, stmt: &mut Statement) {
        match &mut stmt.kind {
            StmtKind::Let { name, value, .. } => {
                self.rewrite_expr(value);
                if let Some(scope) = self.scopes.last_mut() {
                    scope.insert(name.clone());
                }
            }
            StmtKind::LetTuple {
                bindings, value, ..
            } => {
                self.rewrite_expr(value);
                if let Some(scope) = self.scopes.last_mut() {
                    for pat in bindings {
                        collect_tuple_pattern_bindings(pat, scope);
                    }
                }
            }
            StmtKind::Assign { target, value } => {
                self.rewrite_expr(target);
                self.rewrite_expr(value);
            }
            StmtKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                self.rewrite_expr(condition);
                self.rewrite_scoped_stmts(then_branch, &[]);
                if let Some(eb) = else_branch {
                    self.rewrite_scoped_stmts(eb, &[]);
                }
            }
            StmtKind::Match { scrutinee, arms } => {
                self.rewrite_expr(scrutinee);
                for arm in arms {
                    let mut scope = HashSet::new();
                    collect_match_pattern_bindings(&arm.pattern, &mut scope);
                    self.scopes.push(scope);
                    if let Some(g) = &mut arm.guard {
                        self.rewrite_expr(g);
                    }
                    for s in &mut arm.body {
                        self.rewrite_stmt(s);
                    }
                    self.scopes.pop();
                }
            }
            StmtKind::While { condition, body } => {
                self.rewrite_expr(condition);
                self.rewrite_scoped_stmts(body, &[]);
            }
            StmtKind::ForRange {
                variable,
                start,
                end,
                body,
            } => {
                self.rewrite_expr(start);
                self.rewrite_expr(end);
                self.rewrite_scoped_stmts(body, std::slice::from_ref(variable));
            }
            StmtKind::ForEach {
                variable,
                iterable,
                body,
            } => {
                self.rewrite_expr(iterable);
                self.rewrite_scoped_stmts(body, std::slice::from_ref(variable));
            }
            StmtKind::Return(expr_opt) => {
                if let Some(e) = expr_opt {
                    self.rewrite_expr(e);
                }
            }
            StmtKind::Break | StmtKind::Continue => {}
            StmtKind::Unsafe(body) => {
                self.rewrite_scoped_stmts(body, &[]);
            }
            StmtKind::Expr(e) => {
                self.rewrite_expr(e);
            }
        }
    }

    fn rewrite_expr(&mut self, expr: &mut Expression) {
        match &mut expr.kind {
            ExprKind::Literal(_) | ExprKind::SelfValue | ExprKind::Spawn { .. } => {}
            ExprKind::FormatString { parts } => {
                for part in parts {
                    if let FormatPart::Expr(e) = part {
                        self.rewrite_expr(e);
                    }
                }
            }
            ExprKind::Ident(name) => {
                self.rewrite_ident(name);
            }
            ExprKind::StructInit { fields, .. } => {
                for (_, e) in fields {
                    self.rewrite_expr(e);
                }
            }
            ExprKind::EnumInit { payload, .. } => {
                if let Some(p) = payload {
                    self.rewrite_expr(p);
                }
            }
            ExprKind::Binary { left, right, .. } => {
                self.rewrite_expr(left);
                self.rewrite_expr(right);
            }
            ExprKind::Unary { operand, .. } | ExprKind::Borrow { operand, .. } => {
                self.rewrite_expr(operand);
            }
            ExprKind::Call { callee, args, .. } => {
                self.rewrite_call_callee(callee);
                for arg in args {
                    self.rewrite_expr(arg);
                }
            }
            ExprKind::CallExpr { callee, args } => {
                self.rewrite_expr(callee);
                for arg in args {
                    self.rewrite_expr(arg);
                }
            }
            ExprKind::Closure { params, body, .. } => {
                let mut scope = HashSet::new();
                for p in params {
                    scope.insert(p.name.clone());
                }
                self.scopes.push(scope);
                self.rewrite_expr(body);
                self.scopes.pop();
            }
            ExprKind::MethodCall { receiver, args, .. } => {
                self.rewrite_expr(receiver);
                for arg in args {
                    self.rewrite_expr(arg);
                }
            }
            ExprKind::FieldAccess { receiver, .. }
            | ExprKind::TupleIndex { receiver, .. }
            | ExprKind::Await(receiver)
            | ExprKind::Try(receiver) => {
                self.rewrite_expr(receiver);
            }
            ExprKind::Tuple(elems) => {
                for e in elems {
                    self.rewrite_expr(e);
                }
            }
            ExprKind::Index { target, index } => {
                self.rewrite_expr(target);
                self.rewrite_expr(index);
            }
            ExprKind::Cast { expr: inner, .. } => {
                self.rewrite_expr(inner);
            }
            ExprKind::Match { scrutinee, arms } => {
                self.rewrite_expr(scrutinee);
                for arm in arms {
                    let mut scope = HashSet::new();
                    collect_match_pattern_bindings(&arm.pattern, &mut scope);
                    self.scopes.push(scope);
                    if let Some(g) = &mut arm.guard {
                        self.rewrite_expr(g);
                    }
                    self.rewrite_expr(&mut arm.value);
                    self.scopes.pop();
                }
            }
            ExprKind::If {
                condition,
                then_expr,
                else_expr,
            } => {
                self.rewrite_expr(condition);
                self.rewrite_expr(then_expr);
                self.rewrite_expr(else_expr);
            }
            ExprKind::Block { stmts, tail } => {
                self.scopes.push(HashSet::new());
                for s in stmts {
                    self.rewrite_stmt(s);
                }
                self.rewrite_expr(tail);
                self.scopes.pop();
            }
        }
    }

    fn rewrite_widget(&self, widget: &mut Widget) {
        for (prop_name, value) in &mut widget.properties {
            let is_callback = matches!(
                prop_name.as_str(),
                "onClick" | "on_click" | "onChange" | "on_change" | "onSubmit" | "on_submit"
            );
            self.rewrite_widget_value(value, is_callback);
        }
    }

    fn rewrite_widget_value(&self, value: &mut WidgetValue, is_callback: bool) {
        match value {
            WidgetValue::Ident(name) if is_callback => {
                self.rewrite_call_callee(name);
            }
            WidgetValue::Widget(w) => {
                self.rewrite_widget(w);
            }
            WidgetValue::List(items) => {
                for item in items {
                    self.rewrite_widget_value(item, false);
                }
            }
            _ => {}
        }
    }
}

fn collect_tuple_pattern_bindings(pat: &TuplePattern, scope: &mut HashSet<String>) {
    match pat {
        TuplePattern::Ident { name, .. } => {
            scope.insert(name.clone());
        }
        TuplePattern::Wildcard => {}
        TuplePattern::Tuple(elems) => {
            for elem in elems {
                collect_tuple_pattern_bindings(elem, scope);
            }
        }
    }
}

fn collect_match_pattern_bindings(pat: &MatchPattern, scope: &mut HashSet<String>) {
    match pat {
        MatchPattern::Variant {
            binding: Some(b), ..
        } => {
            scope.insert(b.clone());
        }
        MatchPattern::Variant { binding: None, .. }
        | MatchPattern::Literal(_)
        | MatchPattern::Wildcard => {}
        MatchPattern::Ident(name) => {
            scope.insert(name.clone());
        }
        MatchPattern::Tuple(elems) => {
            for elem in elems {
                collect_match_pattern_bindings(elem, scope);
            }
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn unique_temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "u_lang_mod_loader_{}_{}_{}",
            tag,
            std::process::id(),
            nanos
        ))
    }

    fn fn_names(program: &Program) -> Vec<String> {
        program
            .declarations
            .iter()
            .filter_map(|d| match d {
                Declaration::Function(f) => Some(f.name.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn test_package_dependency_imports_via_ul_toml() {
        let tmp_root = unique_temp_dir("ul_toml_deps");
        let app_dir = tmp_root.join("app");
        let app_src = app_dir.join("src");
        let dep_src = tmp_root.join("my-dep").join("src");

        fs::create_dir_all(&app_src).unwrap();
        fs::create_dir_all(&dep_src).unwrap();

        fs::write(
            app_dir.join("ul.toml"),
            r#"[package]
name = "app"
version = "0.1.0"

[dependencies]
my-dep = { path = "../my-dep" }
"#,
        )
        .unwrap();

        fs::write(
            dep_src.join("lib.ul"),
            "pub fn dep_root() -> i32 {\n    return 41;\n}\n",
        )
        .unwrap();

        fs::write(
            dep_src.join("util.ul"),
            "pub fn dep_add_one(x: i32) -> i32 {\n    return x + 1;\n}\n",
        )
        .unwrap();

        let main_source = r#"import my_dep;
import my_dep.util;

fn main() -> i32 {
    return dep_add_one(dep_root());
}
"#;
        let main_path = app_src.join("main.ul");
        fs::write(&main_path, main_source).unwrap();

        // Test auto-discovery via load_file
        let mut loader = ModuleLoader::new(Vec::new());
        let program = loader
            .load_file(&main_path)
            .expect("load_file should resolve my_dep and my_dep.util via ul.toml");
        let names = fn_names(&program);
        assert!(names.contains(&"dep_root".to_string()), "got {:?}", names);
        assert!(
            names.contains(&"dep_add_one".to_string()),
            "got {:?}",
            names
        );
        assert!(names.contains(&"main".to_string()), "got {:?}", names);

        // Test auto-discovery via load_source with base_dir
        let mut loader2 = ModuleLoader::new(Vec::new());
        let program2 = loader2
            .load_source(main_source, Some(&app_src))
            .expect("load_source should resolve my_dep and my_dep.util via ul.toml");
        let names2 = fn_names(&program2);
        assert!(names2.contains(&"dep_root".to_string()), "got {:?}", names2);
        assert!(
            names2.contains(&"dep_add_one".to_string()),
            "got {:?}",
            names2
        );
        assert!(names2.contains(&"main".to_string()), "got {:?}", names2);

        let _ = fs::remove_dir_all(&tmp_root);
    }

    #[test]
    fn test_with_package_roots_explicit_and_src_fallback() {
        let tmp_root = unique_temp_dir("explicit_roots");
        let pkg_dir = tmp_root.join("cool-math");
        let pkg_src = pkg_dir.join("src");
        fs::create_dir_all(&pkg_src).unwrap();

        fs::write(
            pkg_src.join("lib.ul"),
            "pub fn base_val() -> i32 {\n    return 10;\n}\n",
        )
        .unwrap();
        fs::write(
            pkg_src.join("extra.ul"),
            "pub fn extra_val() -> i32 {\n    return 20;\n}\n",
        )
        .unwrap();

        let mut roots = HashMap::new();
        // Pass package root (parent of src/) to verify `root_dir/src/...` fallback too.
        roots.insert("cool-math".to_string(), pkg_dir.clone());

        let mut loader = ModuleLoader::with_package_roots(Vec::new(), roots);
        let src = "import cool_math;\nimport cool_math.extra;\nfn entry() -> i32 { return base_val() + extra_val(); }\n";
        let program = loader
            .load_source(src, None)
            .expect("with_package_roots should resolve hyphenated package");
        let names = fn_names(&program);
        assert_eq!(names, vec!["base_val", "extra_val", "entry"]);

        let _ = fs::remove_dir_all(&tmp_root);
    }

    fn find_fn<'a>(program: &'a Program, name: &str) -> Option<&'a FunctionDecl> {
        program.declarations.iter().find_map(|d| match d {
            Declaration::Function(f) if f.name == name => Some(f),
            _ => None,
        })
    }

    fn find_const<'a>(program: &'a Program, name: &str) -> Option<&'a ConstDecl> {
        program.declarations.iter().find_map(|d| match d {
            Declaration::Const(c) if c.name == name => Some(c),
            _ => None,
        })
    }

    fn collect_calls_in_expr(expr: &Expression, out: &mut Vec<String>) {
        match &expr.kind {
            ExprKind::Call { callee, args, .. } => {
                out.push(callee.clone());
                for a in args {
                    collect_calls_in_expr(a, out);
                }
            }
            ExprKind::Binary { left, right, .. } => {
                collect_calls_in_expr(left, out);
                collect_calls_in_expr(right, out);
            }
            ExprKind::Block { stmts, tail } => {
                for s in stmts {
                    collect_calls_in_stmt(s, out);
                }
                collect_calls_in_expr(tail, out);
            }
            ExprKind::If {
                condition,
                then_expr,
                else_expr,
            } => {
                collect_calls_in_expr(condition, out);
                collect_calls_in_expr(then_expr, out);
                collect_calls_in_expr(else_expr, out);
            }
            _ => {}
        }
    }

    fn collect_calls_in_stmt(stmt: &Statement, out: &mut Vec<String>) {
        match &stmt.kind {
            StmtKind::Return(Some(e)) | StmtKind::Expr(e) | StmtKind::Let { value: e, .. } => {
                collect_calls_in_expr(e, out);
            }
            StmtKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                collect_calls_in_expr(condition, out);
                for s in then_branch {
                    collect_calls_in_stmt(s, out);
                }
                if let Some(eb) = else_branch {
                    for s in eb {
                        collect_calls_in_stmt(s, out);
                    }
                }
            }
            StmtKind::ForRange {
                start, end, body, ..
            } => {
                collect_calls_in_expr(start, out);
                collect_calls_in_expr(end, out);
                for s in body {
                    collect_calls_in_stmt(s, out);
                }
            }
            _ => {}
        }
    }

    #[test]
    fn test_private_fn_and_const_collision_isolation() {
        let tmp_root = unique_temp_dir("private_collision");
        fs::create_dir_all(&tmp_root).unwrap();

        fs::write(
            tmp_root.join("mod_a.ul"),
            r#"const SCALE: i32 = 2;
fn helper() -> i32 {
    return 10 * SCALE;
}
pub fn get_a() -> i32 {
    return helper();
}
"#,
        )
        .unwrap();

        fs::write(
            tmp_root.join("mod_b.ul"),
            r#"const SCALE: i32 = 5;
fn helper() -> i32 {
    return 20 * SCALE;
}
pub fn get_b() -> i32 {
    return helper();
}
"#,
        )
        .unwrap();

        let main_src = r#"import "mod_a.ul";
import "mod_b.ul";

fn main() {
    let a = get_a();
    let b = get_b();
}
"#;
        let mut loader = ModuleLoader::new(Vec::new());
        let program = loader
            .load_source(main_src, Some(&tmp_root))
            .expect("colliding private symbols should be isolated cleanly");

        // Neither original private name should remain unmangled.
        assert!(find_fn(&program, "helper").is_none());
        assert!(find_const(&program, "SCALE").is_none());

        // Each module should have its own deterministically mangled private fn and const.
        let helper_a = find_fn(&program, "__u_m1_helper").expect("mod_a helper mangled");
        let helper_b = find_fn(&program, "__u_m2_helper").expect("mod_b helper mangled");
        assert_eq!(helper_a.module_id, 1);
        assert_eq!(helper_b.module_id, 2);

        let scale_a = find_const(&program, "__u_m1_SCALE").expect("mod_a SCALE mangled");
        let scale_b = find_const(&program, "__u_m2_SCALE").expect("mod_b SCALE mangled");
        assert_eq!(scale_a.module_id, 1);
        assert_eq!(scale_b.module_id, 2);

        // Each module's pub fn must call its own mangled private helper.
        let mut calls_a = Vec::new();
        for s in &find_fn(&program, "get_a").unwrap().body {
            collect_calls_in_stmt(s, &mut calls_a);
        }
        assert_eq!(calls_a, vec!["__u_m1_helper"]);

        let mut calls_b = Vec::new();
        for s in &find_fn(&program, "get_b").unwrap().body {
            collect_calls_in_stmt(s, &mut calls_b);
        }
        assert_eq!(calls_b, vec!["__u_m2_helper"]);

        // Each module's mangled helper must reference its own mangled const.
        match &helper_a.body[0].kind {
            StmtKind::Return(Some(Expression {
                kind: ExprKind::Binary { right, .. },
                ..
            })) => assert_eq!(right.kind, ExprKind::Ident("__u_m1_SCALE".to_string())),
            other => panic!("unexpected helper_a body: {:?}", other),
        }
        match &helper_b.body[0].kind {
            StmtKind::Return(Some(Expression {
                kind: ExprKind::Binary { right, .. },
                ..
            })) => assert_eq!(right.kind, ExprKind::Ident("__u_m2_SCALE".to_string())),
            other => panic!("unexpected helper_b body: {:?}", other),
        }

        let _ = fs::remove_dir_all(&tmp_root);
    }

    #[test]
    fn test_private_isolation_respects_local_shadowing() {
        let tmp_root = unique_temp_dir("private_shadowing");
        fs::create_dir_all(&tmp_root).unwrap();

        fs::write(
            tmp_root.join("mod_a.ul"),
            r#"fn helper() -> i32 {
    return 7;
}
pub fn with_shadow() -> i32 {
    let from_fn = helper();
    let helper = 42;
    return helper + from_fn;
}
pub fn with_param_shadow(helper: i32) -> i32 {
    return helper;
}
"#,
        )
        .unwrap();

        fs::write(
            tmp_root.join("mod_b.ul"),
            r#"fn helper() -> i32 {
    return 9;
}
pub fn b_val() -> i32 {
    return helper();
}
"#,
        )
        .unwrap();

        let main_src = r#"import "mod_a.ul";
import "mod_b.ul";
fn main() {
    let x = with_shadow();
    let y = with_param_shadow(1);
    let z = b_val();
}
"#;
        let mut loader = ModuleLoader::new(Vec::new());
        let program = loader
            .load_source(main_src, Some(&tmp_root))
            .expect("shadowed locals must remain intact");

        let with_shadow = find_fn(&program, "with_shadow").unwrap();
        // First let RHS must call the mangled helper.
        match &with_shadow.body[0].kind {
            StmtKind::Let { name, value, .. } => {
                assert_eq!(name, "from_fn");
                match &value.kind {
                    ExprKind::Call { callee, .. } => assert_eq!(callee, "__u_m1_helper"),
                    other => panic!("expected Call, got {:?}", other),
                }
            }
            other => panic!("expected Let, got {:?}", other),
        }
        // Second let binds local `helper`.
        match &with_shadow.body[1].kind {
            StmtKind::Let { name, .. } => assert_eq!(name, "helper"),
            other => panic!("expected Let helper, got {:?}", other),
        }
        // Return must reference the local `helper`, NOT `__u_m1_helper`.
        match &with_shadow.body[2].kind {
            StmtKind::Return(Some(Expression {
                kind: ExprKind::Binary { left, right, .. },
                ..
            })) => {
                assert_eq!(left.kind, ExprKind::Ident("helper".to_string()));
                assert_eq!(right.kind, ExprKind::Ident("from_fn".to_string()));
            }
            other => panic!("expected Return(helper + from_fn), got {:?}", other),
        }

        // Param shadowing: `return helper;` must remain `helper`.
        let with_param = find_fn(&program, "with_param_shadow").unwrap();
        match &with_param.body[0].kind {
            StmtKind::Return(Some(expr)) => {
                assert_eq!(expr.kind, ExprKind::Ident("helper".to_string()));
            }
            other => panic!("expected Return(helper), got {:?}", other),
        }

        let _ = fs::remove_dir_all(&tmp_root);
    }

    #[test]
    fn test_pub_export_and_no_mangle_are_not_renamed() {
        let tmp_root = unique_temp_dir("pub_export_no_mangle");
        fs::create_dir_all(&tmp_root).unwrap();

        fs::write(
            tmp_root.join("mod_pub_a.ul"),
            "pub fn shared_pub() -> i32 { return 1; }\n#[export]\nfn exported_fn() -> i32 { return 2; }\n#[no_mangle]\nfn raw_fn() -> i32 { return 3; }\n",
        )
        .unwrap();

        fs::write(
            tmp_root.join("mod_pub_b.ul"),
            "pub fn shared_pub() -> i32 { return 10; }\nfn exported_fn() -> i32 { return 20; }\nfn raw_fn() -> i32 { return 30; }\npub fn b_exported() -> i32 { return exported_fn() + raw_fn(); }\n",
        )
        .unwrap();

        let main_src = "import \"mod_pub_a.ul\";\nimport \"mod_pub_b.ul\";\nfn main() {}\n";
        let mut loader = ModuleLoader::new(Vec::new());
        let program = loader
            .load_source(main_src, Some(&tmp_root))
            .expect("module loader preserves pub/export/no_mangle names");

        // Both `pub fn shared_pub` must keep their original name (no silent rename).
        let shared_pub_count = program
            .declarations
            .iter()
            .filter(|d| matches!(d, Declaration::Function(f) if f.name == "shared_pub"))
            .count();
        assert_eq!(shared_pub_count, 2);

        // `#[export]` and `#[no_mangle]` in mod_pub_a must NOT be renamed.
        let exp_a = find_fn(&program, "exported_fn").expect("exported_fn kept");
        assert_eq!(exp_a.module_id, 1);
        assert!(exp_a.is_export);

        let raw_a = find_fn(&program, "raw_fn").expect("raw_fn kept");
        assert_eq!(raw_a.module_id, 1);
        assert!(raw_a.is_no_mangle);

        // Private colliding functions in mod_pub_b SHOULD be mangled away from them.
        let exp_b = find_fn(&program, "__u_m2_exported_fn").expect("mod_pub_b private mangled");
        assert_eq!(exp_b.module_id, 2);
        let raw_b = find_fn(&program, "__u_m2_raw_fn").expect("mod_pub_b private mangled");
        assert_eq!(raw_b.module_id, 2);

        let mut b_calls = Vec::new();
        for s in &find_fn(&program, "b_exported").unwrap().body {
            collect_calls_in_stmt(s, &mut b_calls);
        }
        assert_eq!(b_calls, vec!["__u_m2_exported_fn", "__u_m2_raw_fn"]);

        let _ = fs::remove_dir_all(&tmp_root);
    }
}
