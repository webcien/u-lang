//! HarmonyOS NEXT / OpenHarmony Stage-model packager (`.hap`), NDK cross-compilation,
//! `hap-sign-tool` signing, and `hdc` deployment.

use super::doctor;
use crate::ai_assistant::sanitize_child_command;
use crate::package_manager::HarmonyAppConfig;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const DEFAULT_BUNDLE_PREFIX: &str = "dev.ulang.";
pub const DEFAULT_APP_NAME: &str = "U-Lang-App";
pub const DEFAULT_VERSION: &str = "1.0.0";
pub const DEFAULT_VERSION_CODE: u32 = 1_000_000;
pub const DEFAULT_API_VERSION: u32 = 24;
pub const DEFAULT_ABILITY_NAME: &str = "EntryAbility";
pub const DEFAULT_STORE_PASS_ENV: &str = "UL_OHOS_STORE_PASS";
pub const DEFAULT_KEY_PASS_ENV: &str = "UL_OHOS_KEY_PASS";
pub const DEFAULT_SIGN_ALG: &str = "SHA256withECDSA";
const NATIVE_LIB_NAME: &str = "libuapp.so";

const SECRET_ENV_VARS_TO_STRIP: &[&str] = &[
    "UL_OHOS_STORE_PASS",
    "UL_OHOS_KEY_PASS",
    "UL_ANDROID_STORE_PASS",
    "UL_WIN_SIGN_PASS",
    "UL_AI_API_KEY",
    "OPENAI_API_KEY",
];

/// Supported OpenHarmony native ABI targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HarmonyAbi {
    Arm64V8a,
    X86_64,
}

impl HarmonyAbi {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "arm64-v8a" | "aarch64" | "arm64" => Ok(Self::Arm64V8a),
            "x86_64" | "x64" => Ok(Self::X86_64),
            other => Err(format!(
                "Unsupported HarmonyOS ABI '{other}'. Expected one of: arm64-v8a, x86_64."
            )),
        }
    }

    pub fn dir_name(self) -> &'static str {
        match self {
            Self::Arm64V8a => "arm64-v8a",
            Self::X86_64 => "x86_64",
        }
    }

    pub fn target_triple(self) -> &'static str {
        match self {
            Self::Arm64V8a => "aarch64-linux-ohos",
            Self::X86_64 => "x86_64-linux-ohos",
        }
    }

    pub fn arch_name(self) -> &'static str {
        match self {
            Self::Arm64V8a => "aarch64",
            Self::X86_64 => "x86_64",
        }
    }
}

/// Optional `hap-sign-tool.jar` local signing inputs (credentials via env var names only).
#[derive(Debug, Clone)]
pub struct HarmonySigningOptions {
    pub keystore_file: PathBuf,
    pub cert_file: PathBuf,
    pub profile_file: PathBuf,
    pub key_alias: String,
    pub store_pass_env: String,
    pub key_pass_env: Option<String>,
    pub sign_alg: String,
    pub sign_code: bool,
}

/// Options for staging, cross-compiling, building, and optionally signing a HarmonyOS HAP.
#[derive(Debug, Clone)]
pub struct HarmonyOptions {
    pub entry: PathBuf,
    pub app_dir: PathBuf,
    pub out_dir: PathBuf,
    pub app_name: String,
    pub bundle_name: Option<String>,
    pub version: String,
    pub version_code: u32,
    pub api_version: Option<u32>,
    pub abis: Vec<HarmonyAbi>,
    pub optimize: bool,
    pub release: bool,
    pub stage_only: bool,
    pub harmony_config: Option<HarmonyAppConfig>,
    pub signing: Option<HarmonySigningOptions>,
}

/// Summary returned by [`package_harmonyos`].
#[derive(Debug, Clone)]
pub struct HarmonyPackageResult {
    pub staging_dir: PathBuf,
    pub bundle_name: String,
    pub api_version: u32,
    pub native_libs: Vec<PathBuf>,
    pub hap_path: Option<PathBuf>,
    pub signed_hap_path: Option<PathBuf>,
    pub signed: bool,
    pub files_written: Vec<PathBuf>,
    pub notes: Vec<String>,
}

/// Summary returned by [`deploy_harmonyos`].
#[derive(Debug, Clone)]
pub struct HarmonyDeployResult {
    pub hap_path: PathBuf,
    pub bundle_name: String,
    pub ability_name: String,
    pub hilog_hint: String,
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Escape a string for safe inclusion inside a double-quoted JSON5 string literal.
pub fn json5_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

/// Sanitize an arbitrary app name into a HarmonyOS-safe lowercase identifier segment.
pub fn sanitize_bundle_segment(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if ch == '_' && !out.is_empty() && !out.ends_with('_') {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        "app".to_string()
    } else if !trimmed.as_bytes()[0].is_ascii_alphabetic() {
        format!("app{trimmed}")
    } else {
        trimmed.to_string()
    }
}

/// Build a fallback `dev.ulang.<sanitized>` bundle name from an arbitrary app name.
pub fn fallback_bundle_name(app_name: &str) -> String {
    format!("{DEFAULT_BUNDLE_PREFIX}{}", sanitize_bundle_segment(app_name))
}

/// Validate a HarmonyOS Stage-model `bundleName`.
pub fn validate_bundle_name(raw: &str) -> Result<String, String> {
    let name = raw.trim();
    if name.len() < 7 || name.len() > 128 {
        return Err(format!(
            "Invalid HarmonyOS bundle_name '{name}': length must be between 7 and 128 characters."
        ));
    }
    let segments: Vec<&str> = name.split('.').collect();
    if segments.len() < 2 {
        return Err(format!(
            "Invalid HarmonyOS bundle_name '{name}': must contain dot-separated segments (e.g. 'dev.ulang.app')."
        ));
    }
    for seg in &segments {
        if seg.is_empty() {
            return Err(format!(
                "Invalid HarmonyOS bundle_name '{name}': contains an empty segment."
            ));
        }
        let bytes = seg.as_bytes();
        if !bytes[0].is_ascii_alphabetic() {
            return Err(format!(
                "Invalid HarmonyOS bundle_name '{name}': segment '{seg}' must start with an ASCII letter."
            ));
        }
        if !seg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return Err(format!(
                "Invalid HarmonyOS bundle_name '{name}': segment '{seg}' may only contain ASCII letters, digits, or '_'."
            ));
        }
    }
    Ok(name.to_string())
}

