//! Windows desktop executable packager (manifest, VERSIONINFO/icon `.rc`, optional Authenticode signing & zip).

use super::doctor;
use super::web;
use crate::ai_assistant::sanitize_child_command;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const DEFAULT_APP_NAME: &str = "U-Lang App";
const DEFAULT_APP_ID: &str = "dev.ulang.app";
const DEFAULT_SIGN_PASS_ENV: &str = "UL_WIN_SIGN_PASS";
const RESERVED_WIN_NAMES: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

#[derive(Debug, Clone)]
pub struct WindowsPackageConfig {
    pub entry: PathBuf,
    pub out_dir: PathBuf,
    pub app_name: String,
    pub app_id: String,
    pub version: String,
    pub icon_ico: Option<PathBuf>,
    pub gui_subsystem: bool,
    pub optimize: bool,
    pub sign_pfx: Option<PathBuf>,
    pub sign_pass_env: Option<String>,
    pub create_zip: bool,
}

#[derive(Debug, Clone)]
pub struct WindowsPackageResult {
    pub exe_path: PathBuf,
    pub zip_path: Option<PathBuf>,
    pub signed: bool,
    pub files_written: Vec<PathBuf>,
    pub exe_bytes: u64,
    pub notes: Vec<String>,
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

enum WindowsCompiler {
    Gcc(PathBuf),
    Clang { path: PathBuf, is_msvc: bool },
    Zig(PathBuf),
}

impl WindowsCompiler {
    fn path(&self) -> &Path {
        match self {
            Self::Gcc(p) | Self::Clang { path: p, .. } | Self::Zig(p) => p,
        }
    }

    fn label(&self) -> &'static str {
        match self {
            Self::Gcc(_) => "gcc",
            Self::Clang { .. } => "clang",
            Self::Zig(_) => "zig cc",
        }
    }

    fn base_command(&self, extra_removed_envs: &[&str]) -> Command {
        let mut cmd = Command::new(self.path());
        sanitize_command(&mut cmd, extra_removed_envs);
        if let Self::Zig(_) = self {
            cmd.arg("cc").arg("-target").arg("x86_64-windows-gnu");
        }
        cmd
    }

    fn is_msvc_clang(&self) -> bool {
        matches!(self, Self::Clang { is_msvc: true, .. })
    }
}

fn sanitize_command(cmd: &mut Command, extra_removed_envs: &[&str]) {
    sanitize_child_command(cmd);
    cmd.env_remove(DEFAULT_SIGN_PASS_ENV);
    for var in extra_removed_envs {
        cmd.env_remove(var);
    }
}

fn scrub_secret(text: &str, secret: &str) -> String {
    if secret.is_empty() {
        text.to_string()
    } else {
        text.replace(secret, "[REDACTED]")
    }
}

fn format_cmd_failure(step: &str, output: &std::process::Output, secret_to_scrub: Option<&str>) -> String {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let mut msg = format!("{step} failed (exit {:?})", output.status.code());
    if !stdout.trim().is_empty() {
        msg.push_str("\nstdout:\n");
        let s = stdout.trim();
        match secret_to_scrub {
            Some(sec) => msg.push_str(&scrub_secret(s, sec)),
            None => msg.push_str(s),
        }
    }
    if !stderr.trim().is_empty() {
        msg.push_str("\nstderr:\n");
        let s = stderr.trim();
        match secret_to_scrub {
            Some(sec) => msg.push_str(&scrub_secret(s, sec)),
            None => msg.push_str(s),
        }
    }
    msg
}

fn effective_app_name(app_name: &str) -> &str {
    let trimmed = app_name.trim();
    if trimmed.is_empty() {
        DEFAULT_APP_NAME
    } else {
        trimmed
    }
}

fn effective_app_id(app_id: &str) -> &str {
    let trimmed = app_id.trim();
    if trimmed.is_empty() {
        DEFAULT_APP_ID
    } else {
        trimmed
    }
}

/// Convert an arbitrary display name into a safe Windows executable file stem.
pub fn sanitize_file_stem(name: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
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
    let stem = out.trim_matches(|c| c == '-' || c == '_' || c == '.');
    if stem.is_empty() {
        "u-app".to_string()
    } else if RESERVED_WIN_NAMES.contains(&stem) {
        format!("{stem}-app")
    } else {
        stem.to_string()
    }
}

