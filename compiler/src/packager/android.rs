//! Android APK packaging, signing, keystore management, and ADB deployment.

use super::doctor;
use crate::ai_assistant::sanitize_child_command;
use std::collections::{BTreeMap, HashSet};
use std::env;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::str::FromStr;

const DEFAULT_DEBUG_DNAME: &str = "CN=U-Lang Debug,O=U-Lang,C=US";

#[derive(Debug, Clone)]
pub struct AndroidPackageConfig {
    pub app_dir: PathBuf,
    pub out_apk: PathBuf,
    pub keystore: PathBuf,
    pub key_alias: String,
    pub store_pass: String,
    pub key_pass: Option<String>,
    pub package_id: Option<String>,
    pub auto_create_debug_keystore: bool,
}

#[derive(Debug, Clone)]
pub struct AndroidAabResult {
    pub aab_path: Option<PathBuf>,
    pub staging_dir: PathBuf,
    pub signed: bool,
    pub notes: Vec<String>,
}

/// Optional automatic `.ul` build mode for Android packaging helpers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AndroidUlMode {
    #[default]
    None,
    Wasm,
    NativeSo,
}

impl AndroidUlMode {
    /// Parse an Android U-Lang build mode (`none`, `wasm`, or `native-so`, case-insensitive).
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "none" => Ok(Self::None),
            "wasm" => Ok(Self::Wasm),
            "native-so" => Ok(Self::NativeSo),
            other => Err(format!(
                "Invalid Android U-Lang mode '{other}'. Expected one of: none, wasm, native-so"
            )),
        }
    }
}

impl FromStr for AndroidUlMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

/// Options for single-command Android build orchestration (`.ul` compilation,
/// plugin manifest loading/staging, and non-destructive manifest merging).
#[derive(Debug, Clone, Default)]
pub struct AndroidBuildOptions {
    pub ul_mode: AndroidUlMode,
    pub entry_ul: Option<PathBuf>,
    pub wasm_out: Option<PathBuf>,
    pub heap_bytes: Option<usize>,
    pub abis: Vec<String>,
    pub min_sdk: u32,
    pub release: bool,
    pub permissions: Vec<String>,
    pub features: Vec<String>,
    pub plugin_paths: Vec<PathBuf>,
}

/// Summary returned by orchestrated Android APK/AAB packaging.
#[derive(Debug, Clone)]
pub struct AndroidOrchestrationSummary {
    pub artifact_path: Option<PathBuf>,
    pub staging_dir: Option<PathBuf>,
    pub signed: bool,
    pub plugins_loaded: Vec<String>,
    pub permissions_merged: usize,
    pub java_sources_staged: usize,
    pub wasm_output: Option<PathBuf>,
    pub native_sos: Vec<PathBuf>,
    pub notes: Vec<String>,
}

fn require_java_bin() -> Result<(PathBuf, PathBuf), String> {
    let java_bin = doctor::find_java_bin().ok_or_else(|| {
        "Java JDK not found. Set JAVA_HOME or install Android Studio JBR.".to_string()
    })?;
    let java_home = java_bin
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| java_bin.clone());
    Ok((java_home, java_bin))
}

fn require_android_toolchain() -> Result<(PathBuf, PathBuf), String> {
    let sdk = doctor::find_android_sdk().ok_or_else(|| {
        "Android SDK not found. Set ANDROID_HOME or ANDROID_SDK_ROOT.".to_string()
    })?;
    let (_, build_tools) = doctor::latest_version_dir(&sdk.join("build-tools"))
        .ok_or_else(|| format!("No Android build-tools found under {}", sdk.join("build-tools").display()))?;
    let (_, platform_dir) = doctor::latest_version_dir(&sdk.join("platforms"))
        .filter(|(_, p)| p.join("android.jar").is_file())
        .ok_or_else(|| format!("No Android platform android.jar found under {}", sdk.join("platforms").display()))?;
    let android_jar = platform_dir.join("android.jar");
    Ok((build_tools, android_jar))
}

fn scrub_secret(text: &str, secret: &str) -> String {
    if secret.is_empty() {
        text.to_string()
    } else {
        text.replace(secret, "[REDACTED]")
    }
}

fn scrub_secrets(text: &str, secrets: &[&str]) -> String {
    let mut out = text.to_string();
    for secret in secrets {
        out = scrub_secret(&out, secret);
    }
    out
}

fn run_step_with_secrets(cmd: &mut Command, step: &str, secrets: &[&str]) -> Result<String, String> {
    sanitize_child_command(cmd);
    let output = cmd
        .output()
        .map_err(|e| scrub_secrets(&format!("{step} failed to spawn: {e}"), secrets))?;
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let mut msg = format!("{step} failed (exit {:?})", output.status.code());
        if !stdout.trim().is_empty() {
            msg.push_str("\nstdout:\n");
            msg.push_str(stdout.trim());
        }
        if !stderr.trim().is_empty() {
            msg.push_str("\nstderr:\n");
            msg.push_str(stderr.trim());
        }
        return Err(scrub_secrets(&msg, secrets));
    }
    Ok(stdout)
}

fn run_step(cmd: &mut Command, step: &str) -> Result<String, String> {
    run_step_with_secrets(cmd, step, &[])
}

fn absolute_path(path: &Path) -> Result<PathBuf, String> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        let cwd = env::current_dir()
            .map_err(|e| format!("Failed to resolve current directory: {e}"))?;
        Ok(cwd.join(path))
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path, copied: &mut Vec<PathBuf>) -> Result<(), String> {
    fs::create_dir_all(dst)
        .map_err(|e| format!("Failed to create directory {}: {e}", dst.display()))?;
    let mut entries: Vec<_> = fs::read_dir(src)
        .map_err(|e| format!("Failed to read directory {}: {e}", src.display()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("Failed to read directory entry in {}: {e}", src.display()))?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        if src_path.is_dir() {
            copy_dir_recursive(&src_path, &dst_path, copied)?;
        } else if src_path.is_file() {
            fs::copy(&src_path, &dst_path).map_err(|e| {
                format!(
                    "Failed to copy {} to {}: {e}",
                    src_path.display(),
                    dst_path.display()
                )
            })?;
            copied.push(dst_path);
        }
    }
    Ok(())
}

fn find_version_code_value_range(xml: &str) -> Result<(usize, usize), String> {
    let bytes = xml.as_bytes();
    let needle = b"android:versionCode";
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"<!--") {
            let mut j = i + 4;
            while j + 3 <= bytes.len() && !bytes[j..].starts_with(b"-->") {
                j += 1;
            }
            if j + 3 <= bytes.len() {
                i = j + 3;
                continue;
            }
            break;
        }
        if bytes[i..].starts_with(needle) {
            let preceded_ok = i == 0 || bytes[i - 1].is_ascii_whitespace();
            if preceded_ok {
                let mut pos = i + needle.len();
                while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
                    pos += 1;
                }
                if pos < bytes.len() && bytes[pos] == b'=' {
                    pos += 1;
                    while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
                        pos += 1;
                    }
                    if pos < bytes.len() && (bytes[pos] == b'"' || bytes[pos] == b'\'') {
                        let quote = bytes[pos];
                        let val_start = pos + 1;
                        let mut val_end = val_start;
                        while val_end < bytes.len() && bytes[val_end] != quote {
                            val_end += 1;
                        }
                        if val_end < bytes.len() {
                            return Ok((val_start, val_end));
                        }
                        return Err(
                            "Unterminated quote in android:versionCode attribute".to_string(),
                        );
                    }
                }
            }
        }
        i += 1;
    }
    Err("Missing android:versionCode attribute in AndroidManifest.xml".to_string())
}

pub fn bump_manifest_version_code(manifest_path: &Path) -> Result<u32, String> {
    let content = fs::read_to_string(manifest_path).map_err(|e| {
        format!(
            "Failed to read manifest {}: {e}",
            manifest_path.display()
        )
    })?;
    let (val_start, val_end) = find_version_code_value_range(&content)?;
    let raw_val = &content[val_start..val_end];
    let current = raw_val.parse::<u32>().map_err(|e| {
        format!(
            "Invalid android:versionCode value '{raw_val}' in {}: {e}",
            manifest_path.display()
        )
    })?;
    let next = current.checked_add(1).ok_or_else(|| {
        format!(
            "android:versionCode overflow ({current} + 1) in {}",
            manifest_path.display()
        )
    })?;

    let mut updated = String::with_capacity(content.len() + 4);
    updated.push_str(&content[..val_start]);
    updated.push_str(&next.to_string());
    updated.push_str(&content[val_end..]);

    fs::write(manifest_path, updated).map_err(|e| {
        format!(
            "Failed to write updated manifest {}: {e}",
            manifest_path.display()
        )
    })?;
    Ok(next)
}

fn xml_escape_attr(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn xml_unescape_attr(value: &str) -> String {
    value
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

fn skip_xml_comment(bytes: &[u8], start: usize) -> usize {
    let mut j = start + 4;
    while j + 3 <= bytes.len() {
        if bytes[j..].starts_with(b"-->") {
            return j + 3;
        }
        j += 1;
    }
    bytes.len()
}

fn is_tag_boundary(b: u8) -> bool {
    b.is_ascii_whitespace() || b == b'>' || b == b'/'
}

fn find_tag_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(q) => {
                if b == q {
                    quote = None;
                }
            }
            None => {
                if b == b'"' || b == b'\'' {
                    quote = Some(b);
                } else if b == b'>' {
                    return Some(i + 1);
                }
            }
        }
        i += 1;
    }
    None
}

fn extract_android_name_attr(tag: &str) -> Option<String> {
    let bytes = tag.as_bytes();
    let needle = b"android:name";
    let mut i = 0;
    while i + needle.len() <= bytes.len() {
        if bytes[i..].starts_with(needle) {
            let preceded_ok = i == 0 || bytes[i - 1].is_ascii_whitespace();
            if preceded_ok {
                let mut pos = i + needle.len();
                while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
                    pos += 1;
                }
                if pos < bytes.len() && bytes[pos] == b'=' {
                    pos += 1;
                    while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
                        pos += 1;
                    }
                    if pos < bytes.len() && (bytes[pos] == b'"' || bytes[pos] == b'\'') {
                        let q = bytes[pos];
                        let val_start = pos + 1;
                        let mut val_end = val_start;
                        while val_end < bytes.len() && bytes[val_end] != q {
                            val_end += 1;
                        }
                        if val_end < bytes.len() {
                            return Some(xml_unescape_attr(&tag[val_start..val_end]));
                        }
                    }
                }
            }
        }
        i += 1;
    }
    None
}