/// Resolve the effective `bundleName` from explicit override, `[app.harmonyos]`, or fallback.
pub fn resolve_bundle_name(
    explicit: Option<&str>,
    harmony_cfg: Option<&HarmonyAppConfig>,
    app_name: &str,
) -> Result<String, String> {
    if let Some(raw) = explicit.filter(|s| !s.trim().is_empty()) {
        return validate_bundle_name(raw);
    }
    if let Some(raw) = harmony_cfg
        .and_then(|c| c.bundle_name.as_deref())
        .filter(|s| !s.trim().is_empty())
    {
        return validate_bundle_name(raw);
    }
    validate_bundle_name(&fallback_bundle_name(app_name))
}

/// Resolve the target OpenHarmony API version.
pub fn resolve_api_version(
    explicit: Option<u32>,
    harmony_cfg: Option<&HarmonyAppConfig>,
) -> u32 {
    explicit
        .or_else(|| harmony_cfg.and_then(|c| c.api_version))
        .unwrap_or(DEFAULT_API_VERSION)
}

/// Validate that a credential specification is an environment variable name or `env:<VAR>` reference,
/// never a plaintext secret value.
pub fn validate_env_var_ref(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let var_name = trimmed.strip_prefix("env:").unwrap_or(trimmed).trim();
    if var_name.is_empty() {
        return Err("Empty environment variable reference for HarmonyOS signing.".to_string());
    }
    let bytes = var_name.as_bytes();
    if !(bytes[0].is_ascii_alphabetic() || bytes[0] == b'_')
        || !var_name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Err(format!(
            "Invalid secret env var reference '{trimmed}'. Provide an environment variable name (e.g. 'UL_OHOS_STORE_PASS' or 'env:UL_OHOS_STORE_PASS'), never a plaintext password."
        ));
    }
    Ok(var_name.to_string())
}

fn read_secret_from_env_ref(raw_ref: &str) -> Result<(String, String), String> {
    let var_name = validate_env_var_ref(raw_ref)?;
    let value = env::var(&var_name).map_err(|_| {
        format!(
            "HarmonyOS signing password env var '{var_name}' is not set."
        )
    })?;
    if value.is_empty() {
        return Err(format!(
            "HarmonyOS signing password env var '{var_name}' is empty."
        ));
    }
    Ok((var_name, value))
}

fn scrub_secrets(text: &str, secrets: &[&str]) -> String {
    let mut out = text.to_string();
    for secret in secrets {
        if !secret.is_empty() {
            out = out.replace(secret, "[REDACTED]");
        }
    }
    out
}

fn strip_sensitive_env(cmd: &mut Command) {
    sanitize_child_command(cmd);
    for var in SECRET_ENV_VARS_TO_STRIP {
        cmd.env_remove(var);
    }
}

fn run_step_with_secrets(cmd: &mut Command, step: &str, secrets: &[&str]) -> Result<String, String> {
    strip_sensitive_env(cmd);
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

fn find_java_exe(deveco: Option<&Path>) -> Option<PathBuf> {
    let java_name = doctor::exe_name("java");
    if let Some(root) = deveco {
        let jbr_java = root.join("jbr").join("bin").join(&java_name);
        if jbr_java.is_file() {
            return Some(jbr_java);
        }
    }
    if let Some(java_bin) = doctor::find_java_bin() {
        let candidate = java_bin.join(&java_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    doctor::find_in_path("java")
}

/// Generate `AppScope/app.json5` for a HarmonyOS Stage-model project.
pub fn generate_app_json5(bundle_name: &str, version_code: u32, version_name: &str) -> String {
    format!(
        r#"{{
  "app": {{
    "bundleName": "{bundle}",
    "vendor": "ulang",
    "versionCode": {version_code},
    "versionName": "{version}",
    "icon": "$media:app_icon",
    "label": "$string:app_name"
  }}
}}
"#,
        bundle = json5_escape(bundle_name),
        version = json5_escape(version_name),
    )
}

/// Generate root `build-profile.json5` for a HarmonyOS Stage-model project.
pub fn generate_build_profile_json5(api_version: u32, runtime_os: &str) -> String {
    format!(
        r#"{{
  "app": {{
    "signingConfigs": [],
    "products": [
      {{
        "name": "default",
        "signingConfig": "default",
        "compatibleSdkVersion": "{api_version}.0.0({api_version})",
        "runtimeOS": "{os}"
      }}
    ],
    "buildModeSet": [
      {{
        "name": "debug"
      }},
      {{
        "name": "release"
      }}
    ]
  }},
  "modules": [
    {{
      "name": "entry",
      "srcPath": "./entry",
      "targets": [
        {{
          "name": "default",
          "applyToProducts": [
            "default"
          ]
        }}
      ]
    }}
  ]
}}
"#,
        os = json5_escape(runtime_os),
    )
}

/// Generate root `oh-package.json5`.
pub fn generate_oh_package_json5(app_name: &str, version: &str) -> String {
    format!(
        r#"{{
  "modelVersion": "5.0.0",
  "name": "{name}",
  "version": "{version}",
  "description": "U-Lang HarmonyOS NEXT application",
  "dependencies": {{}},
  "devDependencies": {{}}
}}
"#,
        name = json5_escape(&sanitize_bundle_segment(app_name)),
        version = json5_escape(version),
    )
}

/// Generate `entry/oh-package.json5`.
pub fn generate_entry_oh_package_json5(version: &str) -> String {
    format!(
        r#"{{
  "name": "entry",
  "version": "{version}",
  "description": "U-Lang Stage-model entry module",
  "main": "",
  "dependencies": {{}}
}}
"#,
        version = json5_escape(version),
    )
}

