<#
.SYNOPSIS
    编译纯 Rust 核心层 core-rs（Windows lpcore.dll + Android liblpcore.so）。
.EXAMPLE
    powershell -ExecutionPolicy Bypass -File .\scripts\build-core-rust.ps1 -Target all -Public
#>
[CmdletBinding()]
param(
    [ValidateSet("all", "windows", "android")]
    [string]$Target = "all",

    [ValidateSet("arm64-v8a", "armeabi-v7a", "x86_64")]
    [string]$Abi = "arm64-v8a",

    [switch]$Public,
    [switch]$SkipTests,
    [switch]$CopyToStage
)

$ErrorActionPreference = "Stop"

$Root = Split-Path -Parent $PSScriptRoot
$CoreRs = Join-Path $Root "core-rs"
$Tc = Join-Path $Root ".toolchain"

function Assert-LastExit([string]$Step) {
    if ($LASTEXITCODE -ne 0) {
        throw "$Step 失败（退出码: $LASTEXITCODE）"
    }
}

if ($Public) {
    $env:LP_PUBLIC_BUILD = "1"
    foreach ($k in @("TMDB_API_KEY", "MDBLIST_API_KEY", "DANDANPLAY_APP_ID", "DANDANPLAY_APP_SECRET")) {
        [Environment]::SetEnvironmentVariable($k, $null, "Process")
    }
}

if ($Target -in @("all", "windows")) {
    Write-Host "`n=== [Rust Core · Windows] 编译 lpcore.dll ===" -ForegroundColor Cyan
    Push-Location $CoreRs
    try {
        cargo build --release -p lp-ffi
        Assert-LastExit "cargo build -p lp-ffi (windows)"

        if (-not $SkipTests) {
            Write-Host "`n=== [Rust Core] 运行 Workspace 单元测试 ===" -ForegroundColor Cyan
            cargo test --workspace
            Assert-LastExit "cargo test --workspace"
        }
    } finally {
        Pop-Location
    }

    $dllSrc = Join-Path $CoreRs "target\release\lpcore.dll"
    $outDir = Join-Path $Root "build\core-rs"
    New-Item -ItemType Directory -Force -Path $outDir | Out-Null
    Copy-Item -Force $dllSrc (Join-Path $outDir "lpcore.dll")
    $fi = Get-Item (Join-Path $outDir "lpcore.dll")
    Write-Host ("已产出 Windows Rust 核心: {0} ({1:N2} MB)" -f $fi.FullName, ($fi.Length / 1MB)) -ForegroundColor Green

    if ($CopyToStage) {
        $coreDir = Join-Path $Root "build\core"
        $stageDir = Join-Path $Root "build\pack-slint\LinPlayer"
        New-Item -ItemType Directory -Force -Path $coreDir, $stageDir | Out-Null
        Copy-Item -Force $dllSrc (Join-Path $coreDir "lpcore.dll")
        Copy-Item -Force $dllSrc (Join-Path $stageDir "lpcore.dll")
    }
}