fn collect_existing_uses_names(xml: &str, tag_name: &str) -> HashSet<String> {
    let mut names = HashSet::new();
    let bytes = xml.as_bytes();
    let needle = format!("<{tag_name}");
    let needle_bytes = needle.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"<!--") {
            i = skip_xml_comment(bytes, i);
            continue;
        }
        if bytes[i..].starts_with(needle_bytes) {
            let after = i + needle_bytes.len();
            if after < bytes.len() && is_tag_boundary(bytes[after]) {
                if let Some(end) = find_tag_end(bytes, after) {
                    if let Some(name) = extract_android_name_attr(&xml[i..end]) {
                        names.insert(name);
                    }
                    i = end;
                    continue;
                }
            }
        }
        i += 1;
    }
    names
}

fn find_non_comment_tag(xml: &str, needle: &[u8], require_boundary: bool) -> Option<usize> {
    let bytes = xml.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"<!--") {
            i = skip_xml_comment(bytes, i);
            continue;
        }
        if bytes[i..].starts_with(needle) {
            let after = i + needle.len();
            let boundary_ok = !require_boundary
                || after >= bytes.len()
                || is_tag_boundary(bytes[after]);
            if boundary_ok {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn merge_manifest_inner(
    manifest_xml: &str,
    permissions: &[String],
    features: &[String],
) -> Result<(String, usize), String> {
    let mut existing_perms = collect_existing_uses_names(manifest_xml, "uses-permission");
    let mut existing_feats = collect_existing_uses_names(manifest_xml, "uses-feature");

    let mut new_tags = Vec::new();
    for perm in permissions {
        let trimmed = perm.trim();
        if trimmed.is_empty() || !existing_perms.insert(trimmed.to_string()) {
            continue;
        }
        new_tags.push(format!(
            "<uses-permission android:name=\"{}\" />",
            xml_escape_attr(trimmed)
        ));
    }
    for feat in features {
        let trimmed = feat.trim();
        if trimmed.is_empty() || !existing_feats.insert(trimmed.to_string()) {
            continue;
        }
        new_tags.push(format!(
            "<uses-feature android:name=\"{}\" android:required=\"false\" />",
            xml_escape_attr(trimmed)
        ));
    }

    if new_tags.is_empty() {
        return Ok((manifest_xml.to_string(), 0));
    }

    let insert_pos = find_non_comment_tag(manifest_xml, b"<application", true)
        .or_else(|| find_non_comment_tag(manifest_xml, b"</manifest", true))
        .ok_or_else(|| {
            "Invalid AndroidManifest.xml: missing <application> and </manifest> tags".to_string()
        })?;

    let added = new_tags.len();
    let line_start = manifest_xml[..insert_pos]
        .rfind('\n')
        .map(|p| p + 1)
        .unwrap_or(0);
    let prefix = &manifest_xml[line_start..insert_pos];
    let has_only_indent = prefix.bytes().all(|b| b == b' ' || b == b'\t');

    let mut block = String::new();
    let (split_at, indent) = if has_only_indent {
        let ind = if prefix.is_empty() && insert_pos > 0 {
            "    "
        } else {
            prefix
        };
        (line_start, ind)
    } else {
        block.push('\n');
        (insert_pos, "    ")
    };
    for tag in &new_tags {
        block.push_str(indent);
        block.push_str(tag);
        block.push('\n');
    }

    let mut out = String::with_capacity(manifest_xml.len() + block.len());
    out.push_str(&manifest_xml[..split_at]);
    out.push_str(&block);
    out.push_str(&manifest_xml[split_at..]);
    Ok((out, added))
}

/// Idempotently insert `<uses-permission>` and `<uses-feature android:required="false">`
/// entries before `<application>` (or before `</manifest>` if absent), skipping entries
/// already present outside XML comments.
pub fn merge_manifest_permissions_and_features(
    manifest_xml: &str,
    permissions: &[String],
    features: &[String],
) -> Result<String, String> {
    merge_manifest_inner(manifest_xml, permissions, features).map(|(xml, _)| xml)
}

/// Merge permissions and features into an `AndroidManifest.xml` file on disk.
/// Returns the number of newly added entries and writes the file only when modified.
pub fn merge_manifest_file(
    manifest_path: &Path,
    permissions: &[String],
    features: &[String],
) -> Result<usize, String> {
    let content = fs::read_to_string(manifest_path).map_err(|e| {
        format!(
            "Failed to read manifest {}: {e}",
            manifest_path.display()
        )
    })?;
    let (updated, added) = merge_manifest_inner(&content, permissions, features)?;
    if added > 0 {
        fs::write(manifest_path, updated).map_err(|e| {
            format!(
                "Failed to write updated manifest {}: {e}",
                manifest_path.display()
            )
        })?;
    }
    Ok(added)
}

fn find_mipmap_dirs(dir: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    let mut dirs = Vec::new();
    let entries = fs::read_dir(dir)
        .map_err(|e| format!("Failed to read directory {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("Failed to read directory entry: {e}"))?;
        let path = entry.path();
        if path.is_dir() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("mipmap-") {
                dirs.push((name, path));
            }
        }
    }
    dirs.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(dirs)
}

pub fn install_mipmap_icons(app_dir: &Path, icon_source: &Path) -> Result<Vec<PathBuf>, String> {
    if !icon_source.exists() {
        return Err(format!("Icon source not found: {}", icon_source.display()));
    }

    let res_dir = app_dir.join("res");

    if icon_source.is_file() {
        let is_png = icon_source
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.eq_ignore_ascii_case("png"))
            .unwrap_or(false);
        if !is_png {
            return Err(format!(
                "Single-file icon source must be a .png file: {}",
                icon_source.display()
            ));
        }
        let target_dir = res_dir.join("mipmap-xxxhdpi");
        fs::create_dir_all(&target_dir)
            .map_err(|e| format!("Failed to create directory {}: {e}", target_dir.display()))?;
        let dest = target_dir.join("ic_launcher.png");
        fs::copy(icon_source, &dest).map_err(|e| {
            format!(
                "Failed to copy icon {} to {}: {e}",
                icon_source.display(),
                dest.display()
            )
        })?;
        return Ok(vec![dest]);
    }

    if icon_source.is_dir() {
        let mut mipmap_dirs = find_mipmap_dirs(icon_source)?;
        if mipmap_dirs.is_empty() {
            let nested_res = icon_source.join("res");
            if nested_res.is_dir() {
                mipmap_dirs = find_mipmap_dirs(&nested_res)?;
            }
        }
        if mipmap_dirs.is_empty() {
            return Err(format!(
                "No mipmap-* directories found in {} or {}/res",
                icon_source.display(),
                icon_source.display()
            ));
        }

        let mut copied = Vec::new();
        for (name, src_dir) in mipmap_dirs {
            let dst_dir = res_dir.join(name);
            copy_dir_recursive(&src_dir, &dst_dir, &mut copied)?;
        }
        return Ok(copied);
    }

    Err(format!(
        "Unsupported icon source path: {}",
        icon_source.display()
    ))
}

pub fn find_bundletool() -> Option<PathBuf> {
    if let Some(val) = env::var_os("BUNDLETOOL_JAR") {
        if !val.is_empty() {
            let p = PathBuf::from(val);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    doctor::find_in_path("bundletool").or_else(|| doctor::find_in_path("bundletool.jar"))
}

fn collect_files_with_ext(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) -> Result<(), String> {
    if !dir.is_dir() {
        return Ok(());
    }
    let entries = fs::read_dir(dir)
        .map_err(|e| format!("Failed to read directory {}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("Failed to read directory entry: {e}"))?;
        let path = entry.path();
        if path.is_dir() {
            collect_files_with_ext(&path, ext, out)?;
        } else if path
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.eq_ignore_ascii_case(ext))
            .unwrap_or(false)
        {
            out.push(path);
        }
    }
    Ok(())
}

struct BuildTempDirGuard(PathBuf);

impl Drop for BuildTempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Collect `lib/<abi>/*.so` native libraries under `app_dir/lib`, sorted deterministically
/// by their archive-relative forward-slash path (e.g. `lib/arm64-v8a/libuapp.so`).
pub(crate) fn collect_native_so_entries(app_dir: &Path) -> Result<Vec<(String, PathBuf)>, String> {
    let lib_root = app_dir.join("lib");
    if !lib_root.is_dir() {
        return Ok(Vec::new());
    }
    let mut entries = Vec::new();
    for abi_entry in fs::read_dir(&lib_root)
        .map_err(|e| format!("Failed to read directory {}: {e}", lib_root.display()))?
    {
        let abi_entry = abi_entry.map_err(|e| format!("Failed to read directory entry: {e}"))?;
        let abi_path = abi_entry.path();
        if !abi_path.is_dir() {
            continue;
        }
        let abi_name = abi_entry.file_name().to_string_lossy().into_owned();
        for file_entry in fs::read_dir(&abi_path)
            .map_err(|e| format!("Failed to read directory {}: {e}", abi_path.display()))?
        {
            let file_entry =
                file_entry.map_err(|e| format!("Failed to read directory entry: {e}"))?;
            let file_path = file_entry.path();
            if !file_path.is_file() {
                continue;
            }
            let is_so = file_path
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| s.eq_ignore_ascii_case("so"))
                .unwrap_or(false);
            if is_so {
                let file_name = file_entry.file_name().to_string_lossy().into_owned();
                entries.push((format!("lib/{abi_name}/{file_name}"), file_path));
            }
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(entries)
}

fn find_android_ndk() -> Option<PathBuf> {
    for var in ["ANDROID_NDK_HOME", "ANDROID_NDK_ROOT", "NDK_HOME"] {
        if let Some(val) = env::var_os(var) {
            if !val.is_empty() {
                let p = PathBuf::from(val);
                if p.join("toolchains").is_dir() {
                    return Some(p);
                }
            }
        }
    }

    let sdk = doctor::find_android_sdk()?;
    let ndk_root = sdk.join("ndk");
    if !ndk_root.is_dir() {
        return None;
    }

    let mut candidates: Vec<(Vec<u64>, String, PathBuf)> = Vec::new();
    for entry in fs::read_dir(&ndk_root).ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        if name.starts_with('.') || !path.is_dir() || !path.join("toolchains").is_dir() {
            continue;
        }
        let ver: Vec<u64> = name
            .split(|c: char| !c.is_ascii_digit())
            .filter(|s| !s.is_empty())
            .filter_map(|s| s.parse::<u64>().ok())
            .collect();
        candidates.push((ver, name, path));
    }
    candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    candidates.pop().map(|(_, _, path)| path)
}

fn ndk_prebuilt_bin_dir(ndk: &Path) -> Option<PathBuf> {
    let prebuilt = ndk.join("toolchains").join("llvm").join("prebuilt");
    if !prebuilt.is_dir() {
        return None;
    }
    let preferred: &[&str] = if cfg!(target_os = "windows") {
        &["windows-x86_64"]
    } else if cfg!(target_os = "macos") {
        &["darwin-arm64", "darwin-x86_64"]
    } else {
        &["linux-x86_64"]
    };
    for tag in preferred {
        let bin = prebuilt.join(tag).join("bin");
        if bin.is_dir() {
            return Some(bin);
        }
    }
    for entry in fs::read_dir(&prebuilt).ok()?.flatten() {
        let bin = entry.path().join("bin");
        if bin.is_dir() {
            return Some(bin);
        }
    }
    None
}

fn abi_target_info(abi: &str) -> Result<(&'static str, &'static str, &'static str), String> {
    match abi {
        "arm64-v8a" => Ok(("aarch64-linux-android", "aarch64", "64")),
        "armeabi-v7a" => Ok(("armv7a-linux-androideabi", "arm", "32")),
        "x86_64" => Ok(("x86_64-linux-android", "x86_64", "64")),
        other => Err(format!(
            "Unsupported Android ABI '{other}'. Expected one of: arm64-v8a, armeabi-v7a, x86_64"
        )),
    }
}

fn find_runtime_file(name: &str) -> Option<PathBuf> {
    let direct = Path::new("runtime").join(name);
    if direct.is_file() {
        return Some(direct);
    }
    if let Ok(exe) = env::current_exe() {
        let mut dir = exe.parent();
        for _ in 0..5 {
            let Some(current) = dir else {
                break;
            };
            let candidate = current.join("runtime").join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
            dir = current.parent();
        }
    }
    let manifest_parent = Path::new(env!("CARGO_MANIFEST_DIR")).parent()?;
    let candidate = manifest_parent.join("runtime").join(name);
    if candidate.is_file() {
        return Some(candidate);
    }
    None
}

/// Compile a `.ul` entry file directly to a freestanding `wasm32` asset for Android WebView
/// using `WasmCGenerator` (`#[export]` functions exported automatically) and `zig cc`.
pub fn build_android_wasm_asset(
    entry_ul: &Path,
    out_wasm: &Path,
    release: bool,
    heap_bytes: Option<usize>,
) -> Result<PathBuf, String> {
    if !entry_ul.is_file() {
        return Err(format!("Entry .ul file not found: {}", entry_ul.display()));
    }
    let src = fs::read_to_string(entry_ul)
        .map_err(|e| format!("Failed to read entry file {}: {e}", entry_ul.display()))?;
    let filename = entry_ul.display().to_string();

    let options = crate::CompileOptions {
        target_os: "wasm".to_string(),
        optimize: release,
        ..crate::CompileOptions::default()
    };
    let compiled = if let Some(hb) = heap_bytes {
        let mut fs_cfg = crate::codegen::wasm::FreestandingConfig::wasm32();
        fs_cfg.heap_bytes = hb;
        crate::compile_to_freestanding_c_with_options(
            &src,
            entry_ul.parent(),
            &options,
            fs_cfg,
            "wasm32",
            "32",
            "freestanding",
            false,
        )
    } else {
        crate::compile_to_wasm_c_with_options(&src, entry_ul.parent(), &options)
    }
    .map_err(|diags| {
        diags
            .iter()
            .map(|d| d.format_with_source(&filename, Some(&src)))
            .collect::<Vec<_>>()
            .join("\n")
    })?;

    let zig = super::web::find_zig_exe().ok_or_else(|| {
        "zig compiler not found. Set ZIG_HOME, add zig to PATH, or place zig under ./zig/."
            .to_string()
    })?;

    let out_parent = match out_wasm.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    fs::create_dir_all(&out_parent).map_err(|e| {
        format!(
            "Failed to create output directory {}: {e}",
            out_parent.display()
        )
    })?;

    let temp_dir = out_parent.join(format!(".ul_android_wasm_{}", std::process::id()));
    if temp_dir.exists() {
        let _ = fs::remove_dir_all(&temp_dir);
    }
    fs::create_dir_all(&temp_dir).map_err(|e| {
        format!(
            "Failed to create temp build directory {}: {e}",
            temp_dir.display()
        )
    })?;
    let _guard = BuildTempDirGuard(temp_dir.clone());

    let temp_c = temp_dir.join("app.c");
    fs::write(&temp_c, &compiled.c_code).map_err(|e| {
        format!(
            "Failed to write generated WASM C file {}: {e}",
            temp_c.display()
        )
    })?;

    let mut cmd = Command::new(&zig);
    cmd.arg("cc")
        .arg("-target")
        .arg("wasm32-freestanding")
        .arg("-std=c99")
        .arg(if release { "-Oz" } else { "-O2" })
        .arg("-Wall")
        .arg("-Wextra")
        .arg("-nostdlib")
        .arg("-shared")
        .arg("-Wl,--export-dynamic")
        .arg("-o")
        .arg(out_wasm)
        .arg(&temp_c);
    run_step(&mut cmd, "zig cc wasm32-freestanding")?;

    Ok(out_wasm.to_path_buf())
}

/// Compile a `.ul` entry file to Android native `libuapp.so` shared libraries linked with
/// `runtime/mobile_entry.c` for each requested ABI using the Android NDK LLVM toolchain.
pub fn build_android_native_so(
    entry_ul: &Path,
    out_jni_libs_dir: &Path,
    abis: &[&str],
    min_sdk: u32,
    release: bool,
) -> Result<Vec<PathBuf>, String> {
    if !entry_ul.is_file() {
        return Err(format!("Entry .ul file not found: {}", entry_ul.display()));
    }
    if abis.is_empty() {
        return Err("At least one Android ABI must be specified.".to_string());
    }

    let ndk = find_android_ndk().ok_or_else(|| {
        "Android NDK not found. Install the NDK via Android Studio/sdkmanager or set ANDROID_NDK_HOME (or ANDROID_HOME/ndk/<version>).".to_string()
    })?;
    let bin_dir = ndk_prebuilt_bin_dir(&ndk).ok_or_else(|| {
        format!(
            "Android NDK LLVM prebuilt bin directory not found under {}",
            ndk.join("toolchains/llvm/prebuilt").display()
        )
    })?;
    let mobile_entry_c = find_runtime_file("mobile_entry.c").ok_or_else(|| {
        "Could not locate runtime/mobile_entry.c required to link libuapp.so.".to_string()
    })?;
    let clang_exe = bin_dir.join(doctor::exe_name("clang"));
    let llvm_strip = bin_dir.join(doctor::exe_name("llvm-strip"));

    let src = fs::read_to_string(entry_ul)
        .map_err(|e| format!("Failed to read entry file {}: {e}", entry_ul.display()))?;
    let filename = entry_ul.display().to_string();

    fs::create_dir_all(out_jni_libs_dir).map_err(|e| {
        format!(
            "Failed to create jniLibs output directory {}: {e}",
            out_jni_libs_dir.display()
        )
    })?;

    let temp_dir = out_jni_libs_dir.join(format!(".ul_android_so_{}", std::process::id()));
    if temp_dir.exists() {
        let _ = fs::remove_dir_all(&temp_dir);
    }
    fs::create_dir_all(&temp_dir).map_err(|e| {
        format!(
            "Failed to create temp build directory {}: {e}",
            temp_dir.display()
        )
    })?;
    let _guard = BuildTempDirGuard(temp_dir.clone());

    let mut outputs = Vec::new();
    for abi in abis {
        let (triple, arch, ptr_width) = abi_target_info(abi)?;
        let options = crate::CompileOptions {
            target_os: "android".to_string(),
            optimize: release,
            ..crate::CompileOptions::default()
        };
        let compiled = crate::compile_to_c_with_target_meta(
            &src,
            entry_ul.parent(),
            &options,
            None,
            arch,
            ptr_width,
            "android",
        )
        .map_err(|diags| {
            diags
                .iter()
                .map(|d| d.format_with_source(&filename, Some(&src)))
                .collect::<Vec<_>>()
                .join("\n")
        })?;

        let c_file = temp_dir.join(format!("uapp_{abi}.c"));
        fs::write(&c_file, &compiled.c_code).map_err(|e| {
            format!("Failed to write generated C file {}: {e}", c_file.display())
        })?;

        let abi_out_dir = out_jni_libs_dir.join(abi);
        fs::create_dir_all(&abi_out_dir).map_err(|e| {
            format!(
                "Failed to create ABI directory {}: {e}",
                abi_out_dir.display()
            )
        })?;
        let out_so = abi_out_dir.join("libuapp.so");

        let mut cmd = if clang_exe.is_file() {
            let mut c = Command::new(&clang_exe);
            c.arg(format!("--target={triple}{min_sdk}"));
            c
        } else {
            let wrapper_name = if cfg!(target_os = "windows") {
                format!("{triple}{min_sdk}-clang.cmd")
            } else {
                format!("{triple}{min_sdk}-clang")
            };
            let wrapper = bin_dir.join(&wrapper_name);
            if !wrapper.is_file() {
                return Err(format!(
                    "Android NDK clang not found for {triple}{min_sdk} under {}",
                    bin_dir.display()
                ));
            }
            Command::new(&wrapper)
        };

        cmd.arg("-std=c99")
            .arg("-shared")
            .arg("-fPIC")
            .arg("-Wall")
            .arg("-Wextra")
            .arg(if release { "-O2" } else { "-O0" })
            .arg("-Dmain=u_program_main")
            .arg("-DU_PROGRAM_MAIN=u_program_main")
            .arg(&c_file)
            .arg(&mobile_entry_c);

        if compiled.uses_actors || compiled.uses_async {
            if let Some(actor_c) = find_runtime_file("actor_runtime.c") {
                if let Some(rt_dir) = actor_c.parent() {
                    cmd.arg("-I").arg(rt_dir);
                }
                cmd.arg(&actor_c);
            }
        }

        if release && !llvm_strip.is_file() {
            cmd.arg("-Wl,--strip-all");
        }
        cmd.arg("-llog").arg("-lm").arg("-o").arg(&out_so);
        run_step(&mut cmd, &format!("ndk clang ({abi})"))?;

        if release && llvm_strip.is_file() {
            let mut strip_cmd = Command::new(&llvm_strip);
            strip_cmd.arg("--strip-unneeded").arg(&out_so);
            run_step(&mut strip_cmd, &format!("llvm-strip ({abi})"))?;
        }

        outputs.push(out_so);
    }

    Ok(outputs)
}

pub fn create_keystore(
    out_path: &Path,
    alias: &str,
    store_pass: &str,
    dname: &str,
) -> Result<(), String> {
    let (java_home, java_bin) = require_java_bin()?;
    let keytool = java_bin.join(doctor::exe_name("keytool"));
    if !keytool.is_file() {
        return Err(format!("keytool not found at {}", keytool.display()));
    }

    if let Some(parent) = out_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| {
                format!(
                    "Failed to create keystore directory {}: {e}",
                    parent.display()
                )
            })?;
        }
    }

    let mut cmd = Command::new(&keytool);
    cmd.env("JAVA_HOME", &java_home)
        .arg("-genkeypair")
        .arg("-v")
        .arg("-keystore")
        .arg(out_path)
        .arg("-storepass")
        .arg(store_pass)
        .arg("-alias")
        .arg(alias)
        .arg("-keypass")
        .arg(store_pass)
        .arg("-keyalg")
        .arg("RSA")
        .arg("-keysize")
        .arg("2048")
        .arg("-validity")
        .arg("10000")
        .arg("-dname")
        .arg(dname);

    run_step_with_secrets(&mut cmd, "keytool -genkeypair", &[store_pass])?;
    Ok(())
}

