package xyz.linplayer.app.ui.pages

import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.provider.Settings
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.windowInsetsTopHeight
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.sp
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.content.FileProvider
import java.io.File
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import xyz.linplayer.app.core.Logs
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.navigation.NavBackStackEntry
import androidx.navigation.NavController
import androidx.navigation.toRoute
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import xyz.linplayer.app.data.Account
import xyz.linplayer.app.data.AppState
import xyz.linplayer.app.data.LocalApp
import xyz.linplayer.app.data.ToastKind
import xyz.linplayer.app.data.arr
import xyz.linplayer.app.data.strList
import xyz.linplayer.app.data.bool
import xyz.linplayer.app.data.dbl
import xyz.linplayer.app.data.long
import xyz.linplayer.app.data.obj
import xyz.linplayer.app.data.str
import xyz.linplayer.app.ui.Route
import xyz.linplayer.app.ui.switchTab
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.ui.Alignment
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.graphicsLayer
import xyz.linplayer.app.ui.components.BtnKind
import xyz.linplayer.app.ui.components.LpDialog
import xyz.linplayer.app.ui.components.LpIconButton
import xyz.linplayer.app.ui.components.LongShotTarget
import xyz.linplayer.app.ui.components.Dim2
import xyz.linplayer.app.ui.components.Dim3
import xyz.linplayer.app.ui.components.EmptyState
import xyz.linplayer.app.ui.components.Hairline
import xyz.linplayer.app.ui.components.LpButton
import xyz.linplayer.app.ui.components.LpField
import xyz.linplayer.app.ui.components.LpCell
import xyz.linplayer.app.ui.components.LpScaffold
import xyz.linplayer.app.ui.components.Panel
import xyz.linplayer.app.ui.components.SegRow
import xyz.linplayer.app.ui.components.ToneChip
import xyz.linplayer.app.ui.components.StepperRow
import xyz.linplayer.app.ui.components.rememberScrolled
import xyz.linplayer.app.ui.theme.LpIcons
import xyz.linplayer.app.ui.theme.Lp
import xyz.linplayer.app.ui.theme.Sp
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.ui.unit.dp

/**
 * 设置(U1.15)。**一级列表 + 二级页**(手机没有主从两栏的宽度)。
 *
 * ★ 交互口径:**改完即生效、零保存按钮、越界让核心层拒绝、失败回滚**(UI_MOBILE.md §6.2)。
 * ★ 手机端比 PC 少一项:**快捷键**(没有键盘)。多的没有。
 * ★ **`unsupported` 里的命令,对应入口在启动时就不画** —— 不要等点了才 E_UNSUPPORTED。
 * ☠ **只列已经做好的**【用户定 2026-09-06】。原来还有弹幕 / 预加载 / 代理 /
 *   跨服续播 / Trakt·Bangumi 五条,点进去是一张「把核心层返回的键原样列出来」的表 ——
 *   开关拨了不落库、数值不能改。那不是「做了一半」,那是**一个装成功能的入口**:
 *   用户点进去、拨一下、以为设上了。宁可不列。要做的时候各自补一个真面板再挂回来。
 */
@Composable
fun SettingsPage(nav: NavController) {
    val list = rememberLazyListState()
    val app = LocalApp.current
    val c = Lp.colors
    val session by app.session.collectAsStateWithLifecycle()
    val wide = xyz.linplayer.app.ui.components.isTabletLandscape()
    LongShotTarget(list)

    val bottomPad = androidx.compose.foundation.layout.WindowInsets.navigationBars
        .asPaddingValues().calculateBottomPadding() +
        xyz.linplayer.app.ui.components.LocalTabClearance.current + Sp.x26

    if (wide) {
        var selectedGroup by xyz.linplayer.app.data.keepState("settings.tablet.group") { "appearance" }
        val detailList = rememberLazyListState()
        LaunchedEffect(selectedGroup) {
            if (detailList.firstVisibleItemIndex > 0 || detailList.firstVisibleItemScrollOffset > 0) {
                runCatching { detailList.scrollToItem(0) }
            }
        }
        val activeTitle = settingsGroupTitle(selectedGroup)
        val openGroup: (String) -> Unit = { selectedGroup = it }

        Row(Modifier.fillMaxSize().background(c.bg)) {
            LazyColumn(
                Modifier.width(304.dp).fillMaxHeight(),
                state = list,
                contentPadding = PaddingValues(bottom = bottomPad),
            ) {
                item("status-pad") {
                    Spacer(Modifier.windowInsetsTopHeight(WindowInsets.statusBars))
                }
                item("big-title") {
                    Text(
                        "设置",
                        Modifier.padding(start = Sp.x20, end = Sp.x16, top = Sp.x12, bottom = Sp.x12),
                        color = c.fg,
                        fontSize = 26.sp,
                        fontWeight = androidx.compose.ui.text.font.FontWeight.Bold,
                    )
                }
                item("server-card") {
                    val srvSub = session?.userName?.takeIf { it.isNotBlank() }
                        ?.let { "当前账号 · $it" }
                        ?: "点击管理服务器与数据源"
                    Panel(Modifier.padding(horizontal = Sp.x12)) {
                        LpCell(
                            label = "AsukaCine",
                            sub = srvSub,
                            icon = LpIcons.sparkle,
                            iconBg = c.acc,
                            value = "服务器",
                        ) { nav.switchTab(Route.Servers) }
                    }
                }
                item("g0") { GroupLabel("通用与工具") }
                item("p0") {
                    Panel(Modifier.padding(horizontal = Sp.x12)) {
                        TabletSettingsRow("外观与主题", LpIcons.image, androidx.compose.ui.graphics.Color(0xFFAF52DE), selectedGroup == "appearance") { openGroup("appearance") }
                        Hairline(indent = 52.dp)
                        TabletSettingsRow("离线下载", LpIcons.download, androidx.compose.ui.graphics.Color(0xFF30D158), false) { nav.navigate(Route.Downloads) }
                        Hairline(indent = 52.dp)
                        TabletSettingsRow("观看历史", LpIcons.clock, androidx.compose.ui.graphics.Color(0xFF32ADE6), false) { nav.navigate(Route.History) }
                        Hairline(indent = 52.dp)
                        TabletSettingsRow("网盘与文件浏览", LpIcons.folder, androidx.compose.ui.graphics.Color(0xFFFF6B35), false) { nav.navigate(Route.Browse) }
                        Hairline(indent = 52.dp)
                        TabletSettingsRow("备份与还原", LpIcons.sync, androidx.compose.ui.graphics.Color(0xFF34C759), selectedGroup == "backup") { openGroup("backup") }
                        Hairline(indent = 52.dp)
                        TabletSettingsRow("Trakt / Bangumi 同步", LpIcons.version, androidx.compose.ui.graphics.Color(0xFFFF2D55), selectedGroup == "sync") { openGroup("sync") }
                    }
                }
                item("g1") { GroupLabel("播放器") }
                item("p1") {
                    Panel(Modifier.padding(horizontal = Sp.x12)) {
                        TabletSettingsRow("播放器与内核", LpIcons.play, androidx.compose.ui.graphics.Color(0xFF0A84FF), selectedGroup == "player") { openGroup("player") }
                        Hairline(indent = 52.dp)
                        TabletSettingsRow("字幕与音轨", LpIcons.sub, androidx.compose.ui.graphics.Color(0xFF5AC8FA), selectedGroup == "subaudio") { openGroup("subaudio") }
                        Hairline(indent = 52.dp)
                        TabletSettingsRow("弹幕", LpIcons.danmaku, androidx.compose.ui.graphics.Color(0xFF32ADE6), selectedGroup == "danmaku") { openGroup("danmaku") }
                        Hairline(indent = 52.dp)
                        TabletSettingsRow("mpv 配置", LpIcons.file, androidx.compose.ui.graphics.Color(0xFF5856D6), selectedGroup == "mpvconf") { openGroup("mpvconf") }
                        Hairline(indent = 52.dp)
                        TabletSettingsRow("截屏", LpIcons.camera, androidx.compose.ui.graphics.Color(0xFFFF9F0A), selectedGroup == "shot") { openGroup("shot") }
                    }
                }
                item("g2") { GroupLabel("网络与外部 API") }
                item("p2") {
                    Panel(Modifier.padding(horizontal = Sp.x12)) {
                        TabletSettingsRow("TMDB / MDBList API", LpIcons.shield, androidx.compose.ui.graphics.Color(0xFFE63946), selectedGroup == "api") { openGroup("api") }
                        Hairline(indent = 52.dp)
                        TabletSettingsRow("网络代理", LpIcons.line, androidx.compose.ui.graphics.Color(0xFF007AFF), selectedGroup == "proxy") { openGroup("proxy") }
                        Hairline(indent = 52.dp)
                        TabletSettingsRow("多线程与预加载", LpIcons.cloud, androidx.compose.ui.graphics.Color(0xFF30B0C7), selectedGroup == "prefetch") { openGroup("prefetch") }
                        Hairline(indent = 52.dp)
                        TabletSettingsRow("跨服同步与偏好", LpIcons.sparkle, androidx.compose.ui.graphics.Color(0xFF64D2FF), selectedGroup == "crossserver") { openGroup("crossserver") }
                    }
                }
                item("g3") { GroupLabel("存储与系统") }
                item("p3") {
                    Panel(Modifier.padding(horizontal = Sp.x12)) {
                        TabletSettingsRow("存储、缓存与头像源", LpIcons.folder, androidx.compose.ui.graphics.Color(0xFFFF6B35), selectedGroup == "storage") { openGroup("storage") }
                        Hairline(indent = 52.dp)
                        TabletSettingsRow("已屏蔽的内容", LpIcons.lock, androidx.compose.ui.graphics.Color(0xFFFF453A), selectedGroup == "blocked") { openGroup("blocked") }
                        Hairline(indent = 52.dp)
                        TabletSettingsRow("更新设置", LpIcons.download, androidx.compose.ui.graphics.Color(0xFF30D158), selectedGroup == "update") { openGroup("update") }
                        Hairline(indent = 52.dp)
                        TabletSettingsRow("关于", LpIcons.info, androidx.compose.ui.graphics.Color(0xFF8E8E93), selectedGroup == "about") { openGroup("about") }
                    }
                }
            }

            Box(Modifier.width(xyz.linplayer.app.ui.theme.Dim.hairline).fillMaxHeight().background(c.line))

            Box(Modifier.weight(1f).fillMaxHeight(), contentAlignment = Alignment.TopCenter) {
                LazyColumn(
                    Modifier.widthIn(max = 720.dp).fillMaxSize(),
                    state = detailList,
                    contentPadding = PaddingValues(bottom = bottomPad),
                ) {
                    item("r-status") {
                        Spacer(Modifier.windowInsetsTopHeight(WindowInsets.statusBars))
                    }
                    item("r-title") {
                        Text(
                            activeTitle,
                            Modifier.padding(start = Sp.x20, end = Sp.x20, top = Sp.x16, bottom = Sp.x6),
                            color = c.fg,
                            fontSize = 22.sp,
                            fontWeight = androidx.compose.ui.text.font.FontWeight.Bold,
                        )
                    }
                    item("r-body") {
                        SettingsGroupBody(selectedGroup)
                    }
                    val anchor = settingsGroupAnchor(selectedGroup)
                    if (anchor != null) item("r-plugins") {
                        xyz.linplayer.app.ui.plugin.PhonePluginSections(anchor)
                    }
                    item("r-tail") { Spacer(Modifier.height(Sp.x34)) }
                }
            }
        }
        return
    }

    Box(Modifier.fillMaxSize().background(c.bg)) {
        LazyColumn(
            Modifier.fillMaxSize(),
            state = list,
            contentPadding = androidx.compose.foundation.layout.PaddingValues(bottom = bottomPad),
        ) {
            item("status-pad") {
                Spacer(Modifier.windowInsetsTopHeight(androidx.compose.foundation.layout.WindowInsets.statusBars))
            }
            item("big-title") {
                Text(
                    "设置",
                    Modifier.padding(start = Sp.x16, end = Sp.x16, top = Sp.x12, bottom = Sp.x12),
                    color = c.fg,
                    fontSize = 28.sp,
                    fontWeight = androidx.compose.ui.text.font.FontWeight.Bold,
                )
            }
            item("brand-card") {
                val srvInfo = session?.userName?.takeIf { it.isNotBlank() }
                    ?.let { "当前账号 · $it" }
                    ?: "点击管理服务器或查看关于"
                Panel(Modifier.padding(horizontal = Sp.x16)) {
                    LpCell(
                        label = "AsukaCine",
                        sub = srvInfo,
                        icon = LpIcons.sparkle,
                        iconBg = c.acc,
                        value = "关于",
                    ) { nav.navigate(Route.SettingsSub("about")) }
                }
            }

            item("g0") { GroupLabel("通用") }
            item("p0") {
                Panel(Modifier.padding(horizontal = Sp.x16)) {
                    LpCell("离线下载", sub = "离线缓存任务与并发管理", icon = LpIcons.download,
                        iconBg = androidx.compose.ui.graphics.Color(0xFF30D158)) {
                        nav.navigate(Route.Downloads)
                    }
                    Hairline(indent = 60.dp)
                    LpCell("观看历史", sub = "跨服与夸克网盘本地观影记录", icon = LpIcons.clock,
                        iconBg = androidx.compose.ui.graphics.Color(0xFF32ADE6)) {
                        nav.navigate(Route.History)
                    }
                    Hairline(indent = 60.dp)
                    LpCell("网盘与文件浏览", sub = "夸克网盘直挂与本机文件夹", icon = LpIcons.folder,
                        iconBg = androidx.compose.ui.graphics.Color(0xFFFF6B35)) {
                        nav.navigate(Route.Browse)
                    }
                    Hairline(indent = 60.dp)
                    LpCell("外观与主题", sub = "深色 / 浅色、界面字体、主题与壁纸", icon = LpIcons.image,
                        iconBg = androidx.compose.ui.graphics.Color(0xFFAF52DE)) {
                        nav.navigate(Route.SettingsSub("appearance"))
                    }
                    Hairline(indent = 60.dp)
                    LpCell("备份与还原", sub = "导出账号、弹幕源与片头片尾标注", icon = LpIcons.sync,
                        iconBg = androidx.compose.ui.graphics.Color(0xFF34C759)) {
                        nav.navigate(Route.SettingsSub("backup"))
                    }
                    Hairline(indent = 60.dp)
                    LpCell("Trakt / Bangumi 同步", sub = "观影进度与番剧打分自动同步", icon = LpIcons.version,
                        iconBg = androidx.compose.ui.graphics.Color(0xFFFF2D55)) {
                        nav.navigate(Route.SettingsSub("sync"))
                    }
                }
            }

            item("g1") { GroupLabel("播放器") }
            item("p1") {
                Panel(Modifier.padding(horizontal = Sp.x16)) {
                    LpCell("播放器与内核", sub = "内核、熄屏后台播放、硬解、手势与跳过", icon = LpIcons.play,
                        iconBg = androidx.compose.ui.graphics.Color(0xFF0A84FF)) {
                        nav.navigate(Route.SettingsSub("player"))
                    }
                    Hairline(indent = 60.dp)
                    LpCell("字幕与音轨", sub = "默认语言、字幕样式、选轨正则与 AI 翻译", icon = LpIcons.sub,
                        iconBg = androidx.compose.ui.graphics.Color(0xFF5AC8FA)) {
                        nav.navigate(Route.SettingsSub("subaudio"))
                    }
                    Hairline(indent = 60.dp)
                    LpCell("弹幕", sub = "默认样式、弹幕源与屏蔽词", icon = LpIcons.danmaku,
                        iconBg = androidx.compose.ui.graphics.Color(0xFF32ADE6)) {
                        nav.navigate(Route.SettingsSub("danmaku"))
                    }
                    Hairline(indent = 60.dp)
                    LpCell("mpv 配置", sub = "自定义 mpv.conf", icon = LpIcons.file,
                        iconBg = androidx.compose.ui.graphics.Color(0xFF5856D6)) {
                        nav.navigate(Route.SettingsSub("mpvconf"))
                    }
                    Hairline(indent = 60.dp)
                    LpCell("截屏", icon = LpIcons.camera,
                        iconBg = androidx.compose.ui.graphics.Color(0xFFFF9F0A)) {
                        nav.navigate(Route.SettingsSub("shot"))
                    }
                }
            }

            item("g2") { GroupLabel("网络与外部 API") }
            item("p2") {
                Panel(Modifier.padding(horizontal = Sp.x16)) {
                    LpCell("TMDB / MDBList API", sub = "配置个人 API Key 与允许调用的服务器白名单", icon = LpIcons.shield,
                        iconBg = androidx.compose.ui.graphics.Color(0xFFE63946)) {
                        nav.navigate(Route.SettingsSub("api"))
                    }
                    Hairline(indent = 60.dp)
                    LpCell("网络代理", sub = "HTTP / SOCKS 代理与媒体流分流", icon = LpIcons.line,
                        iconBg = androidx.compose.ui.graphics.Color(0xFF007AFF)) {
                        nav.navigate(Route.SettingsSub("proxy"))
                    }
                    Hairline(indent = 60.dp)
                    LpCell("多线程与预加载", sub = "多线路并发缓冲、缓存上限与详情页预热", icon = LpIcons.cloud,
                        iconBg = androidx.compose.ui.graphics.Color(0xFF30B0C7)) {
                        nav.navigate(Route.SettingsSub("prefetch"))
                    }
                    Hairline(indent = 60.dp)
                    LpCell("跨服同步与偏好", sub = "跨服观影回传、通知与高级选项", icon = LpIcons.sparkle,
                        iconBg = androidx.compose.ui.graphics.Color(0xFF64D2FF)) {
                        nav.navigate(Route.SettingsSub("crossserver"))
                    }
                }
            }

            item("g3") { GroupLabel("存储与系统") }
            item("p3") {
                Panel(Modifier.padding(horizontal = Sp.x16)) {
                    LpCell("存储、缓存与头像源", sub = "清理图片缓存、导出日志、演员头像兜底源", icon = LpIcons.folder,
                        iconBg = androidx.compose.ui.graphics.Color(0xFFFF6B35)) {
                        nav.navigate(Route.SettingsSub("storage"))
                    }
                    Hairline(indent = 60.dp)
                    LpCell("已屏蔽的内容", icon = LpIcons.lock,
                        iconBg = androidx.compose.ui.graphics.Color(0xFFFF453A)) {
                        nav.navigate(Route.SettingsSub("blocked"))
                    }
                    Hairline(indent = 60.dp)
                    LpCell("更新设置", sub = "更新渠道、自动检查与 GitHub 代理", icon = LpIcons.download,
                        iconBg = androidx.compose.ui.graphics.Color(0xFF30D158)) {
                        nav.navigate(Route.SettingsSub("update"))
                    }
                    Hairline(indent = 60.dp)
                    LpCell("关于", icon = LpIcons.info,
                        iconBg = androidx.compose.ui.graphics.Color(0xFF8E8E93)) {
                        nav.navigate(Route.SettingsSub("about"))
                    }
                }
            }
        }
    }
}

