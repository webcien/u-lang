$ErrorActionPreference = "Stop"

$AppDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$RepoRoot = Resolve-Path (Join-Path $AppDir "..\..")
$BuildDir = Join-Path $AppDir "build"
$WasmBuildDir = Join-Path $BuildDir "wasm"
$OutWasm = Join-Path $AppDir "assets\calc_core.wasm"
$OutApk = Join-Path $AppDir "CalculationPercentage.apk"

$SdkRoot = "$env:LOCALAPPDATA\Android\Sdk"
$BuildTools = "$SdkRoot\build-tools\36.0.0"
$AndroidJar = "$SdkRoot\platforms\android-37.0\android.jar"
$JbrBin = "D:\Program Files\Android\Android Studio\jbr\bin"

$Aapt2 = "$BuildTools\aapt2.exe"
$D8 = "$BuildTools\d8.bat"
$ZipAlign = "$BuildTools\zipalign.exe"
$ApkSigner = "$BuildTools\apksigner.bat"
$Javac = "$JbrBin\javac.exe"
$Keytool = "$JbrBin\keytool.exe"

# Locate U-Lang compiler binary
$UlExe = @(
    (Join-Path $RepoRoot "target\debug\ul.exe"),
    (Join-Path $RepoRoot "target\release\ul.exe")
) | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $UlExe) {
    $cmd = Get-Command ul.exe -ErrorAction SilentlyContinue
    if ($cmd) { $UlExe = $cmd.Source }
}
if (-not $UlExe) { throw "Could not find ul.exe (checked target\debug, target\release, and PATH)" }

# Locate Zig compiler for linking the wasm32-freestanding export bridge
$ZigExe = $null
if ($env:ZIG_EXE -and (Test-Path $env:ZIG_EXE)) {
    $ZigExe = $env:ZIG_EXE
}
if (-not $ZigExe) {
    $cmd = Get-Command zig -ErrorAction SilentlyContinue
    if ($cmd) { $ZigExe = $cmd.Source }
}
if (-not $ZigExe) {
    $zigDir = Join-Path $RepoRoot "zig"
    if (Test-Path $zigDir) {
        $ZigExe = Get-ChildItem -Path $zigDir -Recurse -Filter "zig.exe" -ErrorAction SilentlyContinue |
            Select-Object -First 1 -ExpandProperty FullName
    }
}
if (-not $ZigExe) { throw "Could not find zig.exe (set ZIG_EXE, add zig to PATH, or keep repo-local zig\)" }

if (Test-Path $BuildDir) { Remove-Item $BuildDir -Recurse -Force }
New-Item -ItemType Directory -Path $WasmBuildDir, "$BuildDir\res_compiled", "$BuildDir\gen", "$BuildDir\classes", "$BuildDir\dex" -Force | Out-Null

Write-Host "[1/7] Compiling calc_core.ul -> assets\calc_core.wasm (wasm32-freestanding)..."
$CalcCoreUl = Join-Path $AppDir "calc_core.ul"
$CalcCoreC = Join-Path $WasmBuildDir "calc_core.c"
$WasmBridgeC = Join-Path $WasmBuildDir "wasm_exports.c"

& $UlExe build --target wasm32-freestanding --no-link --release --heap-bytes 4096 -o $CalcCoreC $CalcCoreUl
if ($LASTEXITCODE -ne 0) { throw "ul.exe wasm codegen failed" }

# U-Lang's wasm32-freestanding backend emits user functions as static inline u_fn_*.
# This tiny bridge re-exports the compiled U-Lang functions directly without altering compiler/.
@'
#include "calc_core.c"

static double u_pair_0 = 0.0;
static double u_pair_1 = 0.0;

__attribute__((export_name("u_res_0")))
double u_res_0(void) {
    return u_pair_0;
}

__attribute__((export_name("u_res_1")))
double u_res_1(void) {
    return u_pair_1;
}

__attribute__((export_name("u_percent_of")))
double u_percent_of(double initial, double pct) {
    return u_fn_percent_of(initial, pct);
}

__attribute__((export_name("u_percent_increase")))
double u_percent_increase(double initial, double pct) {
    return u_fn_percent_increase(initial, pct);
}

__attribute__((export_name("u_percent_decrease")))
double u_percent_decrease(double initial, double pct) {
    return u_fn_percent_decrease(initial, pct);
}

__attribute__((export_name("u_percent_diff")))
double u_percent_diff(double initial, double pct, int32_t is_increase) {
    return u_fn_percent_diff(initial, pct, is_increase != 0);
}

__attribute__((export_name("u_solve_from_initial_and_pct")))
void u_solve_from_initial_and_pct(double initial, double pct, int32_t is_increase) {
    u_tup_Tuple_2_f64_f64 r = u_fn_solve_from_initial_and_pct(initial, pct, is_increase != 0);
    u_pair_0 = r.f0;
    u_pair_1 = r.f1;
}

