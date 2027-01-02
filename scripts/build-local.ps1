<#
.SYNOPSIS
    AsukaCine 本地一键构建脚本（纯 Rust 核心层 · Windows 进程内直连 + Android APK）。

.DESCRIPTION
    自动接入项目内 .toolchain/ 工具链（Skia 二进制缓存 / JDK17 / Android SDK & NDK），
    Windows 端直接将 core-rs (lpcore) 进程内静态链接进 AsukaCine.exe（零 lpcore.dll）；
    Android 端通过 NDK Clang 交叉编译纯 Rust liblpcore.so 并组装签名 APK。
    公开构建必须传入 -Public（跳过 secrets.local.env，0 编译期个人 API Key 注入）。

.EXAMPLE
    # 仅重编 Windows（进程内含 Rust 核心层）
    powershell -ExecutionPolicy Bypass -File .\scripts\build-local.ps1 -Target win-ui -Public

    # 仅重编 Android（Rust liblpcore.so + Release APK）
    powershell -ExecutionPolicy Bypass -File .\scripts\build-local.ps1 -Target android -Public

    # 全量重编 Windows + Android（洁净公开构建）
    $env:LP_VERSION = "2.2.2"
    powershell -ExecutionPolicy Bypass -File .\scripts\build-local.ps1 -Target all -Public

    # 编译完成后同步到日常目录（严禁覆盖 userdata）
    powershell -ExecutionPolicy Bypass -File .\scripts\build-local.ps1 -Target win -Public -DeployWinDir "D:\AsukaCine"
#>
[CmdletBinding()]
param(
    [ValidateSet("all", "win", "win-ui", "android", "android-apk")]
    [string]$Target = "all",

    [string]$Abi = "arm64-v8a",

    [switch]$SkipTests,

    [switch]$Public,

    [string]$DeployWinDir = ""
)

$ErrorActionPreference = "Stop"

$Root = Split-Path -Parent $PSScriptRoot
$Tc = Join-Path $Root ".toolchain"
$WinStage = Join-Path $Root "build\pack-slint\LinPlayer"
$AndroidOutDir = Join-Path $Root "build\android"

function Assert-LastExit([string]$Step) {
    if ($LASTEXITCODE -ne 0) {
        throw "$Step 失败（退出码: $LASTEXITCODE）"
    }
}

function Import-LocalSecrets {
    $envFile = Join-Path $Root "secrets.local.env"
    if (-not (Test-Path $envFile)) { return }
    $loaded = @()
    foreach ($rawLine in Get-Content -Path $envFile -Encoding UTF8) {
        $line = $rawLine.Trim()
        if (-not $line -or $line.StartsWith('#')) { continue }
        $idx = $line.IndexOf('=')
        if ($idx -le 0) { continue }
        $key = $line.Substring(0, $idx).Trim()
        $val = $line.Substring($idx + 1).Trim()
        if (($val.StartsWith('"') -and $val.EndsWith('"') -and $val.Length -ge 2) -or
            ($val.StartsWith("'") -and $val.EndsWith("'") -and $val.Length -ge 2)) {
            $val = $val.Substring(1, $val.Length - 2)
        }
        $existing = [Environment]::GetEnvironmentVariable($key, "Process")
        if ([string]::IsNullOrWhiteSpace($existing) -and -not [string]::IsNullOrWhiteSpace($val)) {
            [Environment]::SetEnvironmentVariable($key, $val, "Process")
            $loaded += $key
        }
    }
    if ($loaded.Count -gt 0) {
        Write-Host ("已从 secrets.local.env 加载凭据变量: " + ($loaded -join " ")) -ForegroundColor DarkGray
    }
}

function Warn-SecretsIfMissing {
    if ($Public) {
        $env:LP_PUBLIC_BUILD = "1"
        foreach ($k in @("TMDB_API_KEY", "MDBLIST_API_KEY", "DANDANPLAY_APP_ID", "DANDANPLAY_APP_SECRET")) {
            [Environment]::SetEnvironmentVariable($k, $null, "Process")
        }
        Write-Host "已启用 -Public 无凭据构建模式（跳过 secrets.local.env，发行包不内置任何个人 API Key）" -ForegroundColor Yellow
        return
    }
    [Environment]::SetEnvironmentVariable("LP_PUBLIC_BUILD", $null, "Process")
    Import-LocalSecrets
    if ([string]::IsNullOrWhiteSpace($env:TMDB_API_KEY)) {
        Write-Warning "当前未设置 `$env:TMDB_API_KEY，核心层将以无 TMDB 凭据模式编译（可在设置中手动填写个人 API Key）。"
    }
}

