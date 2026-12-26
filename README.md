# AsukaMod_LinPlayer

<p align="center">
  <img src="https://img.shields.io/badge/Version-v2.3.1-2563EB?style=flat" alt="Version">
  <img src="https://img.shields.io/badge/Go-1.27-00ADD8?logo=go&logoColor=white" alt="Go">
  <img src="https://img.shields.io/badge/Rust-Slint-DEA584?logo=rust&logoColor=white" alt="Rust + Slint">
  <img src="https://img.shields.io/badge/Kotlin-Compose-7F52FF?logo=kotlin&logoColor=white" alt="Kotlin + Compose">
  <img src="https://img.shields.io/badge/Telemetry-None-16A34A?style=flat" alt="Zero Telemetry">
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-AGPL--3.0-blue?style=flat" alt="License"></a>
</p>

**AsukaMod_LinPlayer** 是基于开源项目 [LinPlayer](https://github.com/zzzwannasleep/LinPlayer) 的自用魔改维护版。
采用全平台共用的 **Go 核心层（`lpcore`）** + 各端原生界面（**Windows Rust/Slint**、**Android Kotlin/Compose**），围绕 **VidHub 风格沉浸界面与平板适配、Frayxel / FXFG 实时补帧、低功耗与 0ms 本地缓存同步、流媒体预取稳定性、追番元数据增强以及零遥测精简** 做了长期深度定制。

---

## 相比原版的全部定制内容

### 1. 界面与交互重设计（VidHub 风格 + 平板深度适配）
- **VidHub 影院级沉浸界面（双端）**：动态封面取色背景（统一浅色 / 深色主题与可读性遮罩，消除小数 DPI 亚像素漏边）、**MDBList 多源评分**行内展示、首页「继续观看」卡片，并移除首页冗余的精选合集区块。
- **播放页影院 OSD 与全高右侧抽屉（双端）**：
  - 无框影院上下渐变栏、全高标签式右侧抽屉（Windows 端重设计全部 10 个子菜单并在 Rust 侧分页切片消除间隙）、极简底部快进细条。
  - Windows 端支持独立播放窗自动隐藏/恢复主窗口、窗口激活自动聚焦并防首击误暂停、Win32 `SetCursor` / `WM_SETCURSOR` 静止自动隐藏光标、自动滚动定位当前集，以及续播与跳过片头/片尾胶囊置顶防遮挡、固定位置不跳动。
- **Android 横屏平板深度适配**：侧边导航栏（Side Rail）、影院级 Hero 与详情页布局、双栏设置页、响应式网格与高锐度封面；详情页支持原地切集（不叠路由）、升级播放手势并持久化搜索状态。

### 2. 画质增强、实时补帧与功耗控制
- **Windows 端 Frayxel D3D11 与画质面板**：
  - 集成 **Frayxel D3D11 实时帧生成**（SDK `v0.8.1` ABI V2 / VapourSynth `vsfrayxel.dll`，含 VFR 帧时长缩放与 LRU 帧对缓存），重做紧凑多引擎补帧面板（原生平滑 / Frayxel 标准·平衡·性能 / DRBA / RIFE），支持 `2× / 3× / 4×` 预设与**自定义目标帧率**，提高桌面端补帧分辨率上限，并延迟至首帧出画后再挂 AI 补帧以加速起播。
  - 新增 **Anime4K 高档（VL+M）/ 中档（M+S）** 档位切换与 `gpu` / `gpu-next` 渲染器切换。
- **Android 端 FXFG Vulkan Compute 插帧 & OpenCL 省电**：
  - 集成自编译 `liblp-fxfg-host.so` + `libfxfg-android.so` **FXFG Vulkan Compute 插帧**：拆分独立双 Vulkan 命令池消除并发崩溃；支持「关 / 自动 / 2× / 3× / 4×」、半分辨率光流、性能模式、宽域运动搜索、原画直通对比、暂停/拖动/倍速自动直通、旋转防抖以及纯 GPU `16×9` 重复帧跳过（移除 `USAGE_CPU_READ_OFTEN` 保留 Adreno UBWC 压缩）。
  - 自编 `arm64-v8a libmpv.so` 支持 **OpenCL 光流 `LPI_ECO` 省电上限**、惰性上传、4K 自动回落与屏幕刷新率自适应匹配。
  - 统一 `vo=gpu-next` 解决原生平滑补帧闪屏；新增**三档硬解**（零拷贝优先，遇 HDR / 杜比视界自动回落 `mediacodec-copy` 保留 10-bit 色彩）。
- **实时播放统计与功耗监测（双端）**：双端新增实时播放统计浮层；Android 端额外内置实时整机功耗与电池状态监测（实测 24fps 片源稳态：零拷贝 `~0.9 W` / 兼容 `~1.0 W` / OpenCL 光流 `~1.1 W` / FXFG `~1.35 W`），并将采样迁至 `Dispatchers.IO`。

### 3. 播放体验、流媒体预取与追番元数据增强
- **大跨度交织异常 MP4 流畅播放与秒拖动**：预读代理升级为 **4 窗口内存流缓存**（彻底解决超大音视频偏移导致的频繁 Range 往返卡顿与 `STATUS_WAIT_2` 线程耗尽闪退）；默认开启 `fast_seek` 关键帧跳转并对坏交织片源自动旁路分块工作线程。
- **片头/片尾智能跳过与无缝连播**：支持 **TMDB 跨季跳过映射** 与 **ARM → AniSkip MAL 自动解析**（番剧优先 AniSkip 避免美版剪辑时间偏移）；片尾跳过或播完自动无缝连播下一集。
- **剧集元数据与封面补全**：透传分集简介（overview），缺失分集缩略图时自动使用 **TMDB `still_path`** 与绝对集号兜底；支持 `primary_tag` 自动刷新媒体库封面。
- **媒体库可见性与观看记录管理**：支持自定义显示/隐藏媒体库与折叠分组，观看记录自动过滤已隐藏媒体库条目；修复未刮削影片（`tmdb=0`）续播进度串档与 Windows 详情页单集标已看误标整季的问题。
- **Android 熄屏后台播放与媒体封面**：新增熄屏后台音频播放开关与全部可用 Android 设置项；通知栏/锁屏媒体卡片支持异步加载影片封面（优先竖版 `Primary` 海报以适配 `1:1` 槽位，缺失回落横版 `Backdrop`）。

### 4. 全链路性能、缓存与稳定性优化
- **0ms 本地同步与持久化 SWR 缓存（双端）**：退出播放 0ms 原地同步详情页进度与当前集，免闪烁重载；Android 端采用 `filesDir` 持久化 `MetaCache`（跨线路共享、不被系统缓存清理误删）；Windows 端支持 SWR 详情校对、DPI 感知缩放，以及进托盘/播放时自动裁剪主界面图片内存缓存与停表省电。
- **Go 核心快慢双池与防膨胀**：`bus` 拆分为快池（`4` worker，覆盖账号/切服/配置与本地 `player.*` 播放控制）与慢池（`12` worker），收紧 Emby/图标超时并加失败负缓存，彻底解决切服与播放控制卡死；流式大图缩放、各类内存缓存加条数上限、音量调节防抖合并落盘。
- **端侧流畅度与内存细节**：
  - Android：`Logs.kt` 改为 512 条有界队列 + 单后台线程异步缓冲写盘（消除事件泵 I/O 阻塞）；离屏/后台全面停表；按需分配 libass 双缓冲位图并在切集时 `ass_clear_fonts` 释放内嵌字体；冷启动不再拉起 WebView。
  - Windows：`on_pointer_activity` 增加 `25ms` 节流（缓解高回报率鼠标在 Frayxel 下滑动卡顿）；修复进度条单击回弹、鼠标侧键返回（`XBUTTON1`）与隐藏/取消隐藏媒体库卡死；加速独立播放窗并行起播与快速退出。

### 5. 隐私清理、默认解锁与仓库精简
- **零遥测 / 零远程上报**：彻底移除 Android Sentry SDK / NDK（APK 瘦身约 `1.15 MB`，不含 `libsentry*.so`）、启动自动抓取 `logcat` 上传崩溃、手机/TV/Windows 设置页的「发送日志给开发者 / 问题反馈提交」入口与 Go 核心 `/report` 外发逻辑；保留本地「导出日志 / 复制诊断信息」供自行排障。
- **默认解锁与关闭上游更新检查**：追剧日历默认解锁（移除爱发电付费门与外发校验）；禁用指向原版仓库的在线更新检查。
- **仓库瘦身与零编译警告**：删除未使用的 `oauth-proxy/`、旧 C# Avalonia 桌面版 `apps/windows/` 及废弃脚本；Windows Rust 端与 Android Gradle 均实现零警告构建。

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

本仓库优先使用本地一键构建 + `gh release create` 发布，也可按需手动触发 [`.github/workflows/custom-release.yml`](.github/workflows/custom-release.yml)。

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
