// package_manager.rs — U v1.3 Package Manager
// MIT License — Copyright (c) 2025 Webcien and U contributors
//
// This module implements the package manager for U Language, including:
// - ul init: Create a new package
// - ul install: Install dependencies
// - ul publish: Publish to registry
// - ul update: Update dependencies

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::Command;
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
    pub lib: Option<LibTarget>,
    #[serde(default)]
    pub bin: Vec<BinTarget>,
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
        let cache_dir = dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(".u")
            .join("cache");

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
        validate_package_name(package_name)?;
        let version_str = version.unwrap_or("latest");
        if version_str != "latest" && !self.is_valid_semver(version_str) {
            return Err(format!("Invalid package version '{}'", version_str));
        }

        println!("Installing {} {}...", package_name, version_str);

        // Resolve "latest" through the registry index.
        let version = if version_str == "latest" {
            let resolved = self.resolve_latest(package_name)?;
            if !self.is_valid_semver(&resolved) {
                return Err(format!(
                    "Registry returned invalid semver version '{}'",
                    resolved
                ));
            }
            resolved
        } else {
            version_str.to_string()
        };

        // Check if package exists in cache
        let cache_path = self.cache_dir.join(package_name).join(&version);
        if cache_path.exists() {
            println!("Package already in cache: {}", cache_path.display());
            return Ok(());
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

        // Verify SHA-256 integrity checksum if provided by the registry
        if let Some(expected_hash) = &bundle.sha256 {
            let actual_hash = compute_bundle_sha256(&bundle.manifest, &bundle.files);
            if !expected_hash.eq_ignore_ascii_case(&actual_hash) {
                return Err(format!(
                    "SHA-256 checksum mismatch for {} {}: expected {}, computed {}",
                    package_name, version, expected_hash, actual_hash
                ));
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

        println!(
            "Installed {} {} ({} files) to {}",
            package_name,
            version,
            bundle.files.len(),
            cache_path.display()
        );
        Ok(())
    }

    /// Query the registry index to find the latest version of a package.
    fn resolve_latest(&self, package_name: &str) -> Result<String, String> {
        let url = format!("{}/packages/{}", self.registry_url, package_name);
        let (status, body) = self.http_request("GET", &url, None)?;
        if status != 200 {
            return Err(format!(
                "Package '{}' not found in registry (HTTP {})",
                package_name, status
            ));
        }
        let entry: PackageIndexEntry = serde_json::from_str(&body)
            .map_err(|e| format!("Invalid registry response: {}", e))?;
        entry
            .latest
            .or_else(|| entry.versions.last().cloned())
            .ok_or_else(|| format!("No versions available for '{}'", package_name))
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
        let parts: Vec<&str> = version.split('.').collect();
        if parts.len() != 3 {
            return false;
        }

        parts.iter().all(|part| part.parse::<u32>().is_ok())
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

    /// Perform a minimal HTTP/1.1 request against an `http://` registry.
    ///
    /// HTTPS is not supported without a TLS stack; use a local registry or a
    /// TLS-terminating reverse proxy in front of the registry.
    fn http_request(
        &self,
        method: &str,
        url: &str,
        body: Option<&[u8]>,
    ) -> Result<(u16, String), String> {
        const MAX_RESPONSE_BYTES: u64 = 16 * 1024 * 1024; // 16 MiB cap
        let (host, port, path) = parse_http_url(url)?;

        let mut stream = TcpStream::connect((host.as_str(), port))
            .map_err(|e| format!("Failed to connect to {}:{}: {}", host, port, e))?;
        let timeout = std::time::Duration::from_secs(15);
        let _ = stream.set_read_timeout(Some(timeout));
        let _ = stream.set_write_timeout(Some(timeout));

        let payload = body.unwrap_or(&[]);
        let auth_header = match std::env::var("UL_REGISTRY_TOKEN") {
            Ok(tok) if !tok.is_empty() && !tok.chars().any(|c| c == '\r' || c == '\n') => {
                format!("Authorization: Bearer {}\r\n", tok)
            }
            _ => String::new(),
        };
        let request = format!(
            "{} {} HTTP/1.1\r\nHost: {}:{}\r\n{}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            method,
            path,
            host,
            port,
            auth_header,
            payload.len()
        );

        stream
            .write_all(request.as_bytes())
            .map_err(|e| format!("Failed to send request: {}", e))?;
        if !payload.is_empty() {
            stream
                .write_all(payload)
                .map_err(|e| format!("Failed to send body: {}", e))?;
        }

        let mut response = Vec::new();
        stream
            .take(MAX_RESPONSE_BYTES + 1)
            .read_to_end(&mut response)
            .map_err(|e| format!("Failed to read response: {}", e))?;
        if response.len() as u64 > MAX_RESPONSE_BYTES {
            return Err("Registry response exceeded 16 MiB safety limit".to_string());
        }

        parse_http_response(&response)
    }

    // ========================================================================
    // ul update
    // ========================================================================

    pub fn update(&self, manifest_path: &Path) -> Result<(), String> {
        // Read ul.toml
        let manifest_content = fs::read_to_string(manifest_path)
            .map_err(|e| format!("Failed to read ul.toml: {}", e))?;

        let package: Package = toml::from_str(&manifest_content)
            .map_err(|e| format!("Failed to parse ul.toml: {}", e))?;

        println!("Updating dependencies for {}...", package.package.name);

        if package.dependencies.is_empty() {
            println!("No dependencies to update.");
            return Ok(());
        }

        for (dep_name, _dep_spec) in &package.dependencies {
            let url = format!("{}/packages/{}", self.registry_url, dep_name);
            match self.http_request("GET", &url, None) {
                Ok((200, body)) => {
                    if let Ok(entry) = serde_json::from_str::<PackageIndexEntry>(&body) {
                        let latest = entry
                            .latest
                            .clone()
                            .or_else(|| entry.versions.last().cloned())
                            .unwrap_or_else(|| "unknown".to_string());
                        println!("  {} -> latest {}", dep_name, latest);
                        // Refresh the cached copy.
                        let _ = self.install(dep_name, Some(&latest));
                    }
                }
                Ok((status, _)) => {
                    println!("  {} -> registry returned HTTP {}", dep_name, status);
                }
                Err(e) => {
                    println!("  {} -> could not check: {}", dep_name, e);
                }
            }
        }

        println!("✓ Dependency update check complete.");
        Ok(())
    }

    // ========================================================================
    // Helper Methods
    // ========================================================================

    pub fn read_manifest(&self, path: &Path) -> Result<Package, String> {
        let content = fs::read_to_string(path)
            .map_err(|e| format!("Failed to read ul.toml: {}", e))?;

        toml::from_str(&content)
            .map_err(|e| format!("Failed to parse ul.toml: {}", e))
    }
}

// ============================================================================
// Dependency Resolution
// ============================================================================

pub struct DependencyResolver {
    packages: HashMap<String, Package>,
}

impl DependencyResolver {
    pub fn new() -> Self {
        DependencyResolver {
            packages: HashMap::new(),
        }
    }

    pub fn resolve(&mut self, root_package: &Package) -> Result<Vec<String>, String> {
        let mut resolved = Vec::new();
        let mut visited = std::collections::HashSet::new();

        self.resolve_recursive(&root_package.package.name, &mut resolved, &mut visited)?;

        Ok(resolved)
    }

    fn resolve_recursive(
        &self,
        package_name: &str,
        resolved: &mut Vec<String>,
        visited: &mut std::collections::HashSet<String>,
    ) -> Result<(), String> {
        if visited.contains(package_name) {
            return Ok(());
        }

        visited.insert(package_name.to_string());

        // Get package dependencies
        if let Some(package) = self.packages.get(package_name) {
            for (dep_name, _dep_spec) in &package.dependencies {
                self.resolve_recursive(dep_name, resolved, visited)?;
            }
        }

        resolved.push(package_name.to_string());
        Ok(())
    }
}

// ============================================================================
// HTTP Helpers (minimal, std-only)
// ============================================================================

/// Parse an `http://host[:port]/path` URL into (host, port, path), rejecting CRLF/whitespace injection.
fn parse_http_url(url: &str) -> Result<(String, u16, String), String> {
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("URL contains invalid control or whitespace characters".to_string());
    }
    let rest = if let Some(r) = url.strip_prefix("http://") {
        r
    } else if url.starts_with("https://") {
        return Err(
            "HTTPS is not supported by the built-in client; use an http:// registry \
             or a TLS-terminating proxy"
                .to_string(),
        );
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
        None => (authority.to_string(), 80),
    };

    if host.is_empty() {
        return Err(format!("Missing host in URL: {}", url));
    }

    Ok((host, port, path.to_string()))
}

/// Parse a raw HTTP/1.1 response into (status_code, body).
fn parse_http_response(raw: &[u8]) -> Result<(u16, String), String> {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| "Malformed HTTP response (no header terminator)".to_string())?;

    let head = String::from_utf8_lossy(&raw[..split]);
    let body = String::from_utf8_lossy(&raw[split + 4..]).to_string();

    let status_line = head.lines().next().unwrap_or("");
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| format!("Malformed status line: {}", status_line))?;

    Ok((status, body))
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
            lib: None,
            bin: vec![],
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
            parse_http_url("http://host:9000").unwrap(),
            ("host".to_string(), 9000, "/".to_string())
        );
        assert!(parse_http_url("https://example.com").is_err());
        assert!(parse_http_url("ftp://example.com").is_err());
    }

    #[test]
    fn test_parse_http_response() {
        let raw = b"HTTP/1.1 201 Created\r\nContent-Length: 2\r\n\r\nok";
        let (status, body) = parse_http_response(raw).unwrap();
        assert_eq!(status, 201);
        assert_eq!(body, "ok");

        let notfound = b"HTTP/1.1 404 Not Found\r\n\r\n";
        let (status, body) = parse_http_response(notfound).unwrap();
        assert_eq!(status, 404);
        assert_eq!(body, "");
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
}
