//! Apple platform packager for macOS (`.app`/`.dmg`) and iOS (`.app`/`.ipa`).

use super::doctor;
use super::web;
use crate::ai_assistant::sanitize_child_command;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const DEFAULT_APP_NAME: &str = "U-Lang-App";
const DEFAULT_BUNDLE_ID: &str = "dev.ulang.app";
const DEFAULT_VERSION: &str = "0.1.0";
const DEFAULT_MACOS_MIN_OS: &str = "12.0";
const DEFAULT_IOS_MIN_OS: &str = "15.0";
const ICON_FILE_NAME: &str = "AppIcon.icns";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppleTarget {
    Macos,
    IosSim,
    Ios,
}

impl AppleTarget {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "macos" => Ok(Self::Macos),
            "ios-sim" => Ok(Self::IosSim),
            "ios" => Ok(Self::Ios),
            other => Err(format!(
                "Unsupported Apple target '{other}'. Expected one of: macos, ios-sim, ios."
            )),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Macos => "macos",
            Self::IosSim => "ios-sim",
            Self::Ios => "ios",
        }
    }

    fn default_min_os(self) -> &'static str {
        match self {
            Self::Macos => DEFAULT_MACOS_MIN_OS,
            Self::IosSim | Self::Ios => DEFAULT_IOS_MIN_OS,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ApplePackageConfig {
    pub entry: PathBuf,
    pub out_dir: PathBuf,
    pub app_name: String,
    pub bundle_id: String,
    pub version: String,
    pub min_os: String,
    pub icon_icns: Option<PathBuf>,
    pub target: AppleTarget,
    pub optimize: bool,
    pub sign_identity: Option<String>,
    pub provisioning_profile: Option<PathBuf>,
    pub create_dmg: bool,
    pub notarize_profile: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ApplePackageResult {
    pub bundle_path: PathBuf,
    pub archive_path: Option<PathBuf>,
    pub signed: bool,
    pub files_written: Vec<PathBuf>,
    pub notes: Vec<String>,
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

enum AppleCompiler {
    Clang(PathBuf),
    Zig(PathBuf),
}

impl AppleCompiler {
    fn path(&self) -> &Path {
        match self {
            Self::Clang(p) | Self::Zig(p) => p,
        }
    }

    fn label(&self) -> &'static str {
        match self {
            Self::Clang(_) => "clang",
            Self::Zig(_) => "zig cc",
        }
    }
}

fn effective_or_default<'a>(value: &'a str, fallback: &'a str) -> &'a str {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        fallback
    } else {
        trimmed
    }
}

fn effective_min_os(config: &ApplePackageConfig) -> &str {
    effective_or_default(&config.min_os, config.target.default_min_os())
}

fn sanitize_version_for_filename(version: &str) -> String {
    let cleaned: String = version
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '+' | '-' | '~') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches(|c| c == '-' || c == '.');
    if trimmed.is_empty() {
        DEFAULT_VERSION.to_string()
    } else {
        trimmed.to_string()
    }
}

/// Convert an arbitrary display name into a safe Apple `.app` bundle and executable name.
pub fn sanitize_bundle_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut last_dash = false;

    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            last_dash = false;
        } else if ch == '_' {
            if !out.is_empty() {
                out.push('_');
                last_dash = false;
            }
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
    }

    let trimmed = out.trim_matches(|c| c == '-' || c == '_' || c == '.');
    if trimmed.is_empty() {
        DEFAULT_APP_NAME.to_string()
    } else {
        trimmed.to_string()
    }
}

/// Escape special XML characters for safe embedding in UTF-8 plist text nodes.
pub fn xml_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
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

/// Generate a valid Apple Property List XML 1.0 `Info.plist` for macOS `.app` bundles.
pub fn generate_macos_info_plist(config: &ApplePackageConfig, exec_name: &str) -> String {
    let safe_exec = effective_or_default(exec_name, DEFAULT_APP_NAME);
    let display_name = effective_or_default(&config.app_name, safe_exec);
    let bundle_id = effective_or_default(&config.bundle_id, DEFAULT_BUNDLE_ID);
    let version = effective_or_default(&config.version, DEFAULT_VERSION);
    let min_os = effective_or_default(&config.min_os, DEFAULT_MACOS_MIN_OS);

    let icon_entry = if config.icon_icns.is_some() {
        format!(
            "    <key>CFBundleIconFile</key>\n    <string>{}</string>\n",
            xml_escape(ICON_FILE_NAME)
        )
    } else {
        String::new()
    };

    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>en</string>
    <key>CFBundleDisplayName</key>
    <string>{esc_name}</string>
    <key>CFBundleExecutable</key>
    <string>{esc_exec}</string>
{icon_entry}    <key>CFBundleIdentifier</key>
    <string>{esc_id}</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>{esc_name}</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>{esc_ver}</string>
    <key>CFBundleVersion</key>
    <string>{esc_ver}</string>
    <key>LSMinimumSystemVersion</key>
    <string>{esc_min_os}</string>
    <key>NSHighResolutionCapable</key>
    <true/>
</dict>
</plist>
"#,
        esc_name = xml_escape(display_name),
        esc_exec = xml_escape(safe_exec),
        icon_entry = icon_entry,
        esc_id = xml_escape(bundle_id),
        esc_ver = xml_escape(version),
        esc_min_os = xml_escape(min_os),
    )
}

