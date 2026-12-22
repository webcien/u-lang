//! Android APK packaging, signing, keystore management, and ADB deployment.

use super::doctor;
use crate::ai_assistant::sanitize_child_command;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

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

struct AndroidBuildArtifacts {
    java_home: PathBuf,
    java_bin: PathBuf,
    jar: PathBuf,
    build_dir: PathBuf,
    linked_apk: PathBuf,
    dex_dir: PathBuf,
}

fn build_linked_and_dex(
    app_dir: &Path,
    proto_format: bool,
    extra_build_tools: &[&str],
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
        .arg(&manifest_path)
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
    })
}

pub fn package_android_apk(cfg: &AndroidPackageConfig) -> Result<PathBuf, String> {
    let artifacts = build_linked_and_dex(&cfg.app_dir, false, &["zipalign", "apksigner"])?;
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

    Ok(cfg.out_apk.clone())
}

pub fn package_android_aab(config: &AndroidPackageConfig) -> Result<AndroidAabResult, String> {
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
    let artifacts = build_linked_and_dex(&config.app_dir, true, &[])?;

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
        let notes = vec![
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
        ];

        return Ok(AndroidAabResult {
            aab_path: None,
            staging_dir,
            signed: false,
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

    let notes = vec![format!(
        "Built and signed AAB using {} and jarsigner.",
        bt_path.display()
    )];
    let _ = fs::remove_file(&base_zip);
    let _ = fs::remove_dir_all(&base_dir);

    Ok(AndroidAabResult {
        aab_path: Some(out_aab),
        staging_dir: base_dir,
        signed: true,
        notes,
    })
}

pub fn deploy_android_apk(apk_path: &Path, package_id: Option<&str>) -> Result<(), String> {
    if !apk_path.is_file() {
        return Err(format!("APK not found: {}", apk_path.display()));
    }
    let adb = doctor::find_adb()
        .ok_or_else(|| "adb not found in Android SDK platform-tools or PATH.".to_string())?;

    let mut install_cmd = Command::new(&adb);
    install_cmd.arg("install").arg("-r").arg(apk_path);
    run_step(&mut install_cmd, "adb install")?;

    if let Some(pkg) = package_id.filter(|s| !s.is_empty()) {
        let mut start_cmd = Command::new(&adb);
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
}
