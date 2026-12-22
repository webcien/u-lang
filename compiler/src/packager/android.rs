//! Android APK packaging, signing, keystore management, and ADB deployment.

use super::doctor;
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

fn run_step(cmd: &mut Command, step: &str) -> Result<String, String> {
    let output = cmd
        .output()
        .map_err(|e| format!("{step} failed to spawn: {e}"))?;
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
        return Err(msg);
    }
    Ok(stdout)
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

    run_step(&mut cmd, "keytool -genkeypair")?;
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

    run_step(&mut cmd, "keytool -list -v")
}

pub fn package_android_apk(cfg: &AndroidPackageConfig) -> Result<PathBuf, String> {
    let app_dir = &cfg.app_dir;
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
    let zipalign = build_tools.join(doctor::exe_name("zipalign"));
    let apksigner = build_tools.join(doctor::script_name("apksigner"));
    let javac = java_bin.join(doctor::exe_name("javac"));
    let jar = java_bin.join(doctor::exe_name("jar"));

    for (label, tool) in [
        ("aapt2", &aapt2),
        ("d8", &d8),
        ("zipalign", &zipalign),
        ("apksigner", &apksigner),
        ("javac", &javac),
        ("jar", &jar),
    ] {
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
    let unsigned_apk = build_dir.join("unsigned.apk");
    let aligned_apk = build_dir.join("aligned.apk");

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
    link_cmd
        .arg("link")
        .arg("-I")
        .arg(&android_jar)
        .arg("--manifest")
        .arg(&manifest_path)
        .arg("--java")
        .arg(&gen_dir);
    if assets_dir.is_dir() {
        link_cmd.arg("-A").arg(&assets_dir);
    }
    link_cmd.arg("-o").arg(&unsigned_apk).arg(&resources_zip);
    run_step(&mut link_cmd, "aapt2 link")?;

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

    // 5. Add classes.dex to unsigned.apk using jar
    let mut jar_cmd = Command::new(&jar);
    jar_cmd
        .env("JAVA_HOME", &java_home)
        .arg("uf")
        .arg(&unsigned_apk)
        .arg("-C")
        .arg(&dex_dir)
        .arg("classes.dex");
    run_step(&mut jar_cmd, "jar uf")?;

    // 6. zipalign
    let mut zipalign_cmd = Command::new(&zipalign);
    zipalign_cmd
        .arg("-f")
        .arg("4")
        .arg(&unsigned_apk)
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
        .env("JAVA_HOME", &java_home)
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
    run_step(&mut sign_cmd, "apksigner sign")?;

    Ok(cfg.out_apk.clone())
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