@Composable
internal fun GroupLabel(t: String) =
    Text(
        t,
        Modifier.padding(start = Sp.x20, top = 22.dp, bottom = Sp.x8),
        color = Lp.colors.fg2,
        fontSize = 13.sp,
        fontWeight = androidx.compose.ui.text.font.FontWeight.SemiBold,
    )

@Composable
private fun TabletSettingsRow(
    label: String,
    icon: androidx.compose.ui.graphics.vector.ImageVector,
    iconBg: androidx.compose.ui.graphics.Color,
    selected: Boolean,
    onClick: () -> Unit,
) {
    val c = Lp.colors
    val bg = if (selected) c.accDim else androidx.compose.ui.graphics.Color.Transparent
    Box(
        Modifier.fillMaxWidth()
            .background(bg)
            .let { it }
    ) {
        LpCell(
            label = label,
            icon = icon,
            iconBg = iconBg,
            arrow = false,
            onClick = onClick,
        )
    }
}

private fun settingsGroupTitle(group: String): String = when (group) {
    "appearance" -> "外观与主题"; "player" -> "播放器与内核"; "subaudio" -> "字幕与音轨"; "shot" -> "截屏"
    "mpvconf" -> "mpv 配置"; "danmaku" -> "弹幕"
    "api" -> "TMDB / MDBList API"
    "proxy" -> "网络代理"; "prefetch" -> "多线程与预加载"
    "crossserver" -> "跨服同步与偏好"; "backup" -> "备份与还原"
    "blocked" -> "已屏蔽的内容"; "storage" -> "存储、缓存与头像源"
    "sync" -> "Trakt / Bangumi 同步"
    "update" -> "更新设置"; else -> "关于"
}

private fun settingsGroupAnchor(group: String): String? = when (group) {
    "appearance" -> "settings.appearance"; "player" -> "settings.playback"
    "danmaku" -> "settings.danmaku"; "storage" -> "settings.storage"
    "about" -> "settings.about"; else -> null
}

@Composable
private fun SettingsGroupBody(group: String) {
    when (group) {
        "appearance" -> AppearancePanel()
        "player" -> PlayerPrefsPanel()
        "subaudio" -> SubAudioPanel()
        "shot" -> ShotPanel()
        "mpvconf" -> MpvConfPanel()
        "danmaku" -> DanmakuSettingsPanel()
        "api" -> ApiKeysPanel()
        "proxy" -> NetworkProxyPanel()
        "prefetch" -> PrefetchPanel()
        "crossserver" -> CrossServerPanel()
        "backup" -> BackupPanel()
        "blocked" -> BlockedPanel()
        "storage" -> StoragePanel()
        "sync" -> SyncAccountsPanel()
        "update" -> UpdatePanel()
        else -> AboutPanel()
    }
}

/** 设置二级页。各面板**进入时各自拉自己的配置**;同一面板里的多个请求**必须并发**。 */
@Composable
fun SettingsSubPage(nav: NavController, entry: NavBackStackEntry) {
    val route = entry.toRoute<Route.SettingsSub>()
    val list = rememberLazyListState()
    // 截长屏认的就是这个滚动容器(设置里开了才画按钮,见 LongShot)
    LongShotTarget(list)

    val title = settingsGroupTitle(route.group)

    LpScaffold(title, subtitle = "设置", onBack = { nav.popBackStack() },
        scrolled = rememberScrolled(list)) { pad ->
        Box(Modifier.fillMaxSize(), contentAlignment = Alignment.TopCenter) {
            LazyColumn(Modifier.widthIn(max = 760.dp).fillMaxSize(), list, contentPadding = pad) {
                item("body") {
                    SettingsGroupBody(route.group)
                }
                val anchor = settingsGroupAnchor(route.group)
                if (anchor != null) item("plugins-sections") {
                    xyz.linplayer.app.ui.plugin.PhonePluginSections(anchor)
                }
                item("tail") { Spacer(Modifier.height(Sp.x34)) }
            }
        }
    }
}

/**
 * 外观。
 *
 * ★ 主题走 [UiPrefs](本机 SharedPreferences),**不走核心层** ——
 *   `prefs.setPrefs` 只认 `audio_lang` / `sub_lang` / `sub_enabled`,
 *   根本没有 theme 这一项。原来往它塞 `theme` 的写法是**一个永远不生效的开关**:
 *   核心层照常返回成功,配置里什么都没变。这类「设了没反应」是本仓库最难查的一种。
 *   而且深浅色本来就不该跨设备同步 —— 手机上强制深色不代表电视上也要。
 */
@Composable
private fun AppearancePanel() {
    val ctx = androidx.compose.ui.platform.LocalContext.current
    val scope = rememberCoroutineScope()
    val theme = when (xyz.linplayer.app.data.UiPrefs.theme.value) {
        "dark" -> "深色"; "light" -> "浅色"; else -> "跟随系统"
    }
    val app = LocalApp.current
    val font = xyz.linplayer.app.data.UiPrefs.uiFont.value
    /* 字体导入【用户定 2026-09-08】。
       ★ 文件类型过滤放到最宽,不按字体 MIME 筛:实测各家文件管理器给 .ttf 的
         MIME 五花八门(application/octet-stream 最常见),按字体类型筛的表现是
         「文件选择器里一个字体都看不见」—— 一个打不开的入口。
         是不是真字体由复制完那次 createFromFile 判。 */
    val pick = rememberLauncherForActivityResult(
        ActivityResultContracts.OpenDocument()
    ) { uri ->
        if (uri == null) return@rememberLauncherForActivityResult
        scope.launch {
            val path = importFont(ctx, uri)
            if (path == null) app.toast("这个文件不是能用的字体（或超过 64 MB）", ToastKind.Error)
            else {
                xyz.linplayer.app.data.UiPrefs.setFont(ctx, path)
                app.toast("字体已换", ToastKind.Ok)
            }
        }
    }
    Panel(Modifier.padding(Sp.x16)) {
        SegRow("主题", listOf("跟随系统", "深色", "浅色"), theme, { v ->
            xyz.linplayer.app.data.UiPrefs.setTheme(ctx, when (v) {
                "深色" -> "dark"; "浅色" -> "light"; else -> "system"
            })
        }, sub = "深浅两套都调过。跟随系统时晚上自动变暗;这一项只影响这台设备")
        Hairline()
        LpCell(
            "界面字体",
            sub = if (font.isBlank()) "系统默认。选一个 .ttf / .otf 换掉全局字体"
            else "已换成 " + font.substringAfterLast('/'),
            onClick = { pick.launch(arrayOf("*/*")) },
        )
        Hairline()
        ThemePickerCell()
        Hairline()
        WallpaperPickerCell()
        // ★ 没换过就不画「恢复默认」—— 一个点了什么都不会发生的按钮
        if (font.isNotBlank()) {
            Hairline()
            LpCell("恢复默认字体", arrow = false, onClick = {
                xyz.linplayer.app.data.UiPrefs.setFont(ctx, "")
                scope.launch(Dispatchers.IO) { clearFonts(ctx) }
            })
        }
    }
}

private const val MAX_FONT_BYTES = 64L * 1024L * 1024L

/**
 * 把选中的字体在 IO 线程流式复制进临时文件并校验有效后再原子替换，避免阻塞主线程或误删旧字体。
 */
private suspend fun importFont(ctx: android.content.Context, uri: android.net.Uri): String? =
    withContext(Dispatchers.IO) {
        val ts = System.currentTimeMillis()
        val tmp = java.io.File(ctx.filesDir, "ui-font-tmp-$ts.tmp")
        runCatching {
            val input = ctx.contentResolver.openInputStream(uri) ?: return@runCatching null
            var total = 0L
            input.use { i ->
                tmp.outputStream().use { o ->
                    val buf = ByteArray(8192)
                    while (true) {
                        val n = i.read(buf)
                        if (n < 0) break
                        total += n
                        if (total > MAX_FONT_BYTES) {
                            tmp.delete()
                            return@runCatching null
                        }
                        o.write(buf, 0, n)
                    }
                }
            }
            if (total == 0L || android.graphics.Typeface.createFromFile(tmp) == null) {
                tmp.delete()
                return@runCatching null
            }
            val dst = java.io.File(ctx.filesDir, "ui-font-$ts.ttf")
            if (!tmp.renameTo(dst)) {
                tmp.copyTo(dst, overwrite = true)
                tmp.delete()
            }
            clearFonts(ctx, keepName = dst.name)
            dst.absolutePath
        }.onFailure { tmp.delete() }.getOrNull()
    }

/** 旧字体不留 —— 每换一次留一份的话,私有目录里会攒一堆几十 MB 的中文字体。 */
private fun clearFonts(ctx: android.content.Context, keepName: String? = null) {
    ctx.filesDir.listFiles { f ->
        f.name.startsWith("ui-font-") && (keepName == null || f.name != keepName)
    }?.forEach { it.delete() }
}

