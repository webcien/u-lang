//! Native plugin manifest (`ul-plugin.toml`) parsing, validation, and Android merging.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path};

const MAX_PLUGIN_NAME_LEN: usize = 128;

/// Top-level representation of a `ul-plugin.toml` manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginManifest {
    pub plugin: PluginMeta,
    #[serde(default)]
    pub bindings: PluginBindings,
    #[serde(default)]
    pub android: Option<AndroidPluginConfig>,
    #[serde(default)]
    pub ios: Option<IosPluginConfig>,
    #[serde(default)]
    pub web: Option<WebPluginConfig>,
    #[serde(default)]
    pub desktop: Option<DesktopPluginConfig>,
}

/// Core metadata identifying a plugin package and its compatibility contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginMeta {
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub api_version: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
}

/// U-Lang binding declarations exposed by the plugin.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginBindings {
    #[serde(default)]
    pub ul_entry: Option<String>,
}

/// Android platform build inputs and manifest contributions.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AndroidPluginConfig {
    #[serde(default)]
    pub min_sdk: Option<u32>,
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default)]
    pub java_sources: Vec<String>,
    #[serde(default)]
    pub kotlin_sources: Vec<String>,
    #[serde(default)]
    pub maven_deps: Vec<String>,
    #[serde(default)]
    pub proguard_rules: Vec<String>,
    #[serde(default)]
    pub manifest_snippets: Vec<String>,
}

/// iOS platform build inputs, privacy strings, and entitlements.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IosPluginConfig {
    #[serde(default)]
    pub min_ios: Option<String>,
    #[serde(default)]
    pub swift_sources: Vec<String>,
    #[serde(default)]
    pub objc_sources: Vec<String>,
    #[serde(default)]
    pub frameworks: Vec<String>,
    #[serde(default)]
    pub plist_usage_descriptions: BTreeMap<String, String>,
    #[serde(default)]
    pub entitlements: Vec<String>,
}

/// Web/PWA shim and npm dependency metadata.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebPluginConfig {
    #[serde(default)]
    pub js_shim: Option<String>,
    #[serde(default)]
    pub npm_deps: Vec<String>,
}

/// Desktop native C sources and link library declarations.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopPluginConfig {
    #[serde(default)]
    pub c_sources: Vec<String>,
    #[serde(default)]
    pub link_libs: Vec<String>,
}

/// Deterministically merged Android configuration across multiple plugins.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MergedAndroidPlugins {
    pub min_sdk: Option<u32>,
    pub permissions: Vec<String>,
    pub features: Vec<String>,
    pub java_sources: Vec<String>,
    pub kotlin_sources: Vec<String>,
    pub maven_deps: Vec<String>,
    pub proguard_rules: Vec<String>,
    pub manifest_snippets: Vec<String>,
}

