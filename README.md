<p align="center">
  <img src="apps/windows-slint/assets/logo.png" width="96" height="96" alt="AsukaCine Logo">
</p>

<h1 align="center">AsukaCine</h1>

<p align="center">
  为私人影院打造的跨平台沉浸式媒体播放器 · Windows &amp; Android
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Version-v2.2.2-E63946?style=flat" alt="Version">
  <img src="https://img.shields.io/badge/Core-Pure%20Rust-DEA584?style=flat" alt="Pure Rust Core">
  <img src="https://img.shields.io/badge/Windows-x64%20Native-0078D4?style=flat" alt="Windows">
  <img src="https://img.shields.io/badge/Android-arm64--v8a-3DDC84?style=flat" alt="Android">
  <img src="https://img.shields.io/badge/Telemetry-Zero-16A34A?style=flat" alt="Zero Telemetry">
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-AGPL--3.0-blue?style=flat" alt="License"></a>
</p>

---

## 产品简介

**AsukaCine** 是一款面向自建媒体库与个人影院场景设计的原生跨平台播放器，覆盖 **Windows 桌面端**、**Android 手机/平板**与 **Android TV**。

自 **v2.0** 起，项目彻底移除旧版 Go 核心层，全面切换为统一的 **纯 Rust 核心层（`core-rs` / `lpcore`，26 个模块化 Crate，完整覆盖 255 条 RPC 命令）** 驱动各端原生 UI：Windows 端采用 **Rust + Slint** 进程内静态直连（无需独立 `lpcore.dll`），Android 端采用 **Kotlin + Jetpack Compose** 通过 JNI 加载 `liblpcore.so` 与原生 `libass` 字幕桥接。整体围绕 **Infuse 风格全出血沉浸画布、实机低功耗与高帧率实时补帧、多源媒体库聚合、零遥测隐私纯粹** 构建。

---

## v2.0 架构升级与主要变化

- **纯 Rust 核心重构（移除 Go 运行时）**：以纯 Rust 重写全部后端、网络代理、缓存预取、播放控制与生态模块，消除 Go GC 堆驻留与双运行时内存管理开销；封面 L1 内存缓存按平台限额（桌面 32 MB / 独立播放窗 16 MB / 安卓 24 MB）并以 `Arc<[u8]>` 共享引用。
- **Windows 端单进程直连**：`lp-ffi` 以 `rlib` 直接静态链接进 `AsukaCine.exe`，移除 `lpcore.dll` 动态库与跨 C ABI 字符串编解码开销；绿色包仅含 `AsukaCine.exe`、`libmpv-2.dll` 与随附 Frayxel v0.9.1 `vs-plugins/`（运行期自动增量同步，不触碰 `userdata/`）。
- **双端精简瘦身**：移除未使用的插件子系统与冗余旧页面模块，清理无用依赖，显著缩减 Android 安装包体积。
- **无缝兼容 v1.x 用户数据**：完整兼容旧版 Go 核心生成的 `userdata/config.json`（含历史 `null` 字段与损坏保护）及 L2 磁盘封面缓存命名规则，覆盖升级或导入 `.lpbak` 备份后自动同步代理白名单、无须重登或重下封面。
- **跨平台连接与播放稳定性增强**：规范编码含非 ASCII 字符（如中文设备名）的 Emby HTTP 认证头，增强 NAS 媒体服 JSON 空字段容错，并支持独立播放窗错误状态回传主界面提示；**v2.1.0** 修复 Android 端 mpv 音轨/字幕空标题黑行、60–120Hz 弹幕 4Hz 锯齿卡顿、外挂非 UTF-8 字幕中文乱码与 Windows 独立播放窗弹弹play 凭据加载；**v2.2.0** 进一步内置**极空间（极影视）原生 8021 满血兼容层**（免 NAS Docker 代理，原生支持独立「合集」库、库内自动折叠合集、顺序追剧剩余集数与单集假绿勾清理、同库相似推荐、全库计数与类型筛选兜底）、双端升级 **Frayxel v0.9.1** 实时帧生成引擎，并优化桌面端首页 16:9 左文右画推荐舞台与剧集详情页选集自动定位；**v2.2.1** 开展全栈深度代码审计与性能优化，消除 mpv/HWND/FXFG 退出竞态与 HLS 大分片 OOM 风险，落地配置原子更新、O(1) 惰性 LRU 缓存、Windows 退播/退出 UI 去阻塞与 60Hz 弹幕稳定槽位池、桌面长列表视口虚拟化以及 Android 冷启动去 I/O 与 TV 60fps 渲染优化；**v2.2.2** 增强 Emby 收藏/已看写请求标准认证头与服务端错误摘要透出，升级检查更新抗 GitHub 403 限流回退与 64 位手机/TV 资产精准匹配，三端支持修改服务器地址，Android 补齐线路增改删与手机端服务器排序。