@Composable
private fun PlayerPrefsPanel() {
    val app = LocalApp.current
    val scope = rememberCoroutineScope()
    var prefs by remember { mutableStateOf<JsonObject?>(null) }
    var shaders by remember { mutableStateOf<List<JsonObject>>(emptyList()) }
    var interpState by remember { mutableStateOf<JsonObject?>(null) }
    var pickSpeed by remember { mutableStateOf(false) }
    var pickShader by remember { mutableStateOf(false) }
    var pickInterp by remember { mutableStateOf(false) }
    val view = androidx.compose.ui.platform.LocalView.current
    val displayHz = view.display?.refreshRate ?: 0f

    LaunchedEffect(Unit) {
        launch { prefs = runCatching { app.call("player.getPlaybackPrefs") }.getOrNull().obj() }
        launch { shaders = runCatching { app.call("player.shaderLevels") }.getOrNull().arr().mapNotNull { it.obj() } }
        launch {
            interpState = runCatching {
                app.call("player.interpLevels", args("display_hz" to displayHz.toDouble()))
            }.getOrNull().obj()
        }
    }

    fun flip(key: String, v: Boolean) {
        val before = prefs
        prefs = patch(before, key, JsonPrimitive(v))
        scope.launch {
            runCatching { app.call("player.setPlaybackPrefs", args(key to v)) }
                .onSuccess { r -> r.obj()?.let { prefs = it } }
                .onFailure { prefs = before; app.report(it) }
        }
    }
    fun pick(key: String, v: String) {
        val before = prefs
        prefs = patch(before, key, JsonPrimitive(v))
        scope.launch {
            runCatching { app.call("player.setPlaybackPrefs", args(key to v)) }
                .onSuccess { r -> r.obj()?.let { prefs = it } }
                .onFailure { prefs = before; app.report(it) }
        }
    }
    fun setNum(key: String, v: Double) {
        val before = prefs
        prefs = patch(before, key, JsonPrimitive(v))
        scope.launch {
            runCatching { app.call("player.setPlaybackPrefs", args(key to v)) }
                .onSuccess { r -> r.obj()?.let { prefs = it } }
                .onFailure { prefs = before; app.report(it) }
        }
    }

    val ctx = androidx.compose.ui.platform.LocalContext.current
    val uiPrefs = xyz.linplayer.app.data.UiPrefs
    val short = if (uiPrefs.engine.value == "exo") "ExoPlayer" else "mpv"
    val long = if (short == "mpv") "ExoPlayer" else "mpv"
    val defSpeed = prefs.dbl("default_speed") ?: 1.0
    val watchedPct = (prefs.long("watched_threshold_percent") ?: 90L).toDouble().coerceIn(50.0, 100.0)
    val shaderLevels = shaders.filter { it.str("id") == "off" || it.bool("will_run") || !it.containsKey("will_run") }
    val curShader = shaderLevels.firstOrNull { it.bool("selected") }
    val interpLevels = interpState?.get("levels").arr().mapNotNull { it.obj() }
    val curInterpObj = interpLevels.firstOrNull { it.bool("selected") }
    val ecoMode = prefs.str("interp_eco_mode")?.ifBlank { "balanced" } ?: "balanced"
    val ecoLabel = when (ecoMode) {
        "ultra" -> "极省电"
        "quality" -> "画质优先"
        else -> "均衡省电"
    }
    val interpSkip4k = prefs?.let { if (it.containsKey("interp_skip_4k")) it.bool("interp_skip_4k") else true } ?: true
    val interpPauseShader = prefs?.let { if (it.containsKey("interp_pause_shader")) it.bool("interp_pause_shader") else true } ?: true

    Column {
        GroupLabel("内核与后台播放")
        Panel(Modifier.padding(horizontal = Sp.x16)) {
            SegRow("播放键短按", listOf("mpv", "ExoPlayer"), short, { v ->
                uiPrefs.setEngine(ctx, if (v == "ExoPlayer") "exo" else "mpv")
            }, sub = "长按播放键用另一个内核(现在是 $long)。mpv 认的格式多、字幕全;ExoPlayer 走安卓自带解码,更省电也更稳")
            Hairline()
            LpCell(
                "后台 / 熄屏播放",
                sub = "按电源键熄屏或切到后台时继续播放音频，支持锁屏与通知栏暂停/切集；若不想切桌面弹小窗，请关闭下方「自动画中画」",
                switch = uiPrefs.backgroundPlay.value,
                onSwitch = { uiPrefs.setBackgroundPlay(ctx, it) },
            )
            Hairline()
            LpCell(
                "切回桌面自动画中画",
                sub = "关闭后按 Home 键直接退入后台（不弹悬浮小窗），仍可在播放页手动开启画中画",
                switch = uiPrefs.autoPip.value,
                onSwitch = { uiPrefs.setAutoPip(ctx, it) },
            )
        }

        GroupLabel("解码与画质")
        Panel(Modifier.padding(horizontal = Sp.x16)) {
            val curHwdecLabel = when (prefs.str("hwdec")) {
                "no" -> "关闭"
                "mediacodec,mediacodec-copy" -> "零拷贝"
                else -> "兼容"
            }
            SegRow(
                "硬件解码",
                listOf("零拷贝", "兼容", "关闭"),
                curHwdecLabel,
                { v ->
                    val mode = when (v) {
                        "零拷贝" -> "mediacodec,mediacodec-copy"
                        "关闭" -> "no"
                        else -> "mediacodec-copy"
                    }
                    pick("hwdec", mode)
                },
                sub = "零拷贝最省电（10-bit HDR 自动回落兼容）；老设备花屏/绿屏选兼容或关闭（mpv 内核生效）",
            )
            Hairline()
            LpCell("杜比视界自动软解", sub = "DoVi 片源走硬解常见偏色,自动切软解画面才是对的（mpv 内核生效）",
                switch = prefs.bool("dolby_auto_sw"), onSwitch = { v -> flip("dolby_auto_sw", v) })
            if (shaderLevels.isNotEmpty()) {
                Hairline()
                LpCell(
                    "画面增强 (Anime4K)",
                    value = curShader.str("name") ?: "关闭",
                    sub = "仅 mpv 内核生效，重负载档位耗电较高",
                    onClick = { pickShader = true },
                )
            }
        }

        GroupLabel("补帧与省电")
        Panel(Modifier.padding(horizontal = Sp.x16)) {
            if (interpLevels.isNotEmpty()) {
                LpCell(
                    "默认视频补帧",
                    value = curInterpObj.str("name") ?: "关闭",
                    sub = "原生平滑全程零拷贝最省电；OpenCL 光流为真运动补偿（仅 mpv 内核生效）",
                    onClick = { pickInterp = true },
                )
                Hairline()
            }
            SegRow(
                "补帧功耗档位",
                listOf("极省电", "均衡省电", "画质优先"),
                ecoLabel,
                { label ->
                    val mode = when (label) {
                        "极省电" -> "ultra"
                        "画质优先" -> "quality"
                        else -> "balanced"
                    }
                    pick("interp_eco_mode", mode)
                },
                sub = "极省电与均衡省电会限制光流上限并启用轻量化渲染以降低 GPU 频点与发热；画质优先开放完整档位",
            )
            Hairline()
            LpCell(
                "屏幕刷新率自适应",
                sub = "播放时声明内容帧率（Android 11+），让 LTPO 屏自动降频省电并消除 24p/25p 节奏顿挫",
                switch = uiPrefs.matchFrameRate.value,
                onSwitch = { uiPrefs.setMatchFrameRate(ctx, it) },
            )
            Hairline()
            LpCell(
                "高分片源（>1080p）自动改走原生平滑",
                sub = "播 4K 片源时自动跳过高带宽 OpenCL 拷贝，避免手机/平板发热掉电",
                switch = interpSkip4k,
                onSwitch = { v -> flip("interp_skip_4k", v) },
            )
            Hairline()
            LpCell(
                "开启光流补帧时自动暂停超分",
                sub = "防止 Anime4K 在 48/72fps 下成倍消耗 GPU 算力",
                switch = interpPauseShader,
                onSwitch = { v -> flip("interp_pause_shader", v) },
            )
        }

        GroupLabel("播放行为与手势")
        Panel(Modifier.padding(horizontal = Sp.x16)) {
            LpCell(
                "默认倍速",
                value = "${defSpeed}×",
                sub = "每次起播自动套用（mpv 与 ExoPlayer 均生效）",
                onClick = { pickSpeed = true },
            )
            Hairline()
            StepperRow(
                "已观看判定阈值",
                watchedPct,
                50.0,
                100.0,
                5.0,
                { v -> setNum("watched_threshold_percent", v) },
                sub = "播放进度超过此比例即标记为已看并清掉续播断点",
                fmt = { "${it.toInt()}%" },
            )
            Hairline()
            LpCell(
                "播完自动连播下一集",
                sub = "关闭后播完当前集自动返回详情页",
                switch = uiPrefs.mobileAutoNext.value,
                onSwitch = { uiPrefs.setMobileAutoNext(ctx, it) },
            )
            Hairline()
            LpCell(
                "进度条预览缩略图",
                sub = "拖动进度条时请求章节 / 帧缩略图预览",
                switch = prefs?.let { if (it.containsKey("preview_thumbs")) it.bool("preview_thumbs") else true } ?: true,
                onSwitch = { v -> flip("preview_thumbs", v) },
            )
            Hairline()
            LpCell(
                "关键帧快跳",
                sub = "拖动与快进快退直接跳到最近关键帧，响应更快（落点可能偏差数秒；续播/跳过片头片尾/切版本保持精确，仅 mpv 内核生效）",
                switch = prefs?.let { if (it.containsKey("fast_seek")) it.bool("fast_seek") else true } ?: true,
                onSwitch = { v -> flip("fast_seek", v) },
            )
            Hairline()
            SegRow(
                "双击快进 / 快退步长",
                listOf("5秒", "10秒", "15秒", "30秒"),
                "${uiPrefs.mobileSeekStep.value}秒",
                { l -> uiPrefs.setMobileSeekStep(ctx, l.removeSuffix("秒").toIntOrNull() ?: 10) },
            )
            Hairline()
            SegRow(
                "长按画面临时倍速",
                listOf("1.5×", "2.0×", "3.0×", "4.0×"),
                "${uiPrefs.mobileHoldSpeed.value}×",
                { l -> uiPrefs.setMobileHoldSpeed(ctx, l.removeSuffix("×").toDoubleOrNull() ?: 2.0) },
            )
        }

        GroupLabel("跳过片头片尾")
        Panel(Modifier.padding(horizontal = Sp.x16)) {
            LpCell("跳过片头", switch = prefs.bool("skip_intro"),
                onSwitch = { v -> flip("skip_intro", v) })
            Hairline()
            LpCell("跳过片尾", switch = prefs.bool("skip_outro"),
                onSwitch = { v -> flip("skip_outro", v) })
            Hairline()
            LpCell("到了就自己跳", sub = "关着的话只弹一个「跳过」按钮,由你点",
                switch = prefs.bool("skip_auto"), onSwitch = { v -> flip("skip_auto", v) })
            Hairline()
            LpCell(
                "服务端无章节时联网查询",
                sub = "自动向 AniSkip（动漫优先）与 IntroDB 查询片头片尾时间段，不修改 NAS 文件",
                switch = prefs.bool("skip_use_online"),
                onSwitch = { v -> flip("skip_use_online", v) },
            )
        }
        Spacer(Modifier.height(Sp.x20))
    }

    if (pickSpeed) {
        val speeds = listOf(0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0)
        LpDialog({ pickSpeed = false }, "默认倍速") {
            Column {
                speeds.forEach { s ->
                    xyz.linplayer.app.ui.components.OptRow(
                        "${s}×",
                        selected = kotlin.math.abs(defSpeed - s) < 0.01,
                        onClick = { setNum("default_speed", s); pickSpeed = false },
                    )
                }
            }
        }
    }

    if (pickInterp) {
        val curId = curInterpObj.str("id") ?: "off"
        LpDialog({ pickInterp = false }, "默认视频补帧") {
            Column {
                interpLevels.forEach { lv ->
                    val id = lv.str("id").orEmpty()
                    val name = lv.str("name") ?: id
                    val grp = lv.str("group").orEmpty()
                    val label = if (grp.isNotEmpty() && id != "off") "$name ($grp)" else name
                    xyz.linplayer.app.ui.components.OptRow(
                        label,
                        selected = id == curId,
                        onClick = {
                            pickInterp = false
                            scope.launch {
                                val r = runCatching {
                                    app.call("player.setInterpLevel", args("level" to id, "display_hz" to displayHz.toDouble()))
                                }.onFailure { app.report(it) }.getOrNull().obj()
                                val note = r.str("note")
                                when {
                                    r.bool("reverted") -> app.toast(note ?: "补帧开不了，已退回关闭", ToastKind.Error)
                                    !note.isNullOrBlank() -> app.toast(note, ToastKind.Ok)
                                }
                                interpState = runCatching {
                                    app.call("player.interpLevels", args("display_hz" to displayHz.toDouble()))
                                }.getOrNull().obj()
                            }
                        },
                    )
                }
            }
        }
    }

    if (pickShader) {
        val curId = curShader.str("id") ?: "off"
        LpDialog({ pickShader = false }, "画面增强 (Anime4K)") {
            Column {
                shaderLevels.forEach { lv ->
                    val id = lv.str("id").orEmpty()
                    val name = lv.str("name") ?: id
                    xyz.linplayer.app.ui.components.OptRow(
                        name,
                        selected = id == curId,
                        onClick = {
                            pickShader = false
                            scope.launch {
                                val r = runCatching { app.call("player.setShaderLevel", args("level" to id)) }
                                    .onFailure { app.report(it) }.getOrNull().obj()
                                if (r.bool("reverted")) {
                                    app.toast(r.str("note") ?: "这档在这台设备上跑不起来，已退回关闭", ToastKind.Error)
                                }
                                shaders = runCatching { app.call("player.shaderLevels") }.getOrNull().arr().mapNotNull { it.obj() }
                            }
                        },
                    )
                }
            }
        }
    }
}

/** 把一个键就地换掉,别的原样留着。乐观更新要的就是这一步。 */
private fun patch(o: JsonObject?, key: String, v: JsonPrimitive): JsonObject =
    JsonObject((o ?: JsonObject(emptyMap())).toMutableMap().apply { put(key, v) })

