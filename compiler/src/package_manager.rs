// package_manager.rs — U v1.3 Package Manager
// MIT License — Copyright (c) 2025 Webcien and U contributors
//
// This module implements the package manager for U Language, including:
// - ul init: Create a new package
// - ul install: Install dependencies
// - ul publish: Publish to registry
// - ul update: Update dependencies

use crate::lockfile::{
    validate_public_key_format, validate_signature_format, verify_package_ed25519, LockedPackage,
    Lockfile, LOCKFILE_NAME,
};
use crate::semver::{DependencySolver, Version, VersionReq};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use serde::{Deserialize, Serialize};

// ============================================================================
// Data Structures
// ============================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Package {
    pub package: PackageMetadata,
    #[serde(default)]
    pub dependencies: HashMap<String, Dependency>,
    #[serde(default, rename = "dev-dependencies")]
    pub dev_dependencies: HashMap<String, Dependency>,
    #[serde(default, rename = "build-dependencies")]
    pub build_dependencies: HashMap<String, Dependency>,
    #[serde(default)]
    pub features: HashMap<String, Vec<String>>,
    #[serde(default)]
    pub profile: Profiles,
    #[serde(default)]
    pub target: HashMap<String, TargetConfig>,
    #[serde(default)]
    pub lib: Option<LibTarget>,
    #[serde(default)]
    pub bin: Vec<BinTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<AppConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai: Option<AiConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackageMetadata {
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub authors: Vec<String>,
    #[serde(default)]
    pub edition: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub license: String,
    #[serde(default)]
    pub repository: String,
    #[serde(default)]
    pub homepage: String,
    #[serde(default)]
    pub documentation: String,
    #[serde(default)]
    pub keywords: Vec<String>,
    #[serde(default)]
    pub categories: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Dependency {
    Simple(String),
    Detailed(DetailedDependency),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DetailedDependency {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rev: Option<String>,
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default)]
    pub optional: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibTarget {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default = "default_lib_path")]
    pub path: String,
}

