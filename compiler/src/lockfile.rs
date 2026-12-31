// lockfile.rs — Reproducible Lockfile (`ul.lock`) for U Language
// MIT License — Copyright (c) 2025 Webcien and U contributors
//
// Handles reading, writing, deterministic serialization, and SHA-256 integrity
// verification of `ul.lock` files.

use crate::ed25519;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

/// Current `ul.lock` schema version.
pub const LOCKFILE_VERSION: u32 = 1;

/// Default filename for U Language lockfiles.
pub const LOCKFILE_NAME: &str = "ul.lock";

fn default_lockfile_version() -> u32 {
    LOCKFILE_VERSION
}

/// Top-level `ul.lock` document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lockfile {
    #[serde(default = "default_lockfile_version")]
    pub version: u32,
    #[serde(
        default,
        rename = "package",
        alias = "packages",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub packages: Vec<LockedPackage>,
}

/// A single pinned package entry inside `ul.lock`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockedPackage {
    pub name: String,
    pub version: String,
    pub source: String,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub yanked: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_at: Option<String>,
}

impl LockedPackage {
    /// Returns `true` if this locked package entry is marked as yanked.
    pub fn is_yanked(&self) -> bool {
        self.yanked.unwrap_or(false)
    }
}

/// Validate the format of a lockfile package signature string.
///
/// Accepted schemes:
/// - `ed25519:<hex>` where `<hex>` is an even-length ASCII hex string of at least 128 chars (64 bytes).
/// - `sigstore:<ref>` where `<ref>` is non-empty.
/// - `sha256-minisign:<ref>` where `<ref>` is non-empty.
///
/// Rejects empty strings, whitespace, control characters (including CRLF), and unknown schemes.
pub fn validate_signature_format(sig: &str) -> Result<(), String> {
    if sig.is_empty() {
        return Err("signature must not be empty".to_string());
    }
    if sig.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("signature contains invalid control or whitespace characters".to_string());
    }
    if let Some(hex) = sig.strip_prefix("ed25519:") {
        if hex.len() < 128 || hex.len() % 2 != 0 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(
                "ed25519 signature must contain an even number of ASCII hex digits (>= 128 chars / 64 bytes)"
                    .to_string(),
            );
        }
        return Ok(());
    }
    if let Some(reference) = sig.strip_prefix("sigstore:") {
        if reference.is_empty() {
            return Err("sigstore signature reference must not be empty".to_string());
        }
        return Ok(());
    }
    if let Some(payload) = sig.strip_prefix("sha256-minisign:") {
        if payload.is_empty() {
            return Err("sha256-minisign signature payload must not be empty".to_string());
        }
        return Ok(());
    }
    Err(format!(
        "unsupported signature scheme in '{}' (expected 'ed25519:', 'sigstore:', or 'sha256-minisign:')",
        sig
    ))
}

/// Validate and decode an Ed25519 public key string (`ed25519:<64-hex>` or bare `<64-hex>`).
pub fn validate_public_key_format(pk: &str) -> Result<[u8; 32], String> {
    if pk.is_empty() {
        return Err("public key must not be empty".to_string());
    }
    if pk.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("public key contains invalid control or whitespace characters".to_string());
    }
    let hex = pk.strip_prefix("ed25519:").unwrap_or(pk);
    ed25519::decode_hex_fixed::<32>(hex)
        .map_err(|e| format!("invalid ed25519 public key '{}': {}", pk, e))
}

/// Strictly parse an Ed25519 signature string (`ed25519:` + 128 ASCII hex chars / 64 bytes).
pub fn parse_ed25519_signature(sig: &str) -> Result<[u8; 64], String> {
    if sig.is_empty() {
        return Err("ed25519 signature must not be empty".to_string());
    }
    if sig.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("ed25519 signature contains invalid control or whitespace characters".to_string());
    }
    let hex = sig
        .strip_prefix("ed25519:")
        .ok_or_else(|| format!("expected 'ed25519:' signature prefix, got '{}'", sig))?;
    ed25519::decode_hex_fixed::<64>(hex)
        .map_err(|e| format!("invalid ed25519 signature: {}", e))
}

