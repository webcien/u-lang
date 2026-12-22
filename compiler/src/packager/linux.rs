//! Linux desktop packager (static musl ELF, freedesktop `.desktop`, `.deb`, `AppImage`, `.tar.gz`).

use super::doctor;
use super::web;
use crate::ai_assistant::sanitize_child_command;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const DEFAULT_CATEGORIES: &str = "Utility;";
const DEFAULT_MAINTAINER: &str = "U-Lang Developer <dev@u-lang.org>";
const DEFAULT_VERSION: &str = "0.1.0";
const FALLBACK_PACKAGE_NAME: &str = "u-lang-app";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxArch {
    X86_64,
    Aarch64,
    Riscv64,
}

impl LinuxArch {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "x86_64" | "amd64" | "x64" => Ok(Self::X86_64),
            "aarch64" | "arm64" | "rpi" => Ok(Self::Aarch64),
            "riscv64" | "rv64" | "riscv64gc" => Ok(Self::Riscv64),
            other => Err(format!(
                "Unsupported Linux architecture '{other}'. Expected one of: x86_64, amd64, x64, aarch64, arm64, rpi, riscv64, rv64, riscv64gc."
            )),
        }
    }

    pub fn zig_target(self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64-linux-musl",
            Self::Aarch64 => "aarch64-linux-musl",
            Self::Riscv64 => "riscv64-linux-musl",
        }
    }

    pub fn deb_arch(self) -> &'static str {
        match self {
            Self::X86_64 => "amd64",
            Self::Aarch64 => "arm64",
            Self::Riscv64 => "riscv64",
        }
    }

    pub fn appimage_arch(self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64",
            Self::Aarch64 => "aarch64",
            Self::Riscv64 => "riscv64",
        }
    }
}

#[derive(Debug, Clone)]
pub struct LinuxPackageConfig {
    pub entry: PathBuf,
    pub out_dir: PathBuf,
    pub app_name: String,
    pub package_name: String,
    pub version: String,
    pub description: String,
    pub maintainer: String,
    pub categories: String,
    pub icon_png: Option<PathBuf>,
    pub arch: LinuxArch,
    pub optimize: bool,
    pub format_deb: bool,
    pub format_appimage: bool,
    pub format_tar_gz: bool,
}