fn default_lib_path() -> String {
    "src/lib.ul".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BinTarget {
    pub name: String,
    #[serde(default = "default_bin_path")]
    pub path: String,
}

fn default_bin_path() -> String {
    "src/main.ul".to_string()
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileConfig {
    #[serde(default, rename = "opt-level", skip_serializing_if = "Option::is_none")]
    pub opt_level: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub debug: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profiles {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dev: Option<ProfileConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<ProfileConfig>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TargetConfig {
    #[serde(default)]
    pub dependencies: HashMap<String, Dependency>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AppConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub android: Option<AndroidAppConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ios: Option<IosAppConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub web: Option<WebAppConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub windows: Option<WindowsAppConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub linux: Option<LinuxAppConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub harmonyos: Option<HarmonyAppConfig>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AndroidAppConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_sdk: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_sdk: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version_code: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keystore: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ul_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wasm_out: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heap_bytes: Option<usize>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub abis: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub permissions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plugins: Vec<String>,
}

impl AndroidAppConfig {
    /// Validate Android orchestration fields in `[app.android]`.
    pub fn validate(&self) -> Result<(), String> {
        if let Some(mode) = self.ul_mode.as_deref() {
            if !matches!(mode, "none" | "wasm" | "native-so") {
                return Err(format!(
                    "Invalid [app.android].ul_mode '{}': expected one of \"none\", \"wasm\", \"native-so\"",
                    mode
                ));
            }
        }

        if let Some(wasm_out) = self.wasm_out.as_deref() {
            validate_safe_relative_path("wasm_out", wasm_out)?;
        }

        for abi in &self.abis {
            if !matches!(abi.as_str(), "arm64-v8a" | "armeabi-v7a" | "x86_64") {
                return Err(format!(
                    "Invalid [app.android].abis entry '{}': expected one of \"arm64-v8a\", \"armeabi-v7a\", \"x86_64\"",
                    abi
                ));
            }
        }

        for perm in &self.permissions {
            validate_dotted_android_name("permissions", perm)?;
        }

        for feat in &self.features {
            validate_dotted_android_name("features", feat)?;
        }

        for plugin in &self.plugins {
            validate_safe_relative_path("plugins", plugin)?;
        }

        Ok(())
    }
}

fn validate_safe_relative_path(field: &str, raw: &str) -> Result<(), String> {
    if raw.is_empty() {
        return Err(format!("[app.android].{} must not be empty", field));
    }
    if raw.chars().any(|c| c.is_control()) {
        return Err(format!(
            "[app.android].{} contains invalid control characters: {:?}",
            field, raw
        ));
    }
    let bytes = raw.as_bytes();
    let has_drive_prefix = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if raw.starts_with('/')
        || raw.starts_with('\\')
        || has_drive_prefix
        || Path::new(raw).is_absolute()
    {
        return Err(format!(
            "[app.android].{} must be a relative path, got '{}'",
            field, raw
        ));
    }
    if raw.split(|c| c == '/' || c == '\\').any(|seg| seg == "..") {
        return Err(format!(
            "[app.android].{} must not contain '..' traversal segments: '{}'",
            field, raw
        ));
    }
    Ok(())
}

fn validate_dotted_android_name(field: &str, name: &str) -> Result<(), String> {
    if name.is_empty() || name.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(format!(
            "Invalid [app.android].{} entry '{}': must be a non-empty dotted identifier",
            field, name
        ));
    }
    let segments: Vec<&str> = name.split('.').collect();
    if segments.len() < 2
        || segments
            .iter()
            .any(|seg| seg.is_empty() || !seg.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
    {
        return Err(format!(
            "Invalid [app.android].{} entry '{}': expected dot-separated alphanumeric/underscore segments (e.g. 'android.permission.NFC')",
            field, name
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct IosAppConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bundle_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_ios: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct WebAppConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pwa: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct WindowsAppConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subsystem: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct LinuxAppConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub categories: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub appimage: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct HarmonyAppConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bundle_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_version: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AiConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key_env: Option<String>,
}

/// Reject plaintext API keys or raw keystore passwords in `[ai]` and `[app.android]`.
/// Only `api_key_env` and `env:<VAR>` references are permitted for secrets.
pub fn validate_manifest_secrets(content: &str) -> Result<(), String> {
    let value: toml::Value =
        toml::from_str(content).map_err(|e| format!("Failed to parse ul.toml: {}", e))?;

    if let Some(ai) = value.get("ai").and_then(|v| v.as_table()) {
        for forbidden in ["api_key", "api-key", "secret", "password"] {
            if let Some(val) = ai.get(forbidden) {
                let is_env_ref = val
                    .as_str()
                    .map(|s| s.starts_with("env:") && s.len() > 4)
                    .unwrap_or(false);
                if !is_env_ref {
                    return Err(format!(
                        "Plaintext secret '{}' is not allowed in [ai]; use `api_key_env = \"VAR_NAME\"` or an `env:VAR_NAME` reference",
                        forbidden
                    ));
                }
            }
        }
    }

    if let Some(app) = value.get("app").and_then(|v| v.as_table()) {
        if let Some(android) = app.get("android").and_then(|v| v.as_table()) {
            for forbidden in ["store_pass", "store_password", "key_pass", "key_password"] {
                if let Some(val) = android.get(forbidden) {
                    let is_env_ref = val
                        .as_str()
                        .map(|s| s.starts_with("env:") && s.len() > 4)
                        .unwrap_or(false);
                    if !is_env_ref {
                        return Err(format!(
                            "Plaintext secret '{}' is not allowed in [app.android]; use an `env:VAR_NAME` reference",
                            forbidden
                        ));
                    }
                }
            }
        }
    }

    Ok(())
}

impl Package {
    fn is_optional_dep(&self, name: &str) -> bool {
        if matches!(
            self.dependencies.get(name),
            Some(Dependency::Detailed(d)) if d.optional
        ) {
            return true;
        }
        self.target.values().any(|t| {
            matches!(
                t.dependencies.get(name),
                Some(Dependency::Detailed(d)) if d.optional
            )
        })
    }

    /// Resolve the complete set of enabled features from `ul.toml`'s `[features]` table
    /// combined with CLI `--features` and `--no-default-features`.
    pub fn resolve_enabled_features(
        &self,
        cli_features: &[String],
        no_default_features: bool,
    ) -> Result<HashSet<String>, String> {
        let mut seeds: Vec<String> = Vec::new();

        if !no_default_features && self.features.contains_key("default") {
            seeds.push("default".to_string());
        }

        for raw in cli_features {
            for part in raw.split(',') {
                let feat = part.trim();
                if feat.is_empty() {
                    continue;
                }
                if !self.features.contains_key(feat) && !self.is_optional_dep(feat) {
                    return Err(format!("unknown feature '{}' in ul.toml", feat));
                }
                seeds.push(feat.to_string());
            }
        }

        let mut enabled = HashSet::new();
        let mut visited = HashSet::new();
        let mut visiting = Vec::new();

        for seed in seeds {
            self.expand_feature(&seed, &mut visiting, &mut visited, &mut enabled)?;
        }

        Ok(enabled)
    }

    fn expand_feature(
        &self,
        feat: &str,
        visiting: &mut Vec<String>,
        visited: &mut HashSet<String>,
        enabled: &mut HashSet<String>,
    ) -> Result<(), String> {
        if let Some(pos) = visiting.iter().position(|f| f == feat) {
            let mut cycle: Vec<&str> = visiting[pos..].iter().map(|s| s.as_str()).collect();
            cycle.push(feat);
            return Err(format!(
                "feature cycle detected in ul.toml: {}",
                cycle.join(" -> ")
            ));
        }
        if visited.contains(feat) {
            return Ok(());
        }

        enabled.insert(feat.to_string());
        visiting.push(feat.to_string());

        if let Some(entries) = self.features.get(feat) {
            for raw_entry in entries {
                let entry = raw_entry.trim();
                if entry.is_empty() {
                    continue;
                }
                if let Some(dep_name) = entry.strip_prefix("dep:") {
                    if !self.is_optional_dep(dep_name) {
                        return Err(format!(
                            "feature '{}' references unknown optional dependency '{}' in ul.toml",
                            feat, dep_name
                        ));
                    }
                    enabled.insert(dep_name.to_string());
                } else if self.features.contains_key(entry) {
                    self.expand_feature(entry, visiting, visited, enabled)?;
                } else if self.is_optional_dep(entry) {
                    enabled.insert(entry.to_string());
                } else if let Some((dep_part, _dep_feat)) = entry.split_once('/') {
                    let weak = dep_part.ends_with('?');
                    let dep_name = dep_part.trim_end_matches('?');
                    if self.dependencies.contains_key(dep_name)
                        || self
                            .target
                            .values()
                            .any(|t| t.dependencies.contains_key(dep_name))
                    {
                        if !weak && self.is_optional_dep(dep_name) {
                            enabled.insert(dep_name.to_string());
                        }
                    } else {
                        return Err(format!(
                            "unknown feature '{}' referenced by '{}' in ul.toml",
                            entry, feat
                        ));
                    }
                } else {
                    return Err(format!(
                        "unknown feature '{}' referenced by '{}' in ul.toml",
                        entry, feat
                    ));
                }
            }
        }

        visiting.pop();
        visited.insert(feat.to_string());
        Ok(())
    }

    /// Resolve declared `[dependencies]` (and matching `[target.<triple>.dependencies]`)
    /// into a map of `dep_name -> source_root_dir` for `ModuleLoader`, using default features.
    /// - For `path = "..."` deps, resolves relative to `manifest_dir`, checks `dep_dir/src` (or `dep_dir` if no `src/`).
    /// - For versioned registry deps, looks up the best matching cached version under `cache_dir/<dep_name>/<ver>/src` (or `cache_dir/<dep_name>/<ver>`).
    pub fn resolve_dependency_roots(
        &self,
        manifest_dir: &Path,
        cache_dir: &Path,
        target_triple: Option<&str>,
    ) -> HashMap<String, PathBuf> {
        let enabled = self
            .resolve_enabled_features(&[], false)
            .unwrap_or_default();
        self.resolve_dependency_roots_with_features(manifest_dir, cache_dir, target_triple, &enabled)
    }

    /// Resolve declared `[dependencies]` (and matching `[target.<triple>.dependencies]`)
    /// honoring optional dependency gating against `enabled_features`.
    pub fn resolve_dependency_roots_with_features(
        &self,
        manifest_dir: &Path,
        cache_dir: &Path,
        target_triple: Option<&str>,
        enabled_features: &HashSet<String>,
    ) -> HashMap<String, PathBuf> {
        let mut roots = HashMap::new();

        for (dep_name, dep) in &self.dependencies {
            if matches!(dep, Dependency::Detailed(d) if d.optional)
                && !enabled_features.contains(dep_name)
            {
                continue;
            }
            if let Some(root) =
                resolve_single_dependency(dep_name, dep, manifest_dir, cache_dir)
            {
                roots.insert(dep_name.clone(), root);
            }
        }

        if let Some(triple) = target_triple {
            if let Some(target_cfg) = self.target.get(triple) {
                for (dep_name, dep) in &target_cfg.dependencies {
                    if matches!(dep, Dependency::Detailed(d) if d.optional)
                        && !enabled_features.contains(dep_name)
                    {
                        continue;
                    }
                    if let Some(root) =
                        resolve_single_dependency(dep_name, dep, manifest_dir, cache_dir)
                    {
                        roots.insert(dep_name.clone(), root);
                    }
                }
            }
        }

        roots
    }

    /// Resolve `[build-dependencies]` into a map of `dep_name -> source_root_dir` for `build.ul`.
    pub fn resolve_build_dependency_roots(
        &self,
        manifest_dir: &Path,
        cache_dir: &Path,
    ) -> HashMap<String, PathBuf> {
        let mut roots = HashMap::new();
        for (dep_name, dep) in &self.build_dependencies {
            if let Some(root) =
                resolve_single_dependency(dep_name, dep, manifest_dir, cache_dir)
            {
                roots.insert(dep_name.clone(), root);
            }
        }
        roots
    }
}

fn resolve_single_dependency(
    dep_name: &str,
    dep: &Dependency,
    manifest_dir: &Path,
    cache_dir: &Path,
) -> Option<PathBuf> {
    match dep {
        Dependency::Detailed(d) if d.path.is_some() => {
            let rel_path = d.path.as_deref()?;
            let dep_dir = manifest_dir.join(rel_path);
            if !dep_dir.is_dir() {
                return None;
            }
            let src_dir = dep_dir.join("src");
            let chosen = if src_dir.is_dir() { src_dir } else { dep_dir };
            Some(fs::canonicalize(&chosen).unwrap_or(chosen))
        }
        Dependency::Detailed(d) if d.git.is_some() => {
            let git_url = d.git.as_deref()?;
            let raw_name = git_url
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or(dep_name)
                .trim_end_matches(".git");
            if validate_package_name(raw_name).is_err() {
                return None;
            }
            let git_dir = cache_dir.join("git").join(raw_name);
            if !git_dir.is_dir() {
                return None;
            }
            let src_dir = git_dir.join("src");
            let chosen = if src_dir.is_dir() { src_dir } else { git_dir };
            Some(fs::canonicalize(&chosen).unwrap_or(chosen))
        }
        Dependency::Simple(req_str) => {
            resolve_cached_registry_dep(dep_name, req_str, cache_dir)
        }
        Dependency::Detailed(d) => {
            let req_str = d.version.as_deref().unwrap_or("*");
            resolve_cached_registry_dep(dep_name, req_str, cache_dir)
        }
    }
}

fn resolve_cached_registry_dep(
    dep_name: &str,
    req_str: &str,
    cache_dir: &Path,
) -> Option<PathBuf> {
    if validate_package_name(dep_name).is_err() {
        return None;
    }
    let pkg_cache_dir = cache_dir.join(dep_name);
    if !pkg_cache_dir.is_dir() {
        return None;
    }

    let entries = fs::read_dir(&pkg_cache_dir).ok()?;
    let mut cached_versions: Vec<(Version, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        if let Some(name) = entry.file_name().to_str() {
            if let Ok(ver) = name.parse::<Version>() {
                cached_versions.push((ver, path));
            }
        }
    }

    let trimmed = req_str.trim();
    let ver_dir = if trimmed == "latest" {
        cached_versions
            .into_iter()
            .max_by(|(a, _), (b, _)| a.cmp(b))
            .map(|(_, p)| p)
    } else if let Ok(req) = trimmed.parse::<VersionReq>() {
        cached_versions
            .into_iter()
            .filter(|(v, _)| req.matches(v))
            .max_by(|(a, _), (b, _)| a.cmp(b))
            .map(|(_, p)| p)
    } else {
        let exact = pkg_cache_dir.join(trimmed);
        if exact.is_dir() {
            Some(exact)
        } else {
            None
        }
    }?;

    let src_dir = ver_dir.join("src");
    let chosen = if src_dir.is_dir() { src_dir } else { ver_dir };
    Some(fs::canonicalize(&chosen).unwrap_or(chosen))
}

/// Walk up from `start_dir` (up to 6 levels) looking for a `ul.toml` manifest.
pub fn discover_manifest(start_dir: &Path) -> Option<PathBuf> {
    let base = if start_dir.as_os_str().is_empty() {
        std::env::current_dir().ok()?
    } else if start_dir.is_file() {
        let parent = start_dir.parent()?;
        if parent.as_os_str().is_empty() {
            std::env::current_dir().ok()?
        } else {
            fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf())
        }
    } else {
        fs::canonicalize(start_dir).unwrap_or_else(|_| start_dir.to_path_buf())
    };

    for ancestor in base.ancestors().take(6) {
        let candidate = ancestor.join("ul.toml");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Default package cache directory (`~/.u/cache`).
pub fn default_cache_dir() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".u")
        .join("cache")
}

/// A self-contained package payload exchanged with the registry.
/// Files are stored as a map of relative path -> UTF-8 contents.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackageBundle {
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub manifest: String,
    #[serde(default)]
    pub files: HashMap<String, String>,
    #[serde(default)]
    pub sha256: Option<String>,
}

fn deserialize_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    T: Default + Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    let opt = Option::<T>::deserialize(deserializer)?;
    Ok(opt.unwrap_or_default())
}

/// A registry package search result entry returned by `GET /api/v1/search?q=...`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchResult {
    pub name: String,
    #[serde(default)]
    pub latest: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub versions: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub description: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub keywords: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct PackageIndexEntry {
    #[allow(dead_code)]
    name: String,
    #[serde(default)]
    versions: Vec<String>,
    #[serde(default)]
    latest: Option<String>,
}

// ============================================================================
// Package Manager
// ============================================================================

pub struct PackageManager {
    registry_url: String,
    cache_dir: PathBuf,
}

impl PackageManager {
    pub fn new() -> Self {
        let cache_dir = default_cache_dir();

        // Allow overriding the registry via UL_REGISTRY (e.g. a local server).
        let registry_url = std::env::var("UL_REGISTRY")
            .unwrap_or_else(|_| "https://packages.u-lang.dev/api/v1".to_string());

        PackageManager {
            registry_url,
            cache_dir,
        }
    }

    pub fn with_registry(mut self, registry_url: &str) -> Self {
        self.registry_url = registry_url.trim_end_matches('/').to_string();
        self
    }

    // ========================================================================
    // ul init
    // ========================================================================

    pub fn init(&self, name: &str, path: &Path) -> Result<(), String> {
        validate_package_name(name)?;
        // Create project directory
        let project_dir = path.join(name);
        fs::create_dir_all(&project_dir)
            .map_err(|e| format!("Failed to create directory: {}", e))?;

        // Create ul.toml
        let toml_content = format!(
            r#"[package]
name = "{}"
version = "0.1.0"
authors = []
edition = "2025"
description = "A U Language package"
license = "MIT"

[dependencies]

[[bin]]
name = "{}"
path = "src/main.ul"
"#,
            name, name
        );

        fs::write(project_dir.join("ul.toml"), toml_content)
            .map_err(|e| format!("Failed to write ul.toml: {}", e))?;

        // Create src directory
        let src_dir = project_dir.join("src");
        fs::create_dir_all(&src_dir)
            .map_err(|e| format!("Failed to create src directory: {}", e))?;

        // Create main.ul
        let main_content = "fn main() {\n    print(\"Hello from U Language!\");\n}\n";

        fs::write(src_dir.join("main.ul"), main_content)
            .map_err(|e| format!("Failed to write main.ul: {}", e))?;

        println!("Created package '{}' at {}", name, project_dir.display());
        Ok(())
    }

    // ========================================================================
    // ul install
    // ========================================================================

    pub fn install(&self, package_name: &str, version: Option<&str>) -> Result<(), String> {
        let _ = self.install_and_record(package_name, version, None)?;
        Ok(())
    }

    fn install_and_record(
        &self,
        package_name: &str,
        version: Option<&str>,
        lockfile: Option<&mut Lockfile>,
    ) -> Result<LockedPackage, String> {
        validate_package_name(package_name)?;
        let version_str = version.unwrap_or("latest").trim();

        println!("Installing {} {}...", package_name, version_str);

        // Resolve "latest" or a SemVer requirement (e.g. "^1.2.0", ">=1.0, <2.0") through the registry index.
        let version = if version_str == "latest" {
            let resolved = self.resolve_latest(package_name)?;
            if !self.is_valid_semver(&resolved) {
                return Err(format!(
                    "Registry returned invalid semver version '{}'",
                    resolved
                ));
            }
            resolved
        } else if self.is_valid_semver(version_str) {
            version_str.to_string()
        } else {
            let req: VersionReq = version_str
                .parse()
                .map_err(|e| format!("Invalid package version or requirement '{}': {}", version_str, e))?;
            self.resolve_matching_version(package_name, &req)?
        };

        // Check if package exists in cache
        let cache_path = self.cache_dir.join(package_name).join(&version);
        if cache_path.exists() {
            println!("Package already in cache: {}", cache_path.display());
            let existing_entry = lockfile
                .as_ref()
                .and_then(|lf| lf.find_package(package_name, &version));
            let existing_sha = existing_entry
                .map(|p| p.sha256.clone())
                .filter(|s| !s.is_empty());
            let signature = existing_entry.and_then(|p| p.signature.clone());
            let public_key = existing_entry.and_then(|p| p.public_key.clone());
            let yanked = existing_entry.and_then(|p| p.yanked);
            let published_at = existing_entry.and_then(|p| p.published_at.clone());
            let sha256 = existing_sha.unwrap_or_else(|| {
                let manifest = fs::read_to_string(cache_path.join("ul.toml")).unwrap_or_default();
                let files = self.collect_package_files(&cache_path).unwrap_or_default();
                compute_bundle_sha256(&manifest, &files)
            });
            let locked = LockedPackage {
                name: package_name.to_string(),
                version: version.clone(),
                source: format!("registry+{}", self.registry_url),
                sha256,
                dependencies: Vec::new(),
                signature,
                public_key,
                yanked,
                published_at,
            };
            if let Some(lf) = lockfile {
                lf.upsert_package(locked.clone());
            }
            return Ok(locked);
        }

        // Download bundle from registry
        let url = format!("{}/packages/{}/{}", self.registry_url, package_name, version);
        println!("Downloading from {}...", url);

        let (status, body) = self.http_request("GET", &url, None)?;
        if status != 200 {
            return Err(format!(
                "Failed to download {} {}: HTTP {}\n{}",
                package_name, version, status, body
            ));
        }

        let bundle: PackageBundle = serde_json::from_str(&body)
            .map_err(|e| format!("Invalid package bundle: {}", e))?;

        let actual_hash = compute_bundle_sha256(&bundle.manifest, &bundle.files);

        // Verify SHA-256 integrity checksum if provided by the registry
        if let Some(expected_hash) = &bundle.sha256 {
            if !expected_hash.eq_ignore_ascii_case(&actual_hash) {
                return Err(format!(
                    "SHA-256 checksum mismatch for {} {}: expected {}, computed {}",
                    package_name, version, expected_hash, actual_hash
                ));
            }
        }

        // Verify against existing ul.lock entry if present
        if let Some(lf) = lockfile.as_deref() {
            if lf.find_package(package_name, &version).is_some() {
                lf.verify_package(package_name, &version, &actual_hash)?;
            }
        }

        // Validate ALL destination paths BEFORE creating directories or writing any file
        let mut validated_files = Vec::with_capacity(bundle.files.len());
        for (rel, contents) in &bundle.files {
            let dest = safe_join_relative(&cache_path, rel)?;
            validated_files.push((dest, contents));
        }

        // Extract validated files into the cache.
        fs::create_dir_all(&cache_path)
            .map_err(|e| format!("Failed to create cache dir: {}", e))?;

        for (dest, contents) in validated_files {
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed to create {}: {}", parent.display(), e))?;
            }
            fs::write(&dest, contents)
                .map_err(|e| format!("Failed to write {}: {}", dest.display(), e))?;
        }

        let locked = LockedPackage {
            name: package_name.to_string(),
            version: version.clone(),
            source: format!("registry+{}", self.registry_url),
            sha256: actual_hash,
            dependencies: Vec::new(),
            signature: None,
            public_key: None,
            yanked: None,
            published_at: None,
        };
        if let Some(lf) = lockfile {
            lf.upsert_package(locked.clone());
        }

        println!(
            "Installed {} {} ({} files) to {}",
            package_name,
            version,
            bundle.files.len(),
            cache_path.display()
        );
        Ok(locked)
    }

    /// Query the registry index to find the latest version of a package.
    fn resolve_latest(&self, package_name: &str) -> Result<String, String> {
        let entry = self.fetch_index_entry(package_name)?;
        let parsed: Vec<Version> = entry
            .versions
            .iter()
            .filter_map(|v| v.parse::<Version>().ok())
            .collect();
        if let Some(best) = parsed.iter().max() {
            return Ok(best.to_string());
        }
        entry
            .latest
            .or_else(|| entry.versions.last().cloned())
            .ok_or_else(|| format!("No versions available for '{}'", package_name))
    }

    /// Query the registry index and pick the highest SemVer version matching `req`.
    fn resolve_matching_version(
        &self,
        package_name: &str,
        req: &VersionReq,
    ) -> Result<String, String> {
        let entry = self.fetch_index_entry(package_name)?;
        let parsed: Vec<Version> = entry
            .versions
            .iter()
            .filter_map(|v| v.parse::<Version>().ok())
            .collect();
        req.select_best(&parsed)
            .map(|v| v.to_string())
            .ok_or_else(|| {
                format!(
                    "No published version of '{}' satisfies requirement '{}'",
                    package_name, req
                )
            })
    }

    fn fetch_index_entry(&self, package_name: &str) -> Result<PackageIndexEntry, String> {
        let url = format!("{}/packages/{}", self.registry_url, package_name);
        let (status, body) = self.http_request("GET", &url, None)?;
        if status != 200 {
            return Err(format!(
                "Package '{}' not found in registry (HTTP {})",
                package_name, status
            ));
        }
        serde_json::from_str(&body).map_err(|e| format!("Invalid registry response: {}", e))
    }

    pub fn install_from_git(&self, git_url: &str, tag: Option<&str>) -> Result<(), String> {
        validate_git_url(git_url)?;
        if let Some(t) = tag {
            if t.is_empty() || t.starts_with('-') || t.chars().any(|c| c.is_control() || c.is_whitespace()) {
                return Err(format!("Invalid git tag '{}'", t));
            }
        }

        println!("Installing from Git: {}...", git_url);

        let raw_name = git_url
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or("package")
            .trim_end_matches(".git");
        validate_package_name(raw_name)?;
        let cache_path = self.cache_dir.join("git").join(raw_name);

        // Clone repository with explicit `--` separator to prevent git option injection
        let mut cmd = Command::new("git");
        cmd.arg("clone");
        if let Some(tag_name) = tag {
            cmd.arg("--branch").arg(tag_name);
        }
        cmd.arg("--").arg(git_url).arg(&cache_path);

        let output = cmd
            .output()
            .map_err(|e| format!("Failed to execute git: {}", e))?;

        if !output.status.success() {
            return Err(format!(
                "Git clone failed: {}",
                String::from_utf8_lossy(&output.stderr)
            ));
        }

        println!("Cloned {} to {}", git_url, cache_path.display());
        Ok(())
    }

    // ========================================================================
    // ul publish
    // ========================================================================

    pub fn publish(&self, manifest_path: &Path) -> Result<(), String> {
        // Read ul.toml
        let manifest_content = fs::read_to_string(manifest_path)
            .map_err(|e| format!("Failed to read ul.toml: {}", e))?;

        validate_manifest_secrets(&manifest_content)?;
        let package: Package = toml::from_str(&manifest_content)
            .map_err(|e| format!("Failed to parse ul.toml: {}", e))?;

        println!("Publishing {} {}...", package.package.name, package.package.version);

        // Validate package
        self.validate_package(&package)?;

        // Collect source files into a bundle with SHA-256 checksum.
        let package_dir = manifest_path.parent().unwrap_or(Path::new("."));
        let files = self.collect_package_files(package_dir)?;
        let sha256 = compute_bundle_sha256(&manifest_content, &files);
        let bundle = PackageBundle {
            name: package.package.name.clone(),
            version: package.package.version.clone(),
            manifest: manifest_content,
            files,
            sha256: Some(sha256),
        };

        println!(
            "Packaged {} files ({} bytes)...",
            bundle.files.len(),
            bundle.files.values().map(|s| s.len()).sum::<usize>()
        );

        // Upload to registry
        let url = format!(
            "{}/packages/{}/{}",
            self.registry_url, package.package.name, package.package.version
        );
        println!("Uploading to {}...", url);

        let body = serde_json::to_vec(&bundle)
            .map_err(|e| format!("Failed to serialize package: {}", e))?;
        let (status, resp) = self.http_request("PUT", &url, Some(&body))?;

        if status == 200 || status == 201 {
            println!("✓ Published {} {}", package.package.name, package.package.version);
            Ok(())
        } else {
            Err(format!("Publish failed (HTTP {}): {}", status, resp))
        }
    }

    fn validate_package(&self, package: &Package) -> Result<(), String> {
        validate_package_name(&package.package.name)?;

        if package.package.version.is_empty() {
            return Err("Package version is required".to_string());
        }

        // Validate version format (semantic versioning)
        if !self.is_valid_semver(&package.package.version) {
            return Err(format!("Invalid version: {}", package.package.version));
        }

        Ok(())
    }

    fn is_valid_semver(&self, version: &str) -> bool {
        version.parse::<Version>().is_ok()
    }

    /// Recursively collect package source files (text) into a path->contents map.
    fn collect_package_files(&self, package_dir: &Path) -> Result<HashMap<String, String>, String> {
        let mut files = HashMap::new();
        self.collect_dir(package_dir, package_dir, &mut files)?;
        Ok(files)
    }

    fn collect_dir(
        &self,
        root: &Path,
        dir: &Path,
        out: &mut HashMap<String, String>,
    ) -> Result<(), String> {
        let entries = fs::read_dir(dir)
            .map_err(|e| format!("Failed to read {}: {}", dir.display(), e))?;

        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();

            // Skip build artifacts and VCS metadata.
            if matches!(
                name.as_str(),
                "target" | ".git" | "node_modules" | ".u" | ".vscode"
            ) {
                continue;
            }

            if path.is_dir() {
                self.collect_dir(root, &path, out)?;
            } else if self.is_included_file(&path) {
                if let Ok(contents) = fs::read_to_string(&path) {
                    let rel = path
                        .strip_prefix(root)
                        .unwrap_or(&path)
                        .to_string_lossy()
                        .replace('\\', "/");
                    out.insert(rel, contents);
                }
            }
        }
        Ok(())
    }

    fn is_included_file(&self, path: &Path) -> bool {
        match path.extension().and_then(|e| e.to_str()) {
            Some("ul") | Some("toml") | Some("md") | Some("txt") | Some("json") => true,
            _ => false,
        }
    }

    /// Perform an HTTP/HTTPS request (native pure-Rust TLS via `ureq` + `rustls`)
    /// with 15-second timeout, 16 MiB body cap, and optional Bearer token authentication.
    fn http_request(
        &self,
        method: &str,
        url: &str,
        body: Option<&[u8]>,
    ) -> Result<(u16, String), String> {
        const MAX_RESPONSE_BYTES: u64 = 16 * 1024 * 1024; // 16 MiB cap
        let _ = parse_http_url(url)?;

        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(15))
            .timeout_read(Duration::from_secs(15))
            .timeout_write(Duration::from_secs(15))
            .build();

        let mut req = agent
            .request(method, url)
            .set("Content-Type", "application/json");

        if let Ok(tok) = std::env::var("UL_REGISTRY_TOKEN") {
            if !tok.is_empty() && !tok.chars().any(|c| c == '\r' || c == '\n') {
                req = req.set("Authorization", &format!("Bearer {}", tok));
            }
        }

        let response = match body {
            Some(bytes) => req.send_bytes(bytes),
            None => req.call(),
        };

        let resp = match response {
            Ok(r) => r,
            Err(ureq::Error::Status(_, r)) => r,
            Err(ureq::Error::Transport(t)) => {
                return Err(format!("HTTP transport error for {}: {}", url, t));
            }
        };

        let status = resp.status();
        let mut raw = Vec::new();
        resp.into_reader()
            .take(MAX_RESPONSE_BYTES + 1)
            .read_to_end(&mut raw)
            .map_err(|e| format!("Failed to read response from {}: {}", url, e))?;
        if raw.len() as u64 > MAX_RESPONSE_BYTES {
            return Err("Registry response exceeded 16 MiB safety limit".to_string());
        }
        let body_str = String::from_utf8_lossy(&raw).to_string();
        Ok((status, body_str))
    }

    // ========================================================================
    // ul update
    // ========================================================================

    pub fn update(&self, manifest_path: &Path) -> Result<(), String> {
        // Read ul.toml
        let manifest_content = fs::read_to_string(manifest_path)
            .map_err(|e| format!("Failed to read ul.toml: {}", e))?;

        validate_manifest_secrets(&manifest_content)?;
        let package: Package = toml::from_str(&manifest_content)
            .map_err(|e| format!("Failed to parse ul.toml: {}", e))?;

        println!("Updating dependencies for {}...", package.package.name);

        if package.dependencies.is_empty() {
            println!("No dependencies to update.");
            return Ok(());
        }

        let lock_path = manifest_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(LOCKFILE_NAME);
        let mut lockfile = if lock_path.is_file() {
            Lockfile::read_from(&lock_path)?
        } else {
            Lockfile::new()
        };

        let mut updated_any = false;
        for (dep_name, dep_spec) in &package.dependencies {
            let req_str = match dep_spec {
                Dependency::Simple(s) => s.as_str(),
                Dependency::Detailed(d) => d.version.as_deref().unwrap_or("*"),
            };
            match self.install_and_record(dep_name, Some(req_str), Some(&mut lockfile)) {
                Ok(locked) => {
                    println!("  {} ({}) -> {}", dep_name, req_str, locked.version);
                    updated_any = true;
                }
                Err(e) => {
                    println!("  {} -> could not update: {}", dep_name, e);
                }
            }
        }

        if updated_any {
            lockfile.write_to(&lock_path)?;
            println!("Wrote lockfile: {}", lock_path.display());
        }

        println!("✓ Dependency update check complete.");
        Ok(())
    }

    // ========================================================================
    // ul search
    // ========================================================================

    pub fn search(&self, query: &str) -> Result<Vec<SearchResult>, String> {
        let encoded = percent_encode_query(query);
        let url = format!(
            "{}/search?q={}",
            self.registry_url.trim_end_matches('/'),
            encoded
        );
        let (status, body) = self.http_request("GET", &url, None)?;
        if status != 200 {
            return Err(format!(
                "Registry search failed (HTTP {}): {}",
                status, body
            ));
        }
        serde_json::from_str(&body)
            .map_err(|e| format!("Invalid registry search response: {}", e))
    }

    // ========================================================================
    // ul add
    // ========================================================================

    pub fn add_dependency(
        &self,
        manifest_path: &Path,
        package_name: &str,
        version_req: Option<&str>,
    ) -> Result<String, String> {
        validate_package_name(package_name)?;

        let mut package = self.read_manifest(manifest_path)?;

        let req_str = match version_req {
            Some(r) => {
                let trimmed = r.trim();
                if trimmed.parse::<VersionReq>().is_err() && trimmed.parse::<Version>().is_err() {
                    return Err(format!(
                        "Invalid version requirement '{}' for '{}'",
                        trimmed, package_name
                    ));
                }
                trimmed.to_string()
            }
            None => {
                let latest = self.resolve_latest(package_name)?;
                if !self.is_valid_semver(&latest) {
                    return Err(format!(
                        "Registry returned invalid semver version '{}' for '{}'",
                        latest, package_name
                    ));
                }
                format!("^{}", latest)
            }
        };

        let lock_path = manifest_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .join(LOCKFILE_NAME);
        let mut lockfile = if lock_path.is_file() {
            Lockfile::read_from(&lock_path)?
        } else {
            Lockfile::new()
        };

        // Install and record first so ul.toml is never mutated if resolution/download fails.
        let locked = self.install_and_record(package_name, Some(&req_str), Some(&mut lockfile))?;

        package
            .dependencies
            .insert(package_name.to_string(), Dependency::Simple(req_str));

        let toml_val = toml::Value::try_from(&package)
            .map_err(|e| format!("Failed to serialize ul.toml: {}", e))?;
        let updated_toml = toml::to_string_pretty(&toml_val)
            .map_err(|e| format!("Failed to serialize ul.toml: {}", e))?;
        fs::write(manifest_path, updated_toml)
            .map_err(|e| format!("Failed to write {}: {}", manifest_path.display(), e))?;

        lockfile.write_to(&lock_path)?;

        Ok(locked.version)
    }

    // ========================================================================
    // Strict Lockfile Verification (--locked)
    // ========================================================================

    pub fn verify_lockfile(&self, manifest_path: &Path) -> Result<(), String> {
        self.verify_lockfile_with_keys(manifest_path, &[], false)
    }

    pub fn verify_lockfile_with_keys(
        &self,
        manifest_path: &Path,
        trusted_keys: &[[u8; 32]],
        require_signatures: bool,
    ) -> Result<(), String> {
        let package = self.read_manifest(manifest_path)?;

        let mut registry_deps: Vec<(&str, &str)> = Vec::new();
        for (dep_name, dep_spec) in &package.dependencies {
            match dep_spec {
                Dependency::Simple(req) => {
                    registry_deps.push((dep_name.as_str(), req.as_str()));
                }
                Dependency::Detailed(d) if d.path.is_none() && d.git.is_none() => {
                    let req = d.version.as_deref().unwrap_or("*");
                    registry_deps.push((dep_name.as_str(), req));
                }
                Dependency::Detailed(_) => {}
            }
        }

        if registry_deps.is_empty() {
            return Ok(());
        }

        registry_deps.sort_by_key(|(name, _)| *name);

        let lock_path = manifest_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .join(LOCKFILE_NAME);
        if !lock_path.is_file() {
            return Err(
                "--locked build requires 'ul.lock' (run 'ul pkg update' to generate it)".to_string(),
            );
        }

        let lockfile = Lockfile::read_from(&lock_path)?;

        for (dep_name, raw_req) in registry_deps {
            let req: VersionReq = raw_req.trim().parse().map_err(|e| {
                format!(
                    "Invalid version requirement '{}' for dependency '{}' in ul.toml: {}",
                    raw_req, dep_name, e
                )
            })?;

            let candidates: Vec<&LockedPackage> = lockfile
                .packages
                .iter()
                .filter(|p| p.name == dep_name)
                .collect();

            if candidates.is_empty() {
                return Err(format!(
                    "Dependency '{}' is missing from ul.lock (run 'ul pkg update')",
                    dep_name
                ));
            }

            let mut parsed_candidates: Vec<(&LockedPackage, Version)> =
                Vec::with_capacity(candidates.len());
            for &pkg in &candidates {
                let ver: Version = pkg.version.parse().map_err(|e| {
                    format!(
                        "Locked package '{}' has invalid semver version '{}' in ul.lock: {}",
                        dep_name, pkg.version, e
                    )
                })?;
                parsed_candidates.push((pkg, ver));
            }

            let matching: Vec<&LockedPackage> = parsed_candidates
                .iter()
                .filter(|(_, ver)| req.matches(ver))
                .map(|(pkg, _)| *pkg)
                .collect();

            if matching.is_empty() {
                let locked_vers: Vec<&str> =
                    candidates.iter().map(|p| p.version.as_str()).collect();
                return Err(format!(
                    "Dependency '{}' requirement '{}' is not satisfied by locked version(s) [{}] in ul.lock",
                    dep_name,
                    raw_req,
                    locked_vers.join(", ")
                ));
            }

            for pkg in matching {
                if pkg.sha256.len() != 64 || !pkg.sha256.chars().all(|c| c.is_ascii_hexdigit()) {
                    return Err(format!(
                        "Locked package '{} {}' has missing or invalid SHA-256 checksum in ul.lock",
                        pkg.name, pkg.version
                    ));
                }

                if let Some(sig) = pkg.signature.as_deref() {
                    validate_signature_format(sig).map_err(|e| {
                        format!(
                            "Locked package '{} {}' has invalid signature in ul.lock: {}",
                            pkg.name, pkg.version, e
                        )
                    })?;
                    if sig.starts_with("ed25519:") {
                        if pkg.public_key.is_some()
                            || !trusted_keys.is_empty()
                            || require_signatures
                        {
                            let verified = verify_package_ed25519(pkg, trusted_keys)?;
                            if require_signatures && !verified {
                                return Err(format!(
                                    "Locked package '{} {}' is missing a verified Ed25519 signature",
                                    pkg.name, pkg.version
                                ));
                            }
                        }
                    } else if require_signatures {
                        return Err(format!(
                            "Locked package '{} {}' uses a non-Ed25519 signature scheme, but Ed25519 signatures are required",
                            pkg.name, pkg.version
                        ));
                    } else if let Some(pk) = pkg.public_key.as_deref() {
                        validate_public_key_format(pk).map_err(|e| {
                            format!(
                                "Locked package '{} {}' has invalid public_key in ul.lock: {}",
                                pkg.name, pkg.version, e
                            )
                        })?;
                    }
                } else {
                    if require_signatures {
                        return Err(format!(
                            "Locked package '{} {}' is unsigned, but Ed25519 signatures are required",
                            pkg.name, pkg.version
                        ));
                    }
                    if let Some(pk) = pkg.public_key.as_deref() {
                        validate_public_key_format(pk).map_err(|e| {
                            format!(
                                "Locked package '{} {}' has invalid public_key in ul.lock: {}",
                                pkg.name, pkg.version, e
                            )
                        })?;
                    }
                }

                if pkg.is_yanked() {
                    eprintln!(
                        "warning: locked package '{} {}' is marked as yanked in ul.lock",
                        pkg.name, pkg.version
                    );
                }

                if validate_package_name(&pkg.name).is_ok() {
                    let cache_path = self.cache_dir.join(&pkg.name).join(&pkg.version);
                    if cache_path.is_dir() {
                        let manifest_content =
                            fs::read_to_string(cache_path.join("ul.toml")).unwrap_or_default();
                        let files = self.collect_package_files(&cache_path)?;
                        let actual_sha = compute_bundle_sha256(&manifest_content, &files);
                        if !pkg.sha256.eq_ignore_ascii_case(&actual_sha) {
                            return Err(format!(
                                "SHA-256 checksum mismatch for cached package '{} {}': locked {}, computed {}",
                                pkg.name, pkg.version, pkg.sha256, actual_sha
                            ));
                        }
                    } else if cache_path.is_file() {
                        let bytes = fs::read(&cache_path).map_err(|e| {
                            format!(
                                "Failed to read cached artifact '{}': {}",
                                cache_path.display(),
                                e
                            )
                        })?;
                        let actual_sha = sha256_hex(&bytes);
                        if !pkg.sha256.eq_ignore_ascii_case(&actual_sha) {
                            return Err(format!(
                                "SHA-256 checksum mismatch for cached package '{} {}': locked {}, computed {}",
                                pkg.name, pkg.version, pkg.sha256, actual_sha
                            ));
                        }
                    }
                }
            }
        }

        Ok(())
    }

    // ========================================================================
    // Helper Methods
    // ========================================================================

    pub fn read_manifest(&self, path: &Path) -> Result<Package, String> {
        let content = fs::read_to_string(path)
            .map_err(|e| format!("Failed to read ul.toml: {}", e))?;

        validate_manifest_secrets(&content)?;
        toml::from_str(&content)
            .map_err(|e| format!("Failed to parse ul.toml: {}", e))
    }
}

// ============================================================================
// Dependency Resolution (backed by SemVer DependencySolver)
// ============================================================================

pub struct DependencyResolver {
    solver: DependencySolver,
}

impl DependencyResolver {
    pub fn new() -> Self {
        DependencyResolver {
            solver: DependencySolver::new(),
        }
    }

    pub fn add_package(&mut self, pkg: &Package) -> Result<(), String> {
        let ver: Version = pkg
            .package
            .version
            .parse()
            .map_err(|e| format!("Invalid version for '{}': {}", pkg.package.name, e))?;
        let mut deps = Vec::new();
        for (name, spec) in &pkg.dependencies {
            let raw = match spec {
                Dependency::Simple(s) => s.as_str(),
                Dependency::Detailed(d) => d.version.as_deref().unwrap_or("*"),
            };
            let req: VersionReq = raw
                .parse()
                .map_err(|e| format!("Invalid requirement '{}' for '{}': {}", raw, name, e))?;
            deps.push((name.clone(), req));
        }
        self.solver.add_package(pkg.package.name.clone(), ver, deps);
        Ok(())
    }

    pub fn resolve(&mut self, root_package: &Package) -> Result<Vec<(String, Version)>, String> {
        let mut root_deps = Vec::new();
        for (name, spec) in &root_package.dependencies {
            let raw = match spec {
                Dependency::Simple(s) => s.as_str(),
                Dependency::Detailed(d) => d.version.as_deref().unwrap_or("*"),
            };
            let req: VersionReq = raw
                .parse()
                .map_err(|e| format!("Invalid requirement '{}' for '{}': {}", raw, name, e))?;
            root_deps.push((name.clone(), req));
        }
        self.solver.resolve(&root_deps)
    }
}

// ============================================================================
// URL Validation Helpers
// ============================================================================

/// Percent-encode a query parameter value per RFC 3986 unreserved characters
/// (`A-Z`, `a-z`, `0-9`, `-`, `_`, `.`, `~`), encoding all other UTF-8 bytes as `%XX`.
pub fn percent_encode_query(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0F) as usize] as char);
        }
    }
    out
}