/// Canonical domain-separated bytes signed for a [`LockedPackage`].
pub fn signature_payload(pkg: &LockedPackage) -> Vec<u8> {
    format!("ul-pkg-sha256:{}", pkg.sha256.to_ascii_lowercase()).into_bytes()
}

/// Cryptographically verify a [`LockedPackage`]'s Ed25519 signature.
///
/// - Returns `Ok(false)` if the package has no signature or uses a non-Ed25519 scheme.
/// - Returns `Ok(true)` if the Ed25519 signature verifies against the embedded `public_key`
///   (which must also be in `trusted_keys` when `trusted_keys` is non-empty) or against one
///   of `trusted_keys`.
/// - Returns `Err(_)` on malformed signature/key encoding, untrusted embedded key, missing
///   key material, or failed cryptographic verification.
pub fn verify_package_ed25519(
    pkg: &LockedPackage,
    trusted_keys: &[[u8; 32]],
) -> Result<bool, String> {
    let Some(sig_str) = pkg.signature.as_deref() else {
        return Ok(false);
    };
    if !sig_str.starts_with("ed25519:") {
        validate_signature_format(sig_str)?;
        return Ok(false);
    }

    let sig = parse_ed25519_signature(sig_str)?;
    let payload = signature_payload(pkg);

    if let Some(pk_str) = pkg.public_key.as_deref() {
        let pk = validate_public_key_format(pk_str)?;
        if !trusted_keys.is_empty() && !trusted_keys.contains(&pk) {
            return Err(format!(
                "Locked package '{} {}' is signed by an untrusted public key",
                pkg.name, pkg.version
            ));
        }
        if !ed25519::verify(&pk, &payload, &sig) {
            return Err(format!(
                "Ed25519 signature verification failed for locked package '{} {}'",
                pkg.name, pkg.version
            ));
        }
        return Ok(true);
    }

    if trusted_keys.is_empty() {
        return Err(format!(
            "Locked package '{} {}' has an Ed25519 signature but no public_key or trusted keyring",
            pkg.name, pkg.version
        ));
    }

    if trusted_keys
        .iter()
        .any(|pk| ed25519::verify(pk, &payload, &sig))
    {
        return Ok(true);
    }

    Err(format!(
        "Ed25519 signature verification failed for locked package '{} {}' against trusted keyring",
        pkg.name, pkg.version
    ))
}

impl Default for Lockfile {
    fn default() -> Self {
        Self::new()
    }
}

impl Lockfile {
    /// Create an empty lockfile using [`LOCKFILE_VERSION`].
    pub fn new() -> Self {
        Lockfile {
            version: LOCKFILE_VERSION,
            packages: Vec::new(),
        }
    }

    /// Insert or update a locked package entry identified by `(name, version)`.
    pub fn upsert_package(&mut self, pkg: LockedPackage) {
        if let Some(existing) = self
            .packages
            .iter_mut()
            .find(|p| p.name == pkg.name && p.version == pkg.version)
        {
            *existing = pkg;
        } else {
            self.packages.push(pkg);
        }
    }

    /// Look up a locked package entry by exact `name` and `version`.
    pub fn find_package(&self, name: &str, version: &str) -> Option<&LockedPackage> {
        self.packages
            .iter()
            .find(|p| p.name == name && p.version == version)
    }