/// Generate `entry/src/main/module.json5` for the Stage-model entry ability.
pub fn generate_module_json5(app_name: &str, ability_name: &str) -> String {
    format!(
        r#"{{
  "module": {{
    "name": "entry",
    "type": "entry",
    "description": "{desc}",
    "mainElement": "{ability}",
    "deviceTypes": [
      "phone",
      "tablet",
      "2in1"
    ],
    "deliveryWithInstall": true,
    "installationFree": false,
    "pages": "$profile:main_pages",
    "abilities": [
      {{
        "name": "{ability}",
        "srcEntry": "./ets/entryability/{ability}.ets",
        "description": "{desc}",
        "icon": "$media:app_icon",
        "label": "{label}",
        "startWindowIcon": "$media:app_icon",
        "startWindowBackground": "$color:start_window_background",
        "exported": true,
        "skills": [
          {{
            "entities": [
              "entity.system.home"
            ],
            "actions": [
              "action.system.home"
            ]
          }}
        ]
      }}
    ]
  }}
}}
"#,
        desc = json5_escape(&format!("{app_name} (U-Lang)")),
        ability = json5_escape(ability_name),
        label = json5_escape(app_name),
    )
}

/// Generate `entry/src/main/resources/base/profile/main_pages.json`.
pub fn generate_main_pages_json() -> &'static str {
    r#"{
  "src": [
    "pages/Index"
  ]
}
"#
}

/// Generate `entry/src/main/resources/base/element/color.json`.
pub fn generate_color_json() -> &'static str {
    r##"{
  "color": [
    {
      "name": "start_window_background",
      "value": "#FFFFFF"
    }
  ]
}
"##
}

/// Generate `entry/src/main/resources/base/element/string.json`.
pub fn generate_string_json(app_name: &str) -> String {
    format!(
        r#"{{
  "string": [
    {{
      "name": "app_name",
      "value": "{name}"
    }}
  ]
}}
"#,
        name = json5_escape(app_name),
    )
}

/// Generate `entry/src/main/ets/entryability/EntryAbility.ets`.
pub fn generate_entry_ability_ets(ability_name: &str) -> String {
    format!(
        r#"import {{ UIAbility, AbilityConstant, Want }} from '@kit.AbilityKit';
import {{ hilog }} from '@kit.PerformanceAnalysisKit';
import {{ window }} from '@kit.ArkUI';
import uapp from 'libuapp.so';

const LOG_DOMAIN = 0x0000;
const LOG_TAG = 'ULang';

export default class {ability} extends UIAbility {{
  onCreate(_want: Want, _launchParam: AbilityConstant.LaunchParam): void {{
    hilog.info(LOG_DOMAIN, LOG_TAG, 'EntryAbility onCreate');
    uapp.onLifecycle(0);
  }}

  onWindowStageCreate(windowStage: window.WindowStage): void {{
    windowStage.loadContent('pages/Index', (err) => {{
      if (err.code) {{
        hilog.error(LOG_DOMAIN, LOG_TAG, 'Failed to load Index page: %{{public}}s', JSON.stringify(err));
      }}
    }});
  }}

  onForeground(): void {{
    uapp.onLifecycle(2);
  }}

  onBackground(): void {{
    uapp.onLifecycle(3);
  }}

  onDestroy(): void {{
    uapp.onLifecycle(5);
  }}
}}
"#,
        ability = ability_name,
    )
}

/// Generate `entry/src/main/ets/pages/Index.ets` loading `libuapp.so` via the N-API bridge.
pub fn generate_index_ets(app_name: &str) -> String {
    let escaped_title = app_name.replace('\\', "\\\\").replace('\'', "\\'");
    format!(
        r#"import uapp from 'libuapp.so';

@Entry
@Component
struct Index {{
  @State status: string = 'Ready';

  aboutToAppear(): void {{
    const exitCode: number = uapp.start();
    this.status = exitCode === 0 ? 'Running (exit 0)' : `Exited (${{exitCode}})`;
  }}

  build() {{
    Column({{ space: 16 }}) {{
      Text('{title}')
        .fontSize(26)
        .fontWeight(FontWeight.Bold)
      Text(this.status)
        .fontSize(16)
        .fontColor('#555555')
    }}
    .width('100%')
    .height('100%')
    .justifyContent(FlexAlign.Center)
  }}
}}
"#,
        title = escaped_title,
    )
}

/// Generate `entry/src/main/cpp/CMakeLists.txt` for DevEco Studio / hvigor native builds.
pub fn generate_cmake_lists() -> &'static str {
    r#"cmake_minimum_required(VERSION 3.16)
project(uapp C)

set(CMAKE_C_STANDARD 99)
set(CMAKE_C_STANDARD_REQUIRED ON)

add_library(uapp SHARED
    u_napi_bridge.c
    mobile_entry.c
    uapp_generated.c
)

target_compile_definitions(uapp PRIVATE
    main=u_program_main
    U_PROGRAM_MAIN=u_program_main
)

target_compile_options(uapp PRIVATE -Wall -Wextra -Werror)
target_include_directories(uapp PRIVATE ${CMAKE_CURRENT_SOURCE_DIR})
target_link_libraries(uapp PUBLIC ace_napi.z hilog_ndk.z m)
"#
}

/// Generate `entry/src/main/cpp/u_napi_bridge.c`, a pure ISO C99 N-API bridge for OpenHarmony
/// exposing `start`, `call`, `onEvent`, `onLifecycle`, and `onPermissionResult`.
pub fn generate_napi_bridge_c() -> &'static str {
    r#"/* u_napi_bridge.c — OpenHarmony / HarmonyOS NEXT N-API bridge for U-Lang */

#include "mobile_bridge.h"

#include <hilog/log.h>
#include <napi/native_api.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#ifndef LOG_DOMAIN
#define LOG_DOMAIN 0x0000
#endif

#ifndef LOG_TAG
#define LOG_TAG "ULang"
#endif

extern int u_mobile_start(void);

static int read_utf8_arg(napi_env env, napi_value val, char **out_str) {
    size_t len = 0;
    char *buf = NULL;
    if (napi_get_value_string_utf8(env, val, NULL, 0, &len) != napi_ok) {
        return -1;
    }
    buf = (char *)malloc(len + 1);
    if (buf == NULL) {
        return -1;
    }
    if (napi_get_value_string_utf8(env, val, buf, len + 1, &len) != napi_ok) {
        free(buf);
        return -1;
    }
    buf[len] = '\0';
    *out_str = buf;
    return 0;
}