/// Parse an `http://` or `https://` URL into `(host, port, path)`, rejecting CRLF/whitespace injection.
fn parse_http_url(url: &str) -> Result<(String, u16, String), String> {
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("URL contains invalid control or whitespace characters".to_string());
    }
    let (rest, default_port) = if let Some(r) = url.strip_prefix("http://") {
        (r, 80u16)
    } else if let Some(r) = url.strip_prefix("https://") {
        (r, 443u16)
    } else {
        return Err(format!("Unsupported URL scheme: {}", url));
    };

    let (authority, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };

    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (
            h.to_string(),
            p.parse::<u16>()
                .map_err(|_| format!("Invalid port in URL: {}", url))?,
        ),
        None => (authority.to_string(), default_port),
    };

    if host.is_empty() {
        return Err(format!("Missing host in URL: {}", url));
    }

    Ok((host, port, path.to_string()))
}

// ============================================================================
// Security Validation & FIPS 180-4 SHA-256
// ============================================================================

pub fn validate_package_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > 64 {
        return Err(format!(
            "Invalid package name '{}': must be 1..=64 characters",
            name
        ));
    }
    let mut chars = name.chars();
    let first = chars.next().unwrap();
    if !first.is_ascii_alphanumeric() {
        return Err(format!(
            "Invalid package name '{}': must start with an ASCII letter or digit",
            name
        ));
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    {
        return Err(format!(
            "Invalid package name '{}': only lowercase ASCII letters, digits, '-' and '_' are allowed",
            name
        ));
    }
    Ok(())
}