/**
 * mpv 配置【用户定 2026-09-08:「允许导入用户自己的 mpv.conf」】。
 *
 * ★ **只对 mpv 内核有效**,这句话必须写在界面上 —— 用 ExoPlayer 的人导入完
 *   什么都不会发生,不说清就是一个「设了没反应」的入口。
 * ★ 里面几行会被我们摘掉(vo / wid / config-dir 那几个:它们决定画面往哪儿画,
 *   放过去就是一片黑还不报错)。核心层会把摘掉的行写进日志。
 */
/**
 * 备份与还原(用户 2026-09-08)。
 *
 * ★ 和 PC 端**读写同一份文件**:格式、加密、合并规则全在核心层
 * (`prefs.backupExport` / `backupImport`),两端只负责挑文件。
 * 各写一份的话「互通」这件事就没有验收点了。
 * ★ 文件也能交给第三方播放器 —— 容器就是 Richasy/Rodel 的 CommonConfig,
 * 说明在 `docs/backup-format.md`。
 *
 * ☠ **导出必须让用户自己挑位置。** 写进应用私有目录再弹一句「已导出」的话,
 * 那个目录任何文件管理器都进不去 —— 用户看见成功提示、然后什么也拿不到
 * (导出日志那一栏踩过这一跤)。
 */
@Composable
private fun BackupPanel() {
    val app = LocalApp.current
    val ctx = LocalContext.current
    val scope = rememberCoroutineScope()
    var withAccounts by remember { mutableStateOf(true) }
    var withSettings by remember { mutableStateOf(true) }
    var note by remember { mutableStateOf<String?>(null) }

    val save = rememberLauncherForActivityResult(
        ActivityResultContracts.CreateDocument("application/octet-stream")
    ) { uri ->
        if (uri == null) return@rememberLauncherForActivityResult
        scope.launch {
            runCatching {
                val r = app.call("prefs.backupExport", args(
                    "accounts" to withAccounts, "settings" to withSettings)).obj()
                val text = r.str("content") ?: error("核心层没有给出内容")
                withContext(Dispatchers.IO) {
                    ctx.contentResolver.openOutputStream(uri)?.use { it.write(text.toByteArray()) }
                }
                note = "已导出 ${r.long("bytes") ?: 0} 字节。" + (r.str("warning") ?: "")
            }.onSuccess { app.toast("备份已导出", ToastKind.Ok) }.onFailure { app.report(it) }
        }
    }

    var pendingRestore by remember { mutableStateOf<Pair<String, String>?>(null) }
    val open = rememberLauncherForActivityResult(
        ActivityResultContracts.OpenDocument()
    ) { uri ->
        if (uri == null) return@rememberLauncherForActivityResult
        scope.launch {
            runCatching {
                /* 备份文件几十 KB 量级,整份读进来没问题;但还是要设上限 ——
                   用户选错一个几百 MB 的文件时,不该是 OOM 崩掉。 */
                val text = withContext(Dispatchers.IO) {
                    ctx.contentResolver.openInputStream(uri)?.use {
                        val b = readBytesBounded(it, 4 * 1024 * 1024)
                            ?: error("这个文件太大,不像备份文件")
                        String(b)
                    }
                } ?: error("读不出这个文件")
                // 先预览并由用户二次确认再执行不可逆导入
                val pv = app.call("prefs.backupPreview", args("content" to text)).obj()
                val summary = "来源：${pv.str("from") ?: "未知"}\n" +
                    "将导入：${if (withAccounts) "服务器与账号" else ""}" +
                    "${if (withAccounts && withSettings) " + " else ""}" +
                    "${if (withSettings) "软件设置" else ""}"
                pendingRestore = text to summary
            }.onFailure { app.report(it) }
        }
    }

    pendingRestore?.let { (content, summary) ->
        xyz.linplayer.app.ui.components.LpDialog({ pendingRestore = null }, "确认从备份还原？") {
            xyz.linplayer.app.ui.components.Body(summary)
            Spacer(Modifier.height(Sp.x16))
            Row(horizontalArrangement = Arrangement.spacedBy(Sp.x10)) {
                LpButton("取消", { pendingRestore = null }, Modifier.weight(1f), BtnKind.Secondary)
                LpButton("确认还原", {
                    pendingRestore = null
                    scope.launch {
                        runCatching {
                            val r = app.call("prefs.backupImport", args(
                                "content" to content,
                                "accounts" to withAccounts, "settings" to withSettings)).obj()
                            app.refreshSession()
                            app.notifyInvalidate("all")
                            note = "已还原 ${r.long("imported") ?: 0} 台，现在共 ${r.long("total") ?: 0} 台。" +
                                if (r.bool("settings_restored")) "软件设置已还原，部分设置重启后生效。"
                                else "这份备份里没有软件设置。"
                        }.onSuccess { app.toast("已还原", ToastKind.Ok) }.onFailure { app.report(it) }
                    }
                }, Modifier.weight(1f))
            }
        }
    }

    Panel(Modifier.padding(Sp.x16)) {
        LpCell("包含服务器地址与账号密码", value = if (withAccounts) "是" else "否",
            onClick = { withAccounts = !withAccounts })
        Hairline()
        LpCell("包含软件设置", value = if (withSettings) "是" else "否",
            onClick = { withSettings = !withSettings })
        Hairline()
        LpCell("导出到文件", sub = "选个位置存下来,PC 端能直接读", onClick = {
            save.launch("AsukaCine-备份-" + System.currentTimeMillis() + ".lpbak")
        })
        Hairline()
        LpCell("从文件还原", sub = "合并:这台机器上原有的服务器保留", onClick = {
            open.launch(arrayOf("*/*"))
        })
        Hairline()
        // ☠ 这句必须显眼:备份文件里带着 token 和密码,加密只是混淆级(密钥随文件走)
        LpCell("勾了账号的备份文件里有你所有服务器的登录凭据,只做了混淆,别公开分享。",
            arrow = false)
        note?.let { Hairline(); LpCell(it, arrow = false) }
    }
}

/**
 * 弹幕源与屏蔽词。
 *
 * ★ **极简**【用户 2026-09-10:「丑死了,一堆文字一堆说明」】——
 *   加源是一颗按钮 + 一个只有两格的弹窗,屏蔽词收进弹窗,说明文字全删。
 *   一屏之内看到的只有「有哪些源、什么顺序」。
 * ★ **顺序有用**:搜索结果按这张表的顺序分组(核心层 searchAllGrouped),
 *   常用的源排第一位就排在最上面。没有这一条的话排序就是个摆设。
 * ★ 屏蔽词落在核心层而不是各端各存一份:它跟着「备份与还原」走,
 *   而且自动加载和手动搜索必须用同一份。
 */
@Composable
private fun DanmakuSettingsPanel() {
    val app = LocalApp.current
    val ctx = LocalContext.current
    val scope = rememberCoroutineScope()
    var official by remember { mutableStateOf<JsonObject?>(null) }
    var sources by remember { mutableStateOf<List<JsonObject>>(emptyList()) }
    var words by remember { mutableStateOf("") }
    var userCount by remember { mutableStateOf(0) }
    var dandanAppId by remember { mutableStateOf("") }
    var dandanAppSecret by remember { mutableStateOf("") }
    var editOfficialCreds by remember { mutableStateOf(false) }
    var adding by remember { mutableStateOf(false) }
    var editWords by remember { mutableStateOf(false) }
    var reload by remember { mutableStateOf(0) }

    LaunchedEffect(reload) {
        // 多个请求互不依赖，并发发出避免串行等待往返
        launch {
            official = runCatching { app.call("danmaku.getOfficialDanmaku") }.getOrNull().obj()
        }
        launch {
            val prefs = runCatching { app.call("prefs.getPrefs") }.getOrNull().obj()
            dandanAppId = prefs.str("dandanplay_app_id").orEmpty()
            dandanAppSecret = prefs.str("dandanplay_app_secret").orEmpty()
        }
        launch {
            sources = runCatching { app.call("danmaku.getDanmakuConfig") }.getOrNull().arr()
                .mapNotNull { it.obj() }.filter { !it.bool("official") }
        }
        launch {
            val bw = runCatching { app.call("danmaku.getBlockwords") }.getOrNull().obj()
            words = bw?.strList("words").orEmpty().joinToString("\n")
            userCount = bw?.strList("users").orEmpty().size
        }
    }

    suspend fun saveSources(list: List<JsonObject>) {
        runCatching {
            app.call("danmaku.setDanmakuConfig",
                JsonObject(mapOf("sources" to kotlinx.serialization.json.JsonArray(list))))
        }.onFailure { app.report(it) }
        reload++
    }

    val importXml = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        uri ?: return@rememberLauncherForActivityResult
        scope.launch {
            runCatching {
                val xml = withContext(Dispatchers.IO) {
                    ctx.contentResolver.openInputStream(uri)?.use {
                        val b = readBytesBounded(it, 8 * 1024 * 1024)
                            ?: error("这个文件太大,不像屏蔽表")
                        String(b)
                    }
                } ?: error("读不出这个文件")
                // 合并落库由核心层做 —— 两端各写一份合并逻辑,漏掉去重的那边会越导越长
                val r = app.call("danmaku.importBlocklist", args("xml" to xml)).obj()
                app.toast("导入 ${r.long("total_words") ?: 0} 个词、${r.long("total_users") ?: 0} 个用户",
                    ToastKind.Ok)
                reload++
            }.onFailure { app.report(it) }
        }
    }

    Column {
        DanmakuStyleSection()
        GroupLabel("官方源")
        Panel(Modifier.padding(horizontal = Sp.x16)) {
            val officialOk = official.bool("enabled")
            LpCell(
                "弹弹play 官方源",
                value = if (officialOk) "已就绪" else "未配置",
                sub = if (officialOk)
                    "已接入弹弹play开放弹幕网络（点击编辑 AppId / AppSecret）"
                else
                    "点击填写个人弹弹play AppId 与 AppSecret（仅存本机）",
                onClick = { editOfficialCreds = true },
            )
        }
        GroupLabel("自建源")
        Panel(Modifier.padding(horizontal = Sp.x16)) {
            if (sources.isEmpty()) LpCell("还没有自建源", arrow = false)
            sources.forEachIndexed { i, src ->
                if (i > 0) Hairline()
                SourceRow(
                    name = src.str("name") ?: "(没名字)",
                    url = src.str("api_url") ?: "",
                    canUp = i > 0, canDown = i < sources.lastIndex,
                    onMove = { d -> scope.launch { saveSources(sources.moved(i, i + d)) } },
                    onDelete = {
                        scope.launch { saveSources(sources.filterIndexed { j, _ -> j != i }) }
                    },
                )
            }
        }
        Column(Modifier.padding(Sp.x16)) {
            LpButton("添加源", onClick = { adding = true })
        }
        GroupLabel("屏蔽")
        Panel(Modifier.padding(horizontal = Sp.x16)) {
            LpCell("屏蔽词", value = "${words.split("\n").count { it.isNotBlank() }} 个",
                onClick = { editWords = true })
            Hairline()
            LpCell("屏蔽用户", value = "$userCount 个", sub = "从弹弹play 屏蔽表导入",
                onClick = { importXml.launch(arrayOf("*/*")) })
        }
        Spacer(Modifier.height(Sp.x20))
    }

    if (editOfficialCreds) {
        var idDraft by remember(dandanAppId) { mutableStateOf(dandanAppId) }
        var secDraft by remember(dandanAppSecret) { mutableStateOf(dandanAppSecret) }
        LpDialog({ editOfficialCreds = false }, "弹弹play 官方源凭据") {
            LpField(idDraft, { idDraft = it }, "如 9pp8isas9a", label = "AppId")
            Spacer(Modifier.height(Sp.x10))
            LpField(secDraft, { secDraft = it }, "弹弹play AppSecret（留空关闭官方源）", label = "AppSecret", password = true)
            Spacer(Modifier.height(Sp.x8))
            Dim3("接入弹弹play开放弹幕网络（www.dandanplay.com）。仅保存在本机配置，不随公开安装包分发；全部请求均采用签名验证模式。")
            Spacer(Modifier.height(Sp.x16))
            Row(horizontalArrangement = Arrangement.spacedBy(Sp.x10)) {
                LpButton("清空", {
                    scope.launch {
                        runCatching {
                            app.call(
                                "prefs.setPrefs",
                                args("dandanplay_app_id" to "", "dandanplay_app_secret" to ""),
                            )
                        }.onSuccess {
                            dandanAppId = ""
                            dandanAppSecret = ""
                            editOfficialCreds = false
                            reload++
                            app.toast("已清空自定义弹弹play 官方凭据", ToastKind.Ok)
                        }.onFailure { app.report(it) }
                    }
                }, Modifier.weight(1f), BtnKind.Secondary)
                LpButton("保存", {
                    val id = idDraft.trim()
                    val sec = secDraft.trim()
                    scope.launch {
                        runCatching {
                            app.call(
                                "prefs.setPrefs",
                                args("dandanplay_app_id" to id, "dandanplay_app_secret" to sec),
                            )
                        }.onSuccess {
                            dandanAppId = id
                            dandanAppSecret = sec
                            editOfficialCreds = false
                            reload++
                            val msg = when {
                                id.isEmpty() && sec.isEmpty() -> "已清空自定义弹弹play 官方凭据"
                                id.isNotEmpty() && sec.isNotEmpty() -> "弹弹play 官方凭据已保存并生效"
                                else -> "已保存，请同时填写 AppId 与 AppSecret 以启用官方源"
                            }
                            app.toast(msg, ToastKind.Ok)
                        }.onFailure { app.report(it) }
                    }
                }, Modifier.weight(1f))
            }
        }
    }

    if (adding) AddSourceDialog({ adding = false }) { name, url ->
        scope.launch {
            saveSources(sources + JsonObject(mapOf(
                "id" to JsonPrimitive("u" + System.currentTimeMillis()),
                "name" to JsonPrimitive(name.ifBlank { "自建源" }),
                "api_url" to JsonPrimitive(url.trim()),
            )))
        }
        adding = false
    }

    if (editWords) BlockwordsDialog(words, { editWords = false }) { ws ->
        scope.launch {
            runCatching {
                app.call("danmaku.setBlockwords", JsonObject(mapOf(
                    "words" to kotlinx.serialization.json.JsonArray(ws.map { JsonPrimitive(it) }))))
            }.onSuccess { words = ws.joinToString("\n"); editWords = false }
                .onFailure { app.report(it) }
        }
    }
}