static int read_bytes_arg(
    napi_env env,
    napi_value val,
    const uint8_t **out_data,
    size_t *out_len) {
    bool is_typed = false;
    bool is_ab = false;
    void *raw = NULL;
    size_t byte_len = 0;

    *out_data = NULL;
    *out_len = 0;

    if (napi_is_typedarray(env, val, &is_typed) == napi_ok && is_typed) {
        napi_typedarray_type arr_type;
        napi_value ab = NULL;
        size_t offset = 0;
        if (napi_get_typedarray_info(
                env, val, &arr_type, &byte_len, &raw, &ab, &offset) != napi_ok) {
            return -1;
        }
        (void)arr_type;
        (void)ab;
        (void)offset;
        *out_data = (const uint8_t *)raw;
        *out_len = byte_len;
        return 0;
    }

    if (napi_is_arraybuffer(env, val, &is_ab) == napi_ok && is_ab) {
        if (napi_get_arraybuffer_info(env, val, &raw, &byte_len) != napi_ok) {
            return -1;
        }
        *out_data = (const uint8_t *)raw;
        *out_len = byte_len;
        return 0;
    }

    return 0;
}

static napi_value UAppStart(napi_env env, napi_callback_info info) {
    int rc = u_mobile_start();
    napi_value result = NULL;
    (void)info;
    OH_LOG_Print(LOG_APP, LOG_INFO, LOG_DOMAIN, LOG_TAG, "u_mobile_start exit=%{public}d", rc);
    if (napi_create_int32(env, (int32_t)rc, &result) != napi_ok) {
        return NULL;
    }
    return result;
}

static napi_value UAppCall(napi_env env, napi_callback_info info) {
    size_t argc = 2;
    napi_value args[2] = { NULL, NULL };
    char *op = NULL;
    const uint8_t *in_data = NULL;
    size_t in_len = 0;
    uint8_t *out_data = NULL;
    size_t out_len = 0;
    int32_t rc;
    napi_value ab = NULL;
    void *ab_data = NULL;

    if (napi_get_cb_info(env, info, &argc, args, NULL, NULL) != napi_ok || argc < 1) {
        return NULL;
    }
    if (read_utf8_arg(env, args[0], &op) != 0) {
        return NULL;
    }
    if (argc >= 2 && args[1] != NULL) {
        (void)read_bytes_arg(env, args[1], &in_data, &in_len);
    }

    rc = u_mobile_dispatch_call(op, in_data, in_len, &out_data, &out_len);
    free(op);
    if (rc != U_MOBILE_OK) {
        u_mobile_free_buffer(out_data);
        return NULL;
    }

    if (napi_create_arraybuffer(env, out_len, &ab_data, &ab) != napi_ok) {
        u_mobile_free_buffer(out_data);
        return NULL;
    }
    if (out_len > 0 && out_data != NULL && ab_data != NULL) {
        memcpy(ab_data, out_data, out_len);
    }
    u_mobile_free_buffer(out_data);
    return ab;
}

static napi_value UAppOnEvent(napi_env env, napi_callback_info info) {
    size_t argc = 2;
    napi_value args[2] = { NULL, NULL };
    char *event_name = NULL;
    const uint8_t *in_data = NULL;
    size_t in_len = 0;

    if (napi_get_cb_info(env, info, &argc, args, NULL, NULL) != napi_ok || argc < 1) {
        return NULL;
    }
    if (read_utf8_arg(env, args[0], &event_name) != 0) {
        return NULL;
    }
    if (argc >= 2 && args[1] != NULL) {
        (void)read_bytes_arg(env, args[1], &in_data, &in_len);
    }
    u_mobile_dispatch_event(event_name, in_data, in_len);
    free(event_name);
    return NULL;
}

static napi_value UAppOnLifecycle(napi_env env, napi_callback_info info) {
    size_t argc = 1;
    napi_value args[1] = { NULL };
    int32_t state = 0;

    if (napi_get_cb_info(env, info, &argc, args, NULL, NULL) != napi_ok || argc < 1) {
        return NULL;
    }
    if (napi_get_value_int32(env, args[0], &state) != napi_ok) {
        return NULL;
    }
    u_mobile_notify_lifecycle(state);
    return NULL;
}

static napi_value UAppOnPermissionResult(napi_env env, napi_callback_info info) {
    size_t argc = 3;
    napi_value args[3] = { NULL, NULL, NULL };
    int32_t req_code = 0;
    char *permission = NULL;
    bool granted = false;

    if (napi_get_cb_info(env, info, &argc, args, NULL, NULL) != napi_ok || argc < 3) {
        return NULL;
    }
    if (napi_get_value_int32(env, args[0], &req_code) != napi_ok) {
        return NULL;
    }
    if (read_utf8_arg(env, args[1], &permission) != 0) {
        return NULL;
    }
    if (napi_get_value_bool(env, args[2], &granted) != napi_ok) {
        free(permission);
        return NULL;
    }
    u_mobile_notify_permission_result(req_code, permission, granted ? 1 : 0);
    free(permission);
    return NULL;
}

static napi_value InitUAppModule(napi_env env, napi_value exports) {
    napi_property_descriptor desc[] = {
        { "start", NULL, UAppStart, NULL, NULL, NULL, napi_default, NULL },
        { "call", NULL, UAppCall, NULL, NULL, NULL, napi_default, NULL },
        { "onEvent", NULL, UAppOnEvent, NULL, NULL, NULL, napi_default, NULL },
        { "onLifecycle", NULL, UAppOnLifecycle, NULL, NULL, NULL, napi_default, NULL },
        { "onPermissionResult", NULL, UAppOnPermissionResult, NULL, NULL, NULL, napi_default, NULL },
    };
    if (napi_define_properties(env, exports, sizeof(desc) / sizeof(desc[0]), desc) != napi_ok) {
        OH_LOG_Print(LOG_APP, LOG_ERROR, LOG_DOMAIN, LOG_TAG, "napi_define_properties failed");
    }
    return exports;
}

static napi_module uapp_module = {
    1,
    0,
    NULL,
    InitUAppModule,
    "uapp",
    NULL,
    { NULL, NULL, NULL, NULL },
};

__attribute__((constructor)) static void RegisterUAppModule(void) {
    napi_module_register(&uapp_module);
}
"#
}