pub fn validate_git_url(url: &str) -> Result<(), String> {
    if url.is_empty() || url.starts_with('-') || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(format!("Invalid or unsafe git URL '{}'", url));
    }
    let allowed = url.starts_with("https://")
        || url.starts_with("http://")
        || url.starts_with("ssh://")
        || url.starts_with("git@");
    if !allowed {
        return Err(format!(
            "Unsupported git URL scheme '{}': expected https://, http://, ssh://, or git@",
            url
        ));
    }
    Ok(())
}

/// Safely joins an untrusted relative bundle file path onto `root`, rejecting any
/// path traversal (`..`), absolute paths, Windows drive prefixes, or NUL bytes.
pub fn safe_join_relative(root: &Path, rel: &str) -> Result<PathBuf, String> {
    use std::path::Component;

    if rel.is_empty() || rel.contains('\0') || rel.starts_with('/') || rel.starts_with('\\') {
        return Err(format!("Rejected unsafe package file path '{}'", rel));
    }
    let normalized = rel.replace('\\', "/");
    let bytes = normalized.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(format!("Rejected drive-prefixed package file path '{}'", rel));
    }
    let rel_path = Path::new(&normalized);
    if rel_path.is_absolute() {
        return Err(format!("Rejected absolute package file path '{}'", rel));
    }

    let mut out = root.to_path_buf();
    let mut has_normal = false;
    for comp in rel_path.components() {
        match comp {
            Component::Normal(seg) => {
                out.push(seg);
                has_normal = true;
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!(
                    "Rejected path traversal in package file path '{}'",
                    rel
                ));
            }
        }
    }
    if !has_normal {
        return Err(format!("Empty package file path '{}'", rel));
    }
    Ok(out)
}