/// Generate a valid Apple Property List XML 1.0 `Info.plist` for iOS / iOS Simulator `.app` bundles.
pub fn generate_ios_info_plist(config: &ApplePackageConfig, exec_name: &str) -> String {
    let safe_exec = effective_or_default(exec_name, DEFAULT_APP_NAME);
    let display_name = effective_or_default(&config.app_name, safe_exec);
    let bundle_id = effective_or_default(&config.bundle_id, DEFAULT_BUNDLE_ID);
    let version = effective_or_default(&config.version, DEFAULT_VERSION);
    let min_os = effective_or_default(&config.min_os, DEFAULT_IOS_MIN_OS);

    let icon_entry = if config.icon_icns.is_some() {
        format!(
            "    <key>CFBundleIconFile</key>\n    <string>{}</string>\n",
            xml_escape(ICON_FILE_NAME)
        )
    } else {
        String::new()
    };

    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>en</string>
    <key>CFBundleDisplayName</key>
    <string>{esc_name}</string>
    <key>CFBundleExecutable</key>
    <string>{esc_exec}</string>
{icon_entry}    <key>CFBundleIdentifier</key>
    <string>{esc_id}</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>{esc_name}</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>{esc_ver}</string>
    <key>CFBundleVersion</key>
    <string>{esc_ver}</string>
    <key>LSRequiresIPhoneOS</key>
    <true/>
    <key>MinimumOSVersion</key>
    <string>{esc_min_os}</string>
    <key>UIDeviceFamily</key>
    <array>
        <integer>1</integer>
        <integer>2</integer>
    </array>
    <key>UILaunchScreen</key>
    <dict/>
    <key>UISupportedInterfaceOrientations</key>
    <array>
        <string>UIInterfaceOrientationPortrait</string>
        <string>UIInterfaceOrientationLandscapeLeft</string>
        <string>UIInterfaceOrientationLandscapeRight</string>
    </array>
</dict>
</plist>
"#,
        esc_name = xml_escape(display_name),
        esc_exec = xml_escape(safe_exec),
        icon_entry = icon_entry,
        esc_id = xml_escape(bundle_id),
        esc_ver = xml_escape(version),
        esc_min_os = xml_escape(min_os),
    )
}

fn format_cmd_failure(label: &str, output: &Output) -> String {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let mut msg = format!("{label} failed (exit {:?})", output.status.code());
    if !stdout.trim().is_empty() {
        msg.push_str("\nstdout:\n");
        msg.push_str(stdout.trim());
    }
    if !stderr.trim().is_empty() {
        msg.push_str("\nstderr:\n");
        msg.push_str(stderr.trim());
    }
    msg
}

fn set_executable(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(path)
            .map_err(|e| format!("Failed to stat {}: {e}", path.display()))?
            .permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms)
            .map_err(|e| format!("Failed to set executable mode on {}: {e}", path.display()))?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

fn find_gui_runtime_dir() -> Option<PathBuf> {
    if let Some(dir) = env::var_os("UL_RUNTIME_DIR") {
        if !dir.is_empty() {
            let cand = PathBuf::from(dir).join("gui");
            if cand.join("u_gui.h").is_file() && cand.join("u_gui_native.c").is_file() {
                return Some(cand);
            }
        }
    }

    for rel in ["./runtime/gui", "../runtime/gui"] {
        let cand = PathBuf::from(rel);
        if cand.join("u_gui.h").is_file() && cand.join("u_gui_native.c").is_file() {
            return Some(cand);
        }
    }

    if let Ok(exe) = env::current_exe() {
        for ancestor in exe.ancestors().skip(1).take(5) {
            let cand = ancestor.join("runtime").join("gui");
            if cand.join("u_gui.h").is_file() && cand.join("u_gui_native.c").is_file() {
                return Some(cand);
            }
        }
    }

    None
}

fn check_apple_gui_support(target: AppleTarget, has_gui: bool) -> Result<(), String> {
    if has_gui && matches!(target, AppleTarget::IosSim | AppleTarget::Ios) {
        return Err(format!(
            "GUI mode is not yet supported for Apple target '{}': native UIKit widgets are not implemented (runtime/gui/u_gui_native.c only provides the macOS AppKit/Cocoa desktop backend). Build a non-GUI U-Lang entry for iOS, or target 'macos' for desktop GUI.",
            target.as_str()
        ));
    }
    Ok(())
}

fn find_apple_compiler() -> Result<AppleCompiler, String> {
    if let Some(clang) = doctor::find_in_path("clang") {
        return Ok(AppleCompiler::Clang(clang));
    }
    if let Some(zig) = web::find_zig_exe() {
        return Ok(AppleCompiler::Zig(zig));
    }
    Err(
        "No Apple C compiler found. Install Xcode Command Line Tools ('clang') or 'zig' (ZIG_HOME / PATH / ./zig/)."
            .to_string(),
    )
}

