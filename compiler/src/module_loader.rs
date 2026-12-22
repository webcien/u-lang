//! Module loader for `import` declarations (`import "rel.ul";` and `import std.math;`).
//!
//! Resolves imports recursively with cycle detection, deduplication, and
//! globally unique AST `NodeId`s across merged modules.

use crate::ast::{Declaration, ImportDecl, NodeId, Program};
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
                    self.load_file_into(&nested_path, &nested_imp, out)?;
                }
                mut other => {
                    stamp_decl_module(&mut other, this_module_id);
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
}