/** 把第 [from] 项挪到第 [to] 位。越界原样返回 —— 箭头到头了不该把表打乱。 */
internal fun <T> List<T>.moved(from: Int, to: Int): List<T> {
    if (from !in indices || to !in indices || from == to) return this
    val out = toMutableList()
    out.add(to, out.removeAt(from))
    return out
}

/** 一条自建源:名字 + 地址 + 上移 / 下移 / 删除。 */
@Composable
private fun SourceRow(
    name: String, url: String, canUp: Boolean, canDown: Boolean,
    onMove: (Int) -> Unit, onDelete: () -> Unit,
) {
    Row(
        Modifier.fillMaxWidth().padding(start = Sp.x16, end = Sp.x6, top = Sp.x6, bottom = Sp.x6),
        verticalAlignment = androidx.compose.ui.Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            Text(name, color = Lp.colors.fg, fontSize = 14.sp, maxLines = 1,
                overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis)
            Dim3(url)
        }
        // 只有一个「向下」的箭头,向上那颗把它转过来 —— 不为一个方向再画一个图标
        if (canUp) Box(Modifier.graphicsLayer { rotationZ = 180f }) {
            LpIconButton(LpIcons.chevD, "上移", size = 18) { onMove(-1) }
        }
        if (canDown) LpIconButton(LpIcons.chevD, "下移", size = 18) { onMove(1) }
        LpIconButton(LpIcons.trash, "删除", size = 18) { onDelete() }
    }
}

/**
 * 加一条源:**只问名字和地址**【用户 2026-09-10】。
 *
 * ★ 鉴权方式不让用户选 —— 他也不知道什么是 pathToken。核心层从地址里推
 *   (setDanmakuConfig 的 DeriveAuth),推错了也比给一个四选一的下拉框强:
 *   那个框选错了同样不报错,只是搜不到。
 */
@Composable
private fun AddSourceDialog(onClose: () -> Unit, onAdd: (String, String) -> Unit) {
    var name by remember { mutableStateOf("") }
    var url by remember { mutableStateOf("") }
    LpDialog(onClose, "添加弹幕源") {
        LpField(name, { name = it }, "弹幕源名字")
        Spacer(Modifier.height(Sp.x10))
        LpField(url, { url = it }, "弹幕源链接")
        Spacer(Modifier.height(Sp.x16))
        Row(horizontalArrangement = Arrangement.spacedBy(Sp.x10)) {
            LpButton("取消", onClose, Modifier.weight(1f), BtnKind.Secondary)
            LpButton("添加", { if (url.isNotBlank()) onAdd(name, url) }, Modifier.weight(1f))
        }
    }
}

/** 屏蔽词编辑。收进弹窗 —— 设置页里摊着一个八行的文本框,整页就只剩它了。 */
@Composable
private fun BlockwordsDialog(init: String, onClose: () -> Unit, onSave: (List<String>) -> Unit) {
    var draft by remember { mutableStateOf(init) }
    LpDialog(onClose, "屏蔽词") {
        LpField(draft, { draft = it }, "一行一个", lines = 8)
        Spacer(Modifier.height(Sp.x16))
        Row(horizontalArrangement = Arrangement.spacedBy(Sp.x10)) {
            LpButton("取消", onClose, Modifier.weight(1f), BtnKind.Secondary)
            LpButton("保存", {
                onSave(draft.split("\n").map { it.trim() }.filter { it.isNotEmpty() }.distinct())
            }, Modifier.weight(1f))
        }
    }
}

@Composable
private fun MpvConfPanel() {
    val app = LocalApp.current
    val ctx = LocalContext.current
    val scope = rememberCoroutineScope()
    var conf by remember { mutableStateOf<JsonObject?>(null) }
    var reload by remember { mutableStateOf(0) }
    LaunchedEffect(reload) {
        conf = runCatching { app.call("player.getMpvConf") }.getOrNull().obj()
    }
    val text = conf.str("text").orEmpty()
    val active = conf.bool("active")

    suspend fun push(body: String) {
        runCatching { app.call("player.setMpvConf", args("text" to body)) }
            .onSuccess { r -> conf = r.obj() }
            .onFailure { app.report(it) }
    }

    val pick = rememberLauncherForActivityResult(
        ActivityResultContracts.OpenDocument()
    ) { uri ->
        if (uri == null) return@rememberLauncherForActivityResult
        scope.launch {
            val body = withContext(Dispatchers.IO) {
                runCatching {
                    ctx.contentResolver.openInputStream(uri)?.use { readBytesBounded(it, 256 shl 10) }
                }.getOrNull()
            }
            // 256KB 封顶:mpv.conf 再长也到不了,到了多半是选错了文件
            if (body == null) {
                app.toast("这个文件读不了,或者根本不是配置文件", ToastKind.Error)
                return@launch
            }
            push(String(body, Charsets.UTF_8))
            app.toast("已导入,下次起播生效", ToastKind.Ok)
        }
    }

    Panel(Modifier.padding(Sp.x16)) {
        LpCell(
            "当前配置",
            sub = if (active) "已导入 · " + text.lineSequence().count() + " 行" else "没有导入过",
            arrow = false,
        )
        Hairline()
        LpCell("导入 mpv.conf", sub = "选一个文本文件;换成新的会整份覆盖",
            onClick = { pick.launch(arrayOf("*/*")) })
        if (active) {
            Hairline()
            LpCell("清除", sub = "删掉配置,回到出厂状态", arrow = false, onClick = {
                scope.launch { push("") }
            })
        }
        Hairline()
        LpCell("只对 mpv 内核有效", sub = "ExoPlayer 走安卓自带解码,不读这份配置;" +
            "改动要退出当前播放再进才生效", arrow = false)
    }
    if (active && text.isNotBlank()) Panel(Modifier.padding(horizontal = Sp.x16)) {
        Text(text.lineSequence().take(20).joinToString("\n"),
            Modifier.padding(Sp.x12), color = Lp.colors.fg2, fontSize = 12.sp)
    }
}

/**
 * 截屏【用户定 2026-09-07】。
 *
 * ★ 这四项都存在 [UiPrefs](本机 SharedPreferences),**不走核心层** ——
 *   截屏整条路(PixelCopy 读回当前帧 → 叠字 → 写相册)都在 Kotlin 这一侧,
 *   核心层没有消费点。往 `prefs.setPrefs` 里塞它们只会得到一个永远不生效的开关,
 *   而那是本仓库最难查的一类 bug(外观页那一条就是这么栽的)。
 * ★ 位置只给四个角,不给自由坐标:一个能拖的水印会被拖到画面正中间。
 */
@Composable
private fun ShotPanel() {
    val ctx = androidx.compose.ui.platform.LocalContext.current
    val p = xyz.linplayer.app.data.UiPrefs
    Panel(Modifier.padding(Sp.x16)) {
        LpCell("截屏保存到", sub = "相册的 Pictures/LinPlayer;安卓 9 及以下落到应用目录",
            arrow = false)
        Hairline()
        LpCell("叠加系统时间", switch = p.shotTime.value,
            onSwitch = { v -> p.setShotFlag(ctx, xyz.linplayer.app.data.UiPrefs.K_SHOT_TIME, v) })
        if (p.shotTime.value) SegRow("时间的位置", CORNER_LABELS, cornerLabel(p.shotTimePos.value),
            { v -> p.setShotPos(ctx, xyz.linplayer.app.data.UiPrefs.K_SHOT_TIME_POS, cornerCode(v)) })
        Hairline()
        LpCell("叠加条目艺术字", sub = "这部片的片名艺术字(Emby 的 Logo 图),没有就不叠",
            switch = p.shotLogo.value,
            onSwitch = { v -> p.setShotFlag(ctx, xyz.linplayer.app.data.UiPrefs.K_SHOT_LOGO, v) })
        if (p.shotLogo.value) SegRow("艺术字的位置", CORNER_LABELS, cornerLabel(p.shotLogoPos.value),
            { v -> p.setShotPos(ctx, xyz.linplayer.app.data.UiPrefs.K_SHOT_LOGO_POS, cornerCode(v)) })
        Hairline()
        LpCell("截长屏按钮", sub = "可滚动的页面右下角出现一颗按钮,按一下把整页拼成长图",
            switch = p.longShot.value, onSwitch = { v -> p.setLongShot(ctx, v) })
    }
}

/**
 * 四个角。**存的是字母码,显示的是中文** —— 存中文的话改一次文案就把用户已有的设置弄丢了。
 *
 * ☠ 两个方向必须**互为反函数**。错开一格的表现是:用户选「右下」,存进去的是别的角,
 *   下次进设置页显示回「左上」—— 而这两个 `when` 各自看都完全正常,一句错都不报。
 *   `LogicTest` 拿这四个标签来回走一遍钉住它。
 */
internal val CORNER_LABELS = listOf("左上", "右上", "左下", "右下")

internal fun cornerLabel(code: String) = when (code) {
    "tr" -> "右上"; "bl" -> "左下"; "br" -> "右下"; else -> "左上"
}

internal fun cornerCode(label: String) = when (label) {
    "右上" -> "tr"; "左下" -> "bl"; "右下" -> "br"; else -> "tl"
}

/**
 * 多线程加载。
 *
 * ★ 它**不是一个全局开关**:核心层存的是一张「对哪几台服务器开」的清单
 *   (`settings.servers`)。所以这里的开关 = 把**当前服务器**放进 / 移出那张表。
 *   原来传的 `enabled` 核心层根本不读 —— 又一个永远不生效的开关。
 * ★ 线程数下限是 **2**:核心层对 <2 或 >4 直接回 `E_INVALID`
 *   (它故意不静默夹紧 —— 夹紧会让用户以为设了 8 生效了)。
 */
@Composable
private fun PrefetchPanel() {
    val app = LocalApp.current
    val scope = rememberCoroutineScope()
    val session by app.session.collectAsStateWithLifecycle()
    var servers by remember { mutableStateOf<List<String>>(emptyList()) }
    var lines by remember { mutableStateOf<List<String>>(emptyList()) }
    var allLines by remember { mutableStateOf<List<JsonObject>>(emptyList()) }
    var threads by remember { mutableStateOf(2.0) }
    var cacheBytes by remember { mutableStateOf(256L shl 20) }
    var preloadOn by remember { mutableStateOf(true) }
    var preloadHeadMB by remember { mutableStateOf(16.0) }
    var pickCache by remember { mutableStateOf(false) }

    suspend fun pushPrefetch(
        newServers: List<String>? = null,
        newLines: List<String>? = null,
        newThreads: Int = threads.toInt(),
        newCacheBytes: Long = cacheBytes,
    ) {
        val m = mutableMapOf<String, kotlinx.serialization.json.JsonElement>(
            "threads" to JsonPrimitive(newThreads),
            "cache_bytes" to JsonPrimitive(newCacheBytes),
        )
        if (newServers != null) {
            m["servers"] = kotlinx.serialization.json.JsonArray(newServers.map { JsonPrimitive(it) })
        }
        if (newLines != null) {
            m["lines"] = kotlinx.serialization.json.JsonArray(newLines.map { JsonPrimitive(it) })
        }
        app.call("prefs.setPrefetchSettings", JsonObject(mapOf("settings" to JsonObject(m))))
    }

    suspend fun pushPreload(enabled: Boolean, headMB: Int) {
        app.call(
            "prefs.setPreloadSettings",
            JsonObject(
                mapOf(
                    "settings" to JsonObject(
                        mapOf(
                            "enabled" to JsonPrimitive(enabled),
                            "head_mb" to JsonPrimitive(headMB),
                        )
                    )
                )
            ),
        )
    }

    LaunchedEffect(Unit) {
        launch {
            val o = runCatching { app.call("prefs.getPrefetchSettings") }.getOrNull().obj()
            servers = o.strList("servers")
            val parsedAll = o?.get("all_lines").arr().mapNotNull { it.obj() }
            allLines = parsedAll
            lines = if (parsedAll.isNotEmpty()) {
                parsedAll.filter { it.bool("enabled") }.mapNotNull { it.str("line_url")?.takeIf { u -> u.isNotBlank() } }
            } else {
                o.strList("lines")
            }
            threads = (o.long("threads") ?: 2L).toDouble()
            cacheBytes = (o.long("cache_bytes") ?: (256L shl 20)).coerceAtLeast(64L shl 20)
        }
        launch {
            val pl = runCatching { app.call("prefs.getPreloadSettings") }.getOrNull().obj()
            if (pl != null) {
                preloadOn = pl.bool("enabled")
                preloadHeadMB = (pl.long("head_mb") ?: 16L).toDouble()
            }
        }
    }

    fun fmtBytes(b: Long): String = if (b >= (1L shl 30)) {
        val gb = b.toDouble() / (1L shl 30).toDouble()
        if (gb == gb.toLong().toDouble()) "${gb.toLong()} GB" else "%.1f GB".format(gb)
    } else {
        "${b shr 20} MB"
    }

    val cur = session?.server
    Column {
        GroupLabel("多线程并发加载")
        Panel(Modifier.padding(horizontal = Sp.x16)) {
            if (allLines.isNotEmpty()) {
                allLines.forEachIndexed { idx, lineObj ->
                    if (idx > 0) Hairline()
                    val lineUrl = lineObj.str("line_url").orEmpty()
                    val display = lineObj.str("display_name").orEmpty().ifBlank { lineUrl }
                    val isActive = lineObj.bool("active")
                    val enabled = lineUrl in lines
                    LpCell(
                        display,
                        sub = if (isActive) "当前活跃线路 · 局域网 NAS 建议关闭，远程弱网开启收益更大" else lineUrl,
                        switch = enabled,
                        onSwitch = { v ->
                            val beforeLines = lines
                            val beforeServers = servers
                            val nextLines = if (v) (lines + lineUrl).distinct() else lines.filterNot { it == lineUrl }
                            lines = nextLines
                            if (!v) {
                                val srv = lineObj.str("server").orEmpty()
                                servers = servers.filterNot { it == srv }
                            }
                            scope.launch {
                                runCatching { pushPrefetch(newLines = nextLines) }
                                    .onFailure { lines = beforeLines; servers = beforeServers; app.report(it) }
                            }
                        },
                    )
                }
            } else {
                val on = cur != null && cur in servers
                LpCell("对这台服务器开启", sub = "开着不一定更快 —— 收益看服务端给不给多连接",
                    switch = on, onSwitch = { v ->
                        val srv = cur ?: return@LpCell
                        val before = servers
                        servers = if (v) servers + srv else servers - srv
                        scope.launch {
                            runCatching { pushPrefetch(newServers = servers) }
                                .onFailure { servers = before; app.report(it) }
                        }
                    })
            }
            Hairline()
            StepperRow("并发连接数", threads, 2.0, 4.0, 1.0, { v ->
                val before = threads
                threads = v
                scope.launch {
                    runCatching { pushPrefetch(newThreads = v.toInt()) }
                        .onFailure { threads = before; app.report(it) }
                }
            }, sub = "只支持 2~4;超出核心层会拒绝并回滚", fmt = { it.toInt().toString() })
            Hairline()
            LpCell(
                "落盘环形缓存上限",
                value = fmtBytes(cacheBytes),
                sub = "支持 64 MB ~ 4 GB，决定播放流缓冲与进度条缩略图缓存体积",
                onClick = { pickCache = true },
            )
        }

        GroupLabel("详情页预加载")
        Panel(Modifier.padding(horizontal = Sp.x16)) {
            LpCell(
                "进入详情页时预热片头",
                sub = "提前缓存前几 MB 媒体头，点播放时更快出画",
                switch = preloadOn,
                onSwitch = { v ->
                    val before = preloadOn
                    preloadOn = v
                    scope.launch {
                        runCatching { pushPreload(v, preloadHeadMB.toInt()) }
                            .onFailure { preloadOn = before; app.report(it) }
                    }
                },
            )
            if (preloadOn) {
                Hairline()
                StepperRow(
                    "预热头部大小",
                    preloadHeadMB,
                    0.0,
                    128.0,
                    8.0,
                    { v ->
                        val before = preloadHeadMB
                        preloadHeadMB = v
                        scope.launch {
                            runCatching { pushPreload(preloadOn, v.toInt()) }
                                .onFailure { preloadHeadMB = before; app.report(it) }
                        }
                    },
                    sub = "0~128 MB，移动端建议 8~32 MB 节省流量",
                    fmt = { "${it.toInt()} MB" },
                )
            }
        }
        Spacer(Modifier.height(Sp.x20))
    }

    if (pickCache) {
        val opts = listOf(64L, 128L, 256L, 512L, 1024L, 2048L, 4096L).map { it shl 20 }
        LpDialog({ pickCache = false }, "环形缓存上限") {
            Column {
                opts.forEach { bytes ->
                    xyz.linplayer.app.ui.components.OptRow(
                        fmtBytes(bytes),
                        selected = cacheBytes == bytes,
                        onClick = {
                            val before = cacheBytes
                            cacheBytes = bytes
                            pickCache = false
                            scope.launch {
                                runCatching { pushPrefetch(newCacheBytes = bytes) }
                                    .onFailure { cacheBytes = before; app.report(it) }
                            }
                        },
                    )
                }
            }
        }
    }
}