fn xcrun_sdk_path(sdk: &str) -> Result<String, String> {
    let xcrun = doctor::find_in_path("xcrun")
        .ok_or_else(|| "xcrun not found on PATH; install Xcode Command Line Tools.".to_string())?;
    let mut cmd = Command::new(&xcrun);
    sanitize_child_command(&mut cmd);
    cmd.arg("--sdk").arg(sdk).arg("--show-sdk-path");
    let output = cmd
        .output()
        .map_err(|e| format!("Failed to invoke xcrun ({}): {e}", xcrun.display()))?;
    if !output.status.success() {
        return Err(format_cmd_failure(
            &format!("xcrun --sdk {sdk} --show-sdk-path"),
            &output,
        ));
    }
    let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if path.is_empty() {
        return Err(format!("xcrun returned an empty SDK path for '{sdk}'."));
    }
    Ok(path)
}

fn build_on_macos(
    config: &ApplePackageConfig,
    safe_name: &str,
    bundle_path: &Path,
    exec_path: &Path,
    files_written: &mut Vec<PathBuf>,
    notes: &mut Vec<String>,
) -> Result<(Option<PathBuf>, bool), String> {
    let src = fs::read_to_string(&config.entry).map_err(|e| {
        format!(
            "Failed to read entry file {}: {e}",
            config.entry.display()
        )
    })?;

    let filename = config.entry.display().to_string();
    let compiled = crate::compile_to_c_with_dir(&src, config.entry.parent(), config.optimize)
        .map_err(|diags| {
            diags
                .iter()
                .map(|d| d.format_with_source(&filename, Some(&src)))
                .collect::<Vec<_>>()
                .join("\n")
        })?;

    check_apple_gui_support(config.target, compiled.has_gui)?;

    let compiler = find_apple_compiler()?;
    let temp_dir = config.out_dir.join(".ul_apple_build");
    if temp_dir.exists() {
        let _ = fs::remove_dir_all(&temp_dir);
    }
    fs::create_dir_all(&temp_dir).map_err(|e| {
        format!(
            "Failed to create temp build directory {}: {e}",
            temp_dir.display()
        )
    })?;
    let _temp_guard = TempDirGuard(temp_dir.clone());

    let temp_c = temp_dir.join("app.c");
    fs::write(&temp_c, &compiled.c_code).map_err(|e| {
        format!(
            "Failed to write generated C file {}: {e}",
            temp_c.display()
        )
    })?;

    let min_os = effective_min_os(config);
    let mut cmd = Command::new(compiler.path());
    sanitize_child_command(&mut cmd);
    if matches!(compiler, AppleCompiler::Zig(_)) {
        cmd.arg("cc");
    }
    cmd.arg("-std=c99")
        .arg(if config.optimize { "-O2" } else { "-O0" });

    match config.target {
        AppleTarget::Macos => {
            cmd.arg(format!("-mmacosx-version-min={min_os}"));
        }
        AppleTarget::IosSim => {
            if matches!(compiler, AppleCompiler::Zig(_)) {
                return Err(
                    "iOS Simulator builds require Xcode's 'clang' with the iphonesimulator SDK."
                        .to_string(),
                );
            }
            let sdk = xcrun_sdk_path("iphonesimulator")?;
            cmd.arg("-isysroot")
                .arg(sdk)
                .arg(format!("-mios-simulator-version-min={min_os}"));
        }
        AppleTarget::Ios => {
            if matches!(compiler, AppleCompiler::Zig(_)) {
                return Err(
                    "iOS device builds require Xcode's 'clang' with the iphoneos SDK."
                        .to_string(),
                );
            }
            let sdk = xcrun_sdk_path("iphoneos")?;
            cmd.arg("-arch")
                .arg("arm64")
                .arg("-isysroot")
                .arg(sdk)
                .arg(format!("-miphoneos-version-min={min_os}"));
        }
    }

    cmd.arg("-o").arg(exec_path).arg(&temp_c);

    if compiled.has_gui {
        check_apple_gui_support(config.target, true)?;
        let gui_dir = find_gui_runtime_dir().ok_or_else(|| {
            "GUI runtime not found (expected runtime/gui/u_gui.h & u_gui_native.c; set UL_RUNTIME_DIR)"
                .to_string()
        })?;
        cmd.arg(format!("-I{}", gui_dir.display()))
            .arg(gui_dir.join("u_gui_native.c"))
            .arg("-framework")
            .arg("Cocoa")
            .arg("-framework")
            .arg("CoreGraphics");
    } else if matches!(config.target, AppleTarget::IosSim | AppleTarget::Ios) {
        notes.push(
            "Built standalone non-GUI iOS executable keeping U-Lang's main(). For Swift/UIKit app embedding (@main / AppDelegate.swift), compile the generated C with -Dmain=u_program_main and runtime/mobile_entry.c with -DU_PROGRAM_MAIN=u_program_main (see mobile/ios/build.sh)."
                .to_string(),
        );
    }

    if compiled.uses_async || compiled.uses_actors {
        cmd.arg("-pthread");
    }

    let output = cmd.output().map_err(|e| {
        format!(
            "Failed to invoke {} ({}): {e}",
            compiler.label(),
            compiler.path().display()
        )
    })?;
    if !output.status.success() {
        return Err(format_cmd_failure(
            &format!("{} {} build", compiler.label(), config.target.as_str()),
            &output,
        ));
    }

    set_executable(exec_path)?;
    files_written.push(exec_path.to_path_buf());

    let mut signed = false;
    if let Some(identity) = config
        .sign_identity
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let codesign = doctor::find_in_path("codesign")
            .ok_or_else(|| "codesign not found on PATH; cannot sign bundle.".to_string())?;
        let mut sign_cmd = Command::new(&codesign);
        sanitize_child_command(&mut sign_cmd);
        sign_cmd.arg("--force").arg("--deep").arg("--sign").arg(identity);
        if config.target == AppleTarget::Macos {
            sign_cmd.arg("--options").arg("runtime");
        }
        sign_cmd.arg(bundle_path);

        let sign_out = sign_cmd
            .output()
            .map_err(|e| format!("Failed to invoke codesign ({}): {e}", codesign.display()))?;
        if !sign_out.status.success() {
            return Err(format_cmd_failure("codesign", &sign_out));
        }
        signed = true;
    }

    let file_version = sanitize_version_for_filename(&config.version);
    let mut archive_path = None;

    match config.target {
        AppleTarget::Macos if config.create_dmg => {
            let hdiutil = doctor::find_in_path("hdiutil")
                .ok_or_else(|| "hdiutil not found on PATH; cannot create .dmg.".to_string())?;
            let dmg_path = config
                .out_dir
                .join(format!("{safe_name}-{file_version}.dmg"));
            if dmg_path.exists() {
                let _ = fs::remove_file(&dmg_path);
            }
            let vol_name = effective_or_default(&config.app_name, safe_name);

            let mut dmg_cmd = Command::new(&hdiutil);
            sanitize_child_command(&mut dmg_cmd);
            dmg_cmd
                .arg("create")
                .arg("-volname")
                .arg(vol_name)
                .arg("-srcfolder")
                .arg(bundle_path)
                .arg("-ov")
                .arg("-format")
                .arg("UDZO")
                .arg(&dmg_path);

            let dmg_out = dmg_cmd
                .output()
                .map_err(|e| format!("Failed to invoke hdiutil ({}): {e}", hdiutil.display()))?;
            if !dmg_out.status.success() {
                return Err(format_cmd_failure("hdiutil create", &dmg_out));
            }
            files_written.push(dmg_path.clone());
            archive_path = Some(dmg_path);
        }
        AppleTarget::Ios => {
            let zip_exe = doctor::find_in_path("zip")
                .ok_or_else(|| "zip not found on PATH; cannot create .ipa.".to_string())?;
            let ipa_stage = temp_dir.join("ipa");
            let payload_dir = ipa_stage.join("Payload");
            let staged_app = payload_dir.join(format!("{safe_name}.app"));
            copy_dir_recursive(bundle_path, &staged_app)?;

            let ipa_path = config
                .out_dir
                .join(format!("{safe_name}-{file_version}.ipa"));
            if ipa_path.exists() {
                let _ = fs::remove_file(&ipa_path);
            }

            let abs_ipa = if ipa_path.is_absolute() {
                ipa_path.clone()
            } else {
                env::current_dir()
                    .map_err(|e| format!("Failed to resolve current directory: {e}"))?
                    .join(&ipa_path)
            };

            let mut zip_cmd = Command::new(&zip_exe);
            sanitize_child_command(&mut zip_cmd);
            zip_cmd
                .current_dir(&ipa_stage)
                .arg("-r")
                .arg(&abs_ipa)
                .arg("Payload");

            let zip_out = zip_cmd
                .output()
                .map_err(|e| format!("Failed to invoke zip ({}): {e}", zip_exe.display()))?;
            if !zip_out.status.success() {
                return Err(format_cmd_failure("zip -r (.ipa)", &zip_out));
            }
            files_written.push(ipa_path.clone());
            archive_path = Some(ipa_path);
        }
        AppleTarget::Macos | AppleTarget::IosSim => {}
    }

    if let Some(profile) = config
        .notarize_profile
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let xcrun = doctor::find_in_path("xcrun")
            .ok_or_else(|| "xcrun not found on PATH; cannot run notarytool.".to_string())?;

        let submit_path = if let Some(existing) = &archive_path {
            existing.clone()
        } else {
            let zip_exe = doctor::find_in_path("zip").ok_or_else(|| {
                "zip not found on PATH; required to archive .app before notarization.".to_string()
            })?;
            let temp_zip = temp_dir.join(format!("{safe_name}-{file_version}.zip"));
            let bundle_dir_name = format!("{safe_name}.app");
            let parent = bundle_path.parent().unwrap_or(&config.out_dir);

            let mut zip_cmd = Command::new(&zip_exe);
            sanitize_child_command(&mut zip_cmd);
            zip_cmd
                .current_dir(parent)
                .arg("-r")
                .arg(&temp_zip)
                .arg(&bundle_dir_name);

            let zip_out = zip_cmd.output().map_err(|e| {
                format!("Failed to invoke zip ({}): {e}", zip_exe.display())
            })?;
            if !zip_out.status.success() {
                return Err(format_cmd_failure("zip -r (notarization archive)", &zip_out));
            }
            temp_zip
        };

        let mut notary_cmd = Command::new(&xcrun);
        sanitize_child_command(&mut notary_cmd);
        notary_cmd
            .arg("notarytool")
            .arg("submit")
            .arg(&submit_path)
            .arg("--keychain-profile")
            .arg(profile)
            .arg("--wait");

        let notary_out = notary_cmd
            .output()
            .map_err(|e| format!("Failed to invoke xcrun notarytool: {e}"))?;
        if !notary_out.status.success() {
            return Err(format_cmd_failure("xcrun notarytool submit", &notary_out));
        }
        notes.push(format!(
            "Submitted '{}' for notarization using keychain profile '{profile}'.",
            submit_path.display()
        ));
    }

    Ok((archive_path, signed))
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst)
        .map_err(|e| format!("Failed to create directory {}: {e}", dst.display()))?;
    for entry in fs::read_dir(src)
        .map_err(|e| format!("Failed to read directory {}: {e}", src.display()))?
    {
        let entry = entry.map_err(|e| format!("Failed to read entry in {}: {e}", src.display()))?;
        let file_type = entry
            .file_type()
            .map_err(|e| format!("Failed to inspect {}: {e}", entry.path().display()))?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_recursive(&src_path, &dst_path)?;
        } else {
            fs::copy(&src_path, &dst_path).map_err(|e| {
                format!(
                    "Failed to copy {} to {}: {e}",
                    src_path.display(),
                    dst_path.display()
                )
            })?;
        }
    }
    Ok(())
}