---

## 核心特性

### 沉浸式影院界面
- **全出血无界舞台**：Windows 桌面端采用无侧栏全宽画布与顶部居中悬浮玻璃胶囊导航（悬停「媒体库」直出子库快捷浮层），首页与详情页剧照直顶窗口上沿并融入影片封面动态取色，深色影院炭黑与浅色画廊双主题无缝切换。
- **双端统一导航与轻悬浮交互**：Android 端提供「首页 · 聚合视界 · 服务器 · 设置」4 栏底部浮岛导航（平板横屏自适应侧边栏），卡片与服务器操作采用锚定式无暗幕轻悬浮菜单；顶栏、分段器、开关、收藏反馈、播放/暂停形变与跳过胶囊均搭载克制的弹簧微动效。
- **多源影视信息展示与细粒度 API 管控**：行内呈现 IMDb、Trakt、烂番茄、爆米花、TMDB、MAL 评分，自动补全剧集简介、分集剧照与演职员信息，并支持按服务器白名单精准控制第三方元数据/评分 API 生效范围（对未授权服务器零外部请求）；支持配置多个自定义演员头像兜底源（如局域网 NAS + Tailscale 静态 HTTP 服务按序快速探测与断线冷却，或本地 `.actors` 目录，跨线路共享长期本地磁盘缓存），自动补齐本地 NFO 媒体库缺失头像。

### 多平台媒体源管理与网盘直挂
- **广泛兼容与多服聚合**：原生支持 **Emby**、**极空间（极影视）**、**Jellyfin**、**Plex**、**飞牛影视（fnOS）**、**夸克网盘直连挂载**以及本地文件夹直播与拖入播放；跨服聚合工作台统一汇总各 Emby 媒体服与夸克网盘的继续观看、收藏与媒体库，支持按服展开查看全部、**按服多选批量管理**（批量移除继续观看或标记已播，支持全选）、单条快捷操作以及桌面端**无须切服的跨服右键菜单**。
- **夸克网盘原生直连与全端播放记录**：支持 **夸克 App 扫码登录** 与 **粘贴 Cookie 登录**（会话动态令牌自动轮换持久），按需列目录自然序浏览与全盘搜索（不扫盘、不刮削）；提供 **原画直链（本地多线程 Range 预取 + 短链自动续期）** 与 **云端转码流（4K / 2K / 1080P / 720P）** 播中一键热切，支持同目录合集连播、同名外挂字幕自动加载、目录返回原位记忆与跨端持久化播放记录（自动写入续播进度并汇入聚合视界与观看历史）。
- **极空间（极影视）原生直连满血适配（免 Docker 代理）**：纯 Rust 核心层自动识别极影视原生 Emby 端口（`8021`），零配置补齐独立「合集」视图与库内自动折叠合集（子项按上映年份自然排序）、基于继续观看锚点的顺序追剧剩余未看集数与单集假绿勾清理（播完 0 秒即时刷新）、同库相似推荐防混入、全库片量统计、媒体库类型筛选兜底及流媒体/字幕路径自动规范化，同时完全不影响标准 Emby / Jellyfin 服务器。
- **品牌识别与多线路切换**：顶栏快切面板与服务器列表自动识别平台品牌图标（含极空间、夸克网盘等官方图标，并支持上传自定义图标），支持多线路延迟测速、故障切换、跨服聚合搜索与隐藏指定媒体库。

### 高画质与实时补帧引擎
- **Windows 桌面端**：
  - 支持原生平滑、**Frayxel v0.9.1 D3D11**（标准 / 平衡 / 性能，绿色包随附 `vs-plugins/` 自动增量同步）、DRBA 与 RIFE 实时帧生成，提供 `2× / 3× / 4×` 预设与自定义目标帧率。
  - 内置 **Anime4K**（中档 / 高档）着色器管线、`gpu` / `gpu-next` 渲染器切换与全高影院右侧参数抽屉。
- **Android 移动端**：
  - 支持 **Frayxel v0.9.1 Vulkan Compute**（官方 `libfrayxel_vk.so` 16 KB 页对齐，含纯 GPU 重复帧跳过、半分辨率光流与原画直通对比）与 **OpenCL 光流**省电档位。
  - 提供三档硬解策略（零拷贝优先，HDR / 杜比视界自动回落保留 10-bit 色彩）、屏幕刷新率自适应匹配与实时功耗/播放统计浮层。