@Composable
private fun BlockedPanel() {
    val app = LocalApp.current
    val scope = rememberCoroutineScope()
    var items by remember { mutableStateOf<List<Pair<String, String>>>(emptyList()) }
    var loaded by remember { mutableStateOf(false) }
    var reload by remember { mutableStateOf(0) }
    LaunchedEffect(reload) {
        items = runCatching { app.call("emby.blockedList") }.getOrNull().arr().mapNotNull {
            val o = it.obj() ?: return@mapNotNull null
            (o.str("id") ?: return@mapNotNull null) to (o.str("name") ?: "(没有名字)")
        }
        loaded = true
    }
    if (loaded && items.isEmpty()) EmptyState("没有屏蔽过任何东西", "在封面上长按可以屏蔽一个条目或整个库。")
    else Panel(Modifier.padding(Sp.x16)) {
        items.forEachIndexed { i, (id, name) ->
            if (i > 0) Hairline()
            LpCell(name, value = "解除", arrow = false, onClick = {
                scope.launch {
                    runCatching {
                        app.call("emby.setBlocked",
                            args("id" to id, "name" to name, "blocked" to false))
                    }.onSuccess { reload++ }.onFailure { app.report(it) }
                }
            })
        }
    }
}

@Composable
private fun StoragePanel() {
    val app = LocalApp.current
    val scope = rememberCoroutineScope()
    var paths by remember { mutableStateOf<String?>(null) }
    var size by remember { mutableStateOf<String?>(null) }
    var actorAvatarSrc by remember { mutableStateOf("") }
    var editActorAvatar by remember { mutableStateOf(false) }
    var tmdbApiKey by remember { mutableStateOf("") }
    var mdblistApiKey by remember { mutableStateOf("") }
    var apiScopeMode by remember { mutableStateOf("all") }
    var apiAllowedServers by remember { mutableStateOf<List<String>>(emptyList()) }
    var mediaServers by remember { mutableStateOf<List<Account>>(emptyList()) }
    var editApiKeys by remember { mutableStateOf(false) }
    LaunchedEffect(Unit) {
        // 同一面板里的多个请求**必须并发**:串行 await 会把后端本身的卡放大 N 倍
        launch { paths = runCatching { app.call("system.dataPaths") }.getOrNull().obj().str("root") }
        launch {
            size = runCatching { app.call("system.cacheSize") }.getOrNull().obj()
                .long("bytes")?.let { "%.1f MB".format(it / 1024.0 / 1024.0) }
        }
        launch {
            val prefs = runCatching { app.call("prefs.getPrefs") }.getOrNull().obj()
            actorAvatarSrc = prefs.str("actor_avatar_source").orEmpty()
            tmdbApiKey = prefs.str("tmdb_api_key").orEmpty()
            mdblistApiKey = prefs.str("mdblist_api_key").orEmpty()
            apiScopeMode = if (prefs.str("api_scope_mode") == "selected") "selected" else "all"
            apiAllowedServers = prefs.strList("api_allowed_servers").map { it.trim().trimEnd('/') }.filter { it.isNotEmpty() }
        }
        launch {
            mediaServers = Account.list(runCatching { app.call("account.listAccounts") }.getOrNull())
                .filter {
                    it.plugin == null && it.kind.orEmpty().lowercase().let { k ->
                        k.isEmpty() || k == "emby" || k == "uhd"
                    }
                }
        }
    }
    /* 导出日志。**必须让用户自己挑位置** —— 上一版写进应用私有目录然后弹一句
       「已导出到数据目录」,而那个目录任何文件管理器都进不去:
       用户点了、看见成功提示、然后什么也拿不到。那不是导出,是安慰剂。 */
    val ctx = LocalContext.current
    val save = rememberLauncherForActivityResult(
        ActivityResultContracts.CreateDocument("text/plain")
    ) { uri ->
        if (uri == null) return@rememberLauncherForActivityResult
        scope.launch {
            runCatching {
                val diag = runCatching { app.call("system.exportDiagnostics") }.getOrNull()
                withContext(Dispatchers.IO) {
                    val text = "== 诊断 ==\n" + (diag?.toString() ?: "取不到") + "\n\n" + Logs.dump()
                    ctx.contentResolver.openOutputStream(uri)?.use { it.write(text.toByteArray()) }
                }
            }.onSuccess { app.toast("日志已导出", ToastKind.Ok) }.onFailure { app.report(it) }
        }
    }

    Panel(Modifier.padding(Sp.x16)) {
        // 安卓的数据根是应用私有目录:**展示但不可点开** ——
        // 没有文件管理器能进去,给一个打不开的按钮比不给更糟
        LpCell("数据目录", sub = paths ?: "读取中…", arrow = false)
        Hairline()
        // 这个目录**是**能进去的(Android/data/<包名>/files/logs),所以照实写出来
        LpCell("日志目录", sub = Logs.dirPath.ifEmpty { "未初始化" }, arrow = false)
        Hairline()
        LpCell("导出日志", sub = "选个位置存下来,连 logcat 一起", onClick = {
            save.launch("linplayer-" + System.currentTimeMillis() + ".log")
        })
        Hairline()
        LpCell("缓存占用", value = size ?: "…", arrow = false)
        Hairline()
        LpCell("清理缓存", onClick = {
            scope.launch {
                xyz.linplayer.app.data.MetaCache.clearAll()
                xyz.linplayer.app.data.PageCache.clear()
                runCatching { app.call("system.clearCache") }
                    .onSuccess { app.toast("缓存已清理", ToastKind.Ok); size = "0.0 MB" }
                    .onFailure { app.report(it) }
            }
        })
        Hairline()
        val actorSrcCount = remember(actorAvatarSrc) {
            actorAvatarSrc.split(',', '，', ';', '；', '\n', '\r')
                .map { it.trim().trim('"', '\'') }
                .filter { it.isNotEmpty() }
                .distinct()
                .size
        }
        LpCell(
            "演员头像兜底源",
            value = when (actorSrcCount) {
                0 -> "未配置"
                1 -> "已启用"
                else -> "已配 $actorSrcCount 个源"
            },
            sub = actorAvatarSrc.ifBlank { "支持填多个地址（如局域网 + Tailscale），自动故障切换并本地持久化缓存" },
            onClick = { editActorAvatar = true },
        )
        Hairline()
        val apiConfigured = (if (tmdbApiKey.isNotBlank()) 1 else 0) + (if (mdblistApiKey.isNotBlank()) 1 else 0)
        val scopeBadge = if (apiScopeMode == "selected") "仅 ${apiAllowedServers.size} 台服" else "全部服"
        LpCell(
            "TMDB / MDBList API",
            value = when (apiConfigured) {
                0 -> "未配置"
                1 -> "部分 · $scopeBadge"
                else -> "已配 · $scopeBadge"
            },
            sub = "自填个人 TMDB / MDBList Key，并可指定仅对部分服务器生效（隔离电报服）",
            onClick = { editApiKeys = true },
        )
    }

    if (editApiKeys) {
        var tmdbDraft by remember(tmdbApiKey) { mutableStateOf(tmdbApiKey) }
        var mdbDraft by remember(mdblistApiKey) { mutableStateOf(mdblistApiKey) }
        var modeDraft by remember(apiScopeMode) { mutableStateOf(apiScopeMode) }
        var allowedDraft by remember(apiAllowedServers) { mutableStateOf(apiAllowedServers.toSet()) }
        LpDialog({ editApiKeys = false }, "第三方元数据与评分 API") {
            Column(Modifier.heightIn(max = 520.dp).verticalScroll(rememberScrollState())) {
                LpField(tmdbDraft, { tmdbDraft = it }, "TMDB v3 API Key（留空关闭）", label = "TMDB API Key", password = true)
                Spacer(Modifier.height(Sp.x10))
                LpField(mdbDraft, { mdbDraft = it }, "MDBList API Key（留空关闭）", label = "MDBList API Key", password = true)
                Spacer(Modifier.height(Sp.x12))
                Dim2("API 生效服务器范围", Modifier.padding(bottom = Sp.x6))
                Row(horizontalArrangement = Arrangement.spacedBy(Sp.x8)) {
                    ToneChip("全部服务器", on = modeDraft != "selected") { modeDraft = "all" }
                    ToneChip("仅选中服务器", on = modeDraft == "selected") { modeDraft = "selected" }
                }
                Spacer(Modifier.height(Sp.x8))
                if (modeDraft == "selected") {
                    if (mediaServers.isEmpty()) {
                        Dim3("尚未添加 Emby / 极影视媒体服务器。")
                    } else {
                        Panel {
                            mediaServers.forEachIndexed { idx, srv ->
                                val key = srv.server.trim().trimEnd('/')
                                val on = key in allowedDraft
                                if (idx > 0) Hairline()
                                LpCell(
                                    label = if (srv.isActive) "${srv.name} · 当前" else srv.name,
                                    sub = if (on) "已允许自动调用 TMDB / MDBList" else "已屏蔽外部 API 调用（零请求）",
                                    switch = on,
                                    onSwitch = { checked ->
                                        allowedDraft = if (checked) allowedDraft + key else allowedDraft - key
                                    },
                                )
                            }
                        }
                    }
                    Spacer(Modifier.height(Sp.x8))
                }
                Dim3("仅保存在本机配置中，不随公开安装包分发。开启「仅选中服务器」后，未勾选及新接入的电报服不会产生 TMDB / MDBList 自动调用。")
            }
            Spacer(Modifier.height(Sp.x16))
            Row(horizontalArrangement = Arrangement.spacedBy(Sp.x10)) {
                LpButton("清空密钥", {
                    tmdbDraft = ""
                    mdbDraft = ""
                }, Modifier.weight(1f), BtnKind.Secondary)
                LpButton("保存", {
                    val t = tmdbDraft.trim()
                    val m = mdbDraft.trim()
                    val mode = if (modeDraft == "selected") "selected" else "all"
                    val list = allowedDraft.toList()
                    scope.launch {
                        runCatching {
                            app.call(
                                "prefs.setPrefs",
                                args(
                                    "tmdb_api_key" to t,
                                    "mdblist_api_key" to m,
                                    "api_scope_mode" to mode,
                                    "api_allowed_servers" to jsonArrayOf(list),
                                ),
                            )
                        }.onSuccess {
                            tmdbApiKey = t
                            mdblistApiKey = m
                            apiScopeMode = mode
                            apiAllowedServers = list
                            editApiKeys = false
                            xyz.linplayer.app.ui.components.clearExternalRatingsCache()
                            xyz.linplayer.app.data.MetaCache.clearAll()
                            app.toast("API 配置已保存并生效", ToastKind.Ok)
                        }.onFailure { app.report(it) }
                    }
                }, Modifier.weight(1f))
            }
        }
    }

    if (editActorAvatar) {
        var draft by remember(actorAvatarSrc) { mutableStateOf(actorAvatarSrc) }
        LpDialog({ editActorAvatar = false }, "演员头像兜底源") {
            LpField(draft, { draft = it }, "多个地址用逗号分隔，如 http://192.168.1.10:8099, http://100.x.y.z:8099")
            Spacer(Modifier.height(Sp.x8))
            Dim3("按顺序优先尝试（建议局域网在前、Tailscale 在后）；断网源自动冷却 60 秒秒切备用源，头像落盘持久化并跨线路复用。")
            Spacer(Modifier.height(Sp.x16))
            Row(horizontalArrangement = Arrangement.spacedBy(Sp.x10)) {
                LpButton("清空", {
                    draft = ""
                }, Modifier.weight(1f), BtnKind.Secondary)
                LpButton("保存", {
                    val trimmed = draft.trim()
                    scope.launch {
                        runCatching { app.call("prefs.setPrefs", args("actor_avatar_source" to trimmed)) }
                            .onSuccess {
                                actorAvatarSrc = trimmed
                                editActorAvatar = false
                                xyz.linplayer.app.data.MetaCache.clearAll()
                                app.toast(
                                    if (trimmed.isEmpty()) "已关闭演员头像兜底源" else "演员头像兜底源已保存",
                                    ToastKind.Ok,
                                )
                            }
                            .onFailure { app.report(it) }
                    }
                }, Modifier.weight(1f))
            }
        }
    }
}