function Test-RustCore {
    if ($SkipTests) { return }
    Write-Host "`n=== [Rust Core] 运行 core-rs Workspace 单元测试 ===" -ForegroundColor Cyan
    Push-Location (Join-Path $Root "core-rs")
    try {
        cargo test --workspace
        Assert-LastExit "core-rs cargo test --workspace"
    } finally {
        Pop-Location
    }
}

function Build-WinUi {
    Warn-SecretsIfMissing
    Write-Host "`n=== [Windows] 编译进程内直连 Rust 核心版 AsukaCine.exe (release) ===" -ForegroundColor Cyan
    $skiaDir = Join-Path $Tc "skia-binaries"
    if (Test-Path $skiaDir) {
        $skiaPkg = Get-ChildItem $skiaDir -Filter "skia-binaries-*.tar.gz" -File | Sort-Object LastWriteTime -Descending | Select-Object -First 1
        if ($skiaPkg) {
            $env:SKIA_BINARIES_URL = "file://$($skiaPkg.FullName -replace '\\', '/')"
            Write-Host "使用本地 Skia 缓存: $($skiaPkg.Name)" -ForegroundColor DarkGray
        }
    }
    if ($env:CURL_CA_BUNDLE) {
        $env:CARGO_HTTP_CAINFO = $env:CURL_CA_BUNDLE
        $env:CARGO_HTTP_CHECK_REVOKE = "false"
    }

    Push-Location (Join-Path $Root "apps\windows-slint")
    try {
        cargo build --release
        Assert-LastExit "cargo build --release"

        if (-not $SkipTests) {
            Write-Host "`n=== [Windows UI] 运行 Rust 单元测试 ===" -ForegroundColor Cyan
            cargo test --release
            Assert-LastExit "cargo test --release"
        }
    } finally {
        Pop-Location
    }

    New-Item -ItemType Directory -Force -Path $WinStage | Out-Null
    $srcExe = Join-Path $Root "apps\windows-slint\target\release\linplayer-win.exe"
    $dstExe = Join-Path $WinStage "AsukaCine.exe"
    Copy-Item -Force $srcExe $dstExe

    $mpvSrc = Join-Path $Root "third_party\libmpv\libmpv-2.dll"
    if (Test-Path $mpvSrc) {
        Copy-Item -Force $mpvSrc (Join-Path $WinStage "libmpv-2.dll")
    }
    # 随绿色包附带 Frayxel D3D11 补帧插件（不碰 userdata，运行期由 lp-interp 自动同步）
    $fxVsSrc = Join-Path $Root "third_party\vs-frayxel\out\vsfrayxel.dll"
    $fxGpuSrc = Join-Path $Root "third_party\vs-frayxel\sdk\bin\x64\frayxel_gpu.dll"
    if ((Test-Path $fxVsSrc) -and (Test-Path $fxGpuSrc)) {
        $stagePlugins = Join-Path $WinStage "vs-plugins"
        New-Item -ItemType Directory -Force -Path $stagePlugins | Out-Null
        Copy-Item -Force $fxVsSrc (Join-Path $stagePlugins "vsfrayxel.dll")
        Copy-Item -Force $fxGpuSrc (Join-Path $stagePlugins "frayxel_gpu.dll")
    }
    # Windows 已进程内直连 lpcore，清理历史残留的 lpcore.dll
    $staleDll = Join-Path $WinStage "lpcore.dll"
    if (Test-Path $staleDll) {
        Remove-Item -Force $staleDll -ErrorAction SilentlyContinue
    }

    $info = Get-Item $dstExe
    Write-Host ("已更新: {0} ({1:N2} MB，进程内含纯 Rust 核心)" -f $info.FullName, ($info.Length / 1MB)) -ForegroundColor Green

    if (-not [string]::IsNullOrWhiteSpace($DeployWinDir)) {
        if (-not (Test-Path $DeployWinDir)) {
            throw "指定的 DeployWinDir 不存在: $DeployWinDir"
        }
        $running = Get-Process -Name "AsukaCine" -ErrorAction SilentlyContinue
        if ($running) {
            Write-Warning "检测到 AsukaCine.exe 正在运行，按安全约定不强杀进程；请关闭后手动复制 $dstExe 到 $DeployWinDir"
            return
        }
        Copy-Item -Force $dstExe (Join-Path $DeployWinDir "AsukaCine.exe")
        if ((Test-Path $fxVsSrc) -and (Test-Path $fxGpuSrc)) {
            $deployPlugins = Join-Path $DeployWinDir "vs-plugins"
            New-Item -ItemType Directory -Force -Path $deployPlugins | Out-Null
            Copy-Item -Force $fxVsSrc (Join-Path $deployPlugins "vsfrayxel.dll")
            Copy-Item -Force $fxGpuSrc (Join-Path $deployPlugins "frayxel_gpu.dll")
        }
        $oldDeployDll = Join-Path $DeployWinDir "lpcore.dll"
        if (Test-Path $oldDeployDll) {
            Remove-Item -Force $oldDeployDll -ErrorAction SilentlyContinue
        }
        Write-Host "已同步到目标目录（未动 userdata，已同步 vs-plugins 并移除旧 lpcore.dll）: $DeployWinDir" -ForegroundColor Green
    }
}