fn non_macos_notes(
    config: &ApplePackageConfig,
    safe_name: &str,
    bundle_path: &Path,
    exec_path: &Path,
) -> Vec<String> {
    let min_os = effective_min_os(config);
    let file_version = sanitize_version_for_filename(&config.version);
    let vol_name = effective_or_default(&config.app_name, safe_name);
    let sign_id = config
        .sign_identity
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(match config.target {
            AppleTarget::Macos => "Developer ID Application: YOUR_NAME (TEAM_ID)",
            AppleTarget::IosSim | AppleTarget::Ios => "Apple Development: YOUR_NAME (TEAM_ID)",
        });

    let mut notes = vec![format!(
        "Staged {} bundle skeleton at {} on non-macOS host; native binary compilation, signing, and packaging must run on macOS with Xcode.",
        config.target.as_str(),
        bundle_path.display()
    )];

    let build_cmd = match config.target {
        AppleTarget::Macos => format!(
            "clang -std=c99 {} -mmacosx-version-min={min_os} -o \"{}\" app.c",
            if config.optimize { "-O2" } else { "-O0" },
            exec_path.display()
        ),
        AppleTarget::IosSim => format!(
            "clang -std=c99 {} -isysroot \"$(xcrun --sdk iphonesimulator --show-sdk-path)\" -mios-simulator-version-min={min_os} -o \"{}\" app.c",
            if config.optimize { "-O2" } else { "-O0" },
            exec_path.display()
        ),
        AppleTarget::Ios => format!(
            "clang -std=c99 {} -arch arm64 -isysroot \"$(xcrun --sdk iphoneos --show-sdk-path)\" -miphoneos-version-min={min_os} -o \"{}\" app.c",
            if config.optimize { "-O2" } else { "-O0" },
            exec_path.display()
        ),
    };
    notes.push(format!(
        "On macOS, compile '{}' to C (u-lang) and build executable: {build_cmd}",
        config.entry.display()
    ));

    if matches!(config.target, AppleTarget::IosSim | AppleTarget::Ios) {
        notes.push(
            "Note: iOS GUI mode is not yet supported (native UIKit widgets are not implemented). For Swift/UIKit host integration (@main / AppDelegate.swift), compile non-GUI generated C with -Dmain=u_program_main and runtime/mobile_entry.c with -DU_PROGRAM_MAIN=u_program_main (see mobile/ios/build.sh)."
                .to_string(),
        );
    }

    let codesign_cmd = match config.target {
        AppleTarget::Macos => format!(
            "codesign --force --deep --sign \"{sign_id}\" --options runtime \"{}\"",
            bundle_path.display()
        ),
        AppleTarget::IosSim | AppleTarget::Ios => format!(
            "codesign --force --deep --sign \"{sign_id}\" \"{}\"",
            bundle_path.display()
        ),
    };
    notes.push(format!("Sign on macOS with: {codesign_cmd}"));

    let archive_hint = match config.target {
        AppleTarget::Macos => {
            let dmg_path = config
                .out_dir
                .join(format!("{safe_name}-{file_version}.dmg"));
            if config.create_dmg {
                notes.push(format!(
                    "Create .dmg on macOS with: hdiutil create -volname \"{vol_name}\" -srcfolder \"{}\" -ov -format UDZO \"{}\"",
                    bundle_path.display(),
                    dmg_path.display()
                ));
            } else {
                notes.push(format!(
                    "Optional .dmg on macOS: hdiutil create -volname \"{vol_name}\" -srcfolder \"{}\" -ov -format UDZO \"{}\"",
                    bundle_path.display(),
                    dmg_path.display()
                ));
            }
            dmg_path
        }
        AppleTarget::Ios => {
            let ipa_path = config
                .out_dir
                .join(format!("{safe_name}-{file_version}.ipa"));
            notes.push(format!(
                "Create .ipa on macOS with: mkdir -p Payload && cp -R \"{}\" Payload/ && zip -r \"{}\" Payload",
                bundle_path.display(),
                ipa_path.display()
            ));
            ipa_path
        }
        AppleTarget::IosSim => config
            .out_dir
            .join(format!("{safe_name}-{file_version}.zip")),
    };

    if let Some(profile) = config
        .notarize_profile
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        notes.push(format!(
            "Notarize on macOS with: xcrun notarytool submit \"{}\" --keychain-profile \"{profile}\" --wait",
            archive_hint.display()
        ));
    }

    notes
}

