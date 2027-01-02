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

fn strip_trailing_bin(raw: &str) -> Option<PathBuf> {
    let trimmed = raw
        .trim()
        .trim_end_matches(';')
        .trim()
        .trim_end_matches(|c| c == '/' || c == '\\');
    if trimmed.is_empty() {
        return None;
    }

    let stripped = match trimmed.rsplit_once(|c| c == '/' || c == '\\') {
        Some((parent, last)) if last.eq_ignore_ascii_case("bin") && !parent.is_empty() => {
            parent.trim_end_matches(|c| c == '/' || c == '\\')
        }
        _ => trimmed,
    };

    if stripped.is_empty() {
        None
    } else {
        Some(PathBuf::from(stripped))
    }
}

fn parse_home_file(content: &str) -> Option<PathBuf> {
    content
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(PathBuf::from)
}

fn dir_name_eq_ignore_case(path: &Path, expected: &str) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .map_or(false, |s| s.eq_ignore_ascii_case(expected))
}

fn deveco_root_from_sdk_home(path: &Path) -> Option<PathBuf> {
    if dir_name_eq_ignore_case(path, "openharmony") {
        if let Some(default_dir) = path.parent().filter(|p| dir_name_eq_ignore_case(p, "default")) {
            if let Some(sdk_dir) = default_dir
                .parent()
                .filter(|p| dir_name_eq_ignore_case(p, "sdk"))
            {
                if let Some(root) = sdk_dir.parent() {
                    return Some(root.to_path_buf());
                }
            }
        }
    }

    if dir_name_eq_ignore_case(path, "default") {
        if let Some(sdk_dir) = path.parent().filter(|p| dir_name_eq_ignore_case(p, "sdk")) {
            if let Some(root) = sdk_dir.parent() {
                return Some(root.to_path_buf());
            }
        }
    }

    if dir_name_eq_ignore_case(path, "sdk") {
        if let Some(root) = path.parent() {
            return Some(root.to_path_buf());
        }
    }

    if path.join("sdk").is_dir() || path.join("tools").is_dir() || path.join("bin").is_dir() {
        return Some(path.to_path_buf());
    }

    None
}

fn latest_numeric_api_dir(parent: &Path) -> Option<(u64, PathBuf)> {
    let entries = fs::read_dir(parent).ok()?;
    let mut best: Option<(u64, PathBuf)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        if let Ok(api) = name.parse::<u64>() {
            if best.as_ref().map_or(true, |(best_api, _)| api > *best_api) {
                best = Some((api, path));
            }
        }
    }
    best
}

fn find_deveco_from_home_files(huawei_dir: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(huawei_dir).ok()?;
    let mut candidates: Vec<(Vec<u64>, String, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("DevEcoStudio") {
            continue;
        }
        candidates.push((parse_version_key(&name), name, path));
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));

    for (_, _, dir) in candidates {
        let home_file = dir.join(".home");
        if let Ok(content) = fs::read_to_string(&home_file) {
            if let Some(root) = parse_home_file(&content).filter(|p| p.is_dir()) {
                return Some(root);
            }
        }
    }
    None
}

pub fn find_deveco_studio() -> Option<PathBuf> {
    if let Some(val) = env::var_os("DEVECO_SDK_HOME") {
        if !val.is_empty() {
            let p = PathBuf::from(val);
            if let Some(root) = deveco_root_from_sdk_home(&p).filter(|r| r.is_dir()) {
                return Some(root);
            }
        }
    }

    if let Some(val) = env::var_os("DevEco Studio") {
        let raw = val.to_string_lossy();
        if let Some(root) = strip_trailing_bin(&raw).filter(|r| r.is_dir()) {
            return Some(root);
        }
    }

    if cfg!(target_os = "windows") {
        if let Some(local_app_data) = env::var_os("LOCALAPPDATA") {
            let huawei_dir = PathBuf::from(local_app_data).join("Huawei");
            if let Some(root) = find_deveco_from_home_files(&huawei_dir) {
                return Some(root);
            }
        }
    }

    let extra_candidates: &[&str] = if cfg!(target_os = "windows") {
        &[
            r"C:\Program Files\DevEco Studio",
            r"D:\Program Files\DevEco Studio",
        ]
    } else if cfg!(target_os = "macos") {
        &["/Applications/DevEco-Studio.app/Contents"]
    } else {
        &[]
    };

    for dir in extra_candidates {
        let p = PathBuf::from(dir);
        if p.is_dir() {
            return Some(p);
        }
    }

    if let Some(bin) = find_in_path("devecostudio") {
        if let Some(parent) = bin.parent() {
            let parent_str = parent.to_string_lossy();
            if let Some(root) = strip_trailing_bin(&parent_str).filter(|r| r.is_dir()) {
                return Some(root);
            }
        }
    }

    None
}