impl PluginManifest {
    /// Parse and validate a `ul-plugin.toml` document from a TOML string.
    pub fn from_toml_str(s: &str) -> Result<Self, String> {
        let manifest: Self =
            toml::from_str(s).map_err(|e| format!("Failed to parse ul-plugin.toml: {e}"))?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Read, parse, and validate a `ul-plugin.toml` file from disk.
    pub fn load(path: &Path) -> Result<Self, String> {
        let content = fs::read_to_string(path)
            .map_err(|e| format!("Failed to read plugin manifest {}: {e}", path.display()))?;
        Self::from_toml_str(&content)
            .map_err(|e| format!("Invalid plugin manifest {}: {e}", path.display()))
    }

    /// Validate metadata, paths, platform identifiers, and security invariants.
    pub fn validate(&self) -> Result<(), String> {
        validate_plugin_name(&self.plugin.name)?;
        validate_semver(&self.plugin.version, "plugin.version")?;
        if let Some(ref api_version) = self.plugin.api_version {
            validate_api_version(api_version)?;
        }
        if let Some(ref desc) = self.plugin.description {
            reject_cr_or_nul("plugin.description", desc)?;
        }

        if let Some(ref ul_entry) = self.bindings.ul_entry {
            validate_relative_path("bindings.ul_entry", ul_entry)?;
        }

        if let Some(ref android) = self.android {
            validate_android_config(android)?;
        }
        if let Some(ref ios) = self.ios {
            validate_ios_config(ios)?;
        }
        if let Some(ref web) = self.web {
            validate_web_config(web)?;
        }
        if let Some(ref desktop) = self.desktop {
            validate_desktop_config(desktop)?;
        }

        Ok(())
    }
}

/// Merge Android configurations from multiple validated plugins deterministically.
///
/// Sets are deduplicated and sorted lexicographically; `min_sdk` is the maximum
/// `min_sdk` declared across all plugins that specify one.
pub fn merge_android_plugins(plugins: &[PluginManifest]) -> Result<MergedAndroidPlugins, String> {
    let mut min_sdk: Option<u32> = None;
    let mut permissions = BTreeSet::new();
    let mut features = BTreeSet::new();
    let mut java_sources = BTreeSet::new();
    let mut kotlin_sources = BTreeSet::new();
    let mut maven_deps = BTreeSet::new();
    let mut proguard_rules = BTreeSet::new();
    let mut manifest_snippets = BTreeSet::new();

    for plugin in plugins {
        plugin.validate().map_err(|e| {
            format!(
                "Cannot merge invalid plugin '{}': {e}",
                plugin.plugin.name
            )
        })?;
        let Some(ref android) = plugin.android else {
            continue;
        };

        if let Some(sdk) = android.min_sdk {
            min_sdk = Some(min_sdk.map_or(sdk, |cur| cur.max(sdk)));
        }
        permissions.extend(android.permissions.iter().cloned());
        features.extend(android.features.iter().cloned());
        java_sources.extend(android.java_sources.iter().cloned());
        kotlin_sources.extend(android.kotlin_sources.iter().cloned());
        maven_deps.extend(android.maven_deps.iter().cloned());
        proguard_rules.extend(android.proguard_rules.iter().cloned());
        manifest_snippets.extend(android.manifest_snippets.iter().cloned());
    }

    Ok(MergedAndroidPlugins {
        min_sdk,
        permissions: permissions.into_iter().collect(),
        features: features.into_iter().collect(),
        java_sources: java_sources.into_iter().collect(),
        kotlin_sources: kotlin_sources.into_iter().collect(),
        maven_deps: maven_deps.into_iter().collect(),
        proguard_rules: proguard_rules.into_iter().collect(),
        manifest_snippets: manifest_snippets.into_iter().collect(),
    })
}

fn validate_android_config(android: &AndroidPluginConfig) -> Result<(), String> {
    if let Some(sdk) = android.min_sdk {
        if sdk == 0 {
            return Err("android.min_sdk must be >= 1".to_string());
        }
    }
    for perm in &android.permissions {
        validate_android_dotted_name("android.permissions", perm)?;
    }
    for feature in &android.features {
        validate_android_dotted_name("android.features", feature)?;
    }
    for path in &android.java_sources {
        validate_relative_path("android.java_sources", path)?;
    }
    for path in &android.kotlin_sources {
        validate_relative_path("android.kotlin_sources", path)?;
    }
    for dep in &android.maven_deps {
        validate_maven_dep(dep)?;
    }
    for path in &android.proguard_rules {
        validate_relative_path("android.proguard_rules", path)?;
    }
    for snippet in &android.manifest_snippets {
        validate_manifest_snippet(snippet)?;
    }
    Ok(())
}

fn validate_ios_config(ios: &IosPluginConfig) -> Result<(), String> {
    if let Some(ref min_ios) = ios.min_ios {
        validate_numeric_dotted_version("ios.min_ios", min_ios)?;
    }
    for path in &ios.swift_sources {
        validate_relative_path("ios.swift_sources", path)?;
    }
    for path in &ios.objc_sources {
        validate_relative_path("ios.objc_sources", path)?;
    }
    for fw in &ios.frameworks {
        validate_simple_token("ios.frameworks", fw)?;
    }
    for (key, value) in &ios.plist_usage_descriptions {
        validate_plist_key(key)?;
        reject_control_chars("ios.plist_usage_descriptions", value)?;
        if value.trim().is_empty() {
            return Err(format!(
                "ios.plist_usage_descriptions['{key}'] must not be empty"
            ));
        }
    }
    for ent in &ios.entitlements {
        validate_simple_token("ios.entitlements", ent)?;
    }
    Ok(())
}

fn validate_web_config(web: &WebPluginConfig) -> Result<(), String> {
    if let Some(ref js_shim) = web.js_shim {
        validate_relative_path("web.js_shim", js_shim)?;
    }
    for dep in &web.npm_deps {
        validate_non_empty_no_ws("web.npm_deps", dep)?;
    }
    Ok(())
}

fn validate_desktop_config(desktop: &DesktopPluginConfig) -> Result<(), String> {
    for path in &desktop.c_sources {
        validate_relative_path("desktop.c_sources", path)?;
    }
    for lib in &desktop.link_libs {
        validate_simple_token("desktop.link_libs", lib)?;
    }
    Ok(())
}

fn reject_cr_or_nul(field: &str, value: &str) -> Result<(), String> {
    if value.contains('\r') || value.contains('\0') {
        return Err(format!("{field} must not contain CR or NUL characters"));
    }
    Ok(())
}

fn reject_control_chars(field: &str, value: &str) -> Result<(), String> {
    if value.chars().any(|c| c.is_control()) {
        return Err(format!(
            "{field} must not contain control characters or CRLF/LF: '{value}'"
        ));
    }
    Ok(())
}

fn validate_non_empty_no_ws(field: &str, value: &str) -> Result<(), String> {
    reject_control_chars(field, value)?;
    if value.is_empty() || value.chars().any(|c| c.is_whitespace()) {
        return Err(format!("{field} entry '{value}' must be non-empty without whitespace"));
    }
    Ok(())
}

fn validate_plugin_name(name: &str) -> Result<(), String> {
    reject_control_chars("plugin.name", name)?;
    if name.is_empty() {
        return Err("plugin.name must not be empty".to_string());
    }
    if name.len() > MAX_PLUGIN_NAME_LEN {
        return Err(format!(
            "plugin.name exceeds maximum length of {MAX_PLUGIN_NAME_LEN} characters"
        ));
    }
    let bytes = name.as_bytes();
    if !bytes[0].is_ascii_alphanumeric() {
        return Err(format!(
            "plugin.name '{name}' must start with an ASCII letter or digit"
        ));
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_')
    {
        return Err(format!(
            "plugin.name '{name}' may only contain ASCII letters, digits, '-', and '_'"
        ));
    }
    Ok(())
}

fn validate_semver(version: &str, field: &str) -> Result<(), String> {
    reject_control_chars(field, version)?;
    if version.is_empty() {
        return Err(format!("{field} must not be empty"));
    }
    let (core, _build) = match version.split_once('+') {
        Some((before, build)) => {
            if !is_valid_dotted_ident(build) {
                return Err(format!("{field} '{version}' has invalid build metadata"));
            }
            (before, Some(build))
        }
        None => (version, None),
    };
    let (numbers, _pre) = match core.split_once('-') {
        Some((before, pre)) => {
            if !is_valid_dotted_ident(pre) {
                return Err(format!("{field} '{version}' has invalid pre-release tag"));
            }
            (before, Some(pre))
        }
        None => (core, None),
    };
    let parts: Vec<&str> = numbers.split('.').collect();
    if parts.len() != 3 || parts.iter().any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit())) {
        return Err(format!(
            "{field} '{version}' must follow SemVer format MAJOR.MINOR.PATCH[-prerelease][+build]"
        ));
    }
    Ok(())
}