/**
 * 应用内一条龙更新:查 → 下 → 交给系统装包器。
 *
 * ☠ 原先这里**两处都是坏的**:`system.checkUpdate` 的版本号在 `update` 子对象里,
 * 直接 `.str("version")` 永远取到 null,于是不管有没有新版都显示「已是最新」;
 * 而核心层挑资产用的关键词在安卓上是 `linux`,APK 名里没有,**永远挑不出包**。
 * 两个都不报错 —— 这就是用户说的「检查更新也没啥用」。
 */
/** 更新说明最多占这么高。再长弹窗就比屏幕还高,底下两颗键点不到。 */
private val UpdateNotesMaxHeight = 320.dp

@Composable
private fun AboutPanel() {
    val app = LocalApp.current
    val scope = rememberCoroutineScope()
    val caps by app.caps.collectAsStateWithLifecycle()
    var newest by remember { mutableStateOf<JsonObject?>(null) }
    var checked by remember { mutableStateOf(false) }
    // 点一下直接开下载是不对的:手机上多半是流量,而且用户没看见这一版改了什么
    var offer by remember { mutableStateOf<JsonObject?>(null) }

    LaunchedEffect(Unit) {
        val r = runCatching { app.call("system.checkUpdate") }.getOrNull().obj()
        checked = true
        newest = if (r.bool("has_update")) r?.get("update").obj() else null
    }

    Column {
        Panel(Modifier.padding(Sp.x16)) {
            LpCell("版本", value = caps.version, arrow = false)
            Hairline()
            LpCell(
                "检查更新",
                value = newest.str("version")?.let { "有新版 $it" } ?: if (checked) "已是最新" else "…",
                sub = newest?.let { "点一下就下载并安装" },
                onClick = {
                    scope.launch {
                        val res = runCatching { app.call("system.checkUpdate") }
                        checked = true
                        res.onFailure { app.report(it) }
                            .onSuccess { raw ->
                                val r = raw.obj()
                                val u = if (r.bool("has_update")) r?.get("update").obj() else null
                                newest = u
                                if (u == null) app.toast("已经是最新版本(${caps.version})") else offer = u
                            }
                    }
                },
            )
        }
        GroupLabel("开源协议与致谢")
        Panel(Modifier.padding(horizontal = Sp.x16)) {
            LpCell(
                "弹幕服务",
                value = "弹弹play",
                sub = "接入弹弹play开放弹幕网络（www.dandanplay.com）",
                arrow = false,
            )
            Hairline()
            LpCell(
                "实时补帧致谢",
                sub = "mpv-fxfg (xlocalmanx) · Frayxel-Frame-Generation (shiquc)",
                arrow = false,
            )
            Hairline()
            LpCell(
                "开源协议",
                value = "GNU AGPL-3.0",
                sub = "衍生自 LinPlayer · 零遥测隐私纯粹",
                arrow = false,
            )
        }
        Spacer(Modifier.height(Sp.x20))
    }

    UpdateFlow(offer) { offer = null }
}

/**
 * 有新版之后的两个弹窗:先给说明让人决定,再给进度。
 *
 * ★ 抽成顶层有两个各自成立的理由:两个入口(关于页手动查、启动自动查)各写一份的话,
 *   自动查那份迟早掉队 —— 而它恰恰是用户最少点到、最不容易发现坏掉的那条路;
 *   另一个是字段名门禁按「调用点往下 30 行」判响应字段,挤在 AboutPanel 里
 *   它会把进度条那几行算到 `system.checkUpdate` 头上,报一片假红。
 * ★ 下载跑在 [AppState.bg] 上,不是 `rememberCoroutineScope()`:后者随页面一起死,
 *   用户退出设置页就再也等不到那句「跳到系统安装界面」。
 */
@Composable
internal fun UpdateFlow(u: JsonObject?, onClose: () -> Unit) {
    if (u == null) return
    val app = LocalApp.current
    val ctx = LocalContext.current
    // 按 u 记忆:换了个新版本这两格要从头开始,否则上一次的进度会串到这一次
    var prog by remember(u) { mutableStateOf<JsonObject?>(null) }
    var downloading by remember(u) { mutableStateOf(false) }

    /* 更新说明在这儿是**第一次**被显示出来 —— 之前安卓端从头到尾没有任何地方
       读过 notes,点一下就开始下。说明本身也刚从「每次都一样的下载指引」换成
       这一版真实的提交清单(scripts/release-notes.sh)。 */
    if (!downloading) {
        val mb = (u.long("asset_size") ?: 0L) / 1048576.0
        LpDialog(onClose, "新版本 " + (u.str("version") ?: "")) {
            Column(
                Modifier
                    .heightIn(max = UpdateNotesMaxHeight)
                    .verticalScroll(rememberScrollState()),
            ) { Dim2(u.str("notes")?.takeIf { it.isNotBlank() } ?: "这一版没有更新说明。") }
            Spacer(Modifier.height(Sp.x12))
            Dim2(if (mb > 0) "安装包 %.1f MB,下完会跳到系统安装界面。".format(mb)
                 else "下完会跳到系统安装界面。")
            Spacer(Modifier.height(Sp.x16))
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) {
                LpButton("取消", onClose)
                Spacer(Modifier.width(Sp.x10))
                LpButton("下载并安装", {
                    downloading = true
                    app.bg.launch { runUpdate(app, ctx) { prog = it }; onClose() }
                })
            }
        }
        return
    }

    val got = prog.long("downloaded") ?: 0L
    val total = prog.long("total") ?: 0L
    LpDialog({ }, "正在更新") {
        if (total > 0) LinearProgressIndicator(
            progress = { (got.toFloat() / total).coerceIn(0f, 1f) },
            modifier = Modifier.fillMaxWidth(),
        ) else LinearProgressIndicator(Modifier.fillMaxWidth())
        Spacer(Modifier.height(Sp.x12))
        Dim2(if (total > 0) "%.1f MB / %.1f MB".format(got / 1048576.0, total / 1048576.0)
             else "%.1f MB".format(got / 1048576.0))
        Spacer(Modifier.height(Sp.x16))
        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) {
            // 只发取消,不在这儿关窗:核心层把档位改成 idle 之后,轮询那一头会自己
            // 收尾并调 onClose。抢先关窗的话,关掉的是一个还在下载的任务
            LpButton("取消", { app.bg.launch { runCatching { app.call("system.cancelUpdate") } } })
        }
    }
}

/**
 * 下载 → 轮询进度 → 交给系统装包器。
 *
 * 抽成顶层函数不只是为了短:字段名门禁按「调用点往下 30 行」判响应字段,
 * 挤在 Composable 里的话它会把下面画进度条那几行也算进这条命令的读取范围。
 * 轮询而不订阅事件,和下载管理器同一个口径 —— 一个活跃任务不值得开一条事件流。
 */


// ---------------------------------------------------------------- 更新

/**
 * 更新渠道:**存字母码,显示中文**。
 *
 * 线上值是 `prerelease` 不是 `preview` —— 写错的那一版核心层会顶回
 * 「未知的更新渠道」,渠道从来就切不过去。两个方向必须互为反函数,
 * 错开一格的表现是「选了预览版,回来还显示正式版」而一句错都不报。
 */
internal val CHANNEL_LABELS = listOf("正式版", "预览版")

internal fun channelLabel(code: String) = if (code == "prerelease") "预览版" else "正式版"

internal fun channelCode(label: String) = if (label == "预览版") "prerelease" else "stable"

/** chip 上只放主机名 —— 一整条 `https://…` 在手机上会把这一排撑出屏幕。 */
internal fun proxyLabel(url: String) =
    url.substringAfter("://").trimEnd('/').ifEmpty { "直连" }

/**
 * 更新设置。
 *
 * ☠ 这三项此前**只有桌面端有**:安卓能查能下能装,但渠道、自动检查、GitHub 代理
 *   一个都改不了 —— 也就是安卓用户只能走正式版直连 GitHub,而直连 GitHub
 *   恰恰是这条链路在国内最常断的一段。核心层的命令从落地那天起就在,没人接。
 */
@Composable
private fun UpdatePanel() {
    val app = LocalApp.current
    val scope = rememberCoroutineScope()
    var channel by remember { mutableStateOf("stable") }
    var auto by remember { mutableStateOf(false) }
    var proxy by remember { mutableStateOf("") }
    var proxies by remember { mutableStateOf<List<String>>(emptyList()) }
    var version by remember { mutableStateOf("") }
    var editing by remember { mutableStateOf(false) }

    LaunchedEffect(Unit) {
        val o = runCatching { app.call("prefs.getUpdateSettings") }.getOrNull().obj()
        channel = o.str("channel") ?: "stable"
        auto = o.bool("auto_check")
        proxy = o.str("proxy") ?: ""
        proxies = o.strList("proxies")
        version = o.str("current_version") ?: ""
    }

    /** 改完即生效。**失败必须回滚** —— 不回滚的话界面显示的是一个没落盘的值。 */
    fun push(ch: String, on: Boolean, px: String) {
        val undo = Triple(channel, auto, proxy)
        channel = ch; auto = on; proxy = px
        scope.launch {
            runCatching {
                app.call("prefs.setUpdateSettings",
                    args("channel" to ch, "auto_check" to on, "proxy" to px))
            }.onFailure {
                channel = undo.first; auto = undo.second; proxy = undo.third
                app.report(it)
            }
        }
    }

    Panel(Modifier.padding(Sp.x16)) {
        SegRow("更新渠道", CHANNEL_LABELS, channelLabel(channel),
            { v -> push(channelCode(v), auto, proxy) },
            sub = "预览版一天可能出好几个构建")
        Hairline()
        LpCell("启动时自动检查更新", sub = "默认关着 —— 这是个会自己联网的行为",
            switch = auto, onSwitch = { v -> push(channel, v, proxy) })
        Hairline()
        LpCell("GitHub 代理", value = proxyLabel(proxy),
            sub = "GitHub 连不上时填一个,查版本和下载都走它",
            onClick = { editing = true })
        Hairline()
        LpCell("当前版本", value = version.ifEmpty { "…" }, arrow = false)
    }

    if (editing) ProxyDialog(proxy, proxies, { editing = false }) { px ->
        editing = false
        push(channel, auto, px)
    }
}

/**
 * 代理编辑。
 *
 * ★ 输入框 + 几颗快填,不是一个下拉:用户点名要「支持用户自定义」,而这类公共代理
 *   今天能用明天就 404 —— 只给下拉等于把人锁死在坏掉的那几个上。
 * ★ 档位表来自核心层,这儿不抄一份:抄的下场是改一处漏一处,漏掉的那端不报错。
 */
@Composable
private fun ProxyDialog(
    init: String,
    picks: List<String>,
    onClose: () -> Unit,
    onSave: (String) -> Unit,
) {
    var draft by remember { mutableStateOf(init) }
    LpDialog(onClose, "GitHub 代理") {
        LpField(draft, { draft = it }, "留空 = 直连 GitHub")
        Spacer(Modifier.height(Sp.x10))
        Row(
            Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()),
            horizontalArrangement = Arrangement.spacedBy(Sp.x6),
        ) {
            ToneChip("直连", on = draft.isBlank()) { draft = "" }
            picks.forEach { u ->
                ToneChip(proxyLabel(u), on = draft.trimEnd('/') == u.trimEnd('/')) { draft = u }
            }
        }
        Spacer(Modifier.height(Sp.x16))
        Row(horizontalArrangement = Arrangement.spacedBy(Sp.x10)) {
            LpButton("取消", onClose, Modifier.weight(1f), BtnKind.Secondary)
            LpButton("保存", { onSave(draft.trim()) }, Modifier.weight(1f))
        }
    }
}

/**
 * 「启动时自动检查更新」真正生效的地方。
 *
 * ☠ 这个偏好在安卓端**从来没有任何人读过** —— 界面上根本没有它,
 *   核心层存着一个谁都改不了、改了也没人看的值。桌面端六秒后查一次,
 *   安卓端此前一次都不查。
 * ★ 延后 6 秒:首屏那几条请求才是用户在等的,更新检查排在它们后面。
 */


// ---------------------------------------------------------------- Trakt / Bangumi 账号

/**
 * 连 Trakt / Bangumi 账号。**只管「连上」** —— 记进度、标看完、管收藏都在
 * 「Trakt / Bangumi 同步」插件里。
 *
 * token 不交给插件:插件经 `sync.traktRequest` / `sync.bangumiRequest` 代发。
 * 少了这一页,插件里那句「到设置里的账号页连一次」就指向一个不存在的地方。
 */