pub fn keystore_info(ks_path: &Path, store_pass: &str) -> Result<String, String> {
    if !ks_path.is_file() {
        return Err(format!("Keystore not found: {}", ks_path.display()));
    }
    let (java_home, java_bin) = require_java_bin()?;
    let keytool = java_bin.join(doctor::exe_name("keytool"));
    if !keytool.is_file() {
        return Err(format!("keytool not found at {}", keytool.display()));
    }

    let mut cmd = Command::new(&keytool);
    cmd.env("JAVA_HOME", &java_home)
        .arg("-list")
        .arg("-v")
        .arg("-keystore")
        .arg(ks_path)
        .arg("-storepass")
        .arg(store_pass);

    run_step_with_secrets(&mut cmd, "keytool -list -v", &[store_pass])
}

const DEFAULT_ANDROID_MIN_SDK: u32 = 24;
const DEFAULT_ANDROID_ABIS: &[&str] = &["arm64-v8a", "armeabi-v7a", "x86_64"];

fn validate_safe_relative_path(label: &str, path: &Path) -> Result<PathBuf, String> {
    if path.as_os_str().is_empty() {
        return Err(format!("{label} path must not be empty"));
    }
    if path.is_absolute() {
        return Err(format!(
            "{label} path '{}' must be relative, not absolute",
            path.display()
        ));
    }
    let raw = path.to_string_lossy();
    let bytes = raw.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(format!(
            "{label} path '{}' must be relative, not drive-qualified",
            path.display()
        ));
    }
    for segment in raw.split(['/', '\\']) {
        if segment == ".." {
            return Err(format!(
                "{label} path '{}' must not contain parent-directory traversal ('..')",
                path.display()
            ));
        }
    }
    for comp in path.components() {
        if matches!(
            comp,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        ) {
            return Err(format!(
                "{label} path '{}' is not a safe relative path",
                path.display()
            ));
        }
    }
    Ok(path.to_path_buf())
}