/// Parse a semantic or dotted version string into a Windows 4-part `(major, minor, patch, build)` quad.
///
/// Prerelease (`-...`) and build metadata (`+...`) suffixes and an optional leading `v`/`V` are ignored.
pub fn parse_version_quad(version: &str) -> (u16, u16, u16, u16) {
    let trimmed = version.trim();
    let without_prefix = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    let core = without_prefix
        .split(['-', '+'])
        .next()
        .unwrap_or("");

    let mut parts = [0u16; 4];
    for (slot, seg) in parts.iter_mut().zip(core.split('.')) {
        let digits: String = seg.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() {
            *slot = digits
                .parse::<u64>()
                .unwrap_or(u16::MAX as u64)
                .min(u16::MAX as u64) as u16;
        }
    }
    (parts[0], parts[1], parts[2], parts[3])
}

/// Escape special XML characters for safe embedding in UTF-8 XML attributes and text nodes.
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

fn rc_escape_str(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\\' => out.push_str(r"\\"),
            '"' => out.push_str("\"\""),
            '\r' | '\n' | '\0' => {}
            _ => out.push(ch),
        }
    }
    out
}

fn rc_escape_path(path: &Path) -> String {
    rc_escape_str(&path.to_string_lossy())
}

/// Generate a UTF-8 Windows application manifest enabling `PerMonitorV2` DPI awareness,
/// UTF-8 `activeCodePage`, and Common Controls v6.
pub fn generate_app_manifest(app_name: &str, app_id: &str, version: &str) -> String {
    let (maj, min, pat, bld) = parse_version_quad(version);
    let quad = format!("{maj}.{min}.{pat}.{bld}");
    let escaped_name = xml_escape(effective_app_name(app_name));
    let escaped_id = xml_escape(effective_app_id(app_id));

    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity
    version="{quad}"
    processorArchitecture="*"
    name="{escaped_id}"
    type="win32"/>
  <description>{escaped_name}</description>
  <dependency>
    <dependentAssembly>
      <assemblyIdentity
        type="win32"
        name="Microsoft.Windows.Common-Controls"
        version="6.0.0.0"
        processorArchitecture="*"
        publicKeyToken="6595b64144ccf1df"
        language="*"/>
    </dependentAssembly>
  </dependency>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
      <activeCodePage xmlns="http://schemas.microsoft.com/SMI/2019/WindowsSettings">UTF-8</activeCodePage>
    </windowsSettings>
  </application>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
</assembly>
"#
    )
}

/// Generate a Windows resource script (`.rc`) embedding `VERSIONINFO`, an optional
/// `IDI_ICON1 ICON`, and the `1 24` application manifest.
pub fn generate_rc_file(
    app_name: &str,
    version: &str,
    icon_ico: Option<&Path>,
    manifest_path: &Path,
) -> String {
    let display_name = effective_app_name(app_name);
    let stem = sanitize_file_stem(display_name);
    let (maj, min, pat, bld) = parse_version_quad(version);
    let ver_comma = format!("{maj},{min},{pat},{bld}");
    let ver_dot = format!("{maj}.{min}.{pat}.{bld}");
    let esc_name = rc_escape_str(display_name);
    let esc_stem = rc_escape_str(&stem);
    let esc_manifest = rc_escape_path(manifest_path);

    let icon_line = match icon_ico {
        Some(ico) => format!("IDI_ICON1 ICON \"{}\"\n", rc_escape_path(ico)),
        None => String::new(),
    };

    format!(
        r#"{icon_line}1 24 "{esc_manifest}"

1 VERSIONINFO
 FILEVERSION {ver_comma}
 PRODUCTVERSION {ver_comma}
 FILEFLAGSMASK 0x3fL
 FILEFLAGS 0x0L
 FILEOS 0x40004L
 FILETYPE 0x1L
 FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904b0"
        BEGIN
            VALUE "FileDescription", "{esc_name}\0"
            VALUE "FileVersion", "{ver_dot}\0"
            VALUE "InternalName", "{esc_stem}\0"
            VALUE "OriginalFilename", "{esc_stem}.exe\0"
            VALUE "ProductName", "{esc_name}\0"
            VALUE "ProductVersion", "{ver_dot}\0"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#
    )
}

/// Locate a Windows resource compiler (`windres`, `llvm-windres`, or `x86_64-w64-mingw32-windres`) on `PATH`.
pub fn find_windres() -> Option<PathBuf> {
    for candidate in ["windres", "llvm-windres", "x86_64-w64-mingw32-windres"] {
        if let Some(path) = doctor::find_in_path(candidate) {
            return Some(path);
        }
    }
    None
}