/// Compute a deterministic SHA-256 hex digest over manifest + sorted bundle files.
pub fn compute_bundle_sha256(manifest: &str, files: &HashMap<String, String>) -> String {
    let mut data = Vec::new();
    data.extend_from_slice(b"manifest\0");
    data.extend_from_slice(manifest.as_bytes());
    let mut keys: Vec<&String> = files.keys().collect();
    keys.sort();
    for k in keys {
        data.extend_from_slice(b"\0file\0");
        data.extend_from_slice(k.as_bytes());
        data.push(0);
        data.extend_from_slice(files[k].as_bytes());
    }
    sha256_hex(&data)
}

/// Pure-Rust FIPS 180-4 SHA-256 returning lowercase 64-char hex digest.
pub fn sha256_hex(input: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (input.len() as u64).wrapping_mul(8);
    let mut padded = input.to_vec();
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut hex = String::with_capacity(64);
    for word in h {
        hex.push_str(&format!("{:08x}", word));
    }
    hex
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn test_package_validation() {
        let pm = PackageManager::new();
        
        let mut package = Package {
            package: PackageMetadata {
                name: "test-package".to_string(),
                version: "1.0.0".to_string(),
                authors: vec![],
                edition: "2025".to_string(),
                description: String::new(),
                license: String::new(),
                repository: String::new(),
                homepage: String::new(),
                documentation: String::new(),
                keywords: vec![],
                categories: vec![],
            },
            dependencies: HashMap::new(),
            dev_dependencies: HashMap::new(),
            build_dependencies: HashMap::new(),
            features: HashMap::new(),
            profile: Profiles::default(),
            target: HashMap::new(),
            lib: None,
            bin: vec![],
            app: None,
            ai: None,
        };

        assert!(pm.validate_package(&package).is_ok());

        // Test invalid version
        package.package.version = "invalid".to_string();
        assert!(pm.validate_package(&package).is_err());
    }

    #[test]
    fn test_semver_validation() {
        let pm = PackageManager::new();
        
        assert!(pm.is_valid_semver("1.0.0"));
        assert!(pm.is_valid_semver("0.1.0"));
        assert!(pm.is_valid_semver("10.20.30"));
        
        assert!(!pm.is_valid_semver("1.0"));
        assert!(!pm.is_valid_semver("1.0.0.0"));
        assert!(!pm.is_valid_semver("invalid"));
    }

    #[test]
    fn test_parse_http_url() {
        assert_eq!(
            parse_http_url("http://127.0.0.1:7878/api/v1/packages").unwrap(),
            ("127.0.0.1".to_string(), 7878, "/api/v1/packages".to_string())
        );
        assert_eq!(
            parse_http_url("http://example.com").unwrap(),
            ("example.com".to_string(), 80, "/".to_string())
        );
        assert_eq!(
            parse_http_url("https://packages.u-lang.dev/api/v1").unwrap(),
            ("packages.u-lang.dev".to_string(), 443, "/api/v1".to_string())
        );
        assert_eq!(
            parse_http_url("http://host:9000").unwrap(),
            ("host".to_string(), 9000, "/".to_string())
        );
        assert!(parse_http_url("ftp://example.com").is_err());
    }

    #[test]
    fn test_security_blocks_path_traversal_git_rce_and_crlf() {
        let root = Path::new("/tmp/u-cache/pkg/1.0.0");
        assert!(safe_join_relative(root, "src/main.ul").is_ok());
        assert!(safe_join_relative(root, "../../../.ssh/authorized_keys").is_err());
        assert!(safe_join_relative(root, "/etc/passwd").is_err());
        assert!(safe_join_relative(root, "C:\\Windows\\win.ini").is_err());
        assert!(safe_join_relative(root, "src/../../escape.ul").is_err());

        assert!(validate_package_name("my_pkg-1").is_ok());
        assert!(validate_package_name("../evil").is_err());
        assert!(validate_package_name("bad\r\nname").is_err());
        assert!(validate_package_name("bad\"quote").is_err());

        assert!(validate_git_url("https://github.com/org/repo.git").is_ok());
        assert!(validate_git_url("--upload-pack=calc.exe").is_err());
        assert!(validate_git_url("file:///etc/passwd").is_err());

        assert!(parse_http_url("http://127.0.0.1:7878/api\r\nInjected: yes").is_err());

        // FIPS 180-4 SHA-256 test vector ("abc")
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn test_parse_complete_ul_toml_with_profiles_and_targets() {
        let toml_str = r#"
[package]
name = "awesome-app"
version = "1.0.0"
edition = "2025"

[dependencies]
simple-dep = "1.2.0"
detailed-dep = { version = "^2.0.0", features = ["fast", "tls"], optional = true }
local-dep = { path = "../local-dep" }

[profile.dev]
opt-level = 0
debug = true

[profile.release]
opt-level = 3
debug = false

[target.'x86_64-linux'.dependencies]
linux-only = "0.5.0"
linux-local = { path = "../linux-local" }
"#;

        let pkg: Package = toml::from_str(toml_str).expect("should parse complete ul.toml");
        assert_eq!(pkg.package.name, "awesome-app");
        assert_eq!(pkg.package.version, "1.0.0");

        let dev = pkg.profile.dev.as_ref().expect("dev profile");
        assert_eq!(dev.opt_level, Some(0));
        assert_eq!(dev.debug, Some(true));

        let release = pkg.profile.release.as_ref().expect("release profile");
        assert_eq!(release.opt_level, Some(3));
        assert_eq!(release.debug, Some(false));

        match pkg.dependencies.get("simple-dep") {
            Some(Dependency::Simple(v)) => assert_eq!(v, "1.2.0"),
            other => panic!("expected simple dep, got {:?}", other),
        }
        match pkg.dependencies.get("detailed-dep") {
            Some(Dependency::Detailed(d)) => {
                assert_eq!(d.version.as_deref(), Some("^2.0.0"));
                assert_eq!(d.features, vec!["fast".to_string(), "tls".to_string()]);
                assert!(d.optional);
            }
            other => panic!("expected detailed dep, got {:?}", other),
        }
        match pkg.dependencies.get("local-dep") {
            Some(Dependency::Detailed(d)) => {
                assert_eq!(d.path.as_deref(), Some("../local-dep"));
            }
            other => panic!("expected path dep, got {:?}", other),
        }

        let linux_target = pkg
            .target
            .get("x86_64-linux")
            .expect("x86_64-linux target");
        assert!(linux_target.dependencies.contains_key("linux-only"));
        assert!(linux_target.dependencies.contains_key("linux-local"));
    }

    #[test]
    fn test_resolve_dependency_roots_path_cache_and_target() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let tmp_root = std::env::temp_dir().join(format!(
            "u_lang_pm_resolve_test_{}_{}",
            std::process::id(),
            nanos
        ));

        let app_dir = tmp_root.join("app");
        let app_nested_dir = app_dir.join("src").join("sub");
        let mylib_src = tmp_root.join("mylib").join("src");
        let flatlib_dir = tmp_root.join("flatlib");
        let linux_dep_src = tmp_root.join("linux-dep").join("src");
        let cache_dir = tmp_root.join("cache");
        let cached_v10 = cache_dir.join("reg-pkg").join("1.0.0").join("src");
        let cached_v12 = cache_dir.join("reg-pkg").join("1.2.3").join("src");
        let cached_v20 = cache_dir.join("reg-pkg").join("2.0.0").join("src");

        fs::create_dir_all(&app_nested_dir).unwrap();
        fs::create_dir_all(&mylib_src).unwrap();
        fs::create_dir_all(&flatlib_dir).unwrap();
        fs::create_dir_all(&linux_dep_src).unwrap();
        fs::create_dir_all(&cached_v10).unwrap();
        fs::create_dir_all(&cached_v12).unwrap();
        fs::create_dir_all(&cached_v20).unwrap();

        fs::write(mylib_src.join("lib.ul"), "fn hello() -> i32 { return 1; }\n").unwrap();
        fs::write(flatlib_dir.join("lib.ul"), "fn flat() -> i32 { return 2; }\n").unwrap();
        fs::write(linux_dep_src.join("lib.ul"), "fn lx() -> i32 { return 3; }\n").unwrap();
        fs::write(cached_v12.join("lib.ul"), "fn reg() -> i32 { return 4; }\n").unwrap();

        let manifest_content = r#"
[package]
name = "app"
version = "0.1.0"

[dependencies]
mylib = { path = "../mylib" }
flatlib = { path = "../flatlib" }
reg-pkg = "^1.0.0"

[target.'x86_64-linux'.dependencies]
linux-dep = { path = "../linux-dep" }
"#;
        let manifest_path = app_dir.join("ul.toml");
        fs::write(&manifest_path, manifest_content).unwrap();

        // discover_manifest should walk up from nested dir to app/ul.toml
        let discovered = discover_manifest(&app_nested_dir).expect("should discover ul.toml");
        assert_eq!(
            fs::canonicalize(&discovered).unwrap(),
            fs::canonicalize(&manifest_path).unwrap()
        );

        let pkg: Package = toml::from_str(manifest_content).unwrap();

        let roots_no_target = pkg.resolve_dependency_roots(&app_dir, &cache_dir, None);
        assert_eq!(
            roots_no_target.get("mylib"),
            Some(&fs::canonicalize(&mylib_src).unwrap())
        );
        assert_eq!(
            roots_no_target.get("flatlib"),
            Some(&fs::canonicalize(&flatlib_dir).unwrap())
        );
        assert_eq!(
            roots_no_target.get("reg-pkg"),
            Some(&fs::canonicalize(&cached_v12).unwrap())
        );
        assert!(!roots_no_target.contains_key("linux-dep"));

        let roots_linux =
            pkg.resolve_dependency_roots(&app_dir, &cache_dir, Some("x86_64-linux"));
        assert_eq!(
            roots_linux.get("linux-dep"),
            Some(&fs::canonicalize(&linux_dep_src).unwrap())
        );

        let _ = fs::remove_dir_all(&tmp_root);
    }

    #[test]
    fn test_percent_encode_query() {
        assert_eq!(percent_encode_query("abc-XYZ_0.9~"), "abc-XYZ_0.9~");
        assert_eq!(percent_encode_query("http client"), "http%20client");
        assert_eq!(percent_encode_query("a&b=c?d#e"), "a%26b%3Dc%3Fd%23e");
        assert_eq!(
            percent_encode_query("foo\r\nX-Injected: 1"),
            "foo%0D%0AX-Injected%3A%201"
        );
        // UTF-8 multi-byte sequence ("café" -> c, a, f, 0xC3, 0xA9)
        assert_eq!(percent_encode_query("café"), "caf%C3%A9");
        assert_eq!(percent_encode_query(""), "");
    }

    #[test]
    fn test_search_result_deserializes_registry_json() {
        // Matches u-registry PackageEntry JSON including `"description": null`.
        let raw = r#"[
            {
                "name": "http-kit",
                "versions": ["1.0.0", "1.2.0"],
                "latest": "1.2.0",
                "description": "Fast HTTP toolkit",
                "keywords": ["http", "web"]
            },
            {
                "name": "minimal-pkg",
                "versions": ["0.1.0"],
                "latest": "0.1.0",
                "description": null,
                "keywords": []
            },
            {
                "name": "sparse-pkg"
            }
        ]"#;

        let results: Vec<SearchResult> =
            serde_json::from_str(raw).expect("should deserialize u-registry search response");
        assert_eq!(results.len(), 3);

        assert_eq!(results[0].name, "http-kit");
        assert_eq!(results[0].latest.as_deref(), Some("1.2.0"));
        assert_eq!(results[0].versions, vec!["1.0.0", "1.2.0"]);
        assert_eq!(results[0].description, "Fast HTTP toolkit");
        assert_eq!(results[0].keywords, vec!["http", "web"]);

        assert_eq!(results[1].name, "minimal-pkg");
        assert_eq!(results[1].description, "");
        assert!(results[1].keywords.is_empty());

        assert_eq!(results[2].name, "sparse-pkg");
        assert_eq!(results[2].latest, None);
        assert!(results[2].versions.is_empty());
        assert_eq!(results[2].description, "");
        assert!(results[2].keywords.is_empty());
    }

    #[test]
    fn test_verify_lockfile_scenarios() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let tmp_root = std::env::temp_dir().join(format!(
            "u_lang_pm_verify_lock_test_{}_{}",
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&tmp_root).unwrap();

        let pm = PackageManager::new();
        let valid_sha = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

        // 1. Path-only and git-only manifest without ul.lock passes.
        let path_only_dir = tmp_root.join("path_only");
        fs::create_dir_all(&path_only_dir).unwrap();
        let path_only_manifest = path_only_dir.join("ul.toml");
        fs::write(
            &path_only_manifest,
            r#"
[package]
name = "local-app"
version = "0.1.0"

[dependencies]
local-lib = { path = "../local-lib" }
git-lib = { git = "https://github.com/example/git-lib.git" }
"#,
        )
        .unwrap();
        assert!(pm.verify_lockfile(&path_only_manifest).is_ok());

        // 2. Registry dependency with missing ul.lock fails.
        let reg_dir = tmp_root.join("reg_app");
        fs::create_dir_all(&reg_dir).unwrap();
        let reg_manifest = reg_dir.join("ul.toml");
        fs::write(
            &reg_manifest,
            r#"
[package]
name = "reg-app"
version = "0.1.0"

[dependencies]
u-http = "^1.0.0"
u-json = { version = ">=0.2.0, <1.0.0" }
local-lib = { path = "../local-lib" }
"#,
        )
        .unwrap();
        let err_missing = pm
            .verify_lockfile(&reg_manifest)
            .expect_err("missing ul.lock must fail");
        assert!(
            err_missing.contains("--locked") && err_missing.contains("ul.lock"),
            "unexpected error: {}",
            err_missing
        );

        // 3. Valid lockfile passes.
        let lock_path = reg_dir.join(LOCKFILE_NAME);
        let mut lockfile = Lockfile::new();
        lockfile.upsert_package(LockedPackage {
            name: "u-http".to_string(),
            version: "1.2.3".to_string(),
            source: "registry+https://packages.u-lang.dev/api/v1".to_string(),
            sha256: valid_sha.to_string(),
            dependencies: vec![],
            signature: None,
            public_key: None,
            yanked: None,
            published_at: None,
        });
        lockfile.upsert_package(LockedPackage {
            name: "u-json".to_string(),
            version: "0.5.0".to_string(),
            source: "registry+https://packages.u-lang.dev/api/v1".to_string(),
            sha256: valid_sha.to_string(),
            dependencies: vec![],
            signature: None,
            public_key: None,
            yanked: None,
            published_at: None,
        });
        lockfile.write_to(&lock_path).unwrap();
        assert!(pm.verify_lockfile(&reg_manifest).is_ok());

        // 4. Incompatible version in ul.lock fails.
        let mut bad_ver_lock = Lockfile::new();
        bad_ver_lock.upsert_package(LockedPackage {
            name: "u-http".to_string(),
            version: "2.0.0".to_string(),
            source: "registry+https://packages.u-lang.dev/api/v1".to_string(),
            sha256: valid_sha.to_string(),
            dependencies: vec![],
            signature: None,
            public_key: None,
            yanked: None,
            published_at: None,
        });
        bad_ver_lock.upsert_package(LockedPackage {
            name: "u-json".to_string(),
            version: "0.5.0".to_string(),
            source: "registry+https://packages.u-lang.dev/api/v1".to_string(),
            sha256: valid_sha.to_string(),
            dependencies: vec![],
            signature: None,
            public_key: None,
            yanked: None,
            published_at: None,
        });
        bad_ver_lock.write_to(&lock_path).unwrap();
        let err_ver = pm
            .verify_lockfile(&reg_manifest)
            .expect_err("incompatible version must fail");
        assert!(
            err_ver.contains("u-http"),
            "expected error to name offending package u-http, got: {}",
            err_ver
        );

        // 5. Missing/empty SHA-256 fails.
        let mut empty_sha_lock = lockfile.clone();
        empty_sha_lock.upsert_package(LockedPackage {
            name: "u-http".to_string(),
            version: "1.2.3".to_string(),
            source: "registry+https://packages.u-lang.dev/api/v1".to_string(),
            sha256: String::new(),
            dependencies: vec![],
            signature: None,
            public_key: None,
            yanked: None,
            published_at: None,
        });
        empty_sha_lock.write_to(&lock_path).unwrap();
        let err_empty_sha = pm
            .verify_lockfile(&reg_manifest)
            .expect_err("empty sha256 must fail");
        assert!(
            err_empty_sha.contains("u-http"),
            "expected error to name offending package u-http, got: {}",
            err_empty_sha
        );

        // 6. Corrupt (non-hex) SHA-256 fails.
        let mut bad_sha_lock = lockfile.clone();
        bad_sha_lock.upsert_package(LockedPackage {
            name: "u-json".to_string(),
            version: "0.5.0".to_string(),
            source: "registry+https://packages.u-lang.dev/api/v1".to_string(),
            sha256: "z".repeat(64),
            dependencies: vec![],
            signature: None,
            public_key: None,
            yanked: None,
            published_at: None,
        });
        bad_sha_lock.write_to(&lock_path).unwrap();
        let err_bad_sha = pm
            .verify_lockfile(&reg_manifest)
            .expect_err("corrupt sha256 must fail");
        assert!(
            err_bad_sha.contains("u-json"),
            "expected error to name offending package u-json, got: {}",
            err_bad_sha
        );

        let _ = fs::remove_dir_all(&tmp_root);
    }

    #[test]
    fn test_resolve_enabled_features_defaults_transitive_and_no_default() {
        let toml_str = r#"
[package]
name = "feat-app"
version = "0.1.0"

[dependencies]
opt-tls = { path = "../opt-tls", optional = true }
opt-zstd = { path = "../opt-zstd", optional = true }

[features]
default = ["core", "net"]
core = ["shared"]
net = ["shared", "dep:opt-tls"]
shared = []
compression = ["opt-zstd"]
extra = ["compression"]
"#;
        let pkg: Package = toml::from_str(toml_str).expect("manifest should parse");

        // 1. Default features expand transitively (including diamond `shared` and `dep:opt-tls`).
        let defaults = pkg
            .resolve_enabled_features(&[], false)
            .expect("default feature resolution should succeed");
        assert!(defaults.contains("default"));
        assert!(defaults.contains("core"));
        assert!(defaults.contains("net"));
        assert!(defaults.contains("shared"));
        assert!(defaults.contains("opt-tls"));
        assert!(!defaults.contains("compression"));
        assert!(!defaults.contains("opt-zstd"));
        assert!(!defaults.contains("extra"));

        // 2. CLI comma-separated features combine with defaults.
        let combined = pkg
            .resolve_enabled_features(&["extra, shared".to_string()], false)
            .expect("combined feature resolution should succeed");
        assert!(combined.contains("default"));
        assert!(combined.contains("extra"));
        assert!(combined.contains("compression"));
        assert!(combined.contains("opt-zstd"));
        assert!(combined.contains("opt-tls"));

        // 3. --no-default-features disables `default` and its transitive graph.
        let none = pkg
            .resolve_enabled_features(&[], true)
            .expect("no-default-features should succeed");
        assert!(none.is_empty(), "expected empty set, got {:?}", none);

        // 4. --no-default-features + explicit optional dependency name activates it directly.
        let only_opt = pkg
            .resolve_enabled_features(&["opt-zstd".to_string()], true)
            .expect("direct optional dep feature should succeed");
        assert_eq!(only_opt.len(), 1);
        assert!(only_opt.contains("opt-zstd"));
    }

    #[test]
    fn test_resolve_enabled_features_rejects_unknown_and_cycles() {
        let toml_unknown = r#"
[package]
name = "bad-feat"
version = "0.1.0"

[features]
default = ["a"]
a = []
"#;
        let pkg: Package = toml::from_str(toml_unknown).unwrap();
        let err = pkg
            .resolve_enabled_features(&["nonexistent".to_string()], false)
            .expect_err("unknown CLI feature must fail");
        assert!(
            err.contains("unknown feature 'nonexistent'"),
            "unexpected error: {}",
            err
        );

        let toml_cycle = r#"
[package]
name = "cycle-feat"
version = "0.1.0"

[features]
alpha = ["beta"]
beta = ["gamma"]
gamma = ["alpha"]
"#;
        let cycle_pkg: Package = toml::from_str(toml_cycle).unwrap();
        let cycle_err = cycle_pkg
            .resolve_enabled_features(&["alpha".to_string()], true)
            .expect_err("feature cycle must fail");
        assert!(
            cycle_err.contains("cycle") && cycle_err.contains("alpha"),
            "unexpected cycle error: {}",
            cycle_err
        );
    }

    #[test]
    fn test_optional_dep_gating_and_build_dependencies() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let tmp_root = std::env::temp_dir().join(format!(
            "u_lang_pm_opt_build_test_{}_{}",
            std::process::id(),
            nanos
        ));

        let app_dir = tmp_root.join("app");
        let req_src = tmp_root.join("req-lib").join("src");
        let opt_src = tmp_root.join("opt-lib").join("src");
        let bdep_src = tmp_root.join("codegen-helper").join("src");
        let cache_dir = tmp_root.join("cache");

        fs::create_dir_all(&app_dir).unwrap();
        fs::create_dir_all(&req_src).unwrap();
        fs::create_dir_all(&opt_src).unwrap();
        fs::create_dir_all(&bdep_src).unwrap();
        fs::create_dir_all(&cache_dir).unwrap();

        fs::write(req_src.join("lib.ul"), "pub fn r() -> i32 { return 1; }\n").unwrap();
        fs::write(opt_src.join("lib.ul"), "pub fn o() -> i32 { return 2; }\n").unwrap();
        fs::write(bdep_src.join("lib.ul"), "pub fn b() -> i32 { return 3; }\n").unwrap();

        let toml_str = r#"