/// Construct the OHOS NDK `clang` argument vector for compiling a U-Lang module into `libuapp.so`.
pub fn build_ohos_clang_args(
    abi: HarmonyAbi,
    sysroot: &Path,
    optimize: bool,
    include_dir: &Path,
    sources: &[PathBuf],
    out_so: &Path,
) -> Vec<String> {
    let mut args = vec![
        format!("--target={}", abi.target_triple()),
        format!("--sysroot={}", sysroot.display()),
        "-shared".to_string(),
        "-fPIC".to_string(),
        "-std=c99".to_string(),
        if optimize { "-O2" } else { "-O0" }.to_string(),
        "-Wall".to_string(),
        "-Wextra".to_string(),
        "-Werror".to_string(),
        "-Dmain=u_program_main".to_string(),
        "-DU_PROGRAM_MAIN=u_program_main".to_string(),
        "-I".to_string(),
        include_dir.display().to_string(),
    ];
    for src in sources {
        args.push(src.display().to_string());
    }
    args.extend([
        "-lace_napi.z".to_string(),
        "-lhilog_ndk.z".to_string(),
        "-lm".to_string(),
        "-o".to_string(),
        out_so.display().to_string(),
    ]);
    args
}

fn write_staged_file(path: &Path, content: &str, written: &mut Vec<PathBuf>) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            format!("Failed to create directory {}: {e}", parent.display())
        })?;
    }
    fs::write(path, content)
        .map_err(|e| format!("Failed to write {}: {e}", path.display()))?;
    written.push(path.to_path_buf());
    Ok(())
}

/// Stage a complete Stage-model HarmonyOS NEXT project layout under `out_dir`.
pub fn stage_harmonyos_project(
    out_dir: &Path,
    app_name: &str,
    bundle_name: &str,
    version: &str,
    version_code: u32,
    api_version: u32,
) -> Result<Vec<PathBuf>, String> {
    let mut written = Vec::new();
    let ability = DEFAULT_ABILITY_NAME;

    write_staged_file(
        &out_dir.join("AppScope").join("app.json5"),
        &generate_app_json5(bundle_name, version_code, version),
        &mut written,
    )?;
    write_staged_file(
        &out_dir.join("build-profile.json5"),
        &generate_build_profile_json5(api_version, "HarmonyOS"),
        &mut written,
    )?;
    write_staged_file(
        &out_dir.join("oh-package.json5"),
        &generate_oh_package_json5(app_name, version),
        &mut written,
    )?;
    write_staged_file(
        &out_dir.join("entry").join("oh-package.json5"),
        &generate_entry_oh_package_json5(version),
        &mut written,
    )?;
    write_staged_file(
        &out_dir.join("entry").join("src").join("main").join("module.json5"),
        &generate_module_json5(app_name, ability),
        &mut written,
    )?;
    write_staged_file(
        &out_dir
            .join("entry")
            .join("src")
            .join("main")
            .join("resources")
            .join("base")
            .join("profile")
            .join("main_pages.json"),
        generate_main_pages_json(),
        &mut written,
    )?;
    write_staged_file(
        &out_dir
            .join("entry")
            .join("src")
            .join("main")
            .join("resources")
            .join("base")
            .join("element")
            .join("color.json"),
        generate_color_json(),
        &mut written,
    )?;
    write_staged_file(
        &out_dir
            .join("entry")
            .join("src")
            .join("main")
            .join("resources")
            .join("base")
            .join("element")
            .join("string.json"),
        &generate_string_json(app_name),
        &mut written,
    )?;
    write_staged_file(
        &out_dir
            .join("entry")
            .join("src")
            .join("main")
            .join("ets")
            .join("entryability")
            .join(format!("{ability}.ets")),
        &generate_entry_ability_ets(ability),
        &mut written,
    )?;
    write_staged_file(
        &out_dir
            .join("entry")
            .join("src")
            .join("main")
            .join("ets")
            .join("pages")
            .join("Index.ets"),
        &generate_index_ets(app_name),
        &mut written,
    )?;
    write_staged_file(
        &out_dir
            .join("entry")
            .join("src")
            .join("main")
            .join("cpp")
            .join("CMakeLists.txt"),
        generate_cmake_lists(),
        &mut written,
    )?;
    write_staged_file(
        &out_dir
            .join("entry")
            .join("src")
            .join("main")
            .join("cpp")
            .join("u_napi_bridge.c"),
        generate_napi_bridge_c(),
        &mut written,
    )?;

    Ok(written)
}