struct PreparedAndroidBuild {
    manifest_override: Option<PathBuf>,
    extra_java_dirs: Vec<PathBuf>,
    extra_native_so_entries: Vec<(String, PathBuf)>,
    plugins_loaded: Vec<String>,
    permissions_merged: usize,
    java_sources_staged: usize,
    wasm_output: Option<PathBuf>,
    native_sos: Vec<PathBuf>,
    notes: Vec<String>,
}

fn resolve_entry_ul(app_dir: &Path, entry_ul: Option<&Path>) -> Result<PathBuf, String> {
    let resolved = match entry_ul {
        Some(p) if p.is_absolute() => p.to_path_buf(),
        Some(p) => app_dir.join(p),
        None => app_dir.join("src").join("main.ul"),
    };
    if !resolved.is_file() {
        return Err(format!("Entry .ul file not found: {}", resolved.display()));
    }
    Ok(resolved)
}

fn prepare_android_plugins_and_ul(
    app_dir: &Path,
    build_dir: &Path,
    opts: &AndroidBuildOptions,
) -> Result<PreparedAndroidBuild, String> {
    fs::create_dir_all(build_dir).map_err(|e| {
        format!(
            "Failed to create build directory {}: {e}",
            build_dir.display()
        )
    })?;

    let mut loaded_entries: Vec<(super::plugin::PluginManifest, PathBuf)> = Vec::new();
    let mut plugins_loaded: Vec<String> = Vec::new();

    for raw_path in &opts.plugin_paths {
        let resolved = if raw_path.is_absolute() {
            raw_path.clone()
        } else {
            app_dir.join(raw_path)
        };
        let (manifest_path, base_dir) = if resolved.is_dir() {
            (resolved.join("ul-plugin.toml"), resolved)
        } else {
            let parent = resolved
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from("."));
            (resolved, parent)
        };
        let manifest = super::plugin::PluginManifest::load(&manifest_path)?;
        plugins_loaded.push(manifest.plugin.name.clone());
        loaded_entries.push((manifest, base_dir));
    }

    let manifests_only: Vec<super::plugin::PluginManifest> =
        loaded_entries.iter().map(|(m, _)| m.clone()).collect();
    let merged = super::plugin::merge_android_plugins(&manifests_only)?;

    let mut notes = Vec::new();
    let mut extra_java_dirs = Vec::new();
    let mut java_sources_staged = 0usize;

    let plugin_src_root = build_dir.join("plugin_src");
    for (manifest, base_dir) in &loaded_entries {
        let Some(ref android_cfg) = manifest.android else {
            continue;
        };
        let base_canon = fs::canonicalize(base_dir).ok();
        for rel_str in &android_cfg.java_sources {
            let rel_path = validate_safe_relative_path(
                &format!("plugin '{}' java_sources", manifest.plugin.name),
                Path::new(rel_str),
            )?;
            let src_file = base_dir.join(&rel_path);
            if !src_file.is_file() {
                return Err(format!(
                    "Plugin '{}' Java source not found: {}",
                    manifest.plugin.name,
                    src_file.display()
                ));
            }
            if let (Some(ref b_canon), Ok(s_canon)) = (&base_canon, fs::canonicalize(&src_file)) {
                if !s_canon.starts_with(b_canon) {
                    return Err(format!(
                        "Plugin '{}' Java source escapes plugin directory: {}",
                        manifest.plugin.name,
                        src_file.display()
                    ));
                }
            }
            let dst_file = plugin_src_root.join(&manifest.plugin.name).join(&rel_path);
            if let Some(parent) = dst_file.parent() {
                fs::create_dir_all(parent).map_err(|e| {
                    format!(
                        "Failed to create plugin Java staging dir {}: {e}",
                        parent.display()
                    )
                })?;
            }
            fs::copy(&src_file, &dst_file).map_err(|e| {
                format!(
                    "Failed to stage plugin Java source {} to {}: {e}",
                    src_file.display(),
                    dst_file.display()
                )
            })?;
            java_sources_staged += 1;
        }
    }
    if java_sources_staged > 0 {
        extra_java_dirs.push(plugin_src_root);
    }

    if !merged.kotlin_sources.is_empty() {
        notes.push(format!(
            "CLI SDK mode compiles Java sources only; {} Kotlin source file(s) skipped (use the Gradle template for Kotlin compilation).",
            merged.kotlin_sources.len()
        ));
    }
    if !merged.maven_deps.is_empty() {
        notes.push(format!(
            "CLI SDK mode does not resolve Maven dependencies; {} dependency coordinate(s) skipped (use the Gradle template for Maven deps).",
            merged.maven_deps.len()
        ));
    }
    if !merged.proguard_rules.is_empty() {
        notes.push(format!(
            "CLI SDK mode does not apply ProGuard/R8 rules; {} rule file(s) skipped (use the Gradle template for ProGuard).",
            merged.proguard_rules.len()
        ));
    }
    if !merged.manifest_snippets.is_empty() {
        notes.push(format!(
            "CLI SDK mode merges permissions and features only; {} raw manifest snippet(s) skipped (use the Gradle template or AndroidManifest.xml).",
            merged.manifest_snippets.len()
        ));
    }

    let mut effective_min_sdk = if opts.min_sdk == 0 {
        DEFAULT_ANDROID_MIN_SDK
    } else {
        opts.min_sdk
    };
    if let Some(plugin_min_sdk) = merged.min_sdk {
        if plugin_min_sdk > effective_min_sdk {
            notes.push(format!(
                "Plugin min_sdk ({plugin_min_sdk}) exceeds requested min_sdk ({effective_min_sdk}); using API {plugin_min_sdk} for native compilation."
            ));
            effective_min_sdk = plugin_min_sdk;
        }
    }

    let mut all_permissions = opts.permissions.clone();
    all_permissions.extend(merged.permissions.iter().cloned());
    let mut all_features = opts.features.clone();
    all_features.extend(merged.features.iter().cloned());

    let mut manifest_override = None;
    let mut permissions_merged = 0usize;
    if !all_permissions.is_empty() || !all_features.is_empty() {
        let src_manifest = app_dir.join("AndroidManifest.xml");
        let manifest_xml = fs::read_to_string(&src_manifest).map_err(|e| {
            format!(
                "Failed to read manifest {}: {e}",
                src_manifest.display()
            )
        })?;
        let (updated_xml, added_count) =
            merge_manifest_inner(&manifest_xml, &all_permissions, &all_features)?;
        let merged_manifest = build_dir.join("AndroidManifest.merged.xml");
        fs::write(&merged_manifest, updated_xml).map_err(|e| {
            format!(
                "Failed to write merged manifest {}: {e}",
                merged_manifest.display()
            )
        })?;
        permissions_merged = added_count;
        manifest_override = Some(merged_manifest);
    }

    let mut wasm_output = None;
    let mut native_sos = Vec::new();
    let mut extra_native_so_entries = Vec::new();

    match opts.ul_mode {
        AndroidUlMode::None => {}
        AndroidUlMode::Wasm => {
            let entry_ul = resolve_entry_ul(app_dir, opts.entry_ul.as_deref())?;
            let wasm_rel = match opts.wasm_out.as_deref() {
                Some(p) => validate_safe_relative_path("wasm_out", p)?,
                None => PathBuf::from("assets").join("app.wasm"),
            };
            let out_wasm = app_dir.join(&wasm_rel);
            let built = build_android_wasm_asset(
                &entry_ul,
                &out_wasm,
                opts.release,
                opts.heap_bytes,
            )?;
            wasm_output = Some(built);
        }
        AndroidUlMode::NativeSo => {
            let entry_ul = resolve_entry_ul(app_dir, opts.entry_ul.as_deref())?;
            let abi_refs: Vec<&str> = if opts.abis.is_empty() {
                DEFAULT_ANDROID_ABIS.to_vec()
            } else {
                opts.abis.iter().map(String::as_str).collect()
            };
            let native_libs_dir = build_dir.join("native_libs");
            let built_sos = build_android_native_so(
                &entry_ul,
                &native_libs_dir,
                &abi_refs,
                effective_min_sdk,
                opts.release,
            )?;
            for (abi, so_path) in abi_refs.iter().zip(built_sos.iter()) {
                extra_native_so_entries.push((format!("lib/{abi}/libuapp.so"), so_path.clone()));
            }
            native_sos = built_sos;
        }
    }

    Ok(PreparedAndroidBuild {
        manifest_override,
        extra_java_dirs,
        extra_native_so_entries,
        plugins_loaded,
        permissions_merged,
        java_sources_staged,
        wasm_output,
        native_sos,
        notes,
    })
}