fn validate_api_version(version: &str) -> Result<(), String> {
    reject_control_chars("plugin.api_version", version)?;
    if version.is_empty() {
        return Err("plugin.api_version must not be empty".to_string());
    }
    let (core, _) = version.split_once('+').unwrap_or((version, ""));
    if version.contains('+') {
        let build = version.split_once('+').map(|x| x.1).unwrap_or("");
        if !is_valid_dotted_ident(build) {
            return Err(format!(
                "plugin.api_version '{version}' has invalid build metadata"
            ));
        }
    }
    let numbers = match core.split_once('-') {
        Some((before, pre)) => {
            if !is_valid_dotted_ident(pre) {
                return Err(format!(
                    "plugin.api_version '{version}' has invalid pre-release tag"
                ));
            }
            before
        }
        None => core,
    };
    let parts: Vec<&str> = numbers.split('.').collect();
    if parts.is_empty()
        || parts.len() > 3
        || parts
            .iter()
            .any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(format!(
            "plugin.api_version '{version}' must be a SemVer-like version (e.g. '1.0' or '1.0.0')"
        ));
    }
    Ok(())
}

fn validate_numeric_dotted_version(field: &str, version: &str) -> Result<(), String> {
    reject_control_chars(field, version)?;
    let parts: Vec<&str> = version.split('.').collect();
    if parts.is_empty()
        || parts.len() > 3
        || parts
            .iter()
            .any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(format!(
            "{field} '{version}' must contain 1 to 3 dot-separated numeric components"
        ));
    }
    Ok(())
}

