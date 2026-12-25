# AsukaMod_LinPlayer

<p align="center">
  <img src="https://img.shields.io/badge/Version-v2.2.1-2563EB?style=flat" alt="Version">
  <img src="https://img.shields.io/badge/Go-1.27-00ADD8?logo=go&logoColor=white" alt="Go">
  <img src="https://img.shields.io/badge/Rust-Slint-DEA584?logo=rust&logoColor=white" alt="Rust + Slint">
  <img src="https://img.shields.io/badge/Kotlin-Compose-7F52FF?logo=kotlin&logoColor=white" alt="Kotlin + Compose">
  <img src="https://img.shields.io/badge/Telemetry-None-16A34A?style=flat" alt="Zero Telemetry">
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-AGPL--3.0-blue?style=flat" alt="License"></a>
</p>

**AsukaMod_LinPlayer** 是基于开源项目 [LinPlayer](https://github.com/zzzwannasleep/LinPlayer) 的自用魔改维护版。
采用全平台共用的 **Go 核心层（`lpcore`）** + 各端原生界面（**Windows Rust/Slint**、**Android Kotlin/Compose**），围绕**零遥测、低功耗、大跨度流媒体稳定性、Android FXFG Vulkan 补帧与桌面端交互细节**做了持续定制与精简。

---

## 相比原版的主要定制内容

### 1. 隐私清理与仓库精简
- **零遥测 / 零远程上报**：彻底移除 Android Sentry SDK / NDK（APK 瘦身约 `1.15 MB`，不含 `libsentry*.so`）、启动自动抓取 `logcat` 上传崩溃、各端「发送日志给开发者 / 问题反馈提交」入口与 Go 核心 `/report` 外发逻辑；仅保留本地「导出日志 / 复制诊断信息」供自行排障。
- **默认解锁与关闭上游更新检查**：追剧日历默认解锁（移除爱发电付费门与外发校验）；禁用指向原版仓库的在线更新检查。
- **代码瘦身**：清理未使用的 `oauth-proxy/`、旧 C# Avalonia 桌面版 `apps/windows/` 及废弃打包脚本。

### 2. Android 端（手机 / 平板 / TV）
- **FXFG Vulkan Compute 实时插帧**：集成自编译 `liblp-fxfg-host.so` + `libfxfg-android.so`，拆分独立双 Vulkan 命令池消除并发崩溃；支持「关 / 自动 / 2× / 3× / 4×」、半分辨率光流、性能模式、宽域运动搜索、原画直通对比、暂停/拖动/倍速自动直通、旋转防抖以及纯 GPU `16×9` 重复帧跳过（移除 `USAGE_CPU_READ_OFTEN` 保留 Adreno UBWC 压缩）。
- **渲染与功耗优化**：
  - 统一 `vo=gpu-next` 解决原生平滑补帧闪屏；新增三档硬解（零拷贝优先 + HDR/杜比视界自动回落 `mediacodec-copy` 保留 10-bit 色彩）。
  - 统计浮层新增实时整机功耗监测（实测 24fps 片源稳态：零拷贝 `~0.9 W` / OpenCL 光流 `~1.1 W` / FXFG `~1.35 W`），并将采样迁至 `Dispatchers.IO`。
  - 全面绑定生命周期停表省电、按需分配 libass 双缓冲位图与 `ass_clear_fonts` 释放内嵌字体、冷启动不再拉起 WebView、`Logs.kt` 改为异步缓冲写盘消除事件泵 I/O 阻塞。
- **切服与缓存修复**：统一 `switchServer`、消除双重刷新与旧服 SWR 串台。

### 3. Windows 桌面端（Rust + Slint）
- **交互与体验修复**：
  - 修复断点续播与跳过片头/片尾胶囊被底栏透明热区遮挡和随底栏跳动的问题；
  - 对 `on_pointer_activity` 增加 `25ms` 节流，缓解高回报率鼠标在开启 Frayxel 补帧播放时的滑动卡顿；
  - 修复进度条单击回弹、鼠标侧键返回（`XBUTTON1`）、隐藏/取消隐藏媒体库界面卡死与详情页单集标记已看误标整季的问题。
- **低资源占用**：进托盘或独立播放时自动裁剪主界面图片内存缓存、暂停轮播与高精度定时器；Rust 端零编译警告。

### 4. Go 共享核心（跨端）
- **大跨度交织异常 MP4 流畅播放**：预读代理升级为 4 窗口内存流缓存，解决超大音视频偏移导致的频繁 Range 往返卡顿与 `STATUS_WAIT_2` 线程耗尽闪退；新增 `fast_seek` 关键帧跳转开关（默认开启）与坏交织自动旁路。
- **快慢双池防卡死**：`bus` 拆分为快池（`4` worker，覆盖账号/切服/配置与本地 `player.*` 播放控制）与慢池（`12` worker），收紧 Emby/图标超时并加失败负缓存。
- **媒体库管理与进度修复**：支持自定义显示/隐藏媒体库及折叠分组，观看记录自动过滤已隐藏媒体库条目；修复未刮削影片（`tmdb=0`）引发的续播进度串档。

---

## 各端状态与产物

前往 [**Releases**](https://github.com/Asukaqwq/AsukaMod_LinPlayer/releases) 获取打包产物：

| 平台 | 技术栈 | 发布文件 | 升级方式 |
|:--|:--|:--|:--|
| **Windows** | Rust + Slint (`apps/windows-slint/`) | `LinPlayer-Windows-Native-v*.zip` | 解压覆盖 `LinPlayer.exe` / `lpcore.dll` / `libmpv-2.dll`，**保留同级 `userdata/` 目录** |
| **Android 手机 / 平板** | Kotlin + Jetpack Compose (`apps/android/`) | `LinPlayer-Android-arm64-v8a-v*.apk` | 同指纹签名，直接覆盖安装 |
| **Android TV** | Kotlin + Compose for TV (`apps/android/`) | 按需本地编译 `:tv` | — |

---

## 本地构建与发布

本仓库优先使用本地一键构建 + `gh release create` 发布，也可手动触发 [`.github/workflows/custom-release.yml`](.github/workflows/custom-release.yml)。

### 1. 编译期凭据（不入库）
在仓库根目录创建 `secrets.local.env`（已由 `.gitignore` 忽略），按需写入：

```env
TMDB_API_KEY=你的TMDB密钥
MDBLIST_API_KEY=你的MDBList密钥
```

`scripts/build-local.ps1` 会自动加载该文件并在编译核心层时注入。

### 2. 本地一键编译（Windows PowerShell）

```powershell
# 全量编译 Windows（lpcore.dll + LinPlayer.exe + 单测）与 Android（liblpcore.so + APK + 验签）
powershell -ExecutionPolicy Bypass -File .\scripts\build-local.ps1 -Target all -Abi arm64-v8a

# 仅编译 Windows（含 Go 核心与 Rust UI）
powershell -ExecutionPolicy Bypass -File .\scripts\build-local.ps1 -Target win

# 仅重编 Windows Rust UI（跳过 Go 核心）
powershell -ExecutionPolicy Bypass -File .\scripts\build-local.ps1 -Target win-ui

# 仅编译 Android（含 liblpcore.so 与 Release APK）
powershell -ExecutionPolicy Bypass -File .\scripts\build-local.ps1 -Target android -Abi arm64-v8a

# 若修改了 FXFG Vulkan 宿主代码，先单独重编 liblp-fxfg-host.so
powershell -ExecutionPolicy Bypass -File .\third_party\fxfg-host\build.ps1
```

### 3. 版本号约定
统一维护在 [`apps/windows-slint/Cargo.toml`](apps/windows-slint/Cargo.toml) 的 `version` 字段；Android `build.gradle.kts` 会自动同步为 `versionName` 与 `versionCode`。

---

## 仓库结构

```text
core/                    Go 共享核心层（编为 lpcore.dll / liblpcore.so）
apps/
  windows-slint/         Windows 原生客户端（Rust + Slint）
  android/               Android 客户端（shared / mobile / tv）
bindings/                由核心命令契约生成的跨端绑定（Rust / Kotlin）
plugins/                 内置与示例插件源码（goja v2.0 运行时）
third_party/
  fxfg-host/             Android FXFG Vulkan 宿主层源码与构建脚本
  fxfg-android/          arm64-v8a FXFG 预编原生库（libfxfg-android.so / liblp-fxfg-host.so）
  mpv-interp/            Android libmpv OpenCL 光流补帧补丁（含 LPI_ECO）
scripts/                 本地构建、核心编译与校验脚本
docs/                    架构、协议与开发文档
```

---

## 隐私与免责声明

- **纯本地客户端**：本软件不提供、不存储、不托管任何影视资源，所有媒体均来自用户自行配置的 Emby 服务器或本地/插件来源，相关内容合规性由使用者自行负责。
- **零数据外发**：本定制版不包含 Sentry、匿名统计、自动崩溃上传或远程日志反馈功能；所有本地配置、播放进度与日志均仅保存在本机目录中。

---

## 致谢与许可证

- 基于上游开源项目 [**zzzwannasleep/LinPlayer**](https://github.com/zzzwannasleep/LinPlayer) 修改，遵循原仓库许可证：[**LICENSE**](LICENSE)。
- 鸣谢核心依赖与参考项目：[mpv](https://github.com/mpv-player/mpv)、[shinchiro mpv-winbuild](https://github.com/shinchiro/mpv-winbuild-cmake)、[AndroidX Media3](https://github.com/androidx/media)、[Anime4K](https://github.com/bloc97/Anime4K)、[VapourSynth](https://github.com/vapoursynth/vapoursynth)、[Frayxel](https://github.com/shiquc/Frayxel-Frame-Generation) / [MPV-FXFG](https://github.com/xlocalmanx/MPV-FXFG)、[RIFE](https://github.com/megvii-research/ECCV2022-RIFE)、[DRBA](https://github.com/routineLife1/DRBA)、[Slint](https://github.com/slint-ui/slint)、[goja](https://github.com/dop251/goja)。