/// Package a `.ul` entry file into a macOS or iOS `.app` bundle, optionally producing
/// a signed `.dmg` or `.ipa` and notarizing when running on macOS.
///
/// On non-macOS hosts, writes the clean `.app` bundle metadata skeleton and returns
/// honest `notes` listing the exact macOS/Xcode commands required to finish the build.
pub fn package_apple(config: &ApplePackageConfig) -> Result<ApplePackageResult, String> {
    if let Some(icon) = &config.icon_icns {
        if !icon.is_file() {
            return Err(format!("Icon file (.icns) not found: {}", icon.display()));
        }
    }
    if let Some(profile) = &config.provisioning_profile {
        if !profile.is_file() {
            return Err(format!(
                "Provisioning profile not found: {}",
                profile.display()
            ));
        }
    }

    fs::create_dir_all(&config.out_dir).map_err(|e| {
        format!(
            "Failed to create output directory {}: {e}",
            config.out_dir.display()
        )
    })?;

    let safe_name = sanitize_bundle_name(&config.app_name);
    let bundle_path = config.out_dir.join(format!("{safe_name}.app"));
    if bundle_path.exists() {
        fs::remove_dir_all(&bundle_path).map_err(|e| {
            format!(
                "Failed to replace existing bundle {}: {e}",
                bundle_path.display()
            )
        })?;
    }

    let mut files_written = Vec::new();
    let exec_path = match config.target {
        AppleTarget::Macos => {
            let contents_dir = bundle_path.join("Contents");
            let macos_dir = contents_dir.join("MacOS");
            let resources_dir = contents_dir.join("Resources");
            fs::create_dir_all(&macos_dir)
                .and_then(|()| fs::create_dir_all(&resources_dir))
                .map_err(|e| {
                    format!(
                        "Failed to create macOS bundle directories under {}: {e}",
                        bundle_path.display()
                    )
                })?;

            let plist_path = contents_dir.join("Info.plist");
            let plist_xml = generate_macos_info_plist(config, &safe_name);
            fs::write(&plist_path, plist_xml)
                .map_err(|e| format!("Failed to write {}: {e}", plist_path.display()))?;
            files_written.push(plist_path);

            if let Some(icon) = &config.icon_icns {
                let dst_icon = resources_dir.join(ICON_FILE_NAME);
                fs::copy(icon, &dst_icon).map_err(|e| {
                    format!(
                        "Failed to copy icon {} to {}: {e}",
                        icon.display(),
                        dst_icon.display()
                    )
                })?;
                files_written.push(dst_icon);
            }

            macos_dir.join(&safe_name)
        }
        AppleTarget::IosSim | AppleTarget::Ios => {
            fs::create_dir_all(&bundle_path).map_err(|e| {
                format!(
                    "Failed to create iOS bundle directory {}: {e}",
                    bundle_path.display()
                )
            })?;

            let plist_path = bundle_path.join("Info.plist");
            let plist_xml = generate_ios_info_plist(config, &safe_name);
            fs::write(&plist_path, plist_xml)
                .map_err(|e| format!("Failed to write {}: {e}", plist_path.display()))?;
            files_written.push(plist_path);

            if let Some(icon) = &config.icon_icns {
                let dst_icon = bundle_path.join(ICON_FILE_NAME);
                fs::copy(icon, &dst_icon).map_err(|e| {
                    format!(
                        "Failed to copy icon {} to {}: {e}",
                        icon.display(),
                        dst_icon.display()
                    )
                })?;
                files_written.push(dst_icon);
            }

            if config.target == AppleTarget::Ios {
                if let Some(profile) = &config.provisioning_profile {
                    let dst_profile = bundle_path.join("embedded.mobileprovision");
                    fs::copy(profile, &dst_profile).map_err(|e| {
                        format!(
                            "Failed to copy provisioning profile {} to {}: {e}",
                            profile.display(),
                            dst_profile.display()
                        )
                    })?;
                    files_written.push(dst_profile);
                }
            }

            bundle_path.join(&safe_name)
        }
    };

    let mut notes = Vec::new();
    let (archive_path, signed) = if cfg!(target_os = "macos") {
        build_on_macos(
            config,
            &safe_name,
            &bundle_path,
            &exec_path,
            &mut files_written,
            &mut notes,
        )?
    } else {
        notes = non_macos_notes(config, &safe_name, &bundle_path, &exec_path);
        (None, false)
    };

    Ok(ApplePackageResult {
        bundle_path,
        archive_path,
        signed,
        files_written,
        notes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn sample_config(target: AppleTarget) -> ApplePackageConfig {
        ApplePackageConfig {
            entry: PathBuf::from("src/main.ul"),
            out_dir: PathBuf::from("dist/apple"),
            app_name: "My Demo App".to_string(),
            bundle_id: "dev.ulang.demo".to_string(),
            version: "1.2.3".to_string(),
            min_os: match target {
                AppleTarget::Macos => "13.0".to_string(),
                AppleTarget::IosSim | AppleTarget::Ios => "16.0".to_string(),
            },
            icon_icns: None,
            target,
            optimize: true,
            sign_identity: None,
            provisioning_profile: None,
            create_dmg: target == AppleTarget::Macos,
            notarize_profile: None,
        }
    }

    fn make_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after epoch")
            .as_nanos();
        let dir = env::temp_dir().join(format!(
            "u_lang_apple_test_{label}_{}_{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    #[test]
    fn apple_target_parse_accepts_known_targets_and_rejects_others() {
        assert_eq!(AppleTarget::parse("macos"), Ok(AppleTarget::Macos));
        assert_eq!(AppleTarget::parse(" MACOS "), Ok(AppleTarget::Macos));
        assert_eq!(AppleTarget::parse("ios-sim"), Ok(AppleTarget::IosSim));
        assert_eq!(AppleTarget::parse("iOS-Sim"), Ok(AppleTarget::IosSim));
        assert_eq!(AppleTarget::parse("ios"), Ok(AppleTarget::Ios));
        assert_eq!(AppleTarget::parse(" IOS "), Ok(AppleTarget::Ios));

        assert!(AppleTarget::parse("tvos").is_err());
        assert!(AppleTarget::parse("watchos").is_err());
        assert!(AppleTarget::parse("").is_err());
    }

    #[test]
    fn sanitize_bundle_name_cleans_unsafe_characters_and_falls_back() {
        assert_eq!(sanitize_bundle_name("My Demo App!"), "My-Demo-App");
        assert_eq!(sanitize_bundle_name("app_name 2.0"), "app_name-2-0");
        assert_eq!(sanitize_bundle_name("../evil/path"), "evil-path");
        assert_eq!(sanitize_bundle_name("  ---  "), "U-Lang-App");
        assert_eq!(sanitize_bundle_name(""), "U-Lang-App");
        assert_eq!(sanitize_bundle_name("a:b\\c*d"), "a-b-c-d");
    }

    #[test]
    fn xml_escape_escapes_all_five_xml_entities() {
        assert_eq!(
            xml_escape("A & B < C > D \"E\" 'F'"),
            "A &amp; B &lt; C &gt; D &quot;E&quot; &apos;F&apos;"
        );
        assert_eq!(xml_escape("plain-text_1.0"), "plain-text_1.0");
    }

    #[test]
    fn generate_macos_info_plist_emits_valid_plist_with_optional_icon() {
        let mut cfg = sample_config(AppleTarget::Macos);
        cfg.app_name = "R&D <Demo>".to_string();
        cfg.bundle_id = "org.example.rd&demo".to_string();
        cfg.icon_icns = Some(PathBuf::from("assets/app.icns"));

        let plist = generate_macos_info_plist(&cfg, "R-D-Demo");
        assert!(!plist.contains('\r'));
        assert!(plist.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n"));
        assert!(plist.contains("<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\""));
        assert!(plist.contains("<plist version=\"1.0\">"));
        assert!(plist.contains("<key>CFBundleExecutable</key>\n    <string>R-D-Demo</string>"));
        assert!(plist.contains(
            "<key>CFBundleIdentifier</key>\n    <string>org.example.rd&amp;demo</string>"
        ));
        assert!(
            plist.contains("<key>CFBundleName</key>\n    <string>R&amp;D &lt;Demo&gt;</string>")
        );
        assert!(plist.contains("<key>CFBundleShortVersionString</key>\n    <string>1.2.3</string>"));
        assert!(plist.contains("<key>LSMinimumSystemVersion</key>\n    <string>13.0</string>"));
        assert!(plist.contains("<key>NSHighResolutionCapable</key>\n    <true/>"));
        assert!(plist.contains("<key>CFBundleIconFile</key>\n    <string>AppIcon.icns</string>"));

        cfg.icon_icns = None;
        let plist_no_icon = generate_macos_info_plist(&cfg, "R-D-Demo");
        assert!(!plist_no_icon.contains("CFBundleIconFile"));
    }

    #[test]
    fn generate_ios_info_plist_emits_valid_plist_and_ios_keys() {
        let mut cfg = sample_config(AppleTarget::Ios);
        cfg.icon_icns = Some(PathBuf::from("assets/ios.icns"));

        let plist = generate_ios_info_plist(&cfg, "My-Demo-App");
        assert!(!plist.contains('\r'));
        assert!(plist.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n"));
        assert!(plist.contains("<plist version=\"1.0\">"));
        assert!(plist.contains("<key>CFBundleExecutable</key>\n    <string>My-Demo-App</string>"));
        assert!(plist.contains("<key>MinimumOSVersion</key>\n    <string>16.0</string>"));
        assert!(plist.contains("<key>LSRequiresIPhoneOS</key>\n    <true/>"));
        assert!(plist.contains("<key>UIDeviceFamily</key>"));
        assert!(plist.contains("<integer>1</integer>"));
        assert!(plist.contains("<integer>2</integer>"));
        assert!(plist.contains("<key>UISupportedInterfaceOrientations</key>"));
        assert!(plist.contains("UIInterfaceOrientationPortrait"));
        assert!(plist.contains("UIInterfaceOrientationLandscapeLeft"));
        assert!(plist.contains("UIInterfaceOrientationLandscapeRight"));
        assert!(plist.contains("<key>CFBundleIconFile</key>\n    <string>AppIcon.icns</string>"));
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn package_apple_stages_macos_skeleton_honestly_on_non_macos_host() {
        let dir = make_temp_dir("macos_stage");
        let _guard = TempDirGuard(dir.clone());

        let icon = dir.join("icon.icns");
        fs::write(&icon, b"icns-stub").expect("write stub icon");

        let mut cfg = sample_config(AppleTarget::Macos);
        cfg.out_dir = dir.join("out");
        cfg.icon_icns = Some(icon);
        cfg.sign_identity = Some("Developer ID Application: Test".to_string());
        cfg.create_dmg = true;
        cfg.notarize_profile = Some("my-notary-profile".to_string());

        let result = package_apple(&cfg).expect("stage macOS bundle skeleton");
        assert_eq!(result.bundle_path, cfg.out_dir.join("My-Demo-App.app"));
        assert!(result.archive_path.is_none());
        assert!(!result.signed);

        let plist_path = result.bundle_path.join("Contents").join("Info.plist");
        let macos_dir = result.bundle_path.join("Contents").join("MacOS");
        let copied_icon = result
            .bundle_path
            .join("Contents")
            .join("Resources")
            .join("AppIcon.icns");

        assert!(plist_path.is_file());
        assert!(macos_dir.is_dir());
        assert!(copied_icon.is_file());
        assert_eq!(fs::read(&copied_icon).expect("read copied icon"), b"icns-stub");

        let plist = fs::read_to_string(&plist_path).expect("read Info.plist");
        assert!(plist.contains("<string>My-Demo-App</string>"));
        assert!(plist.contains("<key>CFBundleIconFile</key>"));
        assert!(plist.contains("<key>NSHighResolutionCapable</key>"));

        let joined_notes = result.notes.join("\n");
        assert!(joined_notes.contains("non-macOS host"));
        assert!(joined_notes.contains("clang"));
        assert!(joined_notes.contains("codesign"));
        assert!(joined_notes.contains("Developer ID Application: Test"));
        assert!(joined_notes.contains("hdiutil create"));
        assert!(joined_notes.contains("xcrun notarytool submit"));
        assert!(joined_notes.contains("my-notary-profile"));
        assert!(result.files_written.contains(&plist_path));
        assert!(result.files_written.contains(&copied_icon));
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn package_apple_stages_ios_skeleton_honestly_on_non_macos_host() {
        let dir = make_temp_dir("ios_stage");
        let _guard = TempDirGuard(dir.clone());

        let profile = dir.join("app.mobileprovision");
        fs::write(&profile, b"profile-stub").expect("write stub provisioning profile");

        let mut cfg = sample_config(AppleTarget::Ios);
        cfg.out_dir = dir.join("out");
        cfg.provisioning_profile = Some(profile);
        cfg.sign_identity = Some("Apple Development: Test".to_string());

        let result = package_apple(&cfg).expect("stage iOS bundle skeleton");
        assert_eq!(result.bundle_path, cfg.out_dir.join("My-Demo-App.app"));
        assert!(result.archive_path.is_none());
        assert!(!result.signed);

        let plist_path = result.bundle_path.join("Info.plist");
        let copied_profile = result.bundle_path.join("embedded.mobileprovision");
        assert!(plist_path.is_file());
        assert!(copied_profile.is_file());
        assert_eq!(
            fs::read(&copied_profile).expect("read copied profile"),
            b"profile-stub"
        );

        let plist = fs::read_to_string(&plist_path).expect("read iOS Info.plist");
        assert!(plist.contains("<key>LSRequiresIPhoneOS</key>"));
        assert!(plist.contains("<key>UIDeviceFamily</key>"));

        let joined_notes = result.notes.join("\n");
        assert!(joined_notes.contains("non-macOS host"));
        assert!(joined_notes.contains("iphoneos"));
        assert!(joined_notes.contains("codesign"));
        assert!(joined_notes.contains("Payload"));
        assert!(joined_notes.contains(".ipa"));
        assert!(joined_notes.contains("UIKit"));
        assert!(joined_notes.contains("mobile_entry.c"));
        assert!(joined_notes.contains("-Dmain=u_program_main"));
        assert!(joined_notes.contains("-DU_PROGRAM_MAIN=u_program_main"));
    }

    #[test]
    fn check_apple_gui_support_rejects_ios_gui_and_allows_others() {
        let sim_err = check_apple_gui_support(AppleTarget::IosSim, true)
            .expect_err("ios-sim GUI mode should be rejected");
        assert!(sim_err.contains("ios-sim"));
        assert!(sim_err.contains("UIKit"));

        let ios_err = check_apple_gui_support(AppleTarget::Ios, true)
            .expect_err("ios GUI mode should be rejected");
        assert!(ios_err.contains("ios"));
        assert!(ios_err.contains("UIKit"));

        assert!(check_apple_gui_support(AppleTarget::Macos, true).is_ok());
        assert!(check_apple_gui_support(AppleTarget::Macos, false).is_ok());
        assert!(check_apple_gui_support(AppleTarget::IosSim, false).is_ok());
        assert!(check_apple_gui_support(AppleTarget::Ios, false).is_ok());
    }

    #[test]
    fn package_apple_rejects_missing_icon_or_profile() {
        let dir = make_temp_dir("missing_assets");
        let _guard = TempDirGuard(dir.clone());

        let mut cfg = sample_config(AppleTarget::Macos);
        cfg.out_dir = dir.join("out");
        cfg.icon_icns = Some(dir.join("nonexistent.icns"));
        assert!(package_apple(&cfg).is_err());

        cfg.icon_icns = None;
        cfg.provisioning_profile = Some(dir.join("nonexistent.mobileprovision"));
        assert!(package_apple(&cfg).is_err());
    }
}