/// Locate an Authenticode signing tool on `PATH`.
///
/// Returns `(path, is_osslsigncode)`.
pub fn find_signtool() -> Option<(PathBuf, bool)> {
    if let Some(path) = doctor::find_in_path("osslsigncode") {
        return Some((path, true));
    }
    if let Some(path) = doctor::find_in_path("signtool") {
        return Some((path, false));
    }
    None
}

fn is_clang_msvc(clang_path: &Path, extra_removed_envs: &[&str]) -> bool {
    let mut cmd = Command::new(clang_path);
    sanitize_command(&mut cmd, extra_removed_envs);
    cmd.arg("-dumpmachine");
    match cmd.output() {
        Ok(out) if out.status.success() => {
            let triple = String::from_utf8_lossy(&out.stdout).to_ascii_lowercase();
            triple.contains("msvc")
        }
        _ => false,
    }
}

fn find_windows_compiler(extra_removed_envs: &[&str]) -> Result<WindowsCompiler, String> {
    if cfg!(target_os = "windows") {
        if let Some(gcc) = doctor::find_in_path("gcc") {
            return Ok(WindowsCompiler::Gcc(gcc));
        }
        let clang = doctor::find_in_path("clang").or_else(|| {
            let llvm = PathBuf::from(r"C:\Program Files\LLVM\bin\clang.exe");
            llvm.is_file().then_some(llvm)
        });
        if let Some(path) = clang {
            let is_msvc = is_clang_msvc(&path, extra_removed_envs);
            return Ok(WindowsCompiler::Clang { path, is_msvc });
        }
    }

    if let Some(zig) = web::find_zig_exe() {
        return Ok(WindowsCompiler::Zig(zig));
    }

    Err(
        "No Windows C compiler found. Install gcc/clang (on Windows) or zig (ZIG_HOME / PATH / ./zig/) to target x86_64-windows-gnu."
            .to_string(),
    )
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

fn compile_resource_file(
    windres: &Path,
    rc_path: &Path,
    res_obj_path: &Path,
    temp_dir: &Path,
    icon_ico: Option<&Path>,
    extra_removed_envs: &[&str],
) -> Result<(), String> {
    let mut cmd = Command::new(windres);
    sanitize_command(&mut cmd, extra_removed_envs);
    cmd.arg("-i")
        .arg(rc_path)
        .arg("-I")
        .arg(temp_dir);
    if let Some(ico_dir) = icon_ico.and_then(|p| p.parent()) {
        if !ico_dir.as_os_str().is_empty() {
            cmd.arg("-I").arg(ico_dir);
        }
    }
    cmd.arg("-O").arg("coff").arg("-o").arg(res_obj_path);

    let output = cmd
        .output()
        .map_err(|e| format!("Failed to invoke windres ({}): {e}", windres.display()))?;
    if !output.status.success() {
        return Err(format_cmd_failure("windres", &output, None));
    }
    Ok(())
}

fn sign_executable(
    exe_path: &Path,
    pfx_path: &Path,
    pass_env: &str,
    temp_dir: &Path,
) -> Result<(), String> {
    let password = env::var(pass_env).map_err(|_| {
        format!(
            "Signing certificate password env var '{pass_env}' is not set."
        )
    })?;
    if password.is_empty() {
        return Err(format!(
            "Signing certificate password env var '{pass_env}' is empty."
        ));
    }

    let (tool, is_osslsigncode) = find_signtool().ok_or_else(|| {
        "No Authenticode signing tool found on PATH (expected 'osslsigncode' or 'signtool')."
            .to_string()
    })?;

    if is_osslsigncode {
        let signed_tmp = temp_dir.join("signed.exe");
        let _ = fs::remove_file(&signed_tmp);

        let mut cmd = Command::new(&tool);
        sanitize_command(&mut cmd, &[pass_env]);
        cmd.arg("sign")
            .arg("-pkcs12")
            .arg(pfx_path)
            .arg("-pass")
            .arg(&password)
            .arg("-h")
            .arg("sha256")
            .arg("-in")
            .arg(exe_path)
            .arg("-out")
            .arg(&signed_tmp);

        let output = cmd.output().map_err(|e| {
            format!(
                "Failed to invoke osslsigncode ({}): {}",
                tool.display(),
                scrub_secret(&e.to_string(), &password)
            )
        })?;
        if !output.status.success() {
            return Err(format_cmd_failure("osslsigncode sign", &output, Some(&password)));
        }

        if fs::rename(&signed_tmp, exe_path).is_err() {
            fs::copy(&signed_tmp, exe_path).map_err(|e| {
                format!(
                    "Failed to replace {} with signed binary: {e}",
                    exe_path.display()
                )
            })?;
            let _ = fs::remove_file(&signed_tmp);
        }
    } else {
        let mut cmd = Command::new(&tool);
        sanitize_command(&mut cmd, &[pass_env]);
        cmd.arg("sign")
            .arg("/f")
            .arg(pfx_path)
            .arg("/p")
            .arg(&password)
            .arg("/fd")
            .arg("SHA256")
            .arg(exe_path);

        let output = cmd.output().map_err(|e| {
            format!(
                "Failed to invoke signtool ({}): {}",
                tool.display(),
                scrub_secret(&e.to_string(), &password)
            )
        })?;
        if !output.status.success() {
            return Err(format_cmd_failure("signtool sign", &output, Some(&password)));
        }
    }

    Ok(())
}

fn create_zip_archive(
    exe_path: &Path,
    zip_path: &Path,
    extra_removed_envs: &[&str],
) -> Result<(), String> {
    if zip_path.exists() {
        let _ = fs::remove_file(zip_path);
    }

    if cfg!(target_os = "windows") {
        let mut cmd = Command::new("powershell");
        sanitize_command(&mut cmd, extra_removed_envs);
        cmd.env("UL_ZIP_SRC", exe_path)
            .env("UL_ZIP_DST", zip_path)
            .arg("-NoProfile")
            .arg("-Command")
            .arg("Compress-Archive -LiteralPath $env:UL_ZIP_SRC -DestinationPath $env:UL_ZIP_DST -Force");

        let output = cmd
            .output()
            .map_err(|e| format!("Failed to invoke powershell Compress-Archive: {e}"))?;
        if !output.status.success() {
            return Err(format_cmd_failure("powershell Compress-Archive", &output, None));
        }
    } else {
        let mut cmd = Command::new("zip");
        sanitize_command(&mut cmd, extra_removed_envs);
        cmd.arg("-j").arg(zip_path).arg(exe_path);

        let output = cmd
            .output()
            .map_err(|e| format!("Failed to invoke zip: {e}"))?;
        if !output.status.success() {
            return Err(format_cmd_failure("zip", &output, None));
        }
    }

    Ok(())
}

/// Compile a `.ul` entry file into a Windows `.exe` with optional embedded resources,
/// Authenticode signing, and `.zip` archive packaging.
pub fn package_windows(config: &WindowsPackageConfig) -> Result<WindowsPackageResult, String> {
    let pass_env = config
        .sign_pass_env
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_SIGN_PASS_ENV);
    let extra_removed_envs = [pass_env];

    if let Some(ico) = &config.icon_ico {
        if !ico.is_file() {
            return Err(format!("Icon file not found: {}", ico.display()));
        }
    }
    if let Some(pfx) = &config.sign_pfx {
        if !pfx.is_file() {
            return Err(format!(
                "Signing certificate (.pfx) not found: {}",
                pfx.display()
            ));
        }
    }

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

    let compiler = find_windows_compiler(&extra_removed_envs)?;

    fs::create_dir_all(&config.out_dir).map_err(|e| {
        format!(
            "Failed to create output directory {}: {e}",
            config.out_dir.display()
        )
    })?;

    let temp_dir = config.out_dir.join(".ul_win_build");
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

    let app_name = effective_app_name(&config.app_name);
    let app_id = effective_app_id(&config.app_id);
    let stem = sanitize_file_stem(app_name);

    let temp_c = temp_dir.join("app.c");
    fs::write(&temp_c, &compiled.c_code).map_err(|e| {
        format!(
            "Failed to write generated C file {}: {e}",
            temp_c.display()
        )
    })?;

    let manifest_path = temp_dir.join("app.manifest");
    fs::write(
        &manifest_path,
        generate_app_manifest(app_name, app_id, &config.version),
    )
    .map_err(|e| {
        format!(
            "Failed to write Windows manifest {}: {e}",
            manifest_path.display()
        )
    })?;

    let rc_path = temp_dir.join("app.rc");
    fs::write(
        &rc_path,
        generate_rc_file(app_name, &config.version, config.icon_ico.as_deref(), &manifest_path),
    )
    .map_err(|e| format!("Failed to write resource script {}: {e}", rc_path.display()))?;

    let mut notes = Vec::new();
    let mut object_files: Vec<PathBuf> = Vec::new();

    match find_windres() {
        Some(windres) => {
            let res_obj = temp_dir.join("app_res.o");
            compile_resource_file(
                &windres,
                &rc_path,
                &res_obj,
                &temp_dir,
                config.icon_ico.as_deref(),
                &extra_removed_envs,
            )?;
            object_files.push(res_obj);
        }
        None => {
            if config.icon_ico.is_some() {
                notes.push(
                    "windres not found on PATH; skipped embedding icon, VERSIONINFO, and app manifest."
                        .to_string(),
                );
            } else {
                notes.push(
                    "windres not found on PATH; skipped embedding VERSIONINFO and app manifest."
                        .to_string(),
                );
            }
        }
    }

    let opt_flag = if config.optimize { "-O2" } else { "-O0" };
    let mut c_units = vec![("app.o", temp_c)];
    let mut include_dirs: Vec<PathBuf> = Vec::new();
    let mut link_flags: Vec<&str> = Vec::new();

    if compiled.has_gui {
        let gui_dir = find_gui_runtime_dir().ok_or_else(|| {
            "GUI runtime not found (expected runtime/gui/u_gui.h & u_gui_native.c; set UL_RUNTIME_DIR)"
                .to_string()
        })?;
        include_dirs.push(gui_dir.clone());
        c_units.push(("u_gui_native.o", gui_dir.join("u_gui_native.c")));
        link_flags.push("-lgdi32");
        link_flags.push("-luser32");
    }

    if compiled.uses_net {
        link_flags.push("-lws2_32");
    }

    for (obj_name, c_path) in &c_units {
        let obj_path = temp_dir.join(obj_name);
        let mut cmd = compiler.base_command(&extra_removed_envs);
        cmd.arg("-std=c99").arg(opt_flag).arg("-c");
        for inc in &include_dirs {
            cmd.arg(format!("-I{}", inc.display()));
        }
        cmd.arg("-o").arg(&obj_path).arg(c_path);

        let output = cmd.output().map_err(|e| {
            format!(
                "Failed to invoke {} ({}): {e}",
                compiler.label(),
                compiler.path().display()
            )
        })?;
        if !output.status.success() {
            return Err(format_cmd_failure(
                &format!("{} compile {}", compiler.label(), obj_name),
                &output,
                None,
            ));
        }
        object_files.push(obj_path);
    }

    let exe_path = config.out_dir.join(format!("{stem}.exe"));
    let mut link_cmd = compiler.base_command(&extra_removed_envs);
    link_cmd.arg("-o").arg(&exe_path);
    for obj in &object_files {
        link_cmd.arg(obj);
    }

    let want_gui_subsystem = config.gui_subsystem || compiled.has_gui;
    if want_gui_subsystem {
        if compiler.is_msvc_clang() {
            link_cmd.arg("-Wl,/SUBSYSTEM:WINDOWS");
            link_cmd.arg("-Wl,/ENTRY:mainCRTStartup");
        } else {
            link_cmd.arg("-mwindows");
        }
    }

    for flag in &link_flags {
        link_cmd.arg(flag);
    }

    let link_output = link_cmd.output().map_err(|e| {
        format!(
            "Failed to invoke {} linker ({}): {e}",
            compiler.label(),
            compiler.path().display()
        )
    })?;
    if !link_output.status.success() {
        return Err(format_cmd_failure(
            &format!("{} link", compiler.label()),
            &link_output,
            None,
        ));
    }

    let mut signed = false;
    if let Some(pfx) = &config.sign_pfx {
        sign_executable(&exe_path, pfx, pass_env, &temp_dir)?;
        signed = true;
    }

    let exe_bytes = fs::metadata(&exe_path)
        .map_err(|e| format!("Failed to stat {}: {e}", exe_path.display()))?
        .len();

    let mut files_written = vec![exe_path.clone()];
    let zip_path = if config.create_zip {
        let zp = config.out_dir.join(format!("{stem}.zip"));
        create_zip_archive(&exe_path, &zp, &extra_removed_envs)?;
        files_written.push(zp.clone());
        Some(zp)
    } else {
        None
    };

    Ok(WindowsPackageResult {
        exe_path,
        zip_path,
        signed,
        files_written,
        exe_bytes,
        notes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_file_stem_handles_spaces_symbols_empty_and_reserved() {
        assert_eq!(sanitize_file_stem("My Cool App!"), "my-cool-app");
        assert_eq!(sanitize_file_stem("  Hello_World 2.0  "), "hello_world-2-0");
        assert_eq!(sanitize_file_stem(r#"a<b>c:d"e/f\g|h?i*j"#), "a-b-c-d-e-f-g-h-i-j");
        assert_eq!(sanitize_file_stem(""), "u-app");
        assert_eq!(sanitize_file_stem("!!!"), "u-app");
        assert_eq!(sanitize_file_stem("CON"), "con-app");
        assert_eq!(sanitize_file_stem("nul"), "nul-app");
    }

    #[test]
    fn parse_version_quad_handles_semver_and_edge_cases() {
        assert_eq!(parse_version_quad("1.2.3"), (1, 2, 3, 0));
        assert_eq!(parse_version_quad("1.2.3.4"), (1, 2, 3, 4));
        assert_eq!(parse_version_quad("1.2.3-rc.1"), (1, 2, 3, 0));
        assert_eq!(parse_version_quad("0.1.0+build.42"), (0, 1, 0, 0));
        assert_eq!(parse_version_quad("v2.5"), (2, 5, 0, 0));
        assert_eq!(parse_version_quad("invalid"), (0, 0, 0, 0));
        assert_eq!(parse_version_quad(""), (0, 0, 0, 0));
        assert_eq!(parse_version_quad("70000.1.2.3"), (u16::MAX, 1, 2, 3));
    }

    #[test]
    fn xml_escape_escapes_all_special_chars() {
        assert_eq!(
            xml_escape(r#"A & B <C> "D" 'E'"#),
            "A &amp; B &lt;C&gt; &quot;D&quot; &apos;E&apos;"
        );
        assert_eq!(xml_escape("plain text 123"), "plain text 123");
    }

    #[test]
    fn generate_app_manifest_contains_dpi_utf8_comctl_and_escaped_fields() {
        let manifest = generate_app_manifest("Demo <App> & \"Co\"", "dev.ulang.demo", "1.2.3-beta.1");
        assert!(manifest.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>"));
        assert!(manifest.contains("version=\"1.2.3.0\""));
        assert!(manifest.contains("name=\"dev.ulang.demo\""));
        assert!(manifest.contains("<description>Demo &lt;App&gt; &amp; &quot;Co&quot;</description>"));
        assert!(!manifest.contains("<App>"));
        assert!(manifest.contains("Microsoft.Windows.Common-Controls"));
        assert!(manifest.contains("version=\"6.0.0.0\""));
        assert!(manifest.contains("PerMonitorV2"));
        assert!(manifest.contains("UTF-8"));
        assert!(manifest.contains("activeCodePage"));
        assert!(manifest.contains("asInvoker"));
    }

    #[test]
    fn generate_rc_file_escapes_paths_and_toggles_icon() {
        let manifest_path = Path::new(r"C:\tmp\my build\app.manifest");
        let without_icon = generate_rc_file("My \"App\"", "2.3.4", None, manifest_path);
        assert!(!without_icon.contains("IDI_ICON1"));
        assert!(without_icon.contains(r#"1 24 "C:\\tmp\\my build\\app.manifest""#));
        assert!(without_icon.contains("FILEVERSION 2,3,4,0"));
        assert!(without_icon.contains("PRODUCTVERSION 2,3,4,0"));
        assert!(without_icon.contains(r#"VALUE "FileDescription", "My ""App""\0""#));
        assert!(without_icon.contains(r#"VALUE "FileVersion", "2.3.4.0\0""#));
        assert!(without_icon.contains(r#"VALUE "OriginalFilename", "my-app.exe\0""#));
        assert!(without_icon.contains("BLOCK \"VarFileInfo\""));

        let icon_path = Path::new(r"C:\assets\app.ico");
        let with_icon = generate_rc_file("My App", "1.0.0", Some(icon_path), manifest_path);
        assert!(with_icon.contains(r#"IDI_ICON1 ICON "C:\\assets\\app.ico""#));
        assert!(with_icon.contains(r#"1 24 "C:\\tmp\\my build\\app.manifest""#));
    }

    #[test]
    fn scrub_secret_redacts_password_occurrences() {
        assert_eq!(
            scrub_secret("bad pass 's3cr3t!' for cert", "s3cr3t!"),
            "bad pass '[REDACTED]' for cert"
        );
        assert_eq!(scrub_secret("no secret", ""), "no secret");
    }
}