#[derive(Debug, Clone)]
pub struct LinuxPackageResult {
    pub binary_path: PathBuf,
    pub desktop_path: PathBuf,
    pub deb_path: Option<PathBuf>,
    pub appimage_path: Option<PathBuf>,
    pub tar_gz_path: Option<PathBuf>,
    pub files_written: Vec<PathBuf>,
    pub binary_bytes: u64,
    pub notes: Vec<String>,
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn sanitize_single_line(value: &str) -> String {
    value
        .chars()
        .filter(|&c| c != '\r' && c != '\n')
        .collect::<String>()
        .trim()
        .to_string()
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

fn escape_posix_single_quoted(value: &str) -> String {
    value.replace('\'', "'\\''")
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
        let cand = PathBuf::from(dir).join("gui");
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
    let local = Path::new(".").join("runtime").join("gui");
    if local.join("u_gui.h").is_file() && local.join("u_gui_native.c").is_file() {
        return Some(local);
    }
    None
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

fn copy_file(src: &Path, dst: &Path) -> Result<u64, String> {
    fs::copy(src, dst)
        .map_err(|e| format!("Failed to copy {} to {}: {e}", src.display(), dst.display()))
}

/// Sanitize a string into a valid Debian package name:
/// lowercase ASCII, only `[a-z0-9.+-]`, starts with alphanumeric, length >= 2.
/// Falls back to `"u-lang-app"` if the result is empty or shorter than 2 characters.
pub fn sanitize_deb_package_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut last_dash = false;

    for ch in name.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() || matches!(lower, '.' | '+') {
            out.push(lower);
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
    }

    let trimmed = out
        .trim_start_matches(|c: char| !c.is_ascii_alphanumeric())
        .trim_end_matches('-');

    if trimmed.len() < 2 {
        FALLBACK_PACKAGE_NAME.to_string()
    } else {
        trimmed.to_string()
    }
}

/// Generate a valid freedesktop.org `.desktop` entry with LF line endings.
pub fn generate_desktop_entry(
    config: &LinuxPackageConfig,
    exec_name: &str,
    icon_name: &str,
) -> String {
    let exec = sanitize_single_line(exec_name);
    let exec = if exec.is_empty() {
        FALLBACK_PACKAGE_NAME.to_string()
    } else {
        exec
    };

    let name = sanitize_single_line(&config.app_name);
    let name = if name.is_empty() { exec.clone() } else { name };

    let comment = sanitize_single_line(&config.description);
    let comment = if comment.is_empty() {
        format!("{name} built with U-Lang")
    } else {
        comment
    };

    let icon = sanitize_single_line(icon_name);
    let icon = if icon.is_empty() { exec.clone() } else { icon };

    let mut categories = sanitize_single_line(&config.categories);
    if categories.is_empty() {
        categories = DEFAULT_CATEGORIES.to_string();
    } else if !categories.ends_with(';') {
        categories.push(';');
    }

    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Version=1.0\n\
         Name={name}\n\
         Comment={comment}\n\
         Exec={exec}\n\
         Icon={icon}\n\
         Terminal=false\n\
         Categories={categories}\n"
    )
}

/// Generate a valid Debian `DEBIAN/control` file with LF line endings.
pub fn generate_deb_control(config: &LinuxPackageConfig, installed_kb: u64) -> String {
    let package = sanitize_deb_package_name(&config.package_name);

    let version = sanitize_single_line(&config.version);
    let version = if version.is_empty() {
        DEFAULT_VERSION.to_string()
    } else {
        version
    };

    let maintainer = sanitize_single_line(&config.maintainer);
    let maintainer = if maintainer.is_empty() {
        DEFAULT_MAINTAINER.to_string()
    } else {
        maintainer
    };

    let fallback_desc = {
        let name = sanitize_single_line(&config.app_name);
        if name.is_empty() {
            format!("{package} packaged with U-Lang")
        } else {
            format!("{name} packaged with U-Lang")
        }
    };

    let normalized_desc = config.description.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines = normalized_desc.lines();
    let short_desc = lines
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or(fallback_desc);

    let mut description_field = short_desc;
    for line in lines {
        let trimmed = line.trim_end();
        description_field.push('\n');
        if trimmed.trim().is_empty() {
            description_field.push_str(" .");
        } else {
            description_field.push(' ');
            description_field.push_str(trimmed);
        }
    }

    let size_kb = installed_kb.max(1);
    format!(
        "Package: {package}\n\
         Version: {version}\n\
         Section: utils\n\
         Priority: optional\n\
         Architecture: {}\n\
         Installed-Size: {size_kb}\n\
         Maintainer: {maintainer}\n\
         Description: {description_field}\n",
        config.arch.deb_arch()
    )
}

/// Generate a POSIX `#!/bin/sh` `AppRun` launcher script with LF line endings.
pub fn generate_apprun_script(exec_name: &str) -> String {
    let exec = sanitize_single_line(exec_name);
    let exec = if exec.is_empty() {
        FALLBACK_PACKAGE_NAME.to_string()
    } else {
        exec
    };
    let escaped_exec = escape_posix_single_quoted(&exec);
    format!(
        "#!/bin/sh\n\
         set -eu\n\
         HERE=\"$(dirname \"$(readlink -f \"$0\")\")\"\n\
         export LD_LIBRARY_PATH=\"${{HERE}}/usr/lib${{LD_LIBRARY_PATH:+:${{LD_LIBRARY_PATH}}}}\"\n\
         exec \"${{HERE}}/usr/bin/\"'{escaped_exec}' \"$@\"\n"
    )
}

/// Cross-compile a `.ul` entry file to a static Linux musl binary and emit
/// desktop metadata plus optional `.deb`, `AppImage`, and `.tar.gz` artifacts.
pub fn package_linux(config: &LinuxPackageConfig) -> Result<LinuxPackageResult, String> {
    let src = fs::read_to_string(&config.entry).map_err(|e| {
        format!(
            "Failed to read entry file {}: {e}",
            config.entry.display()
        )
    })?;

    let filename = config.entry.display().to_string();
    let target_arch = config.arch.appimage_arch();
    let options = crate::CompileOptions {
        target_os: "linux".to_string(),
        optimize: config.optimize,
        ..crate::CompileOptions::default()
    };
    let compiled = crate::compile_to_c_with_target_meta(
        &src,
        config.entry.parent(),
        &options,
        None,
        target_arch,
        "64",
        "linux",
    )
    .map_err(|diags| {
        diags
            .iter()
            .map(|d| d.format_with_source(&filename, Some(&src)))
            .collect::<Vec<_>>()
            .join("\n")
    })?;

    let zig = web::find_zig_exe().ok_or_else(|| {
        "zig compiler not found. Set ZIG_HOME, add zig to PATH, or place zig under ./zig/."
            .to_string()
    })?;

    let pkg_name = sanitize_deb_package_name(&config.package_name);
    let exec_name = pkg_name.clone();
    let file_version = sanitize_version_for_filename(&config.version);

    fs::create_dir_all(&config.out_dir).map_err(|e| {
        format!(
            "Failed to create output directory {}: {e}",
            config.out_dir.display()
        )
    })?;

    let temp_dir = config.out_dir.join(".ul_linux_build");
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

    let binary_path = config.out_dir.join(&exec_name);
    let mut cmd = Command::new(&zig);
    sanitize_child_command(&mut cmd);
    cmd.arg("cc")
        .arg("-target")
        .arg(config.arch.zig_target())
        .arg("-static")
        .arg("-std=c99")
        .arg(if config.optimize { "-O2" } else { "-O0" })
        .arg("-o")
        .arg(&binary_path)
        .arg(&temp_c);

    let mut notes = Vec::new();
    if compiled.has_gui {
        let gui_dir = find_gui_runtime_dir().ok_or_else(|| {
            "GUI runtime not found (expected runtime/gui/u_gui.h & u_gui_native.c; set UL_RUNTIME_DIR)"
                .to_string()
        })?;
        cmd.arg(format!("-I{}", gui_dir.display()))
            .arg(gui_dir.join("u_gui_native.c"))
            .arg("-ldl");
        notes.push(
            "GUI runtime was linked with -static -ldl; dynamic X11/Wayland dlopen may require a non-static build on Linux."
                .to_string(),
        );
    }

    if compiled.uses_async || compiled.uses_actors {
        cmd.arg("-pthread");
    }

    let output = cmd
        .output()
        .map_err(|e| format!("Failed to invoke zig ({}): {e}", zig.display()))?;
    if !output.status.success() {
        return Err(format_cmd_failure(
            &format!("zig cc {} build", config.arch.zig_target()),
            &output,
        ));
    }

    set_executable(&binary_path)?;
    let binary_bytes = fs::metadata(&binary_path)
        .map_err(|e| format!("Failed to stat {}: {e}", binary_path.display()))?
        .len();

    let desktop_content = generate_desktop_entry(config, &exec_name, &pkg_name);
    let desktop_path = config.out_dir.join(format!("{pkg_name}.desktop"));
    fs::write(&desktop_path, &desktop_content)
        .map_err(|e| format!("Failed to write {}: {e}", desktop_path.display()))?;

    let mut files_written = vec![binary_path.clone(), desktop_path.clone()];

    let icon_path = if let Some(icon) = &config.icon_png {
        if !icon.is_file() {
            return Err(format!("Icon PNG not found: {}", icon.display()));
        }
        Some(icon.as_path())
    } else {
        None
    };

    let mut deb_path = None;
    if config.format_deb {
        let deb_stem = format!("{pkg_name}_{file_version}_{}", config.arch.deb_arch());
        let stage_dir = config.out_dir.join(&deb_stem);
        if stage_dir.exists() {
            let _ = fs::remove_dir_all(&stage_dir);
        }

        let debian_dir = stage_dir.join("DEBIAN");
        let bin_dir = stage_dir.join("usr").join("bin");
        let apps_dir = stage_dir.join("usr").join("share").join("applications");
        fs::create_dir_all(&debian_dir)
            .and_then(|()| fs::create_dir_all(&bin_dir))
            .and_then(|()| fs::create_dir_all(&apps_dir))
            .map_err(|e| {
                format!(
                    "Failed to create Debian staging directories under {}: {e}",
                    stage_dir.display()
                )
            })?;

        let staged_bin = bin_dir.join(&exec_name);
        copy_file(&binary_path, &staged_bin)?;
        set_executable(&staged_bin)?;

        let staged_desktop = apps_dir.join(format!("{pkg_name}.desktop"));
        fs::write(&staged_desktop, &desktop_content)
            .map_err(|e| format!("Failed to write {}: {e}", staged_desktop.display()))?;

        let mut installed_bytes = binary_bytes.saturating_add(desktop_content.len() as u64);
        if let Some(icon) = icon_path {
            let icons_dir = stage_dir
                .join("usr")
                .join("share")
                .join("icons")
                .join("hicolor")
                .join("256x256")
                .join("apps");
            fs::create_dir_all(&icons_dir).map_err(|e| {
                format!(
                    "Failed to create icon directory {}: {e}",
                    icons_dir.display()
                )
            })?;
            let staged_icon = icons_dir.join(format!("{pkg_name}.png"));
            installed_bytes = installed_bytes.saturating_add(copy_file(icon, &staged_icon)?);
        }

        let installed_kb = installed_bytes.div_ceil(1024).max(1);
        let control_path = debian_dir.join("control");
        let control_content = generate_deb_control(config, installed_kb);
        fs::write(&control_path, &control_content)
            .map_err(|e| format!("Failed to write {}: {e}", control_path.display()))?;

        let out_deb = config.out_dir.join(format!("{deb_stem}.deb"));
        if let Some(dpkg_deb) = doctor::find_in_path("dpkg-deb") {
            let mut deb_cmd = Command::new(&dpkg_deb);
            sanitize_child_command(&mut deb_cmd);
            deb_cmd.arg("--build").arg(&stage_dir).arg(&out_deb);

            let deb_output = deb_cmd
                .output()
                .map_err(|e| format!("Failed to invoke dpkg-deb ({}): {e}", dpkg_deb.display()))?;
            if !deb_output.status.success() {
                return Err(format_cmd_failure("dpkg-deb --build", &deb_output));
            }
            files_written.push(out_deb.clone());
            deb_path = Some(out_deb);
        } else {
            files_written.push(control_path);
            notes.push(format!(
                "dpkg-deb not found on PATH; kept staged directory at {}. Build on Linux with: dpkg-deb --build \"{}\" \"{}\"",
                stage_dir.display(),
                stage_dir.display(),
                out_deb.display()
            ));
        }
    }

    let mut appimage_path = None;
    if config.format_appimage {
        let appdir = config.out_dir.join(format!("{pkg_name}.AppDir"));
        if appdir.exists() {
            let _ = fs::remove_dir_all(&appdir);
        }

        let bin_dir = appdir.join("usr").join("bin");
        fs::create_dir_all(&bin_dir).map_err(|e| {
            format!(
                "Failed to create AppDir bin directory {}: {e}",
                bin_dir.display()
            )
        })?;

        let staged_bin = bin_dir.join(&exec_name);
        copy_file(&binary_path, &staged_bin)?;
        set_executable(&staged_bin)?;

        let apprun_path = appdir.join("AppRun");
        fs::write(&apprun_path, generate_apprun_script(&exec_name))
            .map_err(|e| format!("Failed to write {}: {e}", apprun_path.display()))?;
        set_executable(&apprun_path)?;

        let appdir_desktop = appdir.join(format!("{pkg_name}.desktop"));
        fs::write(&appdir_desktop, &desktop_content)
            .map_err(|e| format!("Failed to write {}: {e}", appdir_desktop.display()))?;

        if let Some(icon) = icon_path {
            let appdir_icon = appdir.join(format!("{pkg_name}.png"));
            copy_file(icon, &appdir_icon)?;
        }

        let out_appimage = config.out_dir.join(format!(
            "{pkg_name}-{file_version}-{}.AppImage",
            config.arch.appimage_arch()
        ));
        if let Some(appimagetool) = doctor::find_in_path("appimagetool") {
            let mut ai_cmd = Command::new(&appimagetool);
            sanitize_child_command(&mut ai_cmd);
            ai_cmd
                .env("ARCH", config.arch.appimage_arch())
                .arg(&appdir)
                .arg(&out_appimage);

            let ai_output = ai_cmd.output().map_err(|e| {
                format!(
                    "Failed to invoke appimagetool ({}): {e}",
                    appimagetool.display()
                )
            })?;
            if !ai_output.status.success() {
                return Err(format_cmd_failure("appimagetool", &ai_output));
            }
            files_written.push(out_appimage.clone());
            appimage_path = Some(out_appimage);
        } else {
            files_written.push(apprun_path);
            notes.push(format!(
                "appimagetool not found on PATH; kept staged AppDir at {}. Build on Linux with: ARCH={} appimagetool \"{}\" \"{}\"",
                appdir.display(),
                config.arch.appimage_arch(),
                appdir.display(),
                out_appimage.display()
            ));
        }
    }

    let mut tar_gz_path = None;
    if config.format_tar_gz {
        let tar_exe = doctor::find_in_path("tar")
            .ok_or_else(|| "tar not found on PATH; required for --tar-gz packaging.".to_string())?;
        let out_tar = config.out_dir.join(format!(
            "{pkg_name}-{file_version}-{}.tar.gz",
            config.arch.appimage_arch()
        ));
        let desktop_filename = format!("{pkg_name}.desktop");

        let mut tar_cmd = Command::new(&tar_exe);
        sanitize_child_command(&mut tar_cmd);
        tar_cmd
            .arg("-czf")
            .arg(&out_tar)
            .arg("-C")
            .arg(&config.out_dir)
            .arg(&exec_name)
            .arg(&desktop_filename);

        let tar_output = tar_cmd
            .output()
            .map_err(|e| format!("Failed to invoke tar ({}): {e}", tar_exe.display()))?;
        if !tar_output.status.success() {
            return Err(format_cmd_failure("tar -czf", &tar_output));
        }
        files_written.push(out_tar.clone());
        tar_gz_path = Some(out_tar);
    }

    Ok(LinuxPackageResult {
        binary_path,
        desktop_path,
        deb_path,
        appimage_path,
        tar_gz_path,
        files_written,
        binary_bytes,
        notes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_config(arch: LinuxArch) -> LinuxPackageConfig {
        LinuxPackageConfig {
            entry: PathBuf::from("src/main.ul"),
            out_dir: PathBuf::from("dist/linux"),
            app_name: "My Demo App".to_string(),
            package_name: "My_Demo App".to_string(),
            version: "1.2.3".to_string(),
            description: "Fast native U-Lang app".to_string(),
            maintainer: "Ada Lovelace <ada@example.org>".to_string(),
            categories: "Development;".to_string(),
            icon_png: None,
            arch,
            optimize: true,
            format_deb: true,
            format_appimage: true,
            format_tar_gz: true,
        }
    }

    #[test]
    fn linux_arch_parse_and_target_mappings() {
        for alias in ["x86_64", "amd64", "x64", " X86_64 ", "AMD64"] {
            let arch = LinuxArch::parse(alias).expect("x86_64 alias must parse");
            assert_eq!(arch, LinuxArch::X86_64);
            assert_eq!(arch.zig_target(), "x86_64-linux-musl");
            assert_eq!(arch.deb_arch(), "amd64");
            assert_eq!(arch.appimage_arch(), "x86_64");
        }

        for alias in ["aarch64", "arm64", "rpi", " ARM64 ", "Rpi"] {
            let arch = LinuxArch::parse(alias).expect("aarch64 alias must parse");
            assert_eq!(arch, LinuxArch::Aarch64);
            assert_eq!(arch.zig_target(), "aarch64-linux-musl");
            assert_eq!(arch.deb_arch(), "arm64");
            assert_eq!(arch.appimage_arch(), "aarch64");
        }

        for alias in ["riscv64", "rv64", "riscv64gc", " RISCV64 ", "Rv64"] {
            let arch = LinuxArch::parse(alias).expect("riscv64 alias must parse");
            assert_eq!(arch, LinuxArch::Riscv64);
            assert_eq!(arch.zig_target(), "riscv64-linux-musl");
            assert_eq!(arch.deb_arch(), "riscv64");
            assert_eq!(arch.appimage_arch(), "riscv64");
        }

        assert!(LinuxArch::parse("mips64").is_err());
        assert!(LinuxArch::parse("").is_err());
    }

    #[test]
    fn sanitize_deb_package_name_enforces_debian_rules() {
        assert_eq!(sanitize_deb_package_name("My_Demo App!"), "my-demo-app");
        assert_eq!(sanitize_deb_package_name("foo.bar+1-rc"), "foo.bar+1-rc");
        assert_eq!(sanitize_deb_package_name("..--App"), "app");
        assert_eq!(sanitize_deb_package_name("9 Lives"), "9-lives");
        assert_eq!(sanitize_deb_package_name("a"), "u-lang-app");
        assert_eq!(sanitize_deb_package_name(""), "u-lang-app");
        assert_eq!(sanitize_deb_package_name("...---+++"), "u-lang-app");
    }

    #[test]
    fn generate_desktop_entry_emits_valid_lf_entry() {
        let mut cfg = sample_config(LinuxArch::X86_64);
        cfg.app_name = "Line\r\nInjected".to_string();
        cfg.categories = "Utility".to_string();

        let desktop = generate_desktop_entry(&cfg, "my-demo-app", "my-demo-app");
        assert!(!desktop.contains('\r'));
        assert!(desktop.ends_with('\n'));
        assert!(desktop.starts_with("[Desktop Entry]\n"));
        assert!(desktop.contains("Type=Application\n"));
        assert!(desktop.contains("Version=1.0\n"));
        assert!(desktop.contains("Name=LineInjected\n"));
        assert!(desktop.contains("Comment=Fast native U-Lang app\n"));
        assert!(desktop.contains("Exec=my-demo-app\n"));
        assert!(desktop.contains("Icon=my-demo-app\n"));
        assert!(desktop.contains("Terminal=false\n"));
        assert!(desktop.contains("Categories=Utility;\n"));
    }

    #[test]
    fn generate_deb_control_emits_valid_fields_and_multiline_description() {
        let mut cfg = sample_config(LinuxArch::Aarch64);
        cfg.description = "Short synopsis\r\n\r\nDetailed second paragraph.".to_string();

        let control = generate_deb_control(&cfg, 0);
        assert!(!control.contains('\r'));
        assert!(control.ends_with('\n'));
        assert!(control.contains("Package: my-demo-app\n"));
        assert!(control.contains("Version: 1.2.3\n"));
        assert!(control.contains("Architecture: arm64\n"));
        assert!(control.contains("Installed-Size: 1\n"));
        assert!(control.contains("Maintainer: Ada Lovelace <ada@example.org>\n"));
        assert!(control.contains(
            "Description: Short synopsis\n .\n Detailed second paragraph.\n"
        ));
    }

    #[test]
    fn generate_apprun_script_uses_lf_and_safe_exec() {
        let script = generate_apprun_script("my-demo-app");
        assert!(!script.contains('\r'));
        assert!(script.starts_with("#!/bin/sh\n"));
        assert!(script.contains("set -eu\n"));
        assert!(script.contains("readlink -f \"$0\""));
        assert!(script.contains("exec \"${HERE}/usr/bin/\"'my-demo-app' \"$@\"\n"));

        let tricky = generate_apprun_script("app's");
        assert!(!tricky.contains('\r'));
        assert!(tricky.contains("exec \"${HERE}/usr/bin/\"'app'\\''s' \"$@\"\n"));
    }
}