fn resolve_ohos_sdk_candidate(path: &Path) -> Option<PathBuf> {
    if !path.is_dir() {
        return None;
    }
    if path.join("native").is_dir() || path.join("toolchains").is_dir() {
        return Some(path.to_path_buf());
    }
    let default_openharmony = path.join("default").join("openharmony");
    if default_openharmony.is_dir() {
        return Some(default_openharmony);
    }
    let openharmony = path.join("openharmony");
    if openharmony.is_dir() {
        return Some(openharmony);
    }
    latest_numeric_api_dir(path).map(|(_, dir)| dir)
}

pub fn find_ohos_sdk() -> Option<PathBuf> {
    if let Some(val) = env::var_os("OHOS_BASE_SDK_HOME") {
        if !val.is_empty() {
            let p = PathBuf::from(val);
            if let Some(sdk) = resolve_ohos_sdk_candidate(&p) {
                return Some(sdk);
            }
            if p.is_dir() {
                return Some(p);
            }
        }
    }

    if let Some(val) = env::var_os("DEVECO_SDK_HOME") {
        if !val.is_empty() {
            let p = PathBuf::from(val);
            if let Some(sdk) = resolve_ohos_sdk_candidate(&p) {
                return Some(sdk);
            }
        }
    }

    if let Some(deveco) = find_deveco_studio() {
        let bundled = deveco.join("sdk").join("default").join("openharmony");
        if bundled.is_dir() {
            return Some(bundled);
        }
    }

    if cfg!(target_os = "windows") {
        let mut best: Option<(u64, PathBuf)> = None;
        for root in [r"C:\HuaweiSDK", r"D:\HuaweiSDK"] {
            if let Some((api, path)) = latest_numeric_api_dir(Path::new(root)) {
                if best.as_ref().map_or(true, |(best_api, _)| api > *best_api) {
                    best = Some((api, path));
                }
            }
        }
        if let Some((_, path)) = best {
            return Some(path);
        }
    } else if let Some(home) = env::var_os("HOME") {
        let sdk_parent = if cfg!(target_os = "macos") {
            PathBuf::from(home)
                .join("Library")
                .join("OpenHarmony")
                .join("Sdk")
        } else {
            PathBuf::from(home).join("OpenHarmony").join("Sdk")
        };
        if let Some(sdk) = resolve_ohos_sdk_candidate(&sdk_parent) {
            return Some(sdk);
        }
    }

    None
}

pub(crate) fn find_ohpm(deveco: Option<&Path>) -> Option<PathBuf> {
    find_in_path("ohpm").or_else(|| {
        deveco
            .map(|d| {
                d.join("tools")
                    .join("ohpm")
                    .join("bin")
                    .join(script_name("ohpm"))
            })
            .filter(|p| p.is_file())
    })
}

pub(crate) fn find_hvigorw(deveco: Option<&Path>) -> Option<PathBuf> {
    find_in_path("hvigorw").or_else(|| {
        deveco
            .map(|d| {
                d.join("tools")
                    .join("hvigor")
                    .join("bin")
                    .join(script_name("hvigorw"))
            })
            .filter(|p| p.is_file())
    })
}

pub(crate) fn find_hdc(ohos_sdk: Option<&Path>) -> Option<PathBuf> {
    find_in_path("hdc").or_else(|| {
        ohos_sdk
            .map(|s| s.join("toolchains").join(exe_name("hdc")))
            .filter(|p| p.is_file())
    })
}