struct AndroidBuildArtifacts {
    java_home: PathBuf,
    java_bin: PathBuf,
    jar: PathBuf,
    build_dir: PathBuf,
    linked_apk: PathBuf,
    dex_dir: PathBuf,
    prepared: PreparedAndroidBuild,
}

fn build_linked_and_dex(
    app_dir: &Path,
    proto_format: bool,
    extra_build_tools: &[&str],
    opts: &AndroidBuildOptions,
) -> Result<AndroidBuildArtifacts, String> {
    let res_dir = app_dir.join("res");
    let manifest_path = app_dir.join("AndroidManifest.xml");
    let assets_dir = app_dir.join("assets");
    let src_dir = app_dir.join("src");

    if !res_dir.is_dir() {
        return Err(format!("Missing resources directory: {}", res_dir.display()));
    }
    if !manifest_path.is_file() {
        return Err(format!(
            "Missing AndroidManifest.xml: {}",
            manifest_path.display()
        ));
    }

    let (java_home, java_bin) = require_java_bin()?;
    let (build_tools, android_jar) = require_android_toolchain()?;

    let aapt2 = build_tools.join(doctor::exe_name("aapt2"));
    let d8 = build_tools.join(doctor::script_name("d8"));
    let javac = java_bin.join(doctor::exe_name("javac"));
    let jar = java_bin.join(doctor::exe_name("jar"));

    for (label, tool) in [
        ("aapt2", &aapt2),
        ("d8", &d8),
        ("javac", &javac),
        ("jar", &jar),
    ] {
        if !tool.is_file() {
            return Err(format!("{label} not found at {}", tool.display()));
        }
    }
    for label in extra_build_tools {
        let tool = if *label == "apksigner" {
            build_tools.join(doctor::script_name(label))
        } else {
            build_tools.join(doctor::exe_name(label))
        };
        if !tool.is_file() {
            return Err(format!("{label} not found at {}", tool.display()));
        }
    }

    let build_dir = app_dir.join("build");
    if build_dir.exists() {
        fs::remove_dir_all(&build_dir)
            .map_err(|e| format!("Failed to clean build dir {}: {e}", build_dir.display()))?;
    }

    let res_compiled_dir = build_dir.join("res_compiled");
    let gen_dir = build_dir.join("gen");
    let classes_dir = build_dir.join("classes");
    let dex_dir = build_dir.join("dex");

    for dir in [&res_compiled_dir, &gen_dir, &classes_dir, &dex_dir] {
        fs::create_dir_all(dir)
            .map_err(|e| format!("Failed to create directory {}: {e}", dir.display()))?;
    }

    // Prepare plugins, non-destructive merged manifest, and optional .ul build
    // AFTER cleaning build_dir so staged artifacts are preserved.
    let prepared = prepare_android_plugins_and_ul(app_dir, &build_dir, opts)?;
    let effective_manifest = prepared
        .manifest_override
        .as_deref()
        .unwrap_or(&manifest_path);

    let resources_zip = res_compiled_dir.join("resources.zip");
    let linked_apk = if proto_format {
        build_dir.join("proto.apk")
    } else {
        build_dir.join("unsigned.apk")
    };

    // 1. aapt2 compile
    let mut compile_cmd = Command::new(&aapt2);
    compile_cmd
        .arg("compile")
        .arg("--dir")
        .arg(&res_dir)
        .arg("-o")
        .arg(&resources_zip);
    run_step(&mut compile_cmd, "aapt2 compile")?;

    // 2. aapt2 link
    let mut link_cmd = Command::new(&aapt2);
    link_cmd.arg("link");
    if proto_format {
        link_cmd.arg("--proto-format");
    }
    link_cmd
        .arg("-I")
        .arg(&android_jar)
        .arg("--manifest")
        .arg(effective_manifest)
        .arg("--java")
        .arg(&gen_dir);
    if assets_dir.is_dir() {
        link_cmd.arg("-A").arg(&assets_dir);
    }
    link_cmd.arg("-o").arg(&linked_apk).arg(&resources_zip);
    run_step(
        &mut link_cmd,
        if proto_format {
            "aapt2 link --proto-format"
        } else {
            "aapt2 link"
        },
    )?;

    // 3. javac
    let mut java_files = Vec::new();
    collect_files_with_ext(&gen_dir, "java", &mut java_files)?;
    collect_files_with_ext(&src_dir, "java", &mut java_files)?;
    for extra_dir in &prepared.extra_java_dirs {
        collect_files_with_ext(extra_dir, "java", &mut java_files)?;
    }
    java_files.sort();
    if java_files.is_empty() {
        return Err(format!(
            "No Java source files found under {} or {}",
            gen_dir.display(),
            src_dir.display()
        ));
    }

    let mut javac_cmd = Command::new(&javac);
    javac_cmd
        .env("JAVA_HOME", &java_home)
        .arg("--release")
        .arg("11")
        .arg("-classpath")
        .arg(&android_jar)
        .arg("-d")
        .arg(&classes_dir)
        .args(&java_files);
    run_step(&mut javac_cmd, "javac")?;

    // 4. d8
    let mut class_files = Vec::new();
    collect_files_with_ext(&classes_dir, "class", &mut class_files)?;
    class_files.sort();
    if class_files.is_empty() {
        return Err(format!(
            "No compiled .class files found under {}",
            classes_dir.display()
        ));
    }

    let mut d8_cmd = Command::new(&d8);
    d8_cmd
        .env("JAVA_HOME", &java_home)
        .arg("--lib")
        .arg(&android_jar)
        .arg("--output")
        .arg(&dex_dir)
        .args(&class_files);
    run_step(&mut d8_cmd, "d8")?;

    let classes_dex = dex_dir.join("classes.dex");
    if !classes_dex.is_file() {
        return Err(format!(
            "d8 did not produce expected {}",
            classes_dex.display()
        ));
    }

    Ok(AndroidBuildArtifacts {
        java_home,
        java_bin,
        jar,
        build_dir,
        linked_apk,
        dex_dir,
        prepared,
    })
}

fn merge_native_so_entries(
    app_dir: &Path,
    extra: &[(String, PathBuf)],
) -> Result<Vec<(String, PathBuf)>, String> {
    let mut map: BTreeMap<String, PathBuf> = BTreeMap::new();
    for (rel, path) in collect_native_so_entries(app_dir)? {
        map.insert(rel, path);
    }
    for (rel, path) in extra {
        map.insert(rel.clone(), path.clone());
    }
    Ok(map.into_iter().collect())
}

pub fn package_android_apk_with_options(
    cfg: &AndroidPackageConfig,
    opts: &AndroidBuildOptions,
) -> Result<AndroidOrchestrationSummary, String> {
    let artifacts = build_linked_and_dex(&cfg.app_dir, false, &["zipalign", "apksigner"], opts)?;
    let (build_tools, _) = require_android_toolchain()?;
    let zipalign = build_tools.join(doctor::exe_name("zipalign"));
    let apksigner = build_tools.join(doctor::script_name("apksigner"));
    let aligned_apk = artifacts.build_dir.join("aligned.apk");

    // 5. Add classes.dex to unsigned.apk using jar
    let mut jar_cmd = Command::new(&artifacts.jar);
    jar_cmd
        .env("JAVA_HOME", &artifacts.java_home)
        .arg("uf")
        .arg(&artifacts.linked_apk)
        .arg("-C")
        .arg(&artifacts.dex_dir)
        .arg("classes.dex");
    run_step(&mut jar_cmd, "jar uf")?;

    // 5b. Add native lib/<abi>/*.so libraries from app_dir/lib/ and compiled .ul outputs.
    let native_sos = merge_native_so_entries(&cfg.app_dir, &artifacts.prepared.extra_native_so_entries)?;
    if !native_sos.is_empty() {
        let mut so_cmd = Command::new(&artifacts.jar);
        so_cmd
            .env("JAVA_HOME", &artifacts.java_home)
            .arg("uf")
            .arg(&artifacts.linked_apk);
        if artifacts.prepared.extra_native_so_entries.is_empty() {
            for (rel_path, _) in &native_sos {
                so_cmd.arg("-C").arg(&cfg.app_dir).arg(rel_path);
            }
        } else {
            let apk_libs_root = artifacts.build_dir.join("apk_libs");
            for (rel_path, src_path) in &native_sos {
                let dst_path = apk_libs_root.join(rel_path);
                if let Some(parent) = dst_path.parent() {
                    fs::create_dir_all(parent).map_err(|e| {
                        format!(
                            "Failed to create APK native lib staging directory {}: {e}",
                            parent.display()
                        )
                    })?;
                }
                fs::copy(src_path, &dst_path).map_err(|e| {
                    format!(
                        "Failed to stage native library {} to {}: {e}",
                        src_path.display(),
                        dst_path.display()
                    )
                })?;
                so_cmd.arg("-C").arg(&apk_libs_root).arg(rel_path);
            }
        }
        run_step(&mut so_cmd, "jar uf lib/*.so")?;
    }

    // 6. zipalign
    let mut zipalign_cmd = Command::new(&zipalign);
    zipalign_cmd
        .arg("-f")
        .arg("4")
        .arg(&artifacts.linked_apk)
        .arg(&aligned_apk);
    run_step(&mut zipalign_cmd, "zipalign")?;

    // 7. Keystore + apksigner
    if !cfg.keystore.is_file() {
        if cfg.auto_create_debug_keystore {
            create_keystore(
                &cfg.keystore,
                &cfg.key_alias,
                &cfg.store_pass,
                DEFAULT_DEBUG_DNAME,
            )?;
        } else {
            return Err(format!("Keystore not found: {}", cfg.keystore.display()));
        }
    }

    if let Some(parent) = cfg.out_apk.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| {
                format!(
                    "Failed to create APK output directory {}: {e}",
                    parent.display()
                )
            })?;
        }
    }

    let key_pass = cfg.key_pass.as_deref().unwrap_or(&cfg.store_pass);
    let mut sign_cmd = Command::new(&apksigner);
    sign_cmd
        .env("JAVA_HOME", &artifacts.java_home)
        .arg("sign")
        .arg("--ks")
        .arg(&cfg.keystore)
        .arg("--ks-pass")
        .arg(format!("pass:{}", cfg.store_pass))
        .arg("--key-pass")
        .arg(format!("pass:{key_pass}"));
    if !cfg.key_alias.is_empty() {
        sign_cmd.arg("--ks-key-alias").arg(&cfg.key_alias);
    }
    sign_cmd
        .arg("--out")
        .arg(&cfg.out_apk)
        .arg(&aligned_apk);
    run_step_with_secrets(
        &mut sign_cmd,
        "apksigner sign",
        &[cfg.store_pass.as_str(), key_pass],
    )?;

    Ok(AndroidOrchestrationSummary {
        artifact_path: Some(cfg.out_apk.clone()),
        staging_dir: None,
        signed: true,
        plugins_loaded: artifacts.prepared.plugins_loaded,
        permissions_merged: artifacts.prepared.permissions_merged,
        java_sources_staged: artifacts.prepared.java_sources_staged,
        wasm_output: artifacts.prepared.wasm_output,
        native_sos: artifacts.prepared.native_sos,
        notes: artifacts.prepared.notes,
    })
}