/// Cross-compile a `.ul` entry file into `entry/libs/<abi>/libuapp.so` using the OpenHarmony NDK.
pub fn build_harmonyos_native_libs(
    entry_ul: &Path,
    staging_dir: &Path,
    abis: &[HarmonyAbi],
    optimize: bool,
) -> Result<Vec<PathBuf>, String> {
    if !entry_ul.is_file() {
        return Err(format!("Entry .ul file not found: {}", entry_ul.display()));
    }
    if abis.is_empty() {
        return Err("At least one HarmonyOS ABI must be specified.".to_string());
    }

    let sdk = doctor::find_ohos_sdk().ok_or_else(|| {
        "OpenHarmony SDK not found. Set OHOS_BASE_SDK_HOME / DEVECO_SDK_HOME or install DevEco Studio."
            .to_string()
    })?;
    let clang = sdk
        .join("native")
        .join("llvm")
        .join("bin")
        .join(doctor::exe_name("clang"));
    if !clang.is_file() {
        return Err(format!(
            "OpenHarmony NDK clang not found at {}",
            clang.display()
        ));
    }
    let sysroot = sdk.join("native").join("sysroot");
    if !sysroot.is_dir() {
        return Err(format!(
            "OpenHarmony NDK sysroot not found at {}",
            sysroot.display()
        ));
    }

    let mobile_entry_c = find_runtime_file("mobile_entry.c").ok_or_else(|| {
        "Could not locate runtime/mobile_entry.c required to link libuapp.so.".to_string()
    })?;
    let mobile_bridge_h = find_runtime_file("mobile_bridge.h").ok_or_else(|| {
        "Could not locate runtime/mobile_bridge.h required to compile u_napi_bridge.c.".to_string()
    })?;
    let rt_dir = mobile_bridge_h
        .parent()
        .ok_or_else(|| "Invalid runtime directory path.".to_string())?
        .to_path_buf();
    let actor_c = find_runtime_file("actor_runtime.c");

    let napi_bridge_c = staging_dir
        .join("entry")
        .join("src")
        .join("main")
        .join("cpp")
        .join("u_napi_bridge.c");
    if !napi_bridge_c.is_file() {
        fs::create_dir_all(napi_bridge_c.parent().unwrap()).map_err(|e| {
            format!(
                "Failed to create cpp directory {}: {e}",
                napi_bridge_c.parent().unwrap().display()
            )
        })?;
        fs::write(&napi_bridge_c, generate_napi_bridge_c()).map_err(|e| {
            format!("Failed to write {}: {e}", napi_bridge_c.display())
        })?;
    }

    let src = fs::read_to_string(entry_ul)
        .map_err(|e| format!("Failed to read entry file {}: {e}", entry_ul.display()))?;
    let filename = entry_ul.display().to_string();

    let temp_dir = staging_dir.join(format!(".ul_ohos_build_{}", std::process::id()));
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).map_err(|e| {
        format!(
            "Failed to create temp build directory {}: {e}",
            temp_dir.display()
        )
    })?;
    let _guard = TempDirGuard(temp_dir.clone());

    let mut outputs = Vec::new();
    for &abi in abis {
        let abi_lib_dir = sysroot
            .join("usr")
            .join("lib")
            .join(abi.target_triple());
        if !abi_lib_dir.is_dir() {
            return Err(format!(
                "OpenHarmony sysroot libraries missing for {} at {}",
                abi.target_triple(),
                abi_lib_dir.display()
            ));
        }

        let compile_opts = crate::CompileOptions {
            target_os: "ohos".to_string(),
            optimize,
            ..crate::CompileOptions::default()
        };
        let compiled = crate::compile_to_c_with_target_meta(
            &src,
            entry_ul.parent(),
            &compile_opts,
            None,
            abi.arch_name(),
            "64",
            "ohos",
        )
        .map_err(|diags| {
            diags
                .iter()
                .map(|d| d.format_with_source(&filename, Some(&src)))
                .collect::<Vec<_>>()
                .join("\n")
        })?;

        let c_file = temp_dir.join(format!("uapp_{}.c", abi.dir_name()));
        fs::write(&c_file, &compiled.c_code).map_err(|e| {
            format!("Failed to write generated C file {}: {e}", c_file.display())
        })?;

        let out_dir = staging_dir
            .join("entry")
            .join("libs")
            .join(abi.dir_name());
        fs::create_dir_all(&out_dir).map_err(|e| {
            format!("Failed to create ABI dir {}: {e}", out_dir.display())
        })?;
        let out_so = out_dir.join(NATIVE_LIB_NAME);

        let mut sources = vec![c_file, mobile_entry_c.clone(), napi_bridge_c.clone()];
        if compiled.uses_actors || compiled.uses_async {
            if let Some(ref ac) = actor_c {
                sources.push(ac.clone());
            }
        }

        let args = build_ohos_clang_args(abi, &sysroot, optimize, &rt_dir, &sources, &out_so);
        let mut cmd = Command::new(&clang);
        cmd.args(&args);
        run_step(&mut cmd, &format!("ohos-clang ({})", abi.dir_name()))?;
        outputs.push(out_so);
    }

    Ok(outputs)
}

fn find_built_hap(staging_dir: &Path) -> Option<PathBuf> {
    let outputs_dir = staging_dir
        .join("entry")
        .join("build")
        .join("default")
        .join("outputs")
        .join("default");
    if !outputs_dir.is_dir() {
        return None;
    }
    let mut haps = Vec::new();
    if let Ok(entries) = fs::read_dir(&outputs_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) == Some("hap") {
                haps.push(p);
            }
        }
    }
    haps.sort();
    haps.into_iter().next()
}

fn sign_hap_with_tool(
    unsigned_hap: &Path,
    signed_hap: &Path,
    api_version: u32,
    signing: &HarmonySigningOptions,
) -> Result<(), String> {
    let sdk = doctor::find_ohos_sdk().ok_or_else(|| {
        "OpenHarmony SDK not found; cannot locate hap-sign-tool.jar.".to_string()
    })?;
    let sign_jar = sdk
        .join("toolchains")
        .join("lib")
        .join("hap-sign-tool.jar");
    if !sign_jar.is_file() {
        return Err(format!("hap-sign-tool.jar not found at {}", sign_jar.display()));
    }
    let deveco = doctor::find_deveco_studio();
    let java = find_java_exe(deveco.as_deref()).ok_or_else(|| {
        "Java executable not found (checked DevEco JBR, JAVA_HOME, and PATH).".to_string()
    })?;

    if !signing.keystore_file.is_file() {
        return Err(format!(
            "HarmonyOS keystore file not found: {}",
            signing.keystore_file.display()
        ));
    }
    if !signing.cert_file.is_file() {
        return Err(format!(
            "HarmonyOS certificate file not found: {}",
            signing.cert_file.display()
        ));
    }
    if !signing.profile_file.is_file() {
        return Err(format!(
            "HarmonyOS signing profile (.p7b) not found: {}",
            signing.profile_file.display()
        ));
    }

    let (_, store_pass) = read_secret_from_env_ref(&signing.store_pass_env)?;
    let key_pass = match signing.key_pass_env.as_deref() {
        Some(raw) => read_secret_from_env_ref(raw)?.1,
        None => store_pass.clone(),
    };
    let sign_alg = if signing.sign_alg.trim().is_empty() {
        DEFAULT_SIGN_ALG
    } else {
        signing.sign_alg.trim()
    };

    let mut cmd = Command::new(&java);
    cmd.arg("-jar")
        .arg(&sign_jar)
        .arg("sign-app")
        .arg("-mode")
        .arg("localSign")
        .arg("-keyAlias")
        .arg(&signing.key_alias)
        .arg("-keyPwd")
        .arg(&key_pass)
        .arg("-keystorePwd")
        .arg(&store_pass)
        .arg("-keystoreFile")
        .arg(&signing.keystore_file)
        .arg("-appCertFile")
        .arg(&signing.cert_file)
        .arg("-profileFile")
        .arg(&signing.profile_file)
        .arg("-signAlg")
        .arg(sign_alg)
        .arg("-inFile")
        .arg(unsigned_hap)
        .arg("-outFile")
        .arg(signed_hap)
        .arg("-compatibleVersion")
        .arg(api_version.to_string())
        .arg("-signCode")
        .arg(if signing.sign_code { "1" } else { "0" });

    let secrets = [store_pass.as_str(), key_pass.as_str()];
    run_step_with_secrets(&mut cmd, "hap-sign-tool sign-app", &secrets)?;
    Ok(())
}

