<#
.SYNOPSIS
    使用项目内 Android NDK 编译修复版 liblp-fxfg-host.so（arm64-v8a）。
    独立 VkCommandPool 修复并发 Vulkan 崩溃，运行时复用 libfxfg-android.so 导出的 fxGetRealtimeApiVulkan。
#>
$ErrorActionPreference = "Stop"

$Root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$NdkRoot = Join-Path $Root ".toolchain\android-sdk\ndk"
if (-not (Test-Path $NdkRoot)) { throw "未找到 Android NDK 目录: $NdkRoot" }
$Ndk = Get-ChildItem $NdkRoot -Directory | Sort-Object Name -Descending | Select-Object -First 1
if (-not $Ndk) { throw "NdkRoot 下无可用 NDK 版本: $NdkRoot" }

$Clang = Join-Path $Ndk.FullName "toolchains\llvm\prebuilt\windows-x86_64\bin\aarch64-linux-android29-clang++.cmd"
if (-not (Test-Path $Clang)) { throw "未找到 clang++: $Clang" }

$Src = Join-Path $PSScriptRoot "fxfg_host.cpp"
$Inc = Join-Path $PSScriptRoot "include"
$OutDir = Join-Path $Root "third_party\fxfg-android\arm64-v8a"
$OutSo = Join-Path $OutDir "liblp-fxfg-host.so"
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

Write-Host "使用 NDK: $($Ndk.Name)"
Write-Host "编译 $OutSo ..."

& $Clang `
    -std=c++17 `
    -O2 `
    -shared `
    -fPIC `
    -fvisibility=hidden `
    -DVK_USE_PLATFORM_ANDROID_KHR `
    -Wall -Wextra -Wno-unused-parameter -Wno-missing-field-initializers `
    -I "$Inc" `
    "$Src" `
    -o "$OutSo" `
    -static-libstdc++ `
    "-Wl,-soname,liblp-fxfg-host.so" `
    "-Wl,-z,max-page-size=16384" `
    -lvulkan -landroid -llog -ldl

if ($LASTEXITCODE -ne 0) {
    throw "编译 liblp-fxfg-host.so 失败 (exit=$LASTEXITCODE)"
}

$Strip = Join-Path $Ndk.FullName "toolchains\llvm\prebuilt\windows-x86_64\bin\llvm-strip.exe"
if (Test-Path $Strip) {
    & $Strip --strip-unneeded "$OutSo"
    if ($LASTEXITCODE -ne 0) { throw "llvm-strip 失败 (exit=$LASTEXITCODE)" }
}

$item = Get-Item $OutSo
$sha = (Get-FileHash $OutSo -Algorithm SHA256).Hash
Write-Host ("编译成功: {0} ({1} bytes, SHA256={2})" -f $OutSo, $item.Length, $sha)