pub fn package_android_apk(cfg: &AndroidPackageConfig) -> Result<PathBuf, String> {
    let summary = package_android_apk_with_options(cfg, &AndroidBuildOptions::default())?;
    Ok(summary.artifact_path.unwrap_or_else(|| cfg.out_apk.clone()))
}

pub fn package_android_aab_with_options(
    config: &AndroidPackageConfig,
    opts: &AndroidBuildOptions,
) -> Result<AndroidOrchestrationSummary, String> {
    let out_aab = {
        let is_aab = config
            .out_apk
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.eq_ignore_ascii_case("aab"))
            .unwrap_or(false);
        if is_aab {
            config.out_apk.clone()
        } else {
            config.out_apk.with_extension("aab")
        }
    };
    let out_parent = match out_aab.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let out_stem = out_aab
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("app")
        .to_string();

    let bundletool = find_bundletool();
    let artifacts = build_linked_and_dex(&config.app_dir, true, &[], opts)?;

    fs::create_dir_all(&out_parent).map_err(|e| {
        format!(
            "Failed to create AAB output directory {}: {e}",
            out_parent.display()
        )
    })?;

    // Extract proto APK produced by `aapt2 link --proto-format`.
    let proto_extract_dir = artifacts.build_dir.join("proto_extract");
    fs::create_dir_all(&proto_extract_dir).map_err(|e| {
        format!(
            "Failed to create proto extract directory {}: {e}",
            proto_extract_dir.display()
        )
    })?;
    let proto_apk_abs = absolute_path(&artifacts.linked_apk)?;
    let mut extract_cmd = Command::new(&artifacts.jar);
    extract_cmd
        .env("JAVA_HOME", &artifacts.java_home)
        .current_dir(&proto_extract_dir)
        .arg("xf")
        .arg(&proto_apk_abs);
    run_step(&mut extract_cmd, "jar xf proto.apk")?;

    // Assemble AAB base module layout under <out_parent>/.ul_aab_base/.
    let base_dir = out_parent.join(".ul_aab_base");
    if base_dir.exists() {
        fs::remove_dir_all(&base_dir)
            .map_err(|e| format!("Failed to clean AAB staging dir {}: {e}", base_dir.display()))?;
    }
    let manifest_dir = base_dir.join("manifest");
    let dex_out_dir = base_dir.join("dex");
    for dir in [&manifest_dir, &dex_out_dir] {
        fs::create_dir_all(dir)
            .map_err(|e| format!("Failed to create directory {}: {e}", dir.display()))?;
    }

    let proto_manifest = proto_extract_dir.join("AndroidManifest.xml");
    if !proto_manifest.is_file() {
        return Err(format!(
            "aapt2 proto APK did not contain AndroidManifest.xml (checked {})",
            proto_manifest.display()
        ));
    }
    fs::copy(&proto_manifest, manifest_dir.join("AndroidManifest.xml")).map_err(|e| {
        format!(
            "Failed to copy proto AndroidManifest.xml from {}: {e}",
            proto_manifest.display()
        )
    })?;

    let proto_resources = proto_extract_dir.join("resources.pb");
    if !proto_resources.is_file() {
        return Err(format!(
            "aapt2 proto APK did not contain resources.pb (checked {})",
            proto_resources.display()
        ));
    }
    fs::copy(&proto_resources, base_dir.join("resources.pb")).map_err(|e| {
        format!(
            "Failed to copy resources.pb from {}: {e}",
            proto_resources.display()
        )
    })?;

    let mut dex_files = Vec::new();
    collect_files_with_ext(&artifacts.dex_dir, "dex", &mut dex_files)?;
    dex_files.sort();
    for dex_file in dex_files {
        if let Some(file_name) = dex_file.file_name() {
            fs::copy(&dex_file, dex_out_dir.join(file_name)).map_err(|e| {
                format!(
                    "Failed to copy {} into AAB dex/: {e}",
                    dex_file.display()
                )
            })?;
        }
    }

    let mut top_entries = vec!["manifest", "resources.pb", "dex"];
    let mut ignored_copies = Vec::new();
    let proto_res = proto_extract_dir.join("res");
    if proto_res.is_dir() {
        copy_dir_recursive(&proto_res, &base_dir.join("res"), &mut ignored_copies)?;
        top_entries.push("res");
    }
    let proto_assets = proto_extract_dir.join("assets");
    if proto_assets.is_dir() {
        copy_dir_recursive(&proto_assets, &base_dir.join("assets"), &mut ignored_copies)?;
        top_entries.push("assets");
    }
    let native_sos = merge_native_so_entries(&config.app_dir, &artifacts.prepared.extra_native_so_entries)?;
    if !native_sos.is_empty() {
        for (rel_path, src_path) in &native_sos {
            let dst_path = base_dir.join(rel_path);
            if let Some(parent) = dst_path.parent() {
                fs::create_dir_all(parent).map_err(|e| {
                    format!(
                        "Failed to create AAB native lib directory {}: {e}",
                        parent.display()
                    )
                })?;
            }
            fs::copy(src_path, &dst_path).map_err(|e| {
                format!(
                    "Failed to copy {} into AAB {}: {e}",
                    src_path.display(),
                    dst_path.display()
                )
            })?;
        }
        top_entries.push("lib");
    }

    // Zip the base module directory as base.zip (no META-INF/MANIFEST.MF via `cMf`).
    let base_zip = out_parent.join("base.zip");
    if base_zip.exists() {
        fs::remove_file(&base_zip)
            .map_err(|e| format!("Failed to remove existing {}: {e}", base_zip.display()))?;
    }
    let base_zip_abs = absolute_path(&base_zip)?;
    let mut zip_cmd = Command::new(&artifacts.jar);
    zip_cmd
        .env("JAVA_HOME", &artifacts.java_home)
        .current_dir(&base_dir)
        .arg("cMf")
        .arg(&base_zip_abs)
        .args(&top_entries);
    run_step(&mut zip_cmd, "jar cMf base.zip")?;

    let mut notes = artifacts.prepared.notes;

    let Some(bt_path) = bundletool else {
        let staging_dir = out_parent.join(format!("{out_stem}-aab-base"));
        if staging_dir.exists() {
            fs::remove_dir_all(&staging_dir).map_err(|e| {
                format!(
                    "Failed to replace existing staging dir {}: {e}",
                    staging_dir.display()
                )
            })?;
        }
        fs::rename(&base_dir, &staging_dir).map_err(|e| {
            format!(
                "Failed to move {} to {}: {e}",
                base_dir.display(),
                staging_dir.display()
            )
        })?;

        let key_alias = if config.key_alias.is_empty() {
            "<KEY_ALIAS>"
        } else {
            config.key_alias.as_str()
        };
        notes.extend([
            "bundletool not found (set BUNDLETOOL_JAR or add bundletool to PATH).".to_string(),
            format!(
                "Staged AAB base module at {} and archive at {}.",
                staging_dir.display(),
                base_zip.display()
            ),
            format!(
                "Build AAB: bundletool build-bundle --modules=\"{}\" --output=\"{}\" (or: java -jar bundletool.jar build-bundle --modules=\"{}\" --output=\"{}\")",
                base_zip.display(),
                out_aab.display(),
                base_zip.display(),
                out_aab.display()
            ),
            format!(
                "Sign AAB: jarsigner -verbose -sigalg SHA256withRSA -digestalg SHA-256 -keystore \"{}\" -storepass <STORE_PASS> -keypass <KEY_PASS> \"{}\" \"{}\"",
                config.keystore.display(),
                out_aab.display(),
                key_alias
            ),
        ]);

        return Ok(AndroidOrchestrationSummary {
            artifact_path: None,
            staging_dir: Some(staging_dir),
            signed: false,
            plugins_loaded: artifacts.prepared.plugins_loaded,
            permissions_merged: artifacts.prepared.permissions_merged,
            java_sources_staged: artifacts.prepared.java_sources_staged,
            wasm_output: artifacts.prepared.wasm_output,
            native_sos: artifacts.prepared.native_sos,
            notes,
        });
    };

    let jarsigner = artifacts.java_bin.join(doctor::exe_name("jarsigner"));
    if !jarsigner.is_file() {
        return Err(format!("jarsigner not found at {}", jarsigner.display()));
    }
    if config.key_alias.trim().is_empty() {
        return Err("Missing key alias required for jarsigner AAB signing.".to_string());
    }

    if !config.keystore.is_file() {
        if config.auto_create_debug_keystore {
            create_keystore(
                &config.keystore,
                &config.key_alias,
                &config.store_pass,
                DEFAULT_DEBUG_DNAME,
            )?;
        } else {
            return Err(format!("Keystore not found: {}", config.keystore.display()));
        }
    }

    if out_aab.exists() {
        fs::remove_file(&out_aab)
            .map_err(|e| format!("Failed to remove existing {}: {e}", out_aab.display()))?;
    }

    let is_jar = bt_path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.eq_ignore_ascii_case("jar"))
        .unwrap_or(false);
    let mut bt_cmd = if is_jar {
        let java = artifacts.java_bin.join(doctor::exe_name("java"));
        if !java.is_file() {
            return Err(format!("java not found at {}", java.display()));
        }
        let mut c = Command::new(&java);
        c.env("JAVA_HOME", &artifacts.java_home)
            .arg("-jar")
            .arg(&bt_path);
        c
    } else {
        let mut c = Command::new(&bt_path);
        c.env("JAVA_HOME", &artifacts.java_home);
        c
    };
    bt_cmd
        .arg("build-bundle")
        .arg(format!("--modules={}", base_zip.display()))
        .arg(format!("--output={}", out_aab.display()));
    run_step(&mut bt_cmd, "bundletool build-bundle")?;

    let key_pass = config.key_pass.as_deref().unwrap_or(&config.store_pass);
    let mut sign_cmd = Command::new(&jarsigner);
    sign_cmd
        .env("JAVA_HOME", &artifacts.java_home)
        .arg("-sigalg")
        .arg("SHA256withRSA")
        .arg("-digestalg")
        .arg("SHA-256")
        .arg("-keystore")
        .arg(&config.keystore)
        .arg("-storepass")
        .arg(&config.store_pass)
        .arg("-keypass")
        .arg(key_pass)
        .arg(&out_aab)
        .arg(&config.key_alias);
    run_step_with_secrets(
        &mut sign_cmd,
        "jarsigner",
        &[config.store_pass.as_str(), key_pass],
    )?;

    notes.push(format!(
        "Built and signed AAB using {} and jarsigner.",
        bt_path.display()
    ));
    let _ = fs::remove_file(&base_zip);
    let _ = fs::remove_dir_all(&base_dir);

    Ok(AndroidOrchestrationSummary {
        artifact_path: Some(out_aab),
        staging_dir: Some(base_dir),
        signed: true,
        plugins_loaded: artifacts.prepared.plugins_loaded,
        permissions_merged: artifacts.prepared.permissions_merged,
        java_sources_staged: artifacts.prepared.java_sources_staged,
        wasm_output: artifacts.prepared.wasm_output,
        native_sos: artifacts.prepared.native_sos,
        notes,
    })
}