@Composable
private fun SyncAccountsPanel() {
    val app = LocalApp.current
    val scope = rememberCoroutineScope()
    // null = 还没问到。画成「未连接」的话每次进页都闪一下
    var trakt by remember { mutableStateOf<JsonObject?>(null) }
    var bangumi by remember { mutableStateOf<JsonObject?>(null) }
    var loaded by remember { mutableStateOf(false) }
    var reload by remember { mutableStateOf(0) }
    var device by remember { mutableStateOf<JsonObject?>(null) }
    var bgmUrl by remember { mutableStateOf("") }
    var bgmToken by remember { mutableStateOf("") }

    LaunchedEffect(reload) {
        loaded = false
        // 并发请求全部回来后再置 loaded=true，避免先闪一帧「未连接」
        kotlinx.coroutines.coroutineScope {
            launch { trakt = runCatching { app.call("sync.traktAccount") }.getOrNull().obj() }
            launch { bangumi = runCatching { app.call("sync.bangumiAccount") }.getOrNull().obj() }
            launch {
                bgmUrl = runCatching { app.call("sync.bangumiAuthorizeUrl") }.getOrNull().let {
                    (it as? JsonPrimitive)?.content ?: it.obj().str("url")
                } ?: ""
            }
        }
        loaded = true
    }

    // Trakt 设备码轮询:间隔听服务端的 interval,自己拍更短会被限流
    // ——表现是「码是对的但一直连不上」
    LaunchedEffect(device) {
        val d = device ?: return@LaunchedEffect
        var interval = (d.long("interval") ?: 5L) * 1000
        while (true) {
            delay(interval)
            val r = runCatching {
                app.call("sync.traktPoll", args("device_code" to (d.str("device_code") ?: "")))
            }.getOrNull().obj()
            when (r.str("state")) {
                "pending" -> Unit
                "slowDown" -> interval += 5000
                "authorized" -> { device = null; reload++; app.toast("Trakt 已连接", ToastKind.Ok); return@LaunchedEffect }
                "expired" -> { device = null; app.toast("设备码过期了,再点一次连接", ToastKind.Error); return@LaunchedEffect }
                "denied" -> { device = null; app.toast("在手机上被拒绝了", ToastKind.Error); return@LaunchedEffect }
                else -> { device = null; app.toast("Trakt 连接失败", ToastKind.Error); return@LaunchedEffect }
            }
        }
    }

    Column(Modifier.padding(Sp.x16)) {
        Dim3("连上之后,装了「Trakt / Bangumi 同步」插件就会自动记录观看进度。" +
            "只连账号不装插件也行 —— 追剧日历用的是同一个账号。")
        Spacer(Modifier.height(Sp.x12))
        Panel {
            val tr = trakt
            if (!loaded) LpCell("Trakt", value = "查询中…", arrow = false)
            else if (tr != null && tr.isNotEmpty()) {
                LpCell("Trakt", value = tr.str("username") ?: "已连接", arrow = false)
                Hairline()
                LpCell("断开 Trakt", arrow = false, onClick = {
                    scope.launch {
                        runCatching { app.call("sync.traktLogout") }
                            .onSuccess { reload++ }.onFailure { app.report(it) }
                    }
                })
            } else {
                LpCell("连接 Trakt", sub = "出一个码,在浏览器里输", onClick = {
                    scope.launch {
                        runCatching { app.call("sync.traktDeviceCode") }
                            .onSuccess { device = it.obj() }.onFailure { app.report(it) }
                    }
                })
                device?.let { d ->
                    Hairline()
                    Column(Modifier.padding(Sp.x16)) {
                        Dim2("打开 ${d.str("verification_url") ?: ""}")
                        Spacer(Modifier.height(Sp.x6))
                        Text((d.str("user_code") ?: ""), color = Lp.colors.acc, fontSize = 22.sp)
                    }
                }
            }
        }
        Spacer(Modifier.height(Sp.x12))
        Panel {
            val bg = bangumi
            if (!loaded) LpCell("Bangumi", value = "查询中…", arrow = false)
            else if (bg != null && bg.isNotEmpty()) {
                LpCell("Bangumi", value = bg.str("username") ?: "已连接", arrow = false)
                Hairline()
                LpCell("断开 Bangumi", arrow = false, onClick = {
                    scope.launch {
                        runCatching { app.call("sync.bangumiLogout") }
                            .onSuccess { reload++ }.onFailure { app.report(it) }
                    }
                })
            } else {
                Column(Modifier.padding(Sp.x16)) {
                    // 授权链接常驻显示,不用 toast:几十上百字符,3 秒没了抄不完
                    if (bgmUrl.isNotBlank()) Dim3("打开 $bgmUrl 授权,把拿到的 Access Token 粘到下面。")
                    Spacer(Modifier.height(Sp.x10))
                    LpField(bgmToken, { bgmToken = it }, "Access Token")
                    Spacer(Modifier.height(Sp.x10))
                    LpButton("连接 Bangumi", {
                        val tok = bgmToken.trim()
                        if (tok.isBlank()) return@LpButton
                        scope.launch {
                            runCatching { app.call("sync.bangumiLoginToken", args("token" to tok)) }
                                .onSuccess { bgmToken = ""; reload++; app.toast("Bangumi 已连接", ToastKind.Ok) }
                                .onFailure { app.report(it) }
                        }
                    })
                }
            }
        }
    }
}

/** 第三方元数据与专业评分 API Key + 生效服务器白名单独立设置页。 */
@Composable
private fun ApiKeysPanel() {
    val app = LocalApp.current
    val scope = rememberCoroutineScope()
    var tmdbDraft by remember { mutableStateOf("") }
    var mdbDraft by remember { mutableStateOf("") }
    var dandanIdDraft by remember { mutableStateOf("") }
    var dandanSecDraft by remember { mutableStateOf("") }
    var scopeMode by remember { mutableStateOf("all") }
    var allowedServers by remember { mutableStateOf<Set<String>>(emptySet()) }
    var mediaServers by remember { mutableStateOf<List<Account>>(emptyList()) }
    var loaded by remember { mutableStateOf(false) }

    LaunchedEffect(Unit) {
        launch {
            val prefs = runCatching { app.call("prefs.getPrefs") }.getOrNull().obj()
            tmdbDraft = prefs.str("tmdb_api_key").orEmpty()
            mdbDraft = prefs.str("mdblist_api_key").orEmpty()
            dandanIdDraft = prefs.str("dandanplay_app_id").orEmpty()
            dandanSecDraft = prefs.str("dandanplay_app_secret").orEmpty()
            scopeMode = if (prefs.str("api_scope_mode") == "selected") "selected" else "all"
            allowedServers = prefs.strList("api_allowed_servers")
                .map { it.trim().trimEnd('/') }
                .filter { it.isNotEmpty() }
                .toSet()
            loaded = true
        }
        launch {
            mediaServers = Account.list(runCatching { app.call("account.listAccounts") }.getOrNull())
                .filter {
                    it.plugin == null && it.kind.orEmpty().lowercase().let { k ->
                        k.isEmpty() || k == "emby" || k == "uhd"
                    }
                }
        }
    }

    fun persistScope(nextMode: String, nextAllowed: Set<String>, toastMsg: String? = null) {
        scopeMode = nextMode
        allowedServers = nextAllowed
        scope.launch {
            runCatching {
                app.call(
                    "prefs.setPrefs",
                    args(
                        "api_scope_mode" to nextMode,
                        "api_allowed_servers" to jsonArrayOf(nextAllowed.toList()),
                    ),
                )
            }.onSuccess {
                xyz.linplayer.app.ui.components.clearExternalRatingsCache()
                xyz.linplayer.app.data.MetaCache.clearAll()
                if (!toastMsg.isNullOrBlank()) app.toast(toastMsg, ToastKind.Ok)
            }.onFailure { app.report(it) }
        }
    }

    Column(Modifier.padding(Sp.x16)) {
        GroupLabel("API 密钥配置")
        Panel {
            Column(Modifier.padding(Sp.x16)) {
                LpField(tmdbDraft, { tmdbDraft = it }, "TMDB v3 API Key（留空关闭）", label = "TMDB API Key", password = true)
                Spacer(Modifier.height(Sp.x10))
                LpField(mdbDraft, { mdbDraft = it }, "MDBList API Key（留空关闭）", label = "MDBList API Key", password = true)
                Spacer(Modifier.height(Sp.x10))
                Dim3("仅保存在本机配置中，不随公开安装包分发。TMDB 用于缺名分集补全与影视排行榜；MDBList 用于 IMDb / Trakt / 烂番茄 / 爆米花 / TMDB / MAL 多源专业评分。")
                Spacer(Modifier.height(Sp.x16))
                Row(horizontalArrangement = Arrangement.spacedBy(Sp.x10)) {
                    LpButton("清空密钥", {
                        tmdbDraft = ""
                        mdbDraft = ""
                        scope.launch {
                            runCatching {
                                app.call("prefs.setPrefs", args("tmdb_api_key" to "", "mdblist_api_key" to ""))
                            }.onSuccess {
                                xyz.linplayer.app.ui.components.clearExternalRatingsCache()
                                xyz.linplayer.app.data.MetaCache.clearAll()
                                app.toast("已清空自定义 API Key", ToastKind.Ok)
                            }.onFailure { app.report(it) }
                        }
                    }, Modifier.weight(1f), BtnKind.Secondary)
                    LpButton("保存密钥", {
                        val t = tmdbDraft.trim()
                        val m = mdbDraft.trim()
                        scope.launch {
                            runCatching {
                                app.call("prefs.setPrefs", args("tmdb_api_key" to t, "mdblist_api_key" to m))
                            }.onSuccess {
                                tmdbDraft = t
                                mdbDraft = m
                                xyz.linplayer.app.ui.components.clearExternalRatingsCache()
                                xyz.linplayer.app.data.MetaCache.clearAll()
                                app.toast("API Key 已保存并生效", ToastKind.Ok)
                            }.onFailure { app.report(it) }
                        }
                    }, Modifier.weight(1f))
                }
            }
        }

        GroupLabel("API 生效服务器范围")
        Panel {
            Column(Modifier.padding(Sp.x16)) {
                Row(horizontalArrangement = Arrangement.spacedBy(Sp.x8)) {
                    ToneChip("全部服务器", on = scopeMode != "selected") {
                        persistScope("all", allowedServers, "外部 API 已对全部媒体服务器生效")
                    }
                    ToneChip("仅选中服务器", on = scopeMode == "selected") {
                        persistScope("selected", allowedServers, "已切换为白名单模式，请勾选允许调用 API 的服务器")
                    }
                }
                Spacer(Modifier.height(Sp.x8))
                Dim3(
                    if (scopeMode == "selected")
                        "仅对下方勾选的媒体服务器自动发起 TMDB 分集补全与 MDBList 多源评分请求；未勾选及新接入的电报服将严格零请求。"
                    else
                        "当前对全部媒体服务器生效；若接入电报服等大型共享服务器，建议切换为「仅选中服务器」避免消耗个人 API 配额。"
                )
            }
            if (scopeMode == "selected") {
                Hairline()
                if (!loaded) {
                    LpCell("正在读取服务器列表…", arrow = false)
                } else if (mediaServers.isEmpty()) {
                    LpCell("尚未添加 Emby / 极影视媒体服务器", arrow = false)
                } else {
                    mediaServers.forEachIndexed { idx, srv ->
                        val key = srv.server.trim().trimEnd('/')
                        val enabled = key in allowedServers
                        if (idx > 0) Hairline()
                        LpCell(
                            label = if (srv.isActive) "${srv.name} · 当前使用" else srv.name,
                            sub = if (enabled) "已允许自动调用 TMDB / MDBList API" else "已屏蔽外部 API 调用（零请求）",
                            switch = enabled,
                            onSwitch = { checked ->
                                val next = if (checked) allowedServers + key else allowedServers - key
                                persistScope("selected", next)
                            },
                        )
                    }
                }
            }
        }

        GroupLabel("弹弹play 开放弹幕网络")
        Panel {
            Column(Modifier.padding(Sp.x16)) {
                LpField(dandanIdDraft, { dandanIdDraft = it }, "如 9pp8isas9a", label = "弹弹play AppId")
                Spacer(Modifier.height(Sp.x10))
                LpField(dandanSecDraft, { dandanSecDraft = it }, "弹弹play AppSecret（留空关闭官方源）", label = "弹弹play AppSecret", password = true)
                Spacer(Modifier.height(Sp.x10))
                Dim3("仅保存在本机配置，不随公开安装包分发；填入后即可在「弹幕」中直接启用弹弹play 官方弹幕源（签名验证模式）。")
                Spacer(Modifier.height(Sp.x16))
                Row(horizontalArrangement = Arrangement.spacedBy(Sp.x10)) {
                    LpButton("清空凭据", {
                        dandanIdDraft = ""
                        dandanSecDraft = ""
                        scope.launch {
                            runCatching {
                                app.call("prefs.setPrefs", args("dandanplay_app_id" to "", "dandanplay_app_secret" to ""))
                            }.onSuccess {
                                app.toast("已清空自定义弹弹play 官方凭据", ToastKind.Ok)
                            }.onFailure { app.report(it) }
                        }
                    }, Modifier.weight(1f), BtnKind.Secondary)
                    LpButton("保存凭据", {
                        val id = dandanIdDraft.trim()
                        val sec = dandanSecDraft.trim()
                        scope.launch {
                            runCatching {
                                app.call("prefs.setPrefs", args("dandanplay_app_id" to id, "dandanplay_app_secret" to sec))
                            }.onSuccess {
                                dandanIdDraft = id
                                dandanSecDraft = sec
                                val msg = when {
                                    id.isEmpty() && sec.isEmpty() -> "已清空自定义弹弹play 官方凭据"
                                    id.isNotEmpty() && sec.isNotEmpty() -> "弹弹play 官方凭据已保存并生效"
                                    else -> "已保存，请同时填写 AppId 与 AppSecret 以启用官方源"
                                }
                                app.toast(msg, ToastKind.Ok)
                            }.onFailure { app.report(it) }
                        }
                    }, Modifier.weight(1f))
                }
            }
        }
        Spacer(Modifier.height(Sp.x20))
    }
}

/** 有界读取流字节，超过 [maxBytes] 立即中止返回 null，避免误选大文件在校验前 OOM。 */
private fun readBytesBounded(input: java.io.InputStream, maxBytes: Int): ByteArray? {
    val out = java.io.ByteArrayOutputStream()
    val buf = ByteArray(16384)
    var total = 0
    while (true) {
        val n = input.read(buf)
        if (n <= 0) break
        total += n
        if (total > maxBytes) return null
        out.write(buf, 0, n)
    }
    return out.toByteArray()
}
