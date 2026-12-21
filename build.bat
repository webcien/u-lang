@echo off
REM U Language - Windows Build Script
REM MIT License — Copyright (c) 2025 Webcien and U contributors

echo ========================================
echo U Language Windows Build Script
echo ========================================
echo.

REM Check if Rust is installed
where cargo >nul 2>nul
if %ERRORLEVEL% NEQ 0 (
    echo ERROR: Cargo not found. Please install Rust from https://rustup.rs/
    exit /b 1
)

REM Check if Zig is installed
where zig >nul 2>nul
if %ERRORLEVEL% NEQ 0 (
    echo ERROR: Zig not found. Please install Zig from https://ziglang.org/download/
    exit /b 1
)

echo [1/2] Building U workspace (compiler, LSP, DAP, registry)...
cargo build --workspace --release
if %ERRORLEVEL% NEQ 0 (
    echo ERROR: Failed to build U workspace
    exit /b 1
)

echo [2/2] Setting up environment...
set UL_COMPILER=%CD%\target\release\ul.exe
set UL_LSP=%CD%\target\release\u-lsp.exe
set UL_DAP=%CD%\target\release\u-dap.exe
set UL_REGISTRY=%CD%\target\release\u-registry.exe

echo.
echo ========================================
echo Build completed successfully!
echo ========================================
echo.
echo Compiler: %UL_COMPILER%
echo LSP Server: %UL_LSP%
echo DAP Server: %UL_DAP%
echo Registry: %UL_REGISTRY%
echo.
echo To use U Language, add to your PATH:
echo   %CD%\target\release
echo.
echo Or run directly:
echo   %UL_COMPILER% build your_file.ul
echo.

pause