fn is_valid_dotted_ident(s: &str) -> bool {
    !s.is_empty()
        && s.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

fn validate_relative_path(field: &str, raw: &str) -> Result<(), String> {
    reject_control_chars(field, raw)?;
    if raw.trim().is_empty() {
        return Err(format!("{field} path must not be empty"));
    }
    if raw.starts_with('/') || raw.starts_with('\\') {
        return Err(format!("{field} path '{raw}' must be relative, not absolute"));
    }
    let bytes = raw.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(format!(
            "{field} path '{raw}' must be relative, not a drive-qualified path"
        ));
    }
    for segment in raw.split(['/', '\\']) {
        if segment == ".." {
            return Err(format!(
                "{field} path '{raw}' must not contain parent-directory traversal ('..')"
            ));
        }
    }
    for comp in Path::new(raw).components() {
        if matches!(
            comp,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        ) {
            return Err(format!("{field} path '{raw}' is not a safe relative path"));
        }
    }
    Ok(())
}

fn validate_android_dotted_name(field: &str, value: &str) -> Result<(), String> {
    reject_control_chars(field, value)?;
    if value.is_empty() {
        return Err(format!("{field} entry must not be empty"));
    }
    let segments: Vec<&str> = value.split('.').collect();
    if segments.len() < 2 {
        return Err(format!(
            "{field} entry '{value}' must be a dotted Android identifier (e.g. 'android.permission.NFC')"
        ));
    }
    for seg in segments {
        let bytes = seg.as_bytes();
        if bytes.is_empty()
            || !(bytes[0].is_ascii_alphabetic() || bytes[0] == b'_')
            || !bytes
                .iter()
                .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
        {
            return Err(format!(
                "{field} entry '{value}' contains an invalid identifier segment '{seg}'"
            ));
        }
    }
    Ok(())
}

fn validate_maven_dep(dep: &str) -> Result<(), String> {
    validate_non_empty_no_ws("android.maven_deps", dep)?;
    let parts: Vec<&str> = dep.split(':').collect();
    if parts.len() < 3 || parts.len() > 4 {
        return Err(format!(
            "android.maven_deps entry '{dep}' must use group:artifact:version[:classifier] format"
        ));
    }
    for part in parts {
        if part.is_empty()
            || part.contains("..")
            || !part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'+'))
        {
            return Err(format!(
                "android.maven_deps entry '{dep}' contains an invalid coordinate segment '{part}'"
            ));
        }
    }
    Ok(())
}

fn validate_manifest_snippet(snippet: &str) -> Result<(), String> {
    reject_cr_or_nul("android.manifest_snippets", snippet)?;
    if snippet.trim().is_empty() {
        return Err("android.manifest_snippets entry must not be empty".to_string());
    }
    let upper = snippet.to_ascii_uppercase();
    if upper.contains("<!DOCTYPE") || upper.contains("<!ENTITY") {
        return Err(
            "android.manifest_snippets must not contain DOCTYPE or ENTITY declarations".to_string(),
        );
    }
    Ok(())
}

fn validate_simple_token(field: &str, value: &str) -> Result<(), String> {
    validate_non_empty_no_ws(field, value)?;
    if value.contains('/') || value.contains('\\') || value.contains("..") {
        return Err(format!(
            "{field} entry '{value}' must not contain path separators or '..'"
        ));
    }
    if !value
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'+'))
    {
        return Err(format!(
            "{field} entry '{value}' contains unsupported characters"
        ));
    }
    Ok(())
}