### 流畅播放与追剧体验
- **流媒体预读优化**：4 窗口内存流缓存与关键帧秒拖，平稳应对高码率或异常交织片源。
- **智能跳过与无缝连播**：融合服务器章节、TMDB 跨季映射与 AniSkip 番剧片头片尾识别（含语义合理性校验），支持自动跳过与播完连播下一集。
- **贴心听观细节**：内置耳机响度均衡、人声增强、睡眠定时淡出暂停；Android 端支持熄屏后台播放及通知栏/锁屏影片封面卡片；支持本地下载与外挂/听译字幕。

### 极速响应与隐私纯粹
- **0ms 持久化缓存同步**：退出播放原地刷新观看进度与当前集，免闪烁重载；本地 SWR 持久化缓存显著减少重复唤醒 NAS 硬盘。
- **零遥测零上报**：不包含任何第三方统计 SDK、崩溃自动上传或远端行为追踪，全部账号与设置仅存于本机，支持 `.lpbak` 一键加密备份与跨设备迁移。

---

## 支持平台与安装

| 平台 | 应用标识 | 交付形式 | 说明 |
| :--- | :--- | :--- | :--- |
| **Windows 10 / 11 (x64)** | `AsukaCine.exe` | 绿色压缩包（`.zip`） | 仅含 `AsukaCine.exe`、`libmpv-2.dll` 与 `vs-plugins/`（无需 `lpcore.dll`），解压即用，数据保存在同目录 `userdata/`；升级时覆盖程序文件并保留 `userdata/` 即可 |
| **Android 手机 / 平板 (arm64-v8a)** | `io.asuka.cine` | 安装包（`.apk`） | 独立包名，可直接覆盖 v1.x 升级，支持与其他播放器共存及导入 `.lpbak` 备份 |
| **Android TV** | `io.asuka.cine.tv` | 安装包（`.apk`） | 适配遥控器焦点漫游与电视横幅展示 |

> 每次发布均在 [Releases](https://github.com/Asukaqwq/AsukaCine/releases) 提供对应安装包与 `SHA256SUMS.txt` 校验文件。

---

## 技术架构与本地构建

```text
AsukaCine
├── core-rs/               # 纯 Rust 共享核心工作区（Emby/夸克网盘后端、多线程流预读、libmpv 引擎、字幕翻译/听译、弹幕与同步）
├── bindings/              # Rust / Kotlin 跨语言命令绑定
├── apps/windows-slint/    # Windows 原生桌面客户端（Rust + Slint + 进程内 lpcore + libmpv + VapourSynth）
├── apps/android/          # Android 手机 / 平板 / TV 原生客户端（Kotlin + Compose + liblpcore.so + libmpv/FXFG）
└── scripts/               # 本地构建与打包脚本
```

### 本地一键构建（Windows PowerShell）

TMDB 与 MDBList 等第三方元数据/评分 API Key 可直接在应用「设置」中由用户自行填写并保存在本机，发行包默认不硬编码个人密钥；如需构建零内置凭据的纯净发布包，附加 `-Public` 参数即可（未带 `-Public` 时本地开发构建会按需读取未入库的 `secrets.local.env`）：

```powershell
# 全量构建无内置凭据的纯净双端发布包（Windows + Android）
$env:LP_VERSION = "2.2.2"
powershell -ExecutionPolicy Bypass -File .\scripts\build-local.ps1 -Target all -Public

# 仅构建 Windows 界面（进程内含纯 Rust 核心）并运行单元测试
powershell -ExecutionPolicy Bypass -File .\scripts\build-local.ps1 -Target win-ui -Public

# 仅构建 Android 纯 Rust 核心 + Release APK 并执行 V2 验签
powershell -ExecutionPolicy Bypass -File .\scripts\build-local.ps1 -Target android -Public
```

---

## 开源协议与致谢

- 本项目遵循 **[GNU AGPL-3.0](LICENSE)** 开源协议，衍生自开源项目 [LinPlayer](https://github.com/zzzwannasleep/LinPlayer)。
- 弹幕匹配与检索功能接入 **[弹弹play开放弹幕网络](https://www.dandanplay.com)**（`www.dandanplay.com`）。
- 界面动效参考并移植自 [Lucian UX/UI Prompt](https://lucianlabs.dev/uxui-prompt/)（MIT License）。
- 实时补帧管线致谢 **[Frayxel-Frame-Generation](https://github.com/shiquc/Frayxel-Frame-Generation)**（Windows D3D11）与 **[mpv-fxfg](https://github.com/xlocalmanx/mpv-fxfg)**（Android Vulkan Compute）。
- 播放内核与着色器生态得益于 [mpv](https://mpv.io/)、[Slint](https://slint.dev/)、[Anime4K](https://github.com/bloc97/Anime4K) 及相关开源社区贡献者。