    /// Serialize this lockfile to deterministic TOML text.
    ///
    /// Packages are sorted by `(name, version)` and each package's `dependencies`
    /// list is sorted lexicographically so `ul.lock` diffs are reproducible.
    pub fn to_toml_string(&self) -> Result<String, String> {
        let mut canonical = self.clone();
        for pkg in &mut canonical.packages {
            pkg.dependencies.sort();
        }
        canonical
            .packages
            .sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.version.cmp(&b.version)));

        let body = toml::to_string_pretty(&canonical)
            .map_err(|e| format!("Failed to serialize lockfile: {}", e))?;

        Ok(format!(
            "# This file is automatically @generated by U Language (`ul`).\n\
             # It is not intended for manual editing.\n\n{}",
            body
        ))
    }

    /// Parse a lockfile from TOML text.
    pub fn from_toml_str(content: &str) -> Result<Self, String> {
        let lockfile: Lockfile = toml::from_str(content)
            .map_err(|e| format!("Failed to parse lockfile: {}", e))?;
        if lockfile.version == 0 || lockfile.version > LOCKFILE_VERSION {
            return Err(format!(
                "Unsupported lockfile version {} (supported: 1..={})",
                lockfile.version, LOCKFILE_VERSION
            ));
        }
        Ok(lockfile)
    }

    /// Read and parse a lockfile from disk.
    pub fn read_from(path: &Path) -> Result<Self, String> {
        let content = fs::read_to_string(path)
            .map_err(|e| format!("Failed to read lockfile '{}': {}", path.display(), e))?;
        Self::from_toml_str(&content)
    }

    /// Serialize and write this lockfile to disk deterministically.
    pub fn write_to(&self, path: &Path) -> Result<(), String> {
        let serialized = self.to_toml_string()?;
        fs::write(path, serialized)
            .map_err(|e| format!("Failed to write lockfile '{}': {}", path.display(), e))
    }

    /// Verify that `(name, version)` exists in the lockfile and that its recorded
    /// SHA-256 digest matches `actual_sha256` (case-insensitive hex comparison).
    pub fn verify_package(
        &self,
        name: &str,
        version: &str,
        actual_sha256: &str,
    ) -> Result<(), String> {
        let entry = self.find_package(name, version).ok_or_else(|| {
            format!("Package '{} {}' not found in lockfile", name, version)
        })?;

        if entry.sha256.is_empty() {
            return Err(format!(
                "Locked package '{} {}' is missing a SHA-256 checksum",
                name, version
            ));
        }

        if !entry.sha256.eq_ignore_ascii_case(actual_sha256) {
            return Err(format!(
                "SHA-256 checksum mismatch for {} {}: expected {}, got {}",
                name, version, entry.sha256, actual_sha256
            ));
        }

        Ok(())
    }
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_sha(fill: char) -> String {
        std::iter::repeat(fill).take(64).collect()
    }

    #[test]
    fn test_deterministic_sorting_and_round_trip() {
        let lock_a = Lockfile {
            version: LOCKFILE_VERSION,
            packages: vec![
                LockedPackage {
                    name: "zebra".to_string(),
                    version: "2.0.0".to_string(),
                    source: "registry+https://packages.u-lang.dev/api/v1".to_string(),
                    sha256: sample_sha('c'),
                    dependencies: vec!["alpha 1.0.0".to_string(), "alpha 0.9.0".to_string()],
                    signature: None,
                    public_key: None,
                    yanked: None,
                    published_at: None,
                },
                LockedPackage {
                    name: "alpha".to_string(),
                    version: "1.0.0".to_string(),
                    source: "registry+https://packages.u-lang.dev/api/v1".to_string(),
                    sha256: sample_sha('b'),
                    dependencies: vec![],
                    signature: None,
                    public_key: None,
                    yanked: None,
                    published_at: None,
                },
                LockedPackage {
                    name: "alpha".to_string(),
                    version: "0.9.0".to_string(),
                    source: "registry+https://packages.u-lang.dev/api/v1".to_string(),
                    sha256: sample_sha('a'),
                    dependencies: vec![],
                    signature: None,
                    public_key: None,
                    yanked: None,
                    published_at: None,
                },
            ],
        };

        // Construct the exact same logical lockfile in a different insertion order.
        let lock_b = Lockfile {
            version: LOCKFILE_VERSION,
            packages: vec![
                lock_a.packages[2].clone(),
                lock_a.packages[0].clone(),
                lock_a.packages[1].clone(),
            ],
        };

        let toml_a = lock_a.to_toml_string().expect("serialize lock_a");
        let toml_b = lock_b.to_toml_string().expect("serialize lock_b");
        assert_eq!(toml_a, toml_b, "lockfile serialization must be deterministic");

        // Round-trip deserialize and verify canonical ordering.
        let parsed = Lockfile::from_toml_str(&toml_a).expect("parse serialized lockfile");
        assert_eq!(parsed.version, LOCKFILE_VERSION);
        assert_eq!(parsed.packages.len(), 3);
        assert_eq!(
            (parsed.packages[0].name.as_str(), parsed.packages[0].version.as_str()),
            ("alpha", "0.9.0")
        );
        assert_eq!(
            (parsed.packages[1].name.as_str(), parsed.packages[1].version.as_str()),
            ("alpha", "1.0.0")
        );
        assert_eq!(
            (parsed.packages[2].name.as_str(), parsed.packages[2].version.as_str()),
            ("zebra", "2.0.0")
        );
        assert_eq!(
            parsed.packages[2].dependencies,
            vec!["alpha 0.9.0".to_string(), "alpha 1.0.0".to_string()]
        );

        // Re-serializing the parsed lockfile yields identical bytes.
        assert_eq!(parsed.to_toml_string().unwrap(), toml_a);
    }

    #[test]
    fn test_checksum_verification_and_missing_entry() {
        let mut lock = Lockfile::new();
        let expected_hash = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        lock.upsert_package(LockedPackage {
            name: "u-std".to_string(),
            version: "1.0.0".to_string(),
            source: "registry+https://packages.u-lang.dev/api/v1".to_string(),
            sha256: expected_hash.to_string(),
            dependencies: vec![],
            signature: None,
            public_key: None,
            yanked: None,
            published_at: None,
        });

        // Exact match and case-insensitive match succeed.
        assert!(lock.verify_package("u-std", "1.0.0", expected_hash).is_ok());
        assert!(lock
            .verify_package("u-std", "1.0.0", &expected_hash.to_uppercase())
            .is_ok());

        // Checksum mismatch is rejected with an informative error.
        let mismatch = lock
            .verify_package("u-std", "1.0.0", &sample_sha('0'))
            .expect_err("mismatched checksum must fail");
        assert!(
            mismatch.contains("checksum mismatch"),
            "unexpected error: {}",
            mismatch
        );

        // Missing package or wrong version is rejected.
        let missing_pkg = lock
            .verify_package("nonexistent", "1.0.0", expected_hash)
            .expect_err("missing package must fail");
        assert!(
            missing_pkg.contains("not found in lockfile"),
            "unexpected error: {}",
            missing_pkg
        );

        let missing_ver = lock
            .verify_package("u-std", "2.0.0", expected_hash)
            .expect_err("wrong version must fail");
        assert!(
            missing_ver.contains("not found in lockfile"),
            "unexpected error: {}",
            missing_ver
        );
    }

    #[test]
    fn test_read_and_write_file_round_trip() {
        let mut lock = Lockfile::new();
        lock.upsert_package(LockedPackage {
            name: "u-actor".to_string(),
            version: "1.1.0".to_string(),
            source: "registry+https://packages.u-lang.dev/api/v1".to_string(),
            sha256: sample_sha('f'),
            dependencies: vec!["u-std 1.0.0".to_string()],
            signature: None,
            public_key: None,
            yanked: None,
            published_at: None,
        });

        let tmp_path = std::env::temp_dir().join(format!(
            "u_lang_lockfile_test_{}.lock",
            std::process::id()
        ));
        lock.write_to(&tmp_path).expect("write lockfile");
        let loaded = Lockfile::read_from(&tmp_path).expect("read lockfile");
        let _ = fs::remove_file(&tmp_path);

        assert_eq!(loaded, lock);
    }

    #[test]
    fn test_provenance_fields_round_trip_and_omission_when_none() {
        let sig = format!("ed25519:{}", "ab".repeat(64));
        let mut lock = Lockfile::new();
        lock.upsert_package(LockedPackage {
            name: "signed-pkg".to_string(),
            version: "1.0.0".to_string(),
            source: "registry+https://packages.u-lang.dev/api/v1".to_string(),
            sha256: sample_sha('d'),
            dependencies: vec![],
            signature: Some(sig.clone()),
            public_key: None,
            yanked: Some(true),
            published_at: Some("2026-04-01T12:00:00Z".to_string()),
        });

        let toml_signed = lock.to_toml_string().expect("serialize signed lockfile");
        assert!(toml_signed.contains(&format!("signature = \"{}\"", sig)));
        assert!(toml_signed.contains("yanked = true"));
        assert!(toml_signed.contains("published_at = \"2026-04-01T12:00:00Z\""));

        let parsed = Lockfile::from_toml_str(&toml_signed).expect("parse signed lockfile");
        assert_eq!(parsed, lock);
        let entry = parsed.find_package("signed-pkg", "1.0.0").unwrap();
        assert_eq!(entry.signature.as_deref(), Some(sig.as_str()));
        assert_eq!(entry.yanked, Some(true));
        assert!(entry.is_yanked());
        assert_eq!(entry.published_at.as_deref(), Some("2026-04-01T12:00:00Z"));

        let mut unsigned = Lockfile::new();
        unsigned.upsert_package(LockedPackage {
            name: "plain-pkg".to_string(),
            version: "0.2.0".to_string(),
            source: "registry+https://packages.u-lang.dev/api/v1".to_string(),
            sha256: sample_sha('e'),
            dependencies: vec![],
            signature: None,
            public_key: None,
            yanked: None,
            published_at: None,
        });
        let toml_plain = unsigned.to_toml_string().expect("serialize unsigned lockfile");
        assert!(!toml_plain.contains("signature"));
        assert!(!toml_plain.contains("yanked"));
        assert!(!toml_plain.contains("published_at"));
        let parsed_plain = Lockfile::from_toml_str(&toml_plain).unwrap();
        assert!(!parsed_plain.find_package("plain-pkg", "0.2.0").unwrap().is_yanked());
    }

    #[test]
    fn test_legacy_lockfile_without_provenance_fields_parses() {
        let legacy = format!(
            "version = 1\n\n[[package]]\nname = \"legacy-pkg\"\nversion = \"1.0.0\"\nsource = \"registry+https://packages.u-lang.dev/api/v1\"\nsha256 = \"{}\"\n",
            sample_sha('1')
        );
        let parsed = Lockfile::from_toml_str(&legacy).expect("legacy lockfile must parse");
        let entry = parsed
            .find_package("legacy-pkg", "1.0.0")
            .expect("legacy package present");
        assert_eq!(entry.signature, None);
        assert_eq!(entry.yanked, None);
        assert_eq!(entry.published_at, None);
        assert!(!entry.is_yanked());

        let reserialized = parsed.to_toml_string().expect("re-serialize legacy lockfile");
        assert!(!reserialized.contains("signature"));
        assert!(!reserialized.contains("yanked"));
        assert!(!reserialized.contains("published_at"));
    }

    #[test]
    fn test_validate_signature_format() {
        let valid_ed25519 = format!("ed25519:{}", "a1".repeat(64));
        let valid_ed25519_upper = format!("ed25519:{}", "AB".repeat(64));
        let valid_ed25519_longer = format!("ed25519:{}", "0f".repeat(65));
        assert!(validate_signature_format(&valid_ed25519).is_ok());
        assert!(validate_signature_format(&valid_ed25519_upper).is_ok());
        assert!(validate_signature_format(&valid_ed25519_longer).is_ok());
        assert!(validate_signature_format("sigstore:https://rekor.sigstore.dev/api/v1/log/entries/abc123").is_ok());
        assert!(validate_signature_format("sha256-minisign:RWR0abcdef").is_ok());

        assert!(validate_signature_format("").is_err());
        assert!(validate_signature_format("ed25519:").is_err());
        assert!(validate_signature_format("ed25519:short").is_err());
        assert!(validate_signature_format(&format!("ed25519:{}", "a".repeat(129))).is_err());
        assert!(validate_signature_format(&format!("ed25519:{}g", "a".repeat(127))).is_err());
        assert!(validate_signature_format("sigstore:").is_err());
        assert!(validate_signature_format("sha256-minisign:").is_err());
        assert!(validate_signature_format("unknown:abc").is_err());
        assert!(validate_signature_format("no-colon-scheme").is_err());
        assert!(validate_signature_format(&format!("{}\r\n", valid_ed25519)).is_err());
        assert!(validate_signature_format(&format!("{} ", valid_ed25519)).is_err());
        assert!(validate_signature_format("sigstore:bad ref").is_err());
        assert!(validate_signature_format("sigstore:bad\nref").is_err());
    }
}