__attribute__((export_name("u_solve_from_initial_and_diff")))
void u_solve_from_initial_and_diff(double initial, double diff, int32_t is_increase) {
    u_tup_Tuple_2_f64_f64 r = u_fn_solve_from_initial_and_diff(initial, diff, is_increase != 0);
    u_pair_0 = r.f0;
    u_pair_1 = r.f1;
}

__attribute__((export_name("u_solve_from_initial_and_final")))
int32_t u_solve_from_initial_and_final(double initial, double final_val) {
    u_tup_Tuple_2_f64_f64 r = u_fn_solve_from_initial_and_final(initial, final_val);
    u_pair_0 = r.f0;
    u_pair_1 = r.f1;
    return (final_val >= initial) ? 1 : 0;
}

__attribute__((export_name("u_solve_from_pct_and_diff")))
void u_solve_from_pct_and_diff(double pct, double diff, int32_t is_increase) {
    u_tup_Tuple_2_f64_f64 r = u_fn_solve_from_pct_and_diff(pct, diff, is_increase != 0);
    u_pair_0 = r.f0;
    u_pair_1 = r.f1;
}

__attribute__((export_name("u_solve_from_pct_and_final")))
void u_solve_from_pct_and_final(double pct, double final_val, int32_t is_increase) {
    u_tup_Tuple_2_f64_f64 r = u_fn_solve_from_pct_and_final(pct, final_val, is_increase != 0);
    u_pair_0 = r.f0;
    u_pair_1 = r.f1;
}

__attribute__((export_name("u_solve_from_diff_and_final")))
void u_solve_from_diff_and_final(double diff, double final_val, int32_t is_increase) {
    u_tup_Tuple_2_f64_f64 r = u_fn_solve_from_diff_and_final(diff, final_val, is_increase != 0);
    u_pair_0 = r.f0;
    u_pair_1 = r.f1;
}
'@ | Set-Content -Path $WasmBridgeC -Encoding UTF8

& $ZigExe cc -target wasm32-freestanding -std=c99 -Oz -Wall -Wextra -nostdlib -shared "-Wl,--export-dynamic" -o $OutWasm $WasmBridgeC
if ($LASTEXITCODE -ne 0) { throw "zig wasm link failed" }
Write-Host "      WASM READY: $OutWasm ($((Get-Item $OutWasm).Length) bytes)"

Write-Host "[2/7] Compiling resources with aapt2..."
& $Aapt2 compile --dir "$AppDir\res" -o "$BuildDir\res_compiled\resources.zip"
if ($LASTEXITCODE -ne 0) { throw "aapt2 compile failed" }

Write-Host "[3/7] Linking manifest, resources, and assets..."
& $Aapt2 link `
    -I $AndroidJar `
    --manifest "$AppDir\AndroidManifest.xml" `
    --java "$BuildDir\gen" `
    -A "$AppDir\assets" `
    -o "$BuildDir\unsigned.apk" `
    "$BuildDir\res_compiled\resources.zip"
if ($LASTEXITCODE -ne 0) { throw "aapt2 link failed" }

Write-Host "[4/7] Compiling Java sources..."
$JavaFiles = Get-ChildItem -Path "$BuildDir\gen", "$AppDir\src" -Filter "*.java" -Recurse | Select-Object -ExpandProperty FullName
$env:JAVA_HOME = Split-Path -Parent $JbrBin
& $Javac --release 11 -classpath $AndroidJar -d "$BuildDir\classes" @JavaFiles
if ($LASTEXITCODE -ne 0) { throw "javac failed" }

Write-Host "[5/7] Converting bytecode to DEX with d8..."
$ClassFiles = Get-ChildItem -Path "$BuildDir\classes" -Filter "*.class" -Recurse | Select-Object -ExpandProperty FullName
& $D8 --lib $AndroidJar --output "$BuildDir\dex" @ClassFiles
if ($LASTEXITCODE -ne 0) { throw "d8 failed" }

Write-Host "[6/7] Adding classes.dex and aligning APK..."
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem
$zip = [System.IO.Compression.ZipFile]::Open("$BuildDir\unsigned.apk", [System.IO.Compression.ZipArchiveMode]::Update)
[System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, "$BuildDir\dex\classes.dex", "classes.dex") | Out-Null
$zip.Dispose()

& $ZipAlign -f 4 "$BuildDir\unsigned.apk" "$BuildDir\aligned.apk"
if ($LASTEXITCODE -ne 0) { throw "zipalign failed" }

Write-Host "[7/7] Signing APK..."
$Keystore = Join-Path $AppDir "debug.keystore"
if (-not (Test-Path $Keystore)) {
    & $Keytool -genkeypair -v -keystore $Keystore -storepass android -alias androiddebugkey -keypass android -keyalg RSA -keysize 2048 -validity 10000 -dname "CN=U-Lang Debug,O=U-Lang,C=US" | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "keytool failed" }
}

& $ApkSigner sign --ks $Keystore --ks-pass pass:android --key-pass pass:android --out $OutApk "$BuildDir\aligned.apk"
if ($LASTEXITCODE -ne 0) { throw "apksigner failed" }

Write-Host "APK READY: $OutApk ($((Get-Item $OutApk).Length) bytes)"