fn read_json_string_field(content: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let start = content.find(&needle)?;
    let rest = content[start + needle.len()..].trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    let value = rest[..end].trim();
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

fn ohos_sdk_label(sdk: &Path) -> Option<String> {
    for rel in [
        ["native", "oh-uni-package.json"],
        ["toolchains", "oh-uni-package.json"],
    ] {
        let pkg = sdk.join(rel[0]).join(rel[1]);
        if let Ok(content) = fs::read_to_string(&pkg) {
            if let Some(api) = read_json_string_field(&content, "apiVersion") {
                return Some(match read_json_string_field(&content, "version") {
                    Some(ver) => format!("API {api} {ver}"),
                    None => format!("API {api}"),
                });
            }
        }
    }

    sdk.file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        .map(|s| format!("API {s}"))
}

fn check_ohos_sdk(sdk: Option<&Path>) -> ToolCheck {
    let Some(sdk) = sdk else {
        return ToolCheck {
            name: "ohos-sdk".to_string(),
            found: false,
            detail: "not found".to_string(),
        };
    };

    let sysroot_ok = sdk.join("native").join("sysroot").is_dir();
    let label = ohos_sdk_label(sdk);
    if sysroot_ok {
        let detail = match label {
            Some(l) => format!("{l} ({}; sysroot ok)", sdk.display()),
            None => format!("{} (sysroot ok)", sdk.display()),
        };
        ToolCheck {
            name: "ohos-sdk".to_string(),
            found: true,
            detail,
        }
    } else {
        let detail = match label {
            Some(l) => format!("incomplete ({l}; {}; missing native/sysroot)", sdk.display()),
            None => format!("incomplete ({}; missing native/sysroot)", sdk.display()),
        };
        ToolCheck {
            name: "ohos-sdk".to_string(),
            found: false,
            detail,
        }
    }
}

fn check_ohos_clang(ohos_sdk: Option<&Path>) -> ToolCheck {
    let Some(sdk) = ohos_sdk else {
        return ToolCheck {
            name: "ohos-clang".to_string(),
            found: false,
            detail: "not found".to_string(),
        };
    };

    let clang = sdk
        .join("native")
        .join("llvm")
        .join("bin")
        .join(exe_name("clang"));
    if !clang.is_file() {
        return ToolCheck {
            name: "ohos-clang".to_string(),
            found: false,
            detail: "not found".to_string(),
        };
    }

    let sysroot_lib = sdk
        .join("native")
        .join("sysroot")
        .join("usr")
        .join("lib")
        .join("aarch64-linux-ohos");
    if sysroot_lib.is_dir() {
        let mut check = check_simple("ohos-clang", Some(clang), &["--version"]);
        check.detail = format!("{}; sysroot aarch64-linux-ohos ok", check.detail);
        check
    } else {
        ToolCheck {
            name: "ohos-clang".to_string(),
            found: false,
            detail: format!(
                "incomplete ({}; missing sysroot/usr/lib/aarch64-linux-ohos)",
                clang.display()
            ),
        }
    }
}

fn check_hap_sign_tool(ohos_sdk: Option<&Path>) -> ToolCheck {
    let jar = ohos_sdk
        .map(|s| s.join("toolchains").join("lib").join("hap-sign-tool.jar"))
        .filter(|p| p.is_file());
    match jar {
        Some(path) => ToolCheck {
            name: "hap-sign-tool".to_string(),
            found: true,
            detail: path.display().to_string(),
        },
        None => ToolCheck {
            name: "hap-sign-tool".to_string(),
            found: false,
            detail: "not found".to_string(),
        },
    }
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

    let deveco = find_deveco_studio();
    checks.push(match &deveco {
        Some(dir) => ToolCheck {
            name: "deveco-studio".to_string(),
            found: true,
            detail: dir.display().to_string(),
        },
        None => ToolCheck {
            name: "deveco-studio".to_string(),
            found: false,
            detail: "not found".to_string(),
        },
    });
    checks.push(check_simple("ohpm", find_ohpm(deveco.as_deref()), &["-v"]));
    checks.push(check_simple(
        "hvigorw",
        find_hvigorw(deveco.as_deref()),
        &["-v"],
    ));

    let ohos_sdk = find_ohos_sdk();
    checks.push(check_ohos_sdk(ohos_sdk.as_deref()));
    checks.push(check_simple("hdc", find_hdc(ohos_sdk.as_deref()), &["-v"]));
    checks.push(check_ohos_clang(ohos_sdk.as_deref()));
    checks.push(check_hap_sign_tool(ohos_sdk.as_deref()));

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

    #[test]
    fn strip_trailing_bin_handles_windows_and_posix_paths() {
        assert_eq!(
            strip_trailing_bin(r"D:\Program Files\DevEco Studio\bin;"),
            Some(PathBuf::from(r"D:\Program Files\DevEco Studio"))
        );
        assert_eq!(
            strip_trailing_bin(r"D:\Program Files\DevEco Studio\bin\"),
            Some(PathBuf::from(r"D:\Program Files\DevEco Studio"))
        );
        assert_eq!(
            strip_trailing_bin("/opt/deveco-studio/bin/"),
            Some(PathBuf::from("/opt/deveco-studio"))
        );
        assert_eq!(
            strip_trailing_bin(r"C:\Program Files\DevEco Studio\"),
            Some(PathBuf::from(r"C:\Program Files\DevEco Studio"))
        );
        assert_eq!(
            strip_trailing_bin(r"C:\Program Files\DevEco Studio\BIN"),
            Some(PathBuf::from(r"C:\Program Files\DevEco Studio"))
        );
        assert_eq!(strip_trailing_bin("   ;  "), None);
    }

    #[test]
    fn parse_home_file_trims_and_ignores_blank_lines() {
        assert_eq!(
            parse_home_file("\r\n  D:\\Program Files\\DevEco Studio  \r\nsecond line\n"),
            Some(PathBuf::from(r"D:\Program Files\DevEco Studio"))
        );
        assert_eq!(parse_home_file("   \n\t\n"), None);
    }

    #[test]
    fn deveco_root_from_sdk_home_handles_sdk_and_nested_paths() {
        assert_eq!(
            deveco_root_from_sdk_home(Path::new("/opt/DevEco/sdk")),
            Some(PathBuf::from("/opt/DevEco"))
        );
        assert_eq!(
            deveco_root_from_sdk_home(Path::new("/opt/DevEco/sdk/default")),
            Some(PathBuf::from("/opt/DevEco"))
        );
        assert_eq!(
            deveco_root_from_sdk_home(Path::new("/opt/DevEco/sdk/default/openharmony")),
            Some(PathBuf::from("/opt/DevEco"))
        );
    }

    #[test]
    fn latest_numeric_api_dir_picks_highest_and_ignores_non_numeric() {
        let base = env::temp_dir().join(format!(
            "u_lang_doctor_ohos_api_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("9")).unwrap();
        fs::create_dir_all(base.join("22")).unwrap();
        fs::create_dir_all(base.join("24")).unwrap();
        fs::create_dir_all(base.join("23")).unwrap();
        fs::create_dir_all(base.join("licenses")).unwrap();
        fs::create_dir_all(base.join("api25")).unwrap();
        fs::create_dir_all(base.join(".installer")).unwrap();
        fs::write(base.join("99"), "not a dir").unwrap();

        let latest = latest_numeric_api_dir(&base);
        assert_eq!(latest.as_ref().map(|(v, _)| *v), Some(24));
        assert_eq!(latest.as_ref().map(|(_, p)| p.as_path()), Some(base.join("24").as_path()));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn ohos_sdk_and_clang_checks_verify_sysroot_and_package_label() {
        let base = env::temp_dir().join(format!(
            "u_lang_doctor_ohos_check_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let sdk = base.join("24");
        fs::create_dir_all(sdk.join("native")).unwrap();
        fs::write(
            sdk.join("native").join("oh-uni-package.json"),
            r#"{"apiVersion": "24", "version": "6.1.1.125"}"#,
        )
        .unwrap();

        let incomplete = check_ohos_sdk(Some(&sdk));
        assert!(!incomplete.found);
        assert!(incomplete.detail.contains("API 24 6.1.1.125"));
        assert!(incomplete.detail.contains("missing native/sysroot"));

        fs::create_dir_all(sdk.join("native").join("sysroot")).unwrap();
        let complete = check_ohos_sdk(Some(&sdk));
        assert!(complete.found);
        assert!(complete.detail.contains("API 24 6.1.1.125"));
        assert!(complete.detail.contains("sysroot ok"));

        let clang_bin = sdk
            .join("native")
            .join("llvm")
            .join("bin")
            .join(exe_name("clang"));
        fs::create_dir_all(clang_bin.parent().unwrap()).unwrap();
        fs::write(&clang_bin, "").unwrap();
        let clang_incomplete = check_ohos_clang(Some(&sdk));
        assert!(!clang_incomplete.found);
        assert!(clang_incomplete
            .detail
            .contains("missing sysroot/usr/lib/aarch64-linux-ohos"));

        let jar = sdk.join("toolchains").join("lib").join("hap-sign-tool.jar");
        assert!(!check_hap_sign_tool(Some(&sdk)).found);
        fs::create_dir_all(jar.parent().unwrap()).unwrap();
        fs::write(&jar, "").unwrap();
        let jar_check = check_hap_sign_tool(Some(&sdk));
        assert!(jar_check.found);
        assert!(jar_check.detail.contains("hap-sign-tool.jar"));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn format_doctor_report_includes_harmonyos_entries() {
        let checks = vec![
            ToolCheck {
                name: "deveco-studio".to_string(),
                found: true,
                detail: r"D:\Program Files\DevEco Studio".to_string(),
            },
            ToolCheck {
                name: "ohos-sdk".to_string(),
                found: true,
                detail: r"API 24 6.1.1.125 (D:\Program Files\DevEco Studio\sdk\default\openharmony; sysroot ok)".to_string(),
            },
            ToolCheck {
                name: "hap-sign-tool".to_string(),
                found: false,
                detail: "not found".to_string(),
            },
        ];

        let report = format_doctor_report(&checks);
        assert!(report.contains("[OK] deveco-studio"));
        assert!(report.contains("[OK] ohos-sdk"));
        assert!(report.contains("[--] hap-sign-tool"));
    }
}