pub fn package_android_aab(config: &AndroidPackageConfig) -> Result<AndroidAabResult, String> {
    let summary = package_android_aab_with_options(config, &AndroidBuildOptions::default())?;
    Ok(AndroidAabResult {
        aab_path: summary.artifact_path,
        staging_dir: summary.staging_dir.unwrap_or_default(),
        signed: summary.signed,
        notes: summary.notes,
    })
}

/// Install an APK onto a specific device (when `device_serial` is `Some`) and optionally
/// launch `<package_name>/.MainActivity`.
pub fn deploy_android_apk_to_device(
    apk_path: &Path,
    package_name: &str,
    device_serial: Option<&str>,
) -> Result<(), String> {
    if !apk_path.is_file() {
        return Err(format!("APK not found: {}", apk_path.display()));
    }
    let adb = doctor::find_adb()
        .ok_or_else(|| "adb not found in Android SDK platform-tools or PATH.".to_string())?;
    let serial = device_serial.map(str::trim).filter(|s| !s.is_empty());

    let mut install_cmd = Command::new(&adb);
    if let Some(s) = serial {
        install_cmd.arg("-s").arg(s);
    }
    install_cmd.arg("install").arg("-r").arg(apk_path);
    run_step(&mut install_cmd, "adb install")?;

    let pkg = package_name.trim();
    if !pkg.is_empty() {
        let mut start_cmd = Command::new(&adb);
        if let Some(s) = serial {
            start_cmd.arg("-s").arg(s);
        }
        start_cmd
            .arg("shell")
            .arg("am")
            .arg("start")
            .arg("-n")
            .arg(format!("{pkg}/.MainActivity"));
        run_step(&mut start_cmd, "adb shell am start")?;
    }

    Ok(())
}

pub fn deploy_android_apk(apk_path: &Path, package_id: Option<&str>) -> Result<(), String> {
    deploy_android_apk_to_device(apk_path, package_id.unwrap_or(""), None)
}

fn resolve_android_pid(adb: &Path, device_serial: Option<&str>, package_name: &str) -> Option<String> {
    let mut cmd = Command::new(adb);
    sanitize_child_command(&mut cmd);
    if let Some(s) = device_serial.map(str::trim).filter(|s| !s.is_empty()) {
        cmd.arg("-s").arg(s);
    }
    cmd.arg("shell").arg("pidof").arg("-s").arg(package_name);
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let pid = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !pid.is_empty() && pid.bytes().all(|b| b.is_ascii_digit()) {
        Some(pid)
    } else {
        None
    }
}