/// Package a U-Lang application as a HarmonyOS NEXT Stage-model project, cross-compile
/// native `libuapp.so` libraries via OHOS NDK `clang`, optionally run `hvigorw` to build
/// a `.hap`, and optionally sign using `hap-sign-tool.jar` with env-referenced secrets.
pub fn package_harmonyos(opts: &HarmonyOptions) -> Result<HarmonyPackageResult, String> {
    let app_name = if opts.app_name.trim().is_empty() {
        DEFAULT_APP_NAME.to_string()
    } else {
        opts.app_name.trim().to_string()
    };
    let version = if opts.version.trim().is_empty() {
        DEFAULT_VERSION.to_string()
    } else {
        opts.version.trim().to_string()
    };
    let version_code = if opts.version_code == 0 {
        DEFAULT_VERSION_CODE
    } else {
        opts.version_code
    };
    let bundle_name = resolve_bundle_name(
        opts.bundle_name.as_deref(),
        opts.harmony_config.as_ref(),
        &app_name,
    )?;
    let api_version = resolve_api_version(opts.api_version, opts.harmony_config.as_ref());
    let abis = if opts.abis.is_empty() {
        vec![HarmonyAbi::Arm64V8a]
    } else {
        opts.abis.clone()
    };

    if let Some(ref signing) = opts.signing {
        let _ = validate_env_var_ref(&signing.store_pass_env)?;
        if let Some(ref kp) = signing.key_pass_env {
            let _ = validate_env_var_ref(kp)?;
        }
    }

    let files_written = stage_harmonyos_project(
        &opts.out_dir,
        &app_name,
        &bundle_name,
        &version,
        version_code,
        api_version,
    )?;
    let native_libs = build_harmonyos_native_libs(&opts.entry, &opts.out_dir, &abis, opts.optimize)?;

    let mut notes = Vec::new();
    let mut hap_path = None;
    let mut signed_hap_path = None;
    let mut signed = false;

    if opts.stage_only {
        notes.push(
            "Stage-only mode: skipped hvigorw HAP assembly and signing. Open the staged directory in DevEco Studio or re-run without --stage-only."
                .to_string(),
        );
    } else {
        let deveco = doctor::find_deveco_studio();
        if let Some(ohpm) = doctor::find_ohpm(deveco.as_deref()) {
            let mut ohpm_cmd = Command::new(&ohpm);
            ohpm_cmd.arg("install").current_dir(&opts.out_dir);
            if let Err(err) = run_step(&mut ohpm_cmd, "ohpm install") {
                notes.push(format!("ohpm install skipped/failed: {err}"));
            }
        } else {
            notes.push("ohpm not found; skipped dependency installation.".to_string());
        }

        if let Some(hvigorw) = doctor::find_hvigorw(deveco.as_deref()) {
            let build_mode = if opts.release { "release" } else { "debug" };
            let mut hv_cmd = Command::new(&hvigorw);
            hv_cmd
                .arg("assembleHap")
                .arg("-p")
                .arg(format!("buildMode={build_mode}"))
                .arg("--no-daemon")
                .current_dir(&opts.out_dir);
            match run_step(&mut hv_cmd, "hvigorw assembleHap") {
                Ok(_) => {
                    if let Some(hap) = find_built_hap(&opts.out_dir) {
                        if let Some(ref signing) = opts.signing {
                            let out_signed = hap.with_file_name(format!(
                                "{}-signed.hap",
                                hap.file_stem()
                                    .and_then(|s| s.to_str())
                                    .unwrap_or("entry")
                            ));
                            sign_hap_with_tool(&hap, &out_signed, api_version, signing)?;
                            signed_hap_path = Some(out_signed);
                            signed = true;
                        } else {
                            notes.push(
                                "HAP assembled unsigned (no signing profile configured). Configure signing via hap-sign-tool env vars or DevEco Studio before installing on devices."
                                    .to_string(),
                            );
                        }
                        hap_path = Some(hap);
                    } else {
                        notes.push(
                            "hvigorw succeeded but no .hap output was found under entry/build/default/outputs/default/."
                                .to_string(),
                        );
                    }
                }
                Err(err) => {
                    notes.push(format!(
                        "hvigorw HAP build did not complete (project & native libs remain staged): {err}"
                    ));
                    notes.push(
                        "Verify signingConfigs in DevEco Studio (or provide a signed profile) to produce an installable .hap."
                            .to_string(),
                    );
                }
            }
        } else {
            notes.push(
                "hvigorw not found; staged Stage-model project and cross-compiled libuapp.so only."
                    .to_string(),
            );
        }
    }

    Ok(HarmonyPackageResult {
        staging_dir: opts.out_dir.clone(),
        bundle_name,
        api_version,
        native_libs,
        hap_path,
        signed_hap_path,
        signed,
        files_written,
        notes,
    })
}