function Init-AndroidEnv {
    $jdk = Join-Path $Tc "jdk17"
    $sdk = Join-Path $Tc "android-sdk"
    if (-not (Test-Path $jdk)) { throw "未找到 JDK17: $jdk" }
    if (-not (Test-Path $sdk)) { throw "未找到 Android SDK: $sdk" }

    $env:JAVA_HOME = $jdk
    $env:ANDROID_HOME = $sdk
    $env:ANDROID_SDK_ROOT = $sdk

    $ndkRoot = Join-Path $sdk "ndk"
    if (Test-Path $ndkRoot) {
        $ndkDir = Get-ChildItem $ndkRoot -Directory | Sort-Object Name -Descending | Select-Object -First 1
        if ($ndkDir) {
            $env:ANDROID_NDK_HOME = $ndkDir.FullName
        }
    }
    if (-not ($env:PATH -like "$jdk\bin*")) {
        $env:PATH = "$jdk\bin;$env:PATH"
    }
    return $sdk
}

function Build-AndroidCore {
    Warn-SecretsIfMissing
    $null = Init-AndroidEnv
    $rustArgs = @{
        Target      = "android"
        Abi         = $Abi
        CopyToStage = $true
        SkipTests   = $true
    }
    if ($Public) { $rustArgs["Public"] = $true }
    & (Join-Path $PSScriptRoot "build-core-rust.ps1") @rustArgs
    Assert-LastExit "编译 Android Rust liblpcore.so"
}

function Build-AndroidApk {
    $sdk = Init-AndroidEnv
    Write-Host "`n=== [Android APK] 组装 Release APK ($Abi) ===" -ForegroundColor Cyan
    $gradleArgs = @(":mobile:assembleRelease", "-Plp.abis=$Abi")
    $proxyUrl = if ($env:https_proxy) { $env:https_proxy } elseif ($env:HTTPS_PROXY) { $env:HTTPS_PROXY } else { $null }
    if ($proxyUrl) {
        $u = [Uri]$proxyUrl
        $gradleArgs += @(
            "-Dhttp.proxyHost=$($u.Host)", "-Dhttp.proxyPort=$($u.Port)",
            "-Dhttps.proxyHost=$($u.Host)", "-Dhttps.proxyPort=$($u.Port)"
        )
    }

    Push-Location (Join-Path $Root "apps\android")
    try {
        & ".\gradlew.bat" @gradleArgs
        Assert-LastExit "Gradle assembleRelease"
    } finally {
        Pop-Location
    }

    $apkDir = Join-Path $Root "apps\android\mobile\build\outputs\apk\release"
    $srcApk = Get-ChildItem $apkDir -Filter "*.apk" -File | Sort-Object LastWriteTime -Descending | Select-Object -First 1
    if (-not $srcApk) { throw "未在 $apkDir 找到构建产出的 APK" }

    New-Item -ItemType Directory -Force -Path $AndroidOutDir | Out-Null
    $dstApk = Join-Path $AndroidOutDir "AsukaCine-$Abi-release.apk"
    Copy-Item -Force $srcApk.FullName $dstApk

    $btRoot = Join-Path $sdk "build-tools"
    $btDir = Get-ChildItem $btRoot -Directory | Sort-Object Name -Descending | Select-Object -First 1
    if ($btDir) {
        $signer = Join-Path $btDir.FullName "apksigner.bat"
        if (Test-Path $signer) {
            Write-Host "=== [Android APK] 验签 ($($btDir.Name)) ===" -ForegroundColor Cyan
            & $signer verify --print-certs $dstApk
            Assert-LastExit "apksigner verify"
        }
    }

    $info = Get-Item $dstApk
    Write-Host ("已更新: {0} ({1:N2} MB)" -f $info.FullName, ($info.Length / 1MB)) -ForegroundColor Green
}

switch ($Target) {
    "win-ui"      { Build-WinUi }
    "win"         { Test-RustCore; Build-WinUi }
    "android-apk" { Build-AndroidApk }
    "android"     { Build-AndroidCore; Build-AndroidApk }
    "all"         { Test-RustCore; Build-WinUi; Build-AndroidCore; Build-AndroidApk }
}

Write-Host "`n全部构建任务已完成。" -ForegroundColor Green