fn validate_plist_key(key: &str) -> Result<(), String> {
    validate_non_empty_no_ws("ios.plist_usage_descriptions key", key)?;
    if !key
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(format!(
            "ios.plist_usage_descriptions key '{key}' contains unsupported characters"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    const FULL_MANIFEST: &str = r#"
[plugin]
name = "ul-mobile-nfc"
version = "1.2.3-rc.1+build.42"
api_version = "1.0"
description = "NFC NDEF and IsoDep/NfcA bridge plugin"

[bindings]
ul_entry = "src/nfc.ul"

[android]
min_sdk = 26
permissions = ["android.permission.NFC"]
features = ["android.hardware.nfc"]
java_sources = ["android/NfcPlugin.java"]
kotlin_sources = ["android/NfcHelper.kt"]
maven_deps = ["androidx.annotation:annotation:1.8.2"]
proguard_rules = ["android/consumer-rules.pro"]
manifest_snippets = ['<meta-data android:name="ul.nfc" android:value="enabled" />']

[ios]
min_ios = "15.0"
swift_sources = ["ios/NfcPlugin.swift"]
objc_sources = ["ios/NfcShim.m"]
frameworks = ["CoreNFC"]
entitlements = ["com.apple.developer.nfc.readersession.formats"]

[ios.plist_usage_descriptions]
NFCReaderUsageDescription = "Scan and write NFC tags."

[web]
js_shim = "web/nfc_shim.js"
npm_deps = ["@noble/hashes@1.4.0"]

[desktop]
c_sources = ["desktop/nfc_pcsc.c"]
link_libs = ["pcsclite"]
"#;

    #[test]
    fn valid_multiplatform_manifest_parses() {
        let m = PluginManifest::from_toml_str(FULL_MANIFEST).expect("valid manifest");
        assert_eq!(m.plugin.name, "ul-mobile-nfc");
        assert_eq!(m.plugin.version, "1.2.3-rc.1+build.42");
        assert_eq!(m.plugin.api_version.as_deref(), Some("1.0"));
        assert_eq!(m.bindings.ul_entry.as_deref(), Some("src/nfc.ul"));

        let android = m.android.as_ref().expect("android config");
        assert_eq!(android.min_sdk, Some(26));
        assert_eq!(android.permissions, vec!["android.permission.NFC"]);
        assert_eq!(android.features, vec!["android.hardware.nfc"]);
        assert_eq!(android.java_sources, vec!["android/NfcPlugin.java"]);
        assert_eq!(android.kotlin_sources, vec!["android/NfcHelper.kt"]);
        assert_eq!(android.maven_deps, vec!["androidx.annotation:annotation:1.8.2"]);
        assert_eq!(android.proguard_rules, vec!["android/consumer-rules.pro"]);
        assert_eq!(android.manifest_snippets.len(), 1);

        let ios = m.ios.as_ref().expect("ios config");
        assert_eq!(ios.min_ios.as_deref(), Some("15.0"));
        assert_eq!(ios.swift_sources, vec!["ios/NfcPlugin.swift"]);
        assert_eq!(ios.objc_sources, vec!["ios/NfcShim.m"]);
        assert_eq!(ios.frameworks, vec!["CoreNFC"]);
        assert_eq!(
            ios.plist_usage_descriptions
                .get("NFCReaderUsageDescription")
                .map(String::as_str),
            Some("Scan and write NFC tags.")
        );
        assert_eq!(
            ios.entitlements,
            vec!["com.apple.developer.nfc.readersession.formats"]
        );

        let web = m.web.as_ref().expect("web config");
        assert_eq!(web.js_shim.as_deref(), Some("web/nfc_shim.js"));
        assert_eq!(web.npm_deps, vec!["@noble/hashes@1.4.0"]);

        let desktop = m.desktop.as_ref().expect("desktop config");
        assert_eq!(desktop.c_sources, vec!["desktop/nfc_pcsc.c"]);
        assert_eq!(desktop.link_libs, vec!["pcsclite"]);
    }

    #[test]
    fn minimal_manifest_parses_with_defaults() {
        let m = PluginManifest::from_toml_str(
            r#"
[plugin]
name = "minimal_plugin"
version = "0.1.0"
"#,
        )
        .expect("minimal manifest");
        assert_eq!(m.bindings.ul_entry, None);
        assert!(m.android.is_none());
        assert!(m.ios.is_none());
        assert!(m.web.is_none());
        assert!(m.desktop.is_none());
    }

    #[test]
    fn rejects_invalid_plugin_names() {
        let bad_names = [
            "",
            "   ",
            "-leading-dash",
            "bad/slash",
            "bad\\backslash",
            "bad..dots",
            "bad name",
            "bad\r\nname",
            "bad\nname",
            "bad\0name",
        ];
        for name in bad_names {
            let mut m = PluginManifest::from_toml_str(
                r#"
[plugin]
name = "ok"
version = "1.0.0"
"#,
            )
            .unwrap();
            m.plugin.name = name.to_string();
            assert!(
                m.validate().is_err(),
                "expected plugin name {name:?} to be rejected"
            );
        }
    }

    #[test]
    fn rejects_invalid_versions() {
        for ver in ["", "1", "1.2", "v1.2.3", "1.2.3\r\n", "1..3", "1.2.3-"] {
            let mut m = PluginManifest::from_toml_str(
                r#"
[plugin]
name = "ok"
version = "1.0.0"
"#,
            )
            .unwrap();
            m.plugin.version = ver.to_string();
            assert!(
                m.validate().is_err(),
                "expected version {ver:?} to be rejected"
            );
        }
    }

    #[test]
    fn rejects_path_traversal_absolute_and_crlf_paths() {
        let bad_paths = [
            "",
            "   ",
            "../secret.java",
            "android/../../evil.kt",
            "/etc/passwd",
            "\\windows\\system32\\a.c",
            "C:\\Windows\\a.c",
            "C:/Windows/a.c",
            "src/a.ul\r\n",
            "src/a.ul\nfoo",
            "src/a.ul\0foo",
        ];
        for bad in bad_paths {
            assert!(
                validate_relative_path("test.path", bad).is_err(),
                "expected path {bad:?} to be rejected"
            );
        }

        let toml_traversal = r#"
[plugin]
name = "evil"
version = "1.0.0"

[bindings]
ul_entry = "../outside.ul"
"#;
        assert!(PluginManifest::from_toml_str(toml_traversal).is_err());

        let toml_android_abs = r#"
[plugin]
name = "evil"
version = "1.0.0"

[android]
java_sources = ["/abs/Evil.java"]
"#;
        assert!(PluginManifest::from_toml_str(toml_android_abs).is_err());
    }

    #[test]
    fn rejects_invalid_android_permissions_features_and_deps() {
        let bad_names = [
            "",
            "NFC",
            "android..permission.NFC",
            "android.permission.NFC evil",
            "android.permission.NFC\r\n<uses-permission/>",
            "123.permission.NFC",
            "android.permission.",
        ];
        for name in bad_names {
            assert!(
                validate_android_dotted_name("android.permissions", name).is_err(),
                "expected Android name {name:?} to be rejected"
            );
        }

        let bad_sdk = r#"
[plugin]
name = "bad-sdk"
version = "1.0.0"

[android]
min_sdk = 0
"#;
        assert!(PluginManifest::from_toml_str(bad_sdk).is_err());

        let bad_maven = r#"
[plugin]
name = "bad-maven"
version = "1.0.0"

[android]
maven_deps = ["androidx.core:core"]
"#;
        assert!(PluginManifest::from_toml_str(bad_maven).is_err());

        let bad_snippet_crlf = PluginManifest {
            plugin: PluginMeta {
                name: "bad-snippet".to_string(),
                version: "1.0.0".to_string(),
                api_version: None,
                description: None,
            },
            bindings: PluginBindings::default(),
            android: Some(AndroidPluginConfig {
                manifest_snippets: vec!["<meta-data />\r\n<evil />".to_string()],
                ..Default::default()
            }),
            ios: None,
            web: None,
            desktop: None,
        };
        assert!(bad_snippet_crlf.validate().is_err());

        let bad_snippet_xxe = r#"
[plugin]
name = "bad-xxe"
version = "1.0.0"

[android]
manifest_snippets = ['<!DOCTYPE manifest [<!ENTITY xxe "bad">]>']
"#;
        assert!(PluginManifest::from_toml_str(bad_snippet_xxe).is_err());
    }

    #[test]
    fn merge_android_plugins_deduplicates_sorts_and_takes_max_min_sdk() {
        let p1 = PluginManifest::from_toml_str(
            r#"
[plugin]
name = "plugin-b"
version = "1.0.0"

[android]
min_sdk = 23
permissions = [
    "android.permission.NFC",
    "android.permission.INTERNET",
]
features = ["android.hardware.nfc"]
java_sources = ["java/B.java", "java/Shared.java"]
kotlin_sources = ["kt/B.kt"]
maven_deps = ["com.squareup.okhttp3:okhttp:4.12.0"]
proguard_rules = ["proguard/b.pro"]
manifest_snippets = ['<meta-data android:name="b" android:value="1" />']
"#,
        )
        .unwrap();

        let p2 = PluginManifest::from_toml_str(
            r#"
[plugin]
name = "plugin-web-only"
version = "1.0.0"

[web]
js_shim = "web/shim.js"
"#,
        )
        .unwrap();

        let p3 = PluginManifest::from_toml_str(
            r#"
[plugin]
name = "plugin-a"
version = "2.0.0"

[android]
min_sdk = 26
permissions = [
    "android.permission.USE_BIOMETRIC",
    "android.permission.INTERNET",
]
features = [
    "android.hardware.nfc",
    "android.hardware.biometrics",
]
java_sources = ["java/Shared.java", "java/A.java"]
kotlin_sources = ["kt/A.kt", "kt/B.kt"]
maven_deps = [
    "androidx.biometric:biometric:1.1.0",
    "com.squareup.okhttp3:okhttp:4.12.0",
]
proguard_rules = ["proguard/a.pro", "proguard/b.pro"]
manifest_snippets = [
    '<meta-data android:name="a" android:value="1" />',
    '<meta-data android:name="b" android:value="1" />',
]
"#,
        )
        .unwrap();

        let merged = merge_android_plugins(&[p1, p2, p3]).expect("merge succeeds");
        assert_eq!(merged.min_sdk, Some(26));
        assert_eq!(
            merged.permissions,
            vec![
                "android.permission.INTERNET",
                "android.permission.NFC",
                "android.permission.USE_BIOMETRIC",
            ]
        );
        assert_eq!(
            merged.features,
            vec!["android.hardware.biometrics", "android.hardware.nfc"]
        );
        assert_eq!(
            merged.java_sources,
            vec!["java/A.java", "java/B.java", "java/Shared.java"]
        );
        assert_eq!(merged.kotlin_sources, vec!["kt/A.kt", "kt/B.kt"]);
        assert_eq!(
            merged.maven_deps,
            vec![
                "androidx.biometric:biometric:1.1.0",
                "com.squareup.okhttp3:okhttp:4.12.0",
            ]
        );
        assert_eq!(merged.proguard_rules, vec!["proguard/a.pro", "proguard/b.pro"]);
        assert_eq!(
            merged.manifest_snippets,
            vec![
                r#"<meta-data android:name="a" android:value="1" />"#,
                r#"<meta-data android:name="b" android:value="1" />"#,
            ]
        );
    }

    #[test]
    fn merge_android_plugins_empty_and_invalid() {
        let empty = merge_android_plugins(&[]).expect("empty merge");
        assert_eq!(empty, MergedAndroidPlugins::default());

        let invalid = PluginManifest {
            plugin: PluginMeta {
                name: "ok".to_string(),
                version: "1.0.0".to_string(),
                api_version: None,
                description: None,
            },
            bindings: PluginBindings::default(),
            android: Some(AndroidPluginConfig {
                permissions: vec!["not-dotted".to_string()],
                ..Default::default()
            }),
            ios: None,
            web: None,
            desktop: None,
        };
        assert!(merge_android_plugins(&[invalid]).is_err());
    }

    #[test]
    fn load_reads_file_and_reports_missing_file() {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("ul_plugin_test_{stamp}.toml"));
        fs::write(&path, FULL_MANIFEST).expect("write temp manifest");

        let loaded = PluginManifest::load(&path).expect("load temp manifest");
        assert_eq!(loaded.plugin.name, "ul-mobile-nfc");
        let _ = fs::remove_file(&path);

        let missing = PluginManifest::load(&path);
        assert!(missing.is_err());
    }
}