/// Install and launch a HarmonyOS `.hap` package on a connected device or emulator via `hdc`.
pub fn deploy_harmonyos(
    hap_path: &Path,
    bundle_name: &str,
    ability_name: Option<&str>,
) -> Result<HarmonyDeployResult, String> {
    if !hap_path.is_file() {
        return Err(format!("HAP file not found: {}", hap_path.display()));
    }
    let validated_bundle = validate_bundle_name(bundle_name)?;
    let ability = ability_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_ABILITY_NAME);
    if !ability
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.')
    {
        return Err(format!("Invalid HarmonyOS ability name '{ability}'."));
    }

    let ohos_sdk = doctor::find_ohos_sdk();
    let hdc = doctor::find_hdc(ohos_sdk.as_deref()).ok_or_else(|| {
        "hdc not found. Install OpenHarmony SDK / DevEco Studio or add hdc to PATH.".to_string()
    })?;

    let mut install_cmd = Command::new(&hdc);
    install_cmd.arg("install").arg("-r").arg(hap_path);
    run_step(&mut install_cmd, "hdc install")?;

    let mut start_cmd = Command::new(&hdc);
    start_cmd
        .arg("shell")
        .arg("aa")
        .arg("start")
        .arg("-a")
        .arg(ability)
        .arg("-b")
        .arg(&validated_bundle);
    run_step(&mut start_cmd, "hdc shell aa start")?;

    Ok(HarmonyDeployResult {
        hap_path: hap_path.to_path_buf(),
        bundle_name: validated_bundle,
        ability_name: ability.to_string(),
        hilog_hint: format!("{} hilog -T ULang", hdc.display()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json5_escape_handles_special_and_control_characters() {
        let raw = "Hello \"U-Lang\" \\\n\t\r\u{0008}!";
        let escaped = json5_escape(raw);
        assert_eq!(escaped, r#"Hello \"U-Lang\" \\\n\t\r\u0008!"#);
    }

    #[test]
    fn bundle_name_validation_and_sanitization() {
        assert_eq!(fallback_bundle_name("My Cool App!"), "dev.ulang.mycoolapp");
        assert_eq!(fallback_bundle_name("123-demo"), "dev.ulang.app123demo");
        assert_eq!(fallback_bundle_name("___"), "dev.ulang.app");

        assert!(validate_bundle_name("dev.ulang.hello").is_ok());
        assert!(validate_bundle_name("com.example.my_app2").is_ok());
        assert!(validate_bundle_name("short").is_err());
        assert!(validate_bundle_name("dev..app").is_err());
        assert!(validate_bundle_name("dev.1bad.app").is_err());
        assert!(validate_bundle_name("dev.bad-name.app").is_err());
        assert!(validate_bundle_name("dev.bad\"quote.app").is_err());

        let cfg = HarmonyAppConfig {
            bundle_name: Some("com.acme.harmony".to_string()),
            api_version: Some(24),
        };
        assert_eq!(
            resolve_bundle_name(None, Some(&cfg), "ignored").unwrap(),
            "com.acme.harmony"
        );
        assert_eq!(
            resolve_bundle_name(Some("dev.ulang.override"), Some(&cfg), "ignored").unwrap(),
            "dev.ulang.override"
        );
        assert_eq!(resolve_api_version(None, Some(&cfg)), 24);
        assert_eq!(resolve_api_version(Some(22), Some(&cfg)), 22);
    }

    #[test]
    fn secret_hygiene_accepts_env_refs_and_rejects_plaintext_secrets() {
        assert_eq!(
            validate_env_var_ref("UL_OHOS_STORE_PASS").unwrap(),
            "UL_OHOS_STORE_PASS"
        );
        assert_eq!(
            validate_env_var_ref("env:MY_OHOS_KEY_PASS").unwrap(),
            "MY_OHOS_KEY_PASS"
        );
        assert!(validate_env_var_ref("").is_err());
        assert!(validate_env_var_ref("env:").is_err());
        assert!(validate_env_var_ref("p@ssword123!").is_err());
        assert!(validate_env_var_ref("secret with spaces").is_err());
        assert_eq!(
            scrub_secrets("error using supersecret!", &["supersecret!"]),
            "error using [REDACTED]"
        );
    }

    #[test]
    fn stage_harmonyos_project_creates_complete_stage_model_layout() {
        let dir = env::temp_dir().join(format!(
            "u_lang_harmony_stage_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);

        let files = stage_harmonyos_project(
            &dir,
            "My \"Demo\"",
            "dev.ulang.mydemo",
            "1.2.3",
            1_002_003,
            24,
        )
        .expect("staging should succeed");

        assert!(files.len() >= 10);
        let app_json5 = fs::read_to_string(dir.join("AppScope/app.json5")).unwrap();
        assert!(app_json5.contains(r#""bundleName": "dev.ulang.mydemo""#));
        assert!(app_json5.contains(r#""versionCode": 1002003"#));
        assert!(app_json5.contains(r#""versionName": "1.2.3""#));

        let build_profile = fs::read_to_string(dir.join("build-profile.json5")).unwrap();
        assert!(build_profile.contains(r#""compatibleSdkVersion": "24.0.0(24)""#));

        let module_json5 =
            fs::read_to_string(dir.join("entry/src/main/module.json5")).unwrap();
        assert!(module_json5.contains(r#""mainElement": "EntryAbility""#));
        assert!(module_json5.contains(r#"My \"Demo\""#));

        assert!(dir.join("oh-package.json5").is_file());
        assert!(dir.join("entry/oh-package.json5").is_file());
        assert!(dir
            .join("entry/src/main/ets/entryability/EntryAbility.ets")
            .is_file());
        let index_ets =
            fs::read_to_string(dir.join("entry/src/main/ets/pages/Index.ets")).unwrap();
        assert!(index_ets.contains("libuapp.so"));
        assert!(index_ets.contains("uapp.start()"));

        let bridge_c =
            fs::read_to_string(dir.join("entry/src/main/cpp/u_napi_bridge.c")).unwrap();
        assert!(bridge_c.contains("napi_module_register"));
        assert!(bridge_c.contains("u_mobile_start"));
        assert!(dir.join("entry/src/main/cpp/CMakeLists.txt").is_file());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_ohos_clang_args_targets_aarch64_linux_ohos_strict_c99() {
        let sources = vec![
            PathBuf::from("uapp.c"),
            PathBuf::from("mobile_entry.c"),
            PathBuf::from("u_napi_bridge.c"),
        ];
        let args = build_ohos_clang_args(
            HarmonyAbi::Arm64V8a,
            Path::new("/sdk/native/sysroot"),
            true,
            Path::new("runtime"),
            &sources,
            Path::new("entry/libs/arm64-v8a/libuapp.so"),
        );

        assert!(args.contains(&"--target=aarch64-linux-ohos".to_string()));
        assert!(args.contains(&"--sysroot=/sdk/native/sysroot".to_string()));
        assert!(args.contains(&"-shared".to_string()));
        assert!(args.contains(&"-fPIC".to_string()));
        assert!(args.contains(&"-std=c99".to_string()));
        assert!(args.contains(&"-O2".to_string()));
        assert!(args.contains(&"-Wall".to_string()));
        assert!(args.contains(&"-Wextra".to_string()));
        assert!(args.contains(&"-Werror".to_string()));
        assert!(args.contains(&"-lace_napi.z".to_string()));
        assert!(args.contains(&"-lhilog_ndk.z".to_string()));
        assert!(args.contains(&"-Dmain=u_program_main".to_string()));
        assert!(args.contains(&"-DU_PROGRAM_MAIN=u_program_main".to_string()));
    }
}