[package]
name = "gated-app"
version = "0.1.0"

[dependencies]
req-lib = { path = "../req-lib" }
opt-lib = { path = "../opt-lib", optional = true }

[build-dependencies]
codegen-helper = { path = "../codegen-helper" }

[features]
default = []
with-opt = ["dep:opt-lib"]
"#;
        let pkg: Package = toml::from_str(toml_str).unwrap();

        // Without `with-opt`, optional dependency is excluded.
        let default_roots = pkg.resolve_dependency_roots(&app_dir, &cache_dir, None);
        assert!(default_roots.contains_key("req-lib"));
        assert!(!default_roots.contains_key("opt-lib"));
        assert!(!default_roots.contains_key("codegen-helper"));

        // With `with-opt`, optional dependency is included.
        let enabled = pkg
            .resolve_enabled_features(&["with-opt".to_string()], false)
            .unwrap();
        let feat_roots =
            pkg.resolve_dependency_roots_with_features(&app_dir, &cache_dir, None, &enabled);
        assert!(feat_roots.contains_key("req-lib"));
        assert_eq!(
            feat_roots.get("opt-lib"),
            Some(&fs::canonicalize(&opt_src).unwrap())
        );

        // `[build-dependencies]` resolves independently for `build.ul`.
        let build_roots = pkg.resolve_build_dependency_roots(&app_dir, &cache_dir);
        assert_eq!(build_roots.len(), 1);
        assert_eq!(
            build_roots.get("codegen-helper"),
            Some(&fs::canonicalize(&bdep_src).unwrap())
        );

        let _ = fs::remove_dir_all(&tmp_root);
    }

    #[test]
    fn test_parse_ul_toml_with_app_and_ai_sections() {
        let minimal = r#"
[package]
name = "legacy-app"
version = "0.1.0"
"#;
        validate_manifest_secrets(minimal).expect("minimal manifest has no secrets");
        let legacy: Package = toml::from_str(minimal).expect("legacy manifest should still parse");
        assert!(legacy.app.is_none());
        assert!(legacy.ai.is_none());

        let full = r#"
[package]
name = "cross-platform-app"
version = "1.2.3"
edition = "2025"

[app]
display_name = "Cross Platform App"
id = "dev.ulang.crossapp"
icon = "assets/icon.png"
entry = "src/main.ul"

[app.android]
min_sdk = 24
target_sdk = 34
version_code = 12
keystore = "env:ANDROID_KEYSTORE"
alias = "release-key"

[app.ios]
bundle_id = "dev.ulang.crossapp"
min_ios = "15.0"

[app.web]
base_path = "/app"
pwa = true
mode = "wasm"

[app.windows]
icon = "assets/icon.ico"
subsystem = "windows"

[app.linux]
categories = "Utility;Development;"
appimage = true

[app.harmonyos]
bundle_name = "dev.ulang.crossapp"
api_version = 12

[ai]
provider = "openai"
endpoint = "https://api.openai.com/v1"
model = "gpt-4o-mini"
api_key_env = "OPENAI_API_KEY"
"#;
        validate_manifest_secrets(full).expect("valid env references should pass");
        let pkg: Package = toml::from_str(full).expect("full manifest should parse");

        let app = pkg.app.as_ref().expect("[app] section should be present");
        assert_eq!(app.display_name.as_deref(), Some("Cross Platform App"));
        assert_eq!(app.id.as_deref(), Some("dev.ulang.crossapp"));
        assert_eq!(app.icon.as_deref(), Some("assets/icon.png"));
        assert_eq!(app.entry.as_deref(), Some("src/main.ul"));

        let android = app.android.as_ref().expect("[app.android]");
        assert_eq!(android.min_sdk, Some(24));
        assert_eq!(android.target_sdk, Some(34));
        assert_eq!(android.version_code, Some(12));
        assert_eq!(android.keystore.as_deref(), Some("env:ANDROID_KEYSTORE"));
        assert_eq!(android.alias.as_deref(), Some("release-key"));

        let ios = app.ios.as_ref().expect("[app.ios]");
        assert_eq!(ios.bundle_id.as_deref(), Some("dev.ulang.crossapp"));
        assert_eq!(ios.min_ios.as_deref(), Some("15.0"));

        let web = app.web.as_ref().expect("[app.web]");
        assert_eq!(web.base_path.as_deref(), Some("/app"));
        assert_eq!(web.pwa, Some(true));
        assert_eq!(web.mode.as_deref(), Some("wasm"));

        let windows = app.windows.as_ref().expect("[app.windows]");
        assert_eq!(windows.icon.as_deref(), Some("assets/icon.ico"));
        assert_eq!(windows.subsystem.as_deref(), Some("windows"));

        let linux = app.linux.as_ref().expect("[app.linux]");
        assert_eq!(linux.categories.as_deref(), Some("Utility;Development;"));
        assert_eq!(linux.appimage, Some(true));

        let harmony = app.harmonyos.as_ref().expect("[app.harmonyos]");
        assert_eq!(harmony.bundle_name.as_deref(), Some("dev.ulang.crossapp"));
        assert_eq!(harmony.api_version, Some(12));

        let ai = pkg.ai.as_ref().expect("[ai] section should be present");
        assert_eq!(ai.provider.as_deref(), Some("openai"));
        assert_eq!(ai.endpoint.as_deref(), Some("https://api.openai.com/v1"));
        assert_eq!(ai.model.as_deref(), Some("gpt-4o-mini"));
        assert_eq!(ai.api_key_env.as_deref(), Some("OPENAI_API_KEY"));

        // Ensure round-trip serialization skips absent optional sections.
        let legacy_toml = toml::to_string_pretty(&legacy).expect("legacy serialize");
        assert!(!legacy_toml.contains("[app]"));
        assert!(!legacy_toml.contains("[ai]"));

        // Reject plaintext secrets in [ai] and [app.android], allow `env:` references.
        let bad_ai = r#"
[package]
name = "bad-ai"
version = "0.1.0"

[ai]
api_key = "sk-plaintext-secret"
"#;
        assert!(validate_manifest_secrets(bad_ai).is_err());

        let env_ref_ai = r#"
[package]
name = "ok-ai"
version = "0.1.0"

[ai]
api_key = "env:MY_AI_KEY"
"#;
        assert!(validate_manifest_secrets(env_ref_ai).is_ok());

        let bad_android = r#"
[package]
name = "bad-android"
version = "0.1.0"

[app.android]
store_pass = "hunter2"
"#;
        assert!(validate_manifest_secrets(bad_android).is_err());

        let env_ref_android = r#"
[package]
name = "ok-android"
version = "0.1.0"

[app.android]
store_pass = "env:ANDROID_STORE_PASS"
"#;
        assert!(validate_manifest_secrets(env_ref_android).is_ok());
    }

    #[test]
    fn test_update_rejects_corrupt_lockfile() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let tmp_root = std::env::temp_dir().join(format!(
            "u_lang_pm_corrupt_lock_test_{}_{}",
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&tmp_root).unwrap();

        let manifest_path = tmp_root.join("ul.toml");
        fs::write(
            &manifest_path,
            r#"
[package]
name = "corrupt-lock-app"
version = "0.1.0"

[dependencies]
foo = "^1.0.0"
"#,
        )
        .unwrap();

        let lock_path = tmp_root.join(LOCKFILE_NAME);
        let corrupt_content = "not valid toml {{{";
        fs::write(&lock_path, corrupt_content).unwrap();

        let pm = PackageManager {
            registry_url: "http://127.0.0.1:1".to_string(),
            cache_dir: tmp_root.join("cache"),
        };

        let err = pm
            .update(&manifest_path)
            .expect_err("corrupt ul.lock must fail update");
        assert!(
            err.to_lowercase().contains("lockfile"),
            "unexpected error: {}",
            err
        );
        assert_eq!(
            fs::read_to_string(&lock_path).unwrap(),
            corrupt_content,
            "corrupt ul.lock must not be silently overwritten"
        );

        fs::write(&lock_path, "version = 99\n").unwrap();
        let err_ver = pm
            .update(&manifest_path)
            .expect_err("unsupported lockfile version must fail update");
        assert!(
            err_ver.contains("Unsupported lockfile version"),
            "unexpected error: {}",
            err_ver
        );

        let _ = fs::remove_dir_all(&tmp_root);
    }

    #[test]
    fn test_verify_lockfile_rehashes_cached_artifacts() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let tmp_root = std::env::temp_dir().join(format!(
            "u_lang_pm_cache_hash_test_{}_{}",
            std::process::id(),
            nanos
        ));
        let app_dir = tmp_root.join("app");
        let cache_dir = tmp_root.join("cache");
        let pkg_dir = cache_dir.join("cached-pkg").join("1.2.3");
        let pkg_src = pkg_dir.join("src");
        fs::create_dir_all(&app_dir).unwrap();
        fs::create_dir_all(&pkg_src).unwrap();

        let pkg_manifest = "[package]\nname = \"cached-pkg\"\nversion = \"1.2.3\"\n";
        let pkg_lib = "pub fn answer() -> i32 { return 42; }\n";
        fs::write(pkg_dir.join("ul.toml"), pkg_manifest).unwrap();
        fs::write(pkg_src.join("lib.ul"), pkg_lib).unwrap();

        let mut files = HashMap::new();
        files.insert("ul.toml".to_string(), pkg_manifest.to_string());
        files.insert("src/lib.ul".to_string(), pkg_lib.to_string());
        let expected_sha = compute_bundle_sha256(pkg_manifest, &files);

        let file_pkg_dir = cache_dir.join("file-pkg");
        fs::create_dir_all(&file_pkg_dir).unwrap();
        let file_pkg_bytes = b"cached-archive-bytes";
        fs::write(file_pkg_dir.join("1.0.0"), file_pkg_bytes).unwrap();
        let expected_file_sha = sha256_hex(file_pkg_bytes);

        let app_manifest = app_dir.join("ul.toml");
        fs::write(
            &app_manifest,
            r#"
[package]
name = "hash-app"
version = "0.1.0"

[dependencies]
cached-pkg = "^1.0.0"
file-pkg = "1.0.0"
"#,
        )
        .unwrap();

        let lock_path = app_dir.join(LOCKFILE_NAME);
        let mut lockfile = Lockfile::new();
        lockfile.upsert_package(LockedPackage {
            name: "cached-pkg".to_string(),
            version: "1.2.3".to_string(),
            source: "registry+https://packages.u-lang.dev/api/v1".to_string(),
            sha256: expected_sha.clone(),
            dependencies: vec![],
            signature: None,
            public_key: None,
            yanked: None,
            published_at: None,
        });
        lockfile.upsert_package(LockedPackage {
            name: "file-pkg".to_string(),
            version: "1.0.0".to_string(),
            source: "registry+https://packages.u-lang.dev/api/v1".to_string(),
            sha256: expected_file_sha.clone(),
            dependencies: vec![],
            signature: None,
            public_key: None,
            yanked: None,
            published_at: None,
        });
        lockfile.write_to(&lock_path).unwrap();

        let pm = PackageManager {
            registry_url: "http://127.0.0.1:1".to_string(),
            cache_dir,
        };

        // Matching cached directory and file artifacts pass verification.
        assert!(pm.verify_lockfile(&app_manifest).is_ok());

        // Mismatched checksum for a cached file artifact fails verification.
        let mut bad_file_lock = lockfile.clone();
        bad_file_lock.upsert_package(LockedPackage {
            name: "file-pkg".to_string(),
            version: "1.0.0".to_string(),
            source: "registry+https://packages.u-lang.dev/api/v1".to_string(),
            sha256: "0".repeat(64),
            dependencies: vec![],
            signature: None,
            public_key: None,
            yanked: None,
            published_at: None,
        });
        bad_file_lock.write_to(&lock_path).unwrap();
        let err_file = pm
            .verify_lockfile(&app_manifest)
            .expect_err("mismatched cached file checksum must fail");
        assert!(
            err_file.contains("SHA-256 checksum mismatch") && err_file.contains("file-pkg"),
            "unexpected error: {}",
            err_file
        );

        // Tampering with a cached directory artifact fails verification even with the original lockfile.
        lockfile.write_to(&lock_path).unwrap();
        fs::write(pkg_src.join("lib.ul"), "pub fn answer() -> i32 { return 99; }\n").unwrap();
        let err_dir = pm
            .verify_lockfile(&app_manifest)
            .expect_err("tampered cached package directory must fail");
        assert!(
            err_dir.contains("SHA-256 checksum mismatch") && err_dir.contains("cached-pkg"),
            "unexpected error: {}",
            err_dir
        );

        let _ = fs::remove_dir_all(&tmp_root);
    }

    #[test]
    fn test_verify_lockfile_signature_and_yanked() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let tmp_root = std::env::temp_dir().join(format!(
            "u_lang_pm_sig_lock_test_{}_{}",
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&tmp_root).unwrap();

        let manifest_path = tmp_root.join("ul.toml");
        fs::write(
            &manifest_path,
            r#"
[package]
name = "sig-app"
version = "0.1.0"

[dependencies]
u-http = "^1.0.0"
u-json = "^0.5.0"
"#,
        )
        .unwrap();

        let lock_path = tmp_root.join(LOCKFILE_NAME);
        let valid_sha = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let pm = PackageManager {
            registry_url: "http://127.0.0.1:1".to_string(),
            cache_dir: tmp_root.join("cache"),
        };

        // 1. Legacy unsigned lockfile without provenance fields passes.
        fs::write(
            &lock_path,
            format!(
                "version = 1\n\n[[package]]\nname = \"u-http\"\nversion = \"1.2.3\"\nsource = \"registry+https://packages.u-lang.dev/api/v1\"\nsha256 = \"{}\"\n\n[[package]]\nname = \"u-json\"\nversion = \"0.5.0\"\nsource = \"registry+https://packages.u-lang.dev/api/v1\"\nsha256 = \"{}\"\n",
                valid_sha, valid_sha
            ),
        )
        .unwrap();
        assert!(pm.verify_lockfile(&manifest_path).is_ok());

        // 2. Valid ed25519 and sigstore signatures pass (including yanked warning).
        let mut signed = Lockfile::new();
        signed.upsert_package(LockedPackage {
            name: "u-http".to_string(),
            version: "1.2.3".to_string(),
            source: "registry+https://packages.u-lang.dev/api/v1".to_string(),
            sha256: valid_sha.to_string(),
            dependencies: vec![],
            signature: Some(format!("ed25519:{}", "ab".repeat(64))),
            public_key: None,
            yanked: Some(true),
            published_at: Some("2026-04-01T00:00:00Z".to_string()),
        });
        signed.upsert_package(LockedPackage {
            name: "u-json".to_string(),
            version: "0.5.0".to_string(),
            source: "registry+https://packages.u-lang.dev/api/v1".to_string(),
            sha256: valid_sha.to_string(),
            dependencies: vec![],
            signature: Some("sigstore:https://rekor.sigstore.dev/api/v1/log/entries/xyz".to_string()),
            public_key: None,
            yanked: Some(false),
            published_at: None,
        });
        signed.write_to(&lock_path).unwrap();
        assert!(pm.verify_lockfile(&manifest_path).is_ok());

        // 3. Invalid ed25519 signature (too short) fails.
        let mut bad_short = signed.clone();
        bad_short.upsert_package(LockedPackage {
            name: "u-http".to_string(),
            version: "1.2.3".to_string(),
            source: "registry+https://packages.u-lang.dev/api/v1".to_string(),
            sha256: valid_sha.to_string(),
            dependencies: vec![],
            signature: Some("ed25519:short".to_string()),
            public_key: None,
            yanked: None,
            published_at: None,
        });
        bad_short.write_to(&lock_path).unwrap();
        let err_short = pm
            .verify_lockfile(&manifest_path)
            .expect_err("short ed25519 signature must fail");
        assert!(
            err_short.contains("u-http") && err_short.contains("signature"),
            "unexpected error: {}",
            err_short
        );

        // 4. Unknown signature scheme fails.
        let mut bad_scheme = signed.clone();
        bad_scheme.upsert_package(LockedPackage {
            name: "u-json".to_string(),
            version: "0.5.0".to_string(),
            source: "registry+https://packages.u-lang.dev/api/v1".to_string(),
            sha256: valid_sha.to_string(),
            dependencies: vec![],
            signature: Some("unknown:abc".to_string()),
            public_key: None,
            yanked: None,
            published_at: None,
        });
        bad_scheme.write_to(&lock_path).unwrap();
        let err_scheme = pm
            .verify_lockfile(&manifest_path)
            .expect_err("unknown signature scheme must fail");
        assert!(
            err_scheme.contains("u-json") && err_scheme.contains("signature"),
            "unexpected error: {}",
            err_scheme
        );

        // 5. CRLF / whitespace in signature fails.
        let mut bad_crlf = signed.clone();
        bad_crlf.upsert_package(LockedPackage {
            name: "u-http".to_string(),
            version: "1.2.3".to_string(),
            source: "registry+https://packages.u-lang.dev/api/v1".to_string(),
            sha256: valid_sha.to_string(),
            dependencies: vec![],
            signature: Some(format!("ed25519:{}\r\n", "ab".repeat(64))),
            public_key: None,
            yanked: None,
            published_at: None,
        });
        bad_crlf.write_to(&lock_path).unwrap();
        let err_crlf = pm
            .verify_lockfile(&manifest_path)
            .expect_err("CRLF in signature must fail");
        assert!(
            err_crlf.contains("u-http") && err_crlf.contains("signature"),
            "unexpected error: {}",
            err_crlf
        );

        let _ = fs::remove_dir_all(&tmp_root);
    }

    #[test]
    fn test_verify_lockfile_ed25519_cryptographic() {
        use crate::ed25519;
        use crate::lockfile::signature_payload;

        fn to_hex(bytes: &[u8]) -> String {
            bytes.iter().map(|b| format!("{:02x}", b)).collect()
        }

        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let tmp_root = std::env::temp_dir().join(format!(
            "u_lang_pm_ed25519_lock_test_{}_{}",
            std::process::id(),
            nanos
        ));
        fs::create_dir_all(&tmp_root).unwrap();

        let manifest_path = tmp_root.join("ul.toml");
        fs::write(
            &manifest_path,
            r#"
[package]
name = "ed25519-app"
version = "0.1.0"

[dependencies]
u-http = "^1.0.0"
"#,
        )
        .unwrap();

        let lock_path = tmp_root.join(LOCKFILE_NAME);
        let pm = PackageManager {
            registry_url: "http://127.0.0.1:1".to_string(),
            cache_dir: tmp_root.join("cache"),
        };

        let seed =
            ed25519::decode_hex_fixed::<32>(
                "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60",
            )
            .unwrap();
        let other_seed =
            ed25519::decode_hex_fixed::<32>(
                "4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb",
            )
            .unwrap();
        let pk = ed25519::public_key_from_seed(&seed);
        let other_pk = ed25519::public_key_from_seed(&other_seed);

        let sha = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let base_pkg = LockedPackage {
            name: "u-http".to_string(),
            version: "1.2.3".to_string(),
            source: "registry+https://packages.u-lang.dev/api/v1".to_string(),
            sha256: sha.to_string(),
            dependencies: vec![],
            signature: None,
            public_key: None,
            yanked: None,
            published_at: None,
        };
        let payload = signature_payload(&base_pkg);
        let sig = ed25519::sign(&seed, &payload);
        let sig_str = format!("ed25519:{}", to_hex(&sig));
        let pk_str = format!("ed25519:{}", to_hex(&pk));

        // 1. Valid Ed25519 signature with embedded public_key passes verify_lockfile.
        let mut embedded = Lockfile::new();
        let mut p_embedded = base_pkg.clone();
        p_embedded.signature = Some(sig_str.clone());
        p_embedded.public_key = Some(pk_str.clone());
        embedded.upsert_package(p_embedded);
        embedded.write_to(&lock_path).unwrap();
        assert!(pm.verify_lockfile(&manifest_path).is_ok());

        // 2. Valid signature with trusted keyring (without embedded public_key) passes.
        let mut keyring_lock = Lockfile::new();
        let mut p_keyring = base_pkg.clone();
        p_keyring.signature = Some(sig_str.clone());
        keyring_lock.upsert_package(p_keyring);
        keyring_lock.write_to(&lock_path).unwrap();
        assert!(pm
            .verify_lockfile_with_keys(&manifest_path, &[pk], true)
            .is_ok());

        // 3. Tampered sha256 fails.
        let mut tampered_sha = Lockfile::new();
        let mut p_bad_sha = base_pkg.clone();
        p_bad_sha.sha256 = "0".repeat(64);
        p_bad_sha.signature = Some(sig_str.clone());
        p_bad_sha.public_key = Some(pk_str.clone());
        tampered_sha.upsert_package(p_bad_sha);
        tampered_sha.write_to(&lock_path).unwrap();
        assert!(pm.verify_lockfile(&manifest_path).is_err());

        // 4. Tampered signature fails.
        let mut bad_sig_bytes = sig;
        bad_sig_bytes[0] ^= 0x01;
        let mut tampered_sig = Lockfile::new();
        let mut p_bad_sig = base_pkg.clone();
        p_bad_sig.signature = Some(format!("ed25519:{}", to_hex(&bad_sig_bytes)));
        p_bad_sig.public_key = Some(pk_str.clone());
        tampered_sig.upsert_package(p_bad_sig);
        tampered_sig.write_to(&lock_path).unwrap();
        assert!(pm.verify_lockfile(&manifest_path).is_err());

        // 5. Untrusted embedded public_key fails when keyring is provided.
        embedded.write_to(&lock_path).unwrap();
        let err_untrusted = pm
            .verify_lockfile_with_keys(&manifest_path, &[other_pk], false)
            .expect_err("untrusted public key must fail");
        assert!(
            err_untrusted.contains("untrusted"),
            "unexpected error: {}",
            err_untrusted
        );

        // 6. require_signatures = true rejects unsigned package and non-Ed25519 scheme.
        let mut unsigned = Lockfile::new();
        unsigned.upsert_package(base_pkg.clone());
        unsigned.write_to(&lock_path).unwrap();
        assert!(pm
            .verify_lockfile_with_keys(&manifest_path, &[pk], true)
            .is_err());

        let mut sigstore_lock = Lockfile::new();
        let mut p_sigstore = base_pkg;
        p_sigstore.signature =
            Some("sigstore:https://rekor.sigstore.dev/api/v1/log/entries/xyz".to_string());
        sigstore_lock.upsert_package(p_sigstore);
        sigstore_lock.write_to(&lock_path).unwrap();
        assert!(pm
            .verify_lockfile_with_keys(&manifest_path, &[pk], true)
            .is_err());

        let _ = fs::remove_dir_all(&tmp_root);
    }

    #[test]
    fn test_android_app_config_orchestration_fields_and_validation() {
        // Legacy [app.android] without new fields parses and validates cleanly, and omits them on serialize.
        let legacy_toml = r#"
[package]
name = "legacy-android"
version = "0.1.0"

[app.android]
min_sdk = 24
target_sdk = 34
"#;
        let legacy_pkg: Package = toml::from_str(legacy_toml).expect("legacy android manifest");
        let legacy_android = legacy_pkg
            .app
            .as_ref()
            .and_then(|a| a.android.as_ref())
            .expect("[app.android]");
        assert_eq!(legacy_android.ul_mode, None);
        assert_eq!(legacy_android.wasm_out, None);
        assert_eq!(legacy_android.heap_bytes, None);
        assert!(legacy_android.abis.is_empty());
        assert!(legacy_android.permissions.is_empty());
        assert!(legacy_android.features.is_empty());
        assert!(legacy_android.plugins.is_empty());
        assert!(legacy_android.validate().is_ok());

        let serialized_legacy = toml::to_string_pretty(&legacy_pkg).expect("serialize legacy");
        let android_section = serialized_legacy
            .split("[app.android]")
            .nth(1)
            .expect("missing [app.android] section");
        for absent in [
            "ul_mode",
            "wasm_out",
            "heap_bytes",
            "abis",
            "permissions",
            "features",
            "plugins",
        ] {
            assert!(
                !android_section.contains(absent),
                "unexpected field '{}' in legacy [app.android] serialization:\n{}",
                absent,
                android_section
            );
        }

        // Full [app.android] with all Phase 3 orchestration fields.
        let full_toml = r#"
[package]
name = "nfc-wallet"
version = "1.0.0"

[app.android]
min_sdk = 26
target_sdk = 34
version_code = 7
ul_mode = "wasm"
wasm_out = "assets/app.wasm"
heap_bytes = 262144
abis = ["arm64-v8a", "armeabi-v7a", "x86_64"]
permissions = ["android.permission.NFC", "android.permission.INTERNET"]
features = ["android.hardware.nfc"]
plugins = ["plugins/nfc", "plugins/biometric/ul-plugin.toml"]
"#;
        let full_pkg: Package = toml::from_str(full_toml).expect("full android manifest");
        let android = full_pkg
            .app
            .as_ref()
            .and_then(|a| a.android.as_ref())
            .expect("[app.android]");
        assert_eq!(android.ul_mode.as_deref(), Some("wasm"));
        assert_eq!(android.wasm_out.as_deref(), Some("assets/app.wasm"));
        assert_eq!(android.heap_bytes, Some(262144));
        assert_eq!(android.abis, vec!["arm64-v8a", "armeabi-v7a", "x86_64"]);
        assert_eq!(
            android.permissions,
            vec!["android.permission.NFC", "android.permission.INTERNET"]
        );
        assert_eq!(android.features, vec!["android.hardware.nfc"]);
        assert_eq!(
            android.plugins,
            vec!["plugins/nfc", "plugins/biometric/ul-plugin.toml"]
        );
        assert!(android.validate().is_ok());

        for mode in ["none", "wasm", "native-so"] {
            let cfg = AndroidAppConfig {
                ul_mode: Some(mode.to_string()),
                ..Default::default()
            };
            assert!(cfg.validate().is_ok(), "mode '{}' should be valid", mode);
        }

        // Invalid ul_mode
        let bad_mode = AndroidAppConfig {
            ul_mode: Some("jit".to_string()),
            ..Default::default()
        };
        assert!(bad_mode.validate().is_err());

        // Path traversal, absolute, drive prefix, CRLF, and empty in wasm_out / plugins
        for bad_path in [
            "",
            "../evil.wasm",
            "assets/../../evil.wasm",
            "assets\\..\\evil.wasm",
            "/abs/path.wasm",
            "\\abs\\path.wasm",
            "C:\\abs\\path.wasm",
            "C:/abs/path.wasm",
            "assets/app.wasm\r\n",
            "assets/app\0.wasm",
        ] {
            let bad_wasm = AndroidAppConfig {
                wasm_out: Some(bad_path.to_string()),
                ..Default::default()
            };
            assert!(
                bad_wasm.validate().is_err(),
                "wasm_out {:?} must be rejected",
                bad_path
            );

            let bad_plugin = AndroidAppConfig {
                plugins: vec![bad_path.to_string()],
                ..Default::default()
            };
            assert!(
                bad_plugin.validate().is_err(),
                "plugins {:?} must be rejected",
                bad_path
            );
        }

        // Invalid ABI
        let bad_abi = AndroidAppConfig {
            abis: vec!["arm64-v8a".to_string(), "mips64".to_string()],
            ..Default::default()
        };
        assert!(bad_abi.validate().is_err());

        // Invalid permissions and features
        for bad_name in [
            "",
            "NFC",
            ".android.permission.NFC",
            "android.permission.NFC.",
            "android..permission.NFC",
            "android.permission.NFC\" /><bad",
            "android.permission.NFC\r\n",
        ] {
            let bad_perm = AndroidAppConfig {
                permissions: vec![bad_name.to_string()],
                ..Default::default()
            };
            assert!(
                bad_perm.validate().is_err(),
                "permission {:?} must be rejected",
                bad_name
            );

            let bad_feat = AndroidAppConfig {
                features: vec![bad_name.to_string()],
                ..Default::default()
            };
            assert!(
                bad_feat.validate().is_err(),
                "feature {:?} must be rejected",
                bad_name
            );
        }
    }
}
