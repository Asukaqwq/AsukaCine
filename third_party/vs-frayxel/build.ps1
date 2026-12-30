# Build vsfrayxel.dll and smoke_test.exe using MSVC BuildTools x64.
[CmdletBinding()]
param(
    [switch]$Deploy
)

$ErrorActionPreference = "Stop"

$Root = $PSScriptRoot
$OutDir = Join-Path $Root "out"
$SdkDir = Join-Path $Root "sdk"
$VsInc = Join-Path $Root "include"
$FxInc = Join-Path $SdkDir "include"
$FxDll = Join-Path $SdkDir "bin\x64\frayxel_gpu.dll"
$RuntimePlugins = "D:\AsukaCine\userdata\components\interp\runtime-1\vs-plugins"

if (-not (Test-Path $FxDll)) { throw "Missing $FxDll" }
if (-not (Test-Path (Join-Path $VsInc "VapourSynth4.h"))) { throw "Missing VapourSynth4.h" }

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

$vsSrc = Join-Path $Root "vsfrayxel.cpp"
$vsDll = Join-Path $OutDir "vsfrayxel.dll"
$smokeSrc = Join-Path $Root "smoke_test.cpp"
$smokeExe = Join-Path $OutDir "smoke_test.exe"

$msvcDir = Get-ChildItem "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Tools\MSVC" -Directory -ErrorAction SilentlyContinue |
    Sort-Object Name -Descending | Select-Object -First 1
if (-not $msvcDir) { throw "Missing MSVC toolset under VS 2022 BuildTools" }
$sdkIncRoot = "C:\Program Files (x86)\Windows Kits\10\Include"
$sdkLibRoot = "C:\Program Files (x86)\Windows Kits\10\Lib"
$sdkVer = Get-ChildItem $sdkIncRoot -Directory -ErrorAction SilentlyContinue |
    Where-Object { Test-Path (Join-Path $_.FullName "um\d3d11.h") } |
    Sort-Object Name -Descending | Select-Object -First 1
if (-not $sdkVer) { throw "Missing Windows 10/11 SDK with d3d11.h" }
$sv = $sdkVer.Name

$env:PATH = "$($msvcDir.FullName)\bin\Hostx64\x64;$env:PATH"
$env:INCLUDE = @(
    "$($msvcDir.FullName)\include",
    "$sdkIncRoot\$sv\ucrt",
    "$sdkIncRoot\$sv\shared",
    "$sdkIncRoot\$sv\um",
    "$sdkIncRoot\$sv\winrt",
    "$sdkIncRoot\$sv\cppwinrt"
) -join ";"
$env:LIB = @(
    "$($msvcDir.FullName)\lib\x64",
    "$sdkLibRoot\$sv\ucrt\x64",
    "$sdkLibRoot\$sv\um\x64"
) -join ";"

$clExe = Join-Path $msvcDir.FullName "bin\Hostx64\x64\cl.exe"
& $clExe /nologo /O2 /EHsc /std:c++17 /utf-8 /LD /DNDEBUG "/I$VsInc" "/I$FxInc" "$vsSrc" "/Fe:$vsDll" "/Fo:$OutDir\vsfrayxel.obj" /link "/IMPLIB:$OutDir\vsfrayxel.lib" d3d11.lib dxgi.lib
if ($LASTEXITCODE -ne 0) { throw "MSVC build of vsfrayxel.dll failed (exit $LASTEXITCODE)" }

if (Test-Path $smokeSrc) {
    & $clExe /nologo /O2 /EHsc /std:c++17 /utf-8 /DNDEBUG "/I$VsInc" "$smokeSrc" "/Fe:$smokeExe" "/Fo:$OutDir\smoke_test.obj"
    if ($LASTEXITCODE -ne 0) { throw "MSVC build of smoke_test.exe failed (exit $LASTEXITCODE)" }
}

Copy-Item -Force $FxDll (Join-Path $OutDir "frayxel_gpu.dll")
Write-Host "Built: $vsDll" -ForegroundColor Green
Write-Host "Copied: $(Join-Path $OutDir 'frayxel_gpu.dll')" -ForegroundColor Green

if ($Deploy) {
    if (-not (Test-Path $RuntimePlugins)) { throw "Runtime plugins dir not found: $RuntimePlugins" }
    Copy-Item -Force $vsDll (Join-Path $RuntimePlugins "vsfrayxel.dll")
    Copy-Item -Force $FxDll (Join-Path $RuntimePlugins "frayxel_gpu.dll")
    Write-Host "Deployed vsfrayxel.dll + frayxel_gpu.dll to $RuntimePlugins" -ForegroundColor Green
}
