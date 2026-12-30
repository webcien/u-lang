//! Toolchain and SDK discovery for U-Lang packaging targets.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone)]
pub struct ToolCheck {
    pub name: String,
    pub found: bool,
    pub detail: String,
}

pub(crate) fn exe_name(base: &str) -> String {
    if cfg!(target_os = "windows") {
        format!("{base}.exe")
    } else {
        base.to_string()
    }
}

pub(crate) fn script_name(base: &str) -> String {
    if cfg!(target_os = "windows") {
        format!("{base}.bat")
    } else {
        base.to_string()
    }
}

pub(crate) fn find_in_path(name: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    let candidates: &[&str] = if cfg!(target_os = "windows") {
        if Path::new(name).extension().is_some() {
            &[""]
        } else {
            &[".exe", ".cmd", ".bat", ""]
        }
    } else {
        &[""]
    };

    for dir in env::split_paths(&path_var) {
        for ext in candidates {
            let candidate = dir.join(format!("{name}{ext}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn parse_version_key(name: &str) -> Vec<u64> {
    name.split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<u64>().ok())
        .collect()
}

pub(crate) fn latest_version_dir(parent: &Path) -> Option<(String, PathBuf)> {
    let entries = fs::read_dir(parent).ok()?;
    let mut dirs: Vec<(Vec<u64>, String, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        dirs.push((parse_version_key(&name), name, path));
    }
    dirs.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    dirs.pop().map(|(_, name, path)| (name, path))
}

fn probe_version(bin: &Path, args: &[&str]) -> String {
    let output = Command::new(bin).args(args).output();
    if let Ok(out) = output {
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        if let Some(line) = stdout
            .lines()
            .chain(stderr.lines())
            .map(str::trim)
            .find(|l| !l.is_empty())
        {
            return format!("{line} ({})", bin.display());
        }
    }
    bin.display().to_string()
}

pub fn find_android_sdk() -> Option<PathBuf> {
    for var in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Some(val) = env::var_os(var) {
            if !val.is_empty() {
                let p = PathBuf::from(val);
                if p.is_dir() {
                    return Some(p);
                }
            }
        }
    }

    let default_path = if cfg!(target_os = "windows") {
        env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Android").join("Sdk"))
    } else if cfg!(target_os = "macos") {
        env::var_os("HOME").map(|h| PathBuf::from(h).join("Library").join("Android").join("sdk"))
    } else {
        env::var_os("HOME").map(|h| PathBuf::from(h).join("Android").join("Sdk"))
    };

    default_path.filter(|p| p.is_dir())
}

pub fn find_java_bin() -> Option<PathBuf> {
    let javac = exe_name("javac");

    if let Some(java_home) = env::var_os("JAVA_HOME") {
        if !java_home.is_empty() {
            let bin = PathBuf::from(java_home).join("bin");
            if bin.join(&javac).is_file() {
                return Some(bin);
            }
        }
    }

    if let Some(javac_path) = find_in_path("javac") {
        if let Some(parent) = javac_path.parent() {
            return Some(parent.to_path_buf());
        }
    }

    let extra_candidates: &[&str] = if cfg!(target_os = "windows") {
        &[
            r"C:\Program Files\Android\Android Studio\jbr\bin",
            r"D:\Program Files\Android\Android Studio\jbr\bin",
        ]
    } else if cfg!(target_os = "macos") {
        &["/Applications/Android Studio.app/Contents/jbr/Contents/Home/bin"]
    } else {
        &[]
    };

    for dir in extra_candidates {
        let p = PathBuf::from(dir);
        if p.join(&javac).is_file() {
            return Some(p);
        }
    }

    None
}

pub(crate) fn find_adb() -> Option<PathBuf> {
    if let Some(sdk) = find_android_sdk() {
        let candidate = sdk.join("platform-tools").join(exe_name("adb"));
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    find_in_path("adb")
}

fn find_clang() -> Option<PathBuf> {
    if let Some(p) = find_in_path("clang") {
        return Some(p);
    }
    if cfg!(target_os = "windows") {
        let llvm = PathBuf::from(r"C:\Program Files\LLVM\bin\clang.exe");
        if llvm.is_file() {
            return Some(llvm);
        }
    }
    None
}

/// Zig version pinned in CI workflows (`.github/workflows/test.yml`).
pub const CI_ZIG_VERSION: &str = "0.13.0";

fn zig_version_note(detail: &str) -> Option<String> {
    let detected = detail.split_whitespace().next()?;
    // Skip fallback entries where `probe_version` only returned the binary path.
    if !detected
        .as_bytes()
        .first()
        .map_or(false, |b| b.is_ascii_digit())
    {
        return None;
    }
    if detected != CI_ZIG_VERSION {
        Some(format!(
            "note: CI pins Zig {CI_ZIG_VERSION}; detected {detected}"
        ))
    } else {
        None
    }
}

fn check_zig(path: Option<PathBuf>) -> ToolCheck {
    let mut check = check_simple("zig", path, &["version"]);
    if check.found {
        if let Some(note) = zig_version_note(&check.detail) {
            check.detail = format!("{}; {note}", check.detail);
        }
    }
    check
}

fn find_zig() -> Option<PathBuf> {
    super::web::find_zig_exe()
}

fn check_simple(name: &str, path: Option<PathBuf>, version_args: &[&str]) -> ToolCheck {
    match path {
        Some(bin) => ToolCheck {
            name: name.to_string(),
            found: true,
            detail: probe_version(&bin, version_args),
        },
        None => ToolCheck {
            name: name.to_string(),
            found: false,
            detail: "not found".to_string(),
        },
    }
}

fn check_android_ndk(sdk: &Path) -> ToolCheck {
    let ndk_root = sdk.join("ndk");
    if !ndk_root.is_dir() {
        return ToolCheck {
            name: "android-ndk".to_string(),
            found: false,
            detail: "not found".to_string(),
        };
    }

    let mut complete: Vec<(Vec<u64>, String, PathBuf)> = Vec::new();
    let mut incomplete: Vec<String> = Vec::new();
    let mut saw_installer = false;

    if let Ok(entries) = fs::read_dir(&ndk_root) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            if name == ".installer" {
                saw_installer = true;
                continue;
            }
            if !path.is_dir() || name.starts_with('.') {
                continue;
            }
            if path.join("toolchains").is_dir() {
                complete.push((parse_version_key(&name), name, path));
            } else {
                incomplete.push(name);
            }
        }
    }

    if !complete.is_empty() {
        complete.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let (_, ver, path) = complete.pop().unwrap();
        ToolCheck {
            name: "android-ndk".to_string(),
            found: true,
            detail: format!("{ver} ({})", path.display()),
        }
    } else if !incomplete.is_empty() || saw_installer {
        let reason = if !incomplete.is_empty() {
            incomplete.sort();
            format!(
                "incomplete (missing toolchains in {})",
                incomplete.join(", ")
            )
        } else {
            "incomplete (.installer present, missing toolchains)".to_string()
        };
        ToolCheck {
            name: "android-ndk".to_string(),
            found: false,
            detail: reason,
        }
    } else {
        ToolCheck {
            name: "android-ndk".to_string(),
            found: false,
            detail: "not found".to_string(),
        }
    }
}

pub fn detect_tools() -> Vec<ToolCheck> {
    let mut checks = vec![
        check_simple("rustc", find_in_path("rustc"), &["--version"]),
        check_simple("cargo", find_in_path("cargo"), &["--version"]),
        check_simple("gcc", find_in_path("gcc"), &["--version"]),
        check_simple("clang", find_clang(), &["--version"]),
        check_zig(find_zig()),
        check_simple("node", find_in_path("node"), &["--version"]),
    ];

    let java_bin = find_java_bin();
    let javac_path = java_bin
        .as_ref()
        .map(|b| b.join(exe_name("javac")))
        .filter(|p| p.is_file())
        .or_else(|| find_in_path("javac"));
    let keytool_path = java_bin
        .as_ref()
        .map(|b| b.join(exe_name("keytool")))
        .filter(|p| p.is_file())
        .or_else(|| find_in_path("keytool"));

    checks.push(check_simple("javac", javac_path, &["-version"]));
    checks.push(match keytool_path {
        Some(bin) => ToolCheck {
            name: "keytool".to_string(),
            found: true,
            detail: bin.display().to_string(),
        },
        None => ToolCheck {
            name: "keytool".to_string(),
            found: false,
            detail: "not found".to_string(),
        },
    });

    if let Some(sdk) = find_android_sdk() {
        checks.push(ToolCheck {
            name: "android-sdk".to_string(),
            found: true,
            detail: sdk.display().to_string(),
        });

        checks.push(match latest_version_dir(&sdk.join("build-tools")) {
            Some((ver, path)) => ToolCheck {
                name: "android-build-tools".to_string(),
                found: true,
                detail: format!("{ver} ({})", path.display()),
            },
            None => ToolCheck {
                name: "android-build-tools".to_string(),
                found: false,
                detail: "not found".to_string(),
            },
        });

        checks.push(
            match latest_version_dir(&sdk.join("platforms"))
                .filter(|(_, p)| p.join("android.jar").is_file())
            {
                Some((ver, path)) => ToolCheck {
                    name: "android-platforms".to_string(),
                    found: true,
                    detail: format!("{ver} ({})", path.join("android.jar").display()),
                },
                None => ToolCheck {
                    name: "android-platforms".to_string(),
                    found: false,
                    detail: "not found".to_string(),
                },
            },
        );

        checks.push(check_simple("adb", find_adb(), &["version"]));
        checks.push(check_android_ndk(&sdk));
    } else {
        checks.push(ToolCheck {
            name: "android-sdk".to_string(),
            found: false,
            detail: "not found".to_string(),
        });
        checks.push(ToolCheck {
            name: "android-build-tools".to_string(),
            found: false,
            detail: "not found".to_string(),
        });
        checks.push(ToolCheck {
            name: "android-platforms".to_string(),
            found: false,
            detail: "not found".to_string(),
        });
        checks.push(check_simple("adb", find_adb(), &["version"]));
        checks.push(ToolCheck {
            name: "android-ndk".to_string(),
            found: false,
            detail: "not found".to_string(),
        });
    }

    checks.push(check_simple(
        "qemu-riscv64",
        find_in_path("qemu-riscv64"),
        &["--version"],
    ));
    checks.push(check_simple(
        "riscv64-gcc",
        find_in_path("riscv64-linux-gnu-gcc").or_else(|| find_in_path("riscv64-linux-musl-gcc")),
        &["--version"],
    ));
    checks.push(check_simple(
        "riscv32-elf-gcc",
        find_in_path("riscv32-unknown-elf-gcc"),
        &["--version"],
    ));

    #[cfg(target_os = "macos")]
    {
        checks.push(check_simple("xcrun", find_in_path("xcrun"), &["--version"]));
    }

    checks
}

pub fn format_doctor_report(checks: &[ToolCheck]) -> String {
    let max_name = checks.iter().map(|c| c.name.len()).max().unwrap_or(0);
    let mut out = String::new();
    for check in checks {
        let marker = if check.found { "[OK]" } else { "[--]" };
        out.push_str(&format!(
            "{marker} {:<width$}  {}\n",
            check.name,
            check.detail,
            width = max_name
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_doctor_report_renders_ok_and_missing_lines() {
        let checks = vec![
            ToolCheck {
                name: "rustc".to_string(),
                found: true,
                detail: "rustc 1.80.0".to_string(),
            },
            ToolCheck {
                name: "android-ndk".to_string(),
                found: false,
                detail: "incomplete (missing toolchains)".to_string(),
            },
        ];

        let report = format_doctor_report(&checks);
        let lines: Vec<&str> = report.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with("[OK] rustc"));
        assert!(lines[0].contains("rustc 1.80.0"));
        assert!(lines[1].starts_with("[--] android-ndk"));
        assert!(lines[1].contains("incomplete (missing toolchains)"));
    }

    #[test]
    fn zig_version_note_reports_mismatch_only_for_detected_versions() {
        assert_eq!(zig_version_note("0.13.0 (/usr/bin/zig)"), None);
        assert_eq!(
            zig_version_note("0.11.0 (/usr/bin/zig)"),
            Some("note: CI pins Zig 0.13.0; detected 0.11.0".to_string())
        );
        assert_eq!(
            zig_version_note("0.14.0-dev.123+abc (/opt/zig/zig)"),
            Some("note: CI pins Zig 0.13.0; detected 0.14.0-dev.123+abc".to_string())
        );
        assert_eq!(zig_version_note("/usr/bin/zig"), None);
        assert_eq!(zig_version_note(r"C:\Program Files\zig\zig.exe"), None);
        assert_eq!(zig_version_note("not found"), None);
    }
}