/// Build an `adb [-s <serial>] logcat` command ready for streaming live device logs.
pub fn android_logcat_command(
    package_name: Option<&str>,
    device_serial: Option<&str>,
) -> Result<Command, String> {
    let adb = doctor::find_adb()
        .ok_or_else(|| "adb not found in Android SDK platform-tools or PATH.".to_string())?;
    let mut cmd = Command::new(&adb);
    sanitize_child_command(&mut cmd);
    if let Some(s) = device_serial.map(str::trim).filter(|s| !s.is_empty()) {
        cmd.arg("-s").arg(s);
    }
    cmd.arg("logcat").arg("-T").arg("1");
    if let Some(pkg) = package_name.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(pid) = resolve_android_pid(&adb, device_serial, pkg) {
            cmd.arg(format!("--pid={pid}"));
        } else {
            cmd.arg("-s").arg("ULang:V").arg("AndroidRuntime:E");
        }
    }
    Ok(cmd)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDirGuard(PathBuf);

    impl TempDirGuard {
        fn new(label: &str) -> Self {
            let seq = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = env::temp_dir().join(format!(
                "ul_android_test_{label}_{}_{seq}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn bump_manifest_version_code_increments_and_preserves_xml() {
        let tmp = TempDirGuard::new("bump_ok");
        let manifest = tmp.path().join("AndroidManifest.xml");
        let original = r#"<?xml version="1.0" encoding="utf-8"?>
<!-- android:versionCode="999" -->
<manifest xmlns:android="http://schemas.android.com/apk/res/android"
    package="dev.ulang.demo"
    android:versionCode="7"
    android:versionName="1.2.3">
    <application android:label="Demo" />
</manifest>
"#;
        fs::write(&manifest, original).unwrap();

        let next = bump_manifest_version_code(&manifest).unwrap();
        assert_eq!(next, 8);
        let updated = fs::read_to_string(&manifest).unwrap();
        assert!(updated.contains("<!-- android:versionCode=\"999\" -->"));
        assert!(updated.contains("android:versionCode=\"8\""));
        assert!(updated.contains("android:versionName=\"1.2.3\""));
        assert_eq!(updated, original.replace("versionCode=\"7\"", "versionCode=\"8\""));

        let next2 = bump_manifest_version_code(&manifest).unwrap();
        assert_eq!(next2, 9);
    }

    #[test]
    fn bump_manifest_version_code_errors_when_missing_invalid_or_overflow() {
        let tmp = TempDirGuard::new("bump_err");

        let missing = tmp.path().join("missing.xml");
        fs::write(&missing, "<manifest package=\"dev.ulang.demo\" />").unwrap();
        let err = bump_manifest_version_code(&missing).unwrap_err();
        assert!(err.contains("Missing android:versionCode"), "unexpected: {err}");

        let invalid = tmp.path().join("invalid.xml");
        fs::write(&invalid, "<manifest android:versionCode=\"abc\" />").unwrap();
        let err = bump_manifest_version_code(&invalid).unwrap_err();
        assert!(err.contains("Invalid android:versionCode"), "unexpected: {err}");

        let overflow = tmp.path().join("overflow.xml");
        fs::write(
            &overflow,
            format!("<manifest android:versionCode=\"{}\" />", u32::MAX),
        )
        .unwrap();
        let err = bump_manifest_version_code(&overflow).unwrap_err();
        assert!(err.contains("overflow"), "unexpected: {err}");
    }

    #[test]
    fn install_mipmap_icons_copies_mipmap_dirs_and_nested_res() {
        let tmp = TempDirGuard::new("icons_dir");
        let direct_src = tmp.path().join("direct_res");
        fs::create_dir_all(direct_src.join("mipmap-mdpi")).unwrap();
        fs::create_dir_all(direct_src.join("mipmap-xxxhdpi")).unwrap();
        fs::write(direct_src.join("mipmap-mdpi/ic_launcher.png"), b"mdpi").unwrap();
        fs::write(direct_src.join("mipmap-xxxhdpi/ic_launcher.png"), b"xxxhdpi").unwrap();
        fs::write(direct_src.join("mipmap-xxxhdpi/ic_launcher_round.png"), b"round").unwrap();

        let app_dir = tmp.path().join("app1");
        let copied = install_mipmap_icons(&app_dir, &direct_src).unwrap();
        assert_eq!(copied.len(), 3);
        assert_eq!(
            fs::read(app_dir.join("res/mipmap-mdpi/ic_launcher.png")).unwrap(),
            b"mdpi"
        );
        assert_eq!(
            fs::read(app_dir.join("res/mipmap-xxxhdpi/ic_launcher_round.png")).unwrap(),
            b"round"
        );

        let nested_src = tmp.path().join("iconkitchen");
        fs::create_dir_all(nested_src.join("res/mipmap-hdpi")).unwrap();
        fs::write(nested_src.join("res/mipmap-hdpi/ic_launcher.png"), b"hdpi").unwrap();

        let app_dir2 = tmp.path().join("app2");
        let copied2 = install_mipmap_icons(&app_dir2, &nested_src).unwrap();
        assert_eq!(copied2.len(), 1);
        assert_eq!(
            fs::read(app_dir2.join("res/mipmap-hdpi/ic_launcher.png")).unwrap(),
            b"hdpi"
        );
    }

    #[test]
    fn install_mipmap_icons_copies_single_png() {
        let tmp = TempDirGuard::new("icons_png");
        let icon = tmp.path().join("logo.png");
        fs::write(&icon, b"PNGDATA").unwrap();

        let app_dir = tmp.path().join("app");
        let copied = install_mipmap_icons(&app_dir, &icon).unwrap();
        let expected = app_dir.join("res/mipmap-xxxhdpi/ic_launcher.png");
        assert_eq!(copied, vec![expected.clone()]);
        assert_eq!(fs::read(&expected).unwrap(), b"PNGDATA");
    }

    #[test]
    fn scrub_secret_redacts_passwords_without_leaking() {
        let store_pass = "Sup3r$ecretStore!";
        let key_pass = "An0ther$ecretKey!";
        let raw = format!(
            "jarsigner failed with -storepass {store_pass} -keypass {key_pass} (repeat {store_pass})"
        );
        let scrubbed_single = scrub_secret(&raw, store_pass);
        assert!(!scrubbed_single.contains(store_pass));
        assert!(scrubbed_single.contains("[REDACTED]"));

        let scrubbed_both = scrub_secrets(&raw, &[store_pass, key_pass]);
        assert!(!scrubbed_both.contains(store_pass));
        assert!(!scrubbed_both.contains(key_pass));
        assert_eq!(scrubbed_both.matches("[REDACTED]").count(), 3);

        assert_eq!(scrub_secret("hello", ""), "hello");
    }

    #[test]
    fn merge_manifest_permissions_and_features_idempotent_and_ignores_comments() {
        let original = r#"<?xml version="1.0" encoding="utf-8"?>
<manifest xmlns:android="http://schemas.android.com/apk/res/android"
    package="dev.ulang.demo"
    android:versionCode="1">
    <!-- <uses-permission android:name="android.permission.CAMERA" /> -->
    <!-- <uses-feature android:name="android.hardware.camera" android:required="false" /> -->
    <uses-permission android:name="android.permission.INTERNET" />
    <application android:label="Demo" />
</manifest>
"#;
        let perms = vec![
            "android.permission.INTERNET".to_string(),
            "android.permission.CAMERA".to_string(),
            "android.permission.CAMERA".to_string(),
        ];
        let feats = vec!["android.hardware.camera".to_string()];

        let merged = merge_manifest_permissions_and_features(original, &perms, &feats).unwrap();
        assert_eq!(merged.matches("<uses-permission android:name=\"android.permission.INTERNET\"").count(), 1);
        let active_part = merged.replace(
            "<!-- <uses-permission android:name=\"android.permission.CAMERA\" /> -->",
            "",
        );
        assert_eq!(
            active_part
                .matches("<uses-permission android:name=\"android.permission.CAMERA\" />")
                .count(),
            1
        );
        assert!(merged.contains(
            "    <uses-feature android:name=\"android.hardware.camera\" android:required=\"false\" />"
        ));
        let cam_pos = merged.find("    <uses-permission android:name=\"android.permission.CAMERA\"").unwrap();
        let app_pos = merged.find("    <application").unwrap();
        assert!(cam_pos < app_pos);

        // Idempotent second pass.
        let merged_again = merge_manifest_permissions_and_features(&merged, &perms, &feats).unwrap();
        assert_eq!(merged_again, merged);

        // File helper returns count and avoids rewriting when unchanged.
        let tmp = TempDirGuard::new("merge_file");
        let manifest = tmp.path().join("AndroidManifest.xml");
        fs::write(&manifest, original).unwrap();
        assert_eq!(merge_manifest_file(&manifest, &perms, &feats).unwrap(), 2);
        assert_eq!(merge_manifest_file(&manifest, &perms, &feats).unwrap(), 0);
    }

    #[test]
    fn merge_manifest_permissions_and_features_xml_escapes_and_handles_missing_application() {
        let minimal = r#"<manifest package="dev.ulang.demo">
</manifest>
"#;
        let perms = vec!["com.example.PERM&<\"A\">'".to_string()];
        let feats = vec!["android.hardware.foo&bar".to_string()];
        let merged = merge_manifest_permissions_and_features(minimal, &perms, &feats).unwrap();
        let expected_perm =
            "<uses-permission android:name=\"com.example.PERM&amp;&lt;&quot;A&quot;&gt;&apos;\" />";
        let expected_feat =
            "<uses-feature android:name=\"android.hardware.foo&amp;bar\" android:required=\"false\" />";
        assert!(merged.contains(expected_perm), "got:\n{merged}");
        assert!(merged.contains(expected_feat), "got:\n{merged}");
        assert!(merged.find(expected_perm).unwrap() < merged.find("</manifest>").unwrap());

        // Re-merging with the same unescaped name skips the escaped existing tag.
        let merged_twice = merge_manifest_permissions_and_features(&merged, &perms, &feats).unwrap();
        assert_eq!(merged_twice, merged);

        // Missing both <application> and </manifest> errors clearly.
        let err = merge_manifest_permissions_and_features("<broken />", &perms, &[]).unwrap_err();
        assert!(err.contains("missing <application> and </manifest>"), "unexpected: {err}");
    }

    #[test]
    fn collect_native_so_entries_finds_abi_libs_sorted() {
        let tmp = TempDirGuard::new("native_sos");
        let app_dir = tmp.path().join("app");
        assert!(collect_native_so_entries(&app_dir).unwrap().is_empty());

        fs::create_dir_all(app_dir.join("lib/x86_64")).unwrap();
        fs::create_dir_all(app_dir.join("lib/arm64-v8a")).unwrap();
        fs::write(app_dir.join("lib/x86_64/libuapp.so"), b"x86").unwrap();
        fs::write(app_dir.join("lib/arm64-v8a/libuapp.so"), b"arm64").unwrap();
        fs::write(app_dir.join("lib/arm64-v8a/libextra.so"), b"extra").unwrap();
        fs::write(app_dir.join("lib/arm64-v8a/README.txt"), b"ignore").unwrap();
        fs::write(app_dir.join("lib/stray.so"), b"ignore").unwrap();

        let entries = collect_native_so_entries(&app_dir).unwrap();
        let rels: Vec<&str> = entries.iter().map(|(r, _)| r.as_str()).collect();
        assert_eq!(
            rels,
            vec![
                "lib/arm64-v8a/libextra.so",
                "lib/arm64-v8a/libuapp.so",
                "lib/x86_64/libuapp.so",
            ]
        );
    }

    #[test]
    fn android_ul_mode_parse_valid_and_invalid() {
        assert_eq!(AndroidUlMode::parse("none").unwrap(), AndroidUlMode::None);
        assert_eq!(AndroidUlMode::parse("NONE").unwrap(), AndroidUlMode::None);
        assert_eq!(AndroidUlMode::parse("  Wasm ").unwrap(), AndroidUlMode::Wasm);
        assert_eq!(
            AndroidUlMode::parse("native-so").unwrap(),
            AndroidUlMode::NativeSo
        );
        assert_eq!(
            AndroidUlMode::parse("Native-SO").unwrap(),
            AndroidUlMode::NativeSo
        );
        assert_eq!(
            "native-so".parse::<AndroidUlMode>().unwrap(),
            AndroidUlMode::NativeSo
        );
        assert!(AndroidUlMode::parse("").is_err());
        assert!(AndroidUlMode::parse("native_so").is_err());
        assert!(AndroidUlMode::parse("apk").is_err());
    }

    #[test]
    fn prepare_plugins_merges_manifest_and_stages_java_non_destructively() {
        let tmp = TempDirGuard::new("prepare_plugins");
        let app_dir = tmp.path().join("app");
        let src_dir = app_dir.join("src");
        let build_dir = app_dir.join("build");
        fs::create_dir_all(&src_dir).unwrap();

        let manifest_xml = r#"<?xml version="1.0" encoding="utf-8"?>
<manifest xmlns:android="http://schemas.android.com/apk/res/android"
    package="dev.ulang.demo"
    android:versionCode="1">
    <uses-permission android:name="android.permission.INTERNET" />
    <application android:label="Demo" />
</manifest>
"#;
        let manifest_path = app_dir.join("AndroidManifest.xml");
        fs::write(&manifest_path, manifest_xml).unwrap();
        let main_java = src_dir.join("MainActivity.java");
        fs::write(&main_java, "class MainActivity {}\n").unwrap();

        let plugin_dir = app_dir.join("plugins/nfc");
        fs::create_dir_all(plugin_dir.join("src")).unwrap();
        let plugin_toml = r#"
[plugin]
name = "ul-nfc"
version = "0.1.0"

[android]
min_sdk = 26
permissions = ["android.permission.NFC", "android.permission.INTERNET"]
features = ["android.hardware.nfc"]
java_sources = ["src/NfcBridge.java"]
kotlin_sources = ["src/NfcHelper.kt"]
maven_deps = ["androidx.annotation:annotation:1.8.2"]
proguard_rules = ["consumer-rules.pro"]
manifest_snippets = ['<meta-data android:name="ul.nfc" android:value="1" />']
"#;
        fs::write(plugin_dir.join("ul-plugin.toml"), plugin_toml).unwrap();
        fs::write(
            plugin_dir.join("src/NfcBridge.java"),
            "class NfcBridge {}\n",
        )
        .unwrap();

        let opts = AndroidBuildOptions {
            permissions: vec!["android.permission.VIBRATE".to_string()],
            features: vec!["android.hardware.usb.host".to_string()],
            plugin_paths: vec![PathBuf::from("plugins/nfc")],
            ..AndroidBuildOptions::default()
        };

        let prepared = prepare_android_plugins_and_ul(&app_dir, &build_dir, &opts).unwrap();
        assert_eq!(prepared.plugins_loaded, vec!["ul-nfc"]);
        assert_eq!(prepared.permissions_merged, 4);
        assert_eq!(prepared.java_sources_staged, 1);
        assert_eq!(prepared.wasm_output, None);
        assert!(prepared.native_sos.is_empty());

        // User's original manifest and src/ remain completely untouched.
        assert_eq!(fs::read_to_string(&manifest_path).unwrap(), manifest_xml);
        assert!(!src_dir.join("NfcBridge.java").exists());
        assert_eq!(
            fs::read_to_string(&main_java).unwrap(),
            "class MainActivity {}\n"
        );

        // Merged manifest written under build/AndroidManifest.merged.xml.
        let merged_path = build_dir.join("AndroidManifest.merged.xml");
        assert_eq!(prepared.manifest_override.as_deref(), Some(merged_path.as_path()));
        let merged_xml = fs::read_to_string(&merged_path).unwrap();
        assert!(merged_xml.contains("android.permission.NFC"));
        assert!(merged_xml.contains("android.permission.VIBRATE"));
        assert!(merged_xml.contains("android.hardware.nfc"));
        assert!(merged_xml.contains("android.hardware.usb.host"));
        assert_eq!(
            merged_xml
                .matches("android.permission.INTERNET")
                .count(),
            1
        );

        // Plugin Java source staged under build/plugin_src/<plugin>/<rel_path>.
        let staged_java = build_dir.join("plugin_src/ul-nfc/src/NfcBridge.java");
        assert!(staged_java.is_file());
        assert_eq!(
            fs::read_to_string(&staged_java).unwrap(),
            "class NfcBridge {}\n"
        );
        assert_eq!(prepared.extra_java_dirs, vec![build_dir.join("plugin_src")]);

        // Honest notes emitted for unsupported CLI SDK features.
        let joined_notes = prepared.notes.join("\n");
        assert!(joined_notes.contains("Kotlin"), "notes: {joined_notes}");
        assert!(joined_notes.contains("Maven"), "notes: {joined_notes}");
        assert!(joined_notes.contains("ProGuard"), "notes: {joined_notes}");
        assert!(joined_notes.contains("manifest snippet"), "notes: {joined_notes}");
    }
}