if ($Target -in @("all", "android")) {
    Write-Host "`n=== [Rust Core · Android] 交叉编译 liblpcore.so ($Abi) ===" -ForegroundColor Cyan
    $ndkRoot = Join-Path $Tc "android-sdk\ndk"
    if (-not (Test-Path $ndkRoot)) { throw "未找到 Android NDK 目录: $ndkRoot" }
    $ndkDir = Get-ChildItem $ndkRoot -Directory | Sort-Object Name -Descending | Select-Object -First 1
    if (-not $ndkDir) { throw "未找到具体 NDK 版本: $ndkRoot" }

    $toolBin = Join-Path $ndkDir.FullName "toolchains\llvm\prebuilt\windows-x86_64\bin"
    $tripleMap = @{
        "arm64-v8a"   = @{ RustTarget = "aarch64-linux-android"; Clang = "aarch64-linux-android24-clang.cmd"; EnvKey = "CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER" }
        "armeabi-v7a" = @{ RustTarget = "armv7-linux-androideabi"; Clang = "armv7a-linux-androideabi24-clang.cmd"; EnvKey = "CARGO_TARGET_ARMV7_LINUX_ANDROIDEABI_LINKER" }
        "x86_64"      = @{ RustTarget = "x86_64-linux-android"; Clang = "x86_64-linux-android24-clang.cmd"; EnvKey = "CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER" }
    }
    $m = $tripleMap[$Abi]
    $linker = Join-Path $toolBin $m.Clang
    if (-not (Test-Path $linker)) { throw "未找到 NDK Clang 链接器: $linker" }

    [Environment]::SetEnvironmentVariable($m.EnvKey, $linker, "Process")
    $env:CC_aarch64_linux_android = $linker
    $env:AR_aarch64_linux_android = Join-Path $toolBin "llvm-ar.exe"

    Push-Location $CoreRs
    try {
        cargo build --release -p lp-ffi --target $m.RustTarget
        Assert-LastExit "cargo build -p lp-ffi ($Abi)"
    } finally {
        Pop-Location
    }

    $soSrc = Join-Path $CoreRs ("target\" + $m.RustTarget + "\release\liblpcore.so")
    $outDir = Join-Path $Root ("build\core-rs\android\" + $Abi)
    New-Item -ItemType Directory -Force -Path $outDir | Out-Null
    $soDst = Join-Path $outDir "liblpcore.so"
    Copy-Item -Force $soSrc $soDst

    $stripExe = Join-Path $toolBin "llvm-strip.exe"
    if (Test-Path $stripExe) {
        & $stripExe --strip-unneeded $soDst
    }

    $nmExe = Join-Path $toolBin "llvm-nm.exe"
    if (Test-Path $nmExe) {
        $syms = & $nmExe -D --defined-only $soDst
        $required = @(
            "lp_abi_version", "lp_init", "lp_call", "lp_cancel", "lp_next_event", "lp_free", "lp_shutdown", "lp_set_surface",
            "JNI_OnLoad",
            "Java_xyz_linplayer_app_core_Native_abiVersion",
            "Java_xyz_linplayer_app_core_Native_init",
            "Java_xyz_linplayer_app_core_Native_call",
            "Java_xyz_linplayer_app_core_Native_cancel",
            "Java_xyz_linplayer_app_core_Native_nextEvent",
            "Java_xyz_linplayer_app_core_Native_shutdown",
            "Java_xyz_linplayer_app_core_Native_setSurface",
            "Java_xyz_linplayer_app_core_Native_switchSurface",
            "Java_xyz_linplayer_app_core_Native_assVersion",
            "Java_xyz_linplayer_app_core_Native_assOpen",
            "Java_xyz_linplayer_app_core_Native_assOpenFile",
            "Java_xyz_linplayer_app_core_Native_assChunk",
            "Java_xyz_linplayer_app_core_Native_assSetSize",
            "Java_xyz_linplayer_app_core_Native_assSetStyle",
            "Java_xyz_linplayer_app_core_Native_assChanged",
            "Java_xyz_linplayer_app_core_Native_assRender",
            "Java_xyz_linplayer_app_core_Native_assClose",
            "Java_xyz_linplayer_app_core_Native_assAddFont",
            "Java_xyz_linplayer_app_core_Native_assFlushFonts",
            "Java_xyz_linplayer_app_core_Native_assClearFonts"
        )
        $missing = @()
        foreach ($sym in $required) {
            if (-not ($syms | Select-String -SimpleMatch $sym)) {
                $missing += $sym
            }
        }
        if ($missing.Count -gt 0) {
            throw ("liblpcore.so 缺少必需导出符号: " + ($missing -join ", "))
        }
        Write-Host ("JNI/C ABI 导出符号核验通过（全部 {0} 个符号齐备）" -f $required.Count) -ForegroundColor Green
    }

    $fi = Get-Item $soDst
    Write-Host ("已产出 Android Rust 核心: {0} ({1:N2} MB)" -f $fi.FullName, ($fi.Length / 1MB)) -ForegroundColor Green

    if ($CopyToStage) {
        $jniOut = Join-Path $Root ("apps\android\shared\src\main\jniLibs\" + $Abi)
        New-Item -ItemType Directory -Force -Path $jniOut | Out-Null
        Copy-Item -Force $soDst (Join-Path $jniOut "liblpcore.so")
    }
}
