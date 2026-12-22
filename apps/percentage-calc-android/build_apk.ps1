$ErrorActionPreference = "Stop"

$AppDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$BuildDir = Join-Path $AppDir "build"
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

if (Test-Path $BuildDir) { Remove-Item $BuildDir -Recurse -Force }
New-Item -ItemType Directory -Path "$BuildDir\res_compiled", "$BuildDir\gen", "$BuildDir\classes", "$BuildDir\dex" -Force | Out-Null

Write-Host "[1/6] Compiling resources with aapt2..."
& $Aapt2 compile --dir "$AppDir\res" -o "$BuildDir\res_compiled\resources.zip"
if ($LASTEXITCODE -ne 0) { throw "aapt2 compile failed" }

Write-Host "[2/6] Linking manifest, resources, and assets..."
& $Aapt2 link `
    -I $AndroidJar `
    --manifest "$AppDir\AndroidManifest.xml" `
    --java "$BuildDir\gen" `
    -A "$AppDir\assets" `
    -o "$BuildDir\unsigned.apk" `
    "$BuildDir\res_compiled\resources.zip"
if ($LASTEXITCODE -ne 0) { throw "aapt2 link failed" }

Write-Host "[3/6] Compiling Java sources..."
$JavaFiles = Get-ChildItem -Path "$BuildDir\gen", "$AppDir\src" -Filter "*.java" -Recurse | Select-Object -ExpandProperty FullName
$env:JAVA_HOME = Split-Path -Parent $JbrBin
& $Javac --release 11 -classpath $AndroidJar -d "$BuildDir\classes" @JavaFiles
if ($LASTEXITCODE -ne 0) { throw "javac failed" }

Write-Host "[4/6] Converting bytecode to DEX with d8..."
$ClassFiles = Get-ChildItem -Path "$BuildDir\classes" -Filter "*.class" -Recurse | Select-Object -ExpandProperty FullName
& $D8 --lib $AndroidJar --output "$BuildDir\dex" @ClassFiles
if ($LASTEXITCODE -ne 0) { throw "d8 failed" }

Write-Host "[5/6] Adding classes.dex and aligning APK..."
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem
$zip = [System.IO.Compression.ZipFile]::Open("$BuildDir\unsigned.apk", [System.IO.Compression.ZipArchiveMode]::Update)
[System.IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip, "$BuildDir\dex\classes.dex", "classes.dex") | Out-Null
$zip.Dispose()

& $ZipAlign -f 4 "$BuildDir\unsigned.apk" "$BuildDir\aligned.apk"
if ($LASTEXITCODE -ne 0) { throw "zipalign failed" }

Write-Host "[6/6] Signing APK..."
$Keystore = Join-Path $AppDir "debug.keystore"
if (-not (Test-Path $Keystore)) {
    & $Keytool -genkeypair -v -keystore $Keystore -storepass android -alias androiddebugkey -keypass android -keyalg RSA -keysize 2048 -validity 10000 -dname "CN=U-Lang Debug,O=U-Lang,C=US" | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "keytool failed" }
}

& $ApkSigner sign --ks $Keystore --ks-pass pass:android --key-pass pass:android --out $OutApk "$BuildDir\aligned.apk"
if ($LASTEXITCODE -ne 0) { throw "apksigner failed" }

Write-Host "APK READY: $OutApk ($((Get-Item $OutApk).Length) bytes)"
