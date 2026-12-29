<#
.SYNOPSIS
    LinPlayer 本地一键构建脚本（Windows 客户端 + Android APK）。

.DESCRIPTION
    自动接入项目内 .toolchain/ 工具链（Go / Zig / Skia 二进制缓存 / JDK17 / Android SDK & NDK），
    自动透传代理与 CA 证书配置，不硬编码任何 API Key（凭据按需通过环境变量如 $env:TMDB_API_KEY 注入）。

.EXAMPLE
    # 仅重编 Windows 壳（LinPlayer.exe，跳过 Go 内核）
    powershell -ExecutionPolicy Bypass -File .\scripts\build-local.ps1 -Target win-ui

    # 仅重编 Android APK（跳过 Go 内核）
    powershell -ExecutionPolicy Bypass -File .\scripts\build-local.ps1 -Target android-apk

    # 全量重编 Windows（lpcore.dll + LinPlayer.exe）与 Android（liblpcore.so + APK）
    $env:TMDB_API_KEY = "你的密钥"
    powershell -ExecutionPolicy Bypass -File .\scripts\build-local.ps1 -Target all

    # 编译完成后顺手同步 Windows 产物到日常使用目录（不覆盖 userdata）
    powershell -ExecutionPolicy Bypass -File .\scripts\build-local.ps1 -Target win-ui -DeployWinDir "D:\LinPlayer"
#>
[CmdletBinding()]
param(
    [ValidateSet("all", "win", "win-ui", "android", "android-apk")]
    [string]$Target = "all",

    [ValidateSet("go", "rust")]
    [string]$Core = "go",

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

function Find-GitBash {
    $candidates = @(
        "D:\Git\bin\bash.exe",
        "C:\Program Files\Git\bin\bash.exe",
        "C:\Program Files (x86)\Git\bin\bash.exe"
    )
    $gitCmd = Get-Command git -ErrorAction SilentlyContinue
    if ($gitCmd) {
        $gitRoot = Split-Path -Parent (Split-Path -Parent $gitCmd.Source)
        $candidates = @((Join-Path $gitRoot "bin\bash.exe")) + $candidates
    }
    foreach ($p in $candidates) {
        if (Test-Path $p) { return $p }
    }
    $bashCmd = Get-Command bash -ErrorAction SilentlyContinue
    if ($bashCmd) { return $bashCmd.Source }
    throw "未找到 Git Bash（bash.exe），无法运行 Go 核心构建脚本。"
}

function Convert-ToBashPath([string]$WinPath) {
    $p = $WinPath -replace '\\', '/'
    if ($p -match '^([A-Za-z]):/(.*)$') {
        return "/$($matches[1].ToLower())/$($matches[2])"
    }
    return $p
}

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
        foreach ($k in @("TMDB_API_KEY", "MDBLIST_API_KEY", "DANDANPLAY_APP_ID", "DANDANPLAY_APP_SECRET")) {
            [Environment]::SetEnvironmentVariable($k, $null, "Process")
        }
        Write-Host "已启用 -Public 无凭据构建模式（跳过 secrets.local.env，发行包不内置任何个人 API Key）" -ForegroundColor Yellow
        return
    }
    Import-LocalSecrets
    if ([string]::IsNullOrWhiteSpace($env:TMDB_API_KEY)) {
        Write-Warning "当前未设置 `$env:TMDB_API_KEY，核心层将以无 TMDB 凭据模式编译（可在设置中手动填写个人 API Key）。"
    }
}

function Build-WinCore {
    Warn-SecretsIfMissing
    if ($Core -eq "rust") {
        $rustArgs = @("-Target", "windows", "-CopyToStage")
        if ($Public) { $rustArgs += "-Public" }
        if ($SkipTests) { $rustArgs += "-SkipTests" }
        & (Join-Path $PSScriptRoot "build-core-rust.ps1") @rustArgs
        Assert-LastExit "编译 Windows Rust lpcore.dll"
        return
    }
    $bash = Find-GitBash
    $bashRoot = Convert-ToBashPath $Root
    Write-Host "`n=== [Windows Core] 编译 lpcore.dll ===" -ForegroundColor Cyan
    & $bash -lc "cd '$bashRoot' && bash scripts/build-core.sh"
    Assert-LastExit "编译 Windows lpcore.dll"

    if (-not $SkipTests) {
        Write-Host "`n=== [Windows Core] 运行 Go 单元测试 ===" -ForegroundColor Cyan
        $mpvBash = Convert-ToBashPath (Join-Path $Root "third_party\libmpv")
        & $bash -lc "cd '$bashRoot' && source scripts/env.sh && export PATH='$mpvBash':`$PATH && cd core && go test ./emby/... ./prefs/... ./player/... ./net/localserve/..."
        Assert-LastExit "Go 核心单元测试"
    }

    New-Item -ItemType Directory -Force -Path $WinStage | Out-Null
    Copy-Item -Force (Join-Path $Root "build\core\lpcore.dll") (Join-Path $WinStage "lpcore.dll")
    Write-Host "已更新: $(Join-Path $WinStage 'lpcore.dll')" -ForegroundColor Green
}

function Build-WinUi {
    Write-Host "`n=== [Windows UI] 编译 AsukaCine.exe (release) ===" -ForegroundColor Cyan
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
    $info = Get-Item $dstExe
    Write-Host ("已更新: {0} ({1:N2} MB)" -f $info.FullName, ($info.Length / 1MB)) -ForegroundColor Green

    if (-not [string]::IsNullOrWhiteSpace($DeployWinDir)) {
        if (-not (Test-Path $DeployWinDir)) {
            throw "指定的 DeployWinDir 不存在: $DeployWinDir"
        }
        Copy-Item -Force $dstExe (Join-Path $DeployWinDir "AsukaCine.exe")
        if ($Target -in @("all", "win")) {
            $dll = Join-Path $WinStage "lpcore.dll"
            if (Test-Path $dll) {
                Copy-Item -Force $dll (Join-Path $DeployWinDir "lpcore.dll")
            }
        }
        Write-Host "已同步到目标目录（未动 userdata）: $DeployWinDir" -ForegroundColor Green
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
    if ($Core -eq "rust") {
        $rustArgs = @("-Target", "android", "-Abi", $Abi, "-CopyToStage", "-SkipTests")
        if ($Public) { $rustArgs += "-Public" }
        & (Join-Path $PSScriptRoot "build-core-rust.ps1") @rustArgs
        Assert-LastExit "编译 Android Rust liblpcore.so"
        return
    }
    $bash = Find-GitBash
    $bashRoot = Convert-ToBashPath $Root
    Write-Host "`n=== [Android Core] 编译 liblpcore.so ($Abi) ===" -ForegroundColor Cyan
    & $bash -lc "cd '$bashRoot' && bash scripts/build-core-android.sh '$Abi'"
    Assert-LastExit "编译 Android liblpcore.so"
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
    "win"         { Build-WinCore; Build-WinUi }
    "android-apk" { Build-AndroidApk }
    "android"     { Build-AndroidCore; Build-AndroidApk }
    "all"         { Build-WinCore; Build-WinUi; Build-AndroidCore; Build-AndroidApk }
}

Write-Host "`n全部构建任务已完成。" -ForegroundColor Green
