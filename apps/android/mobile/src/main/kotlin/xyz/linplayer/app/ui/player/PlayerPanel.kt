package xyz.linplayer.app.ui.player

import android.content.res.Configuration
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.displayCutout
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.launch
import xyz.linplayer.app.data.Item
import xyz.linplayer.app.data.LocalApp
import xyz.linplayer.app.data.ToastKind
import xyz.linplayer.app.data.arr
import xyz.linplayer.app.data.bool
import xyz.linplayer.app.data.boolOrNull
import xyz.linplayer.app.data.cachedBlock
import xyz.linplayer.app.data.dbl
import xyz.linplayer.app.data.fetchSeasonEpisodesCached
import xyz.linplayer.app.data.obj
import xyz.linplayer.app.data.str
import xyz.linplayer.app.ui.components.Dim3
import xyz.linplayer.app.ui.components.pressable
import xyz.linplayer.app.ui.pages.args
import xyz.linplayer.app.ui.theme.LpDarkOverlay
import xyz.linplayer.app.ui.theme.LpIcons

private val VidHubGreen = Color(0xFF30D158)
private val DrawerBg = Color(0xEC0A0C10)
private val DrawerDivider = Color.White.copy(alpha = 0.12f)
private val DrawerPillBg = Color(0xFF2C2F36)

/**
 * VidHub 风格通高右侧半透明抽屉菜单：
 * - 设置类入口统一收纳为顶部「视频 / 音频 / 字幕 / 弹幕」四大分页，1 次点击横向直达，不再套娃小卡片；
 * - 选集（含长番 25 集分段跳转 + 自动定位当前集）与倍速采用同款通高右侧抽屉，整页始终处于同一视觉层级。
 */
@Composable
fun PlayerPanel(
    kind: String,
    itemId: String,
    exo: androidx.media3.exoplayer.ExoPlayer? = null,
    fit: VideoFit = VideoFit.Source,
    positionProvider: () -> Double = { 0.0 },
    duration: Double = 0.0,
    speed: Double = 1.0,
    episodes: List<Item> = emptyList(),
    activeVersionId: String? = null,
    externalVersions: List<Triple<String, String?, String>>? = null,
    pluginPanel: xyz.linplayer.app.ui.plugin.PlayerSurfaceInfo? = null,
    pluginPanels: List<xyz.linplayer.app.ui.plugin.PlayerSurfaceInfo> = emptyList(),
    onOpen: (String) -> Unit = {},
    onFit: (VideoFit) -> Unit = {},
    onSpeed: (Double) -> Unit = {},
    onPickEpisode: (Item) -> Unit = {},
    onPickVersion: (String) -> Unit = {},
    onSubOffChange: (Boolean) -> Unit = {},
    onSearch: () -> Unit = {},
    onSkipChanged: () -> Unit = {},
    showStats: Boolean = false,
    onToggleStats: () -> Unit = {},
    sleepTimerMode: String = "off",
    onSleepTimerMode: (String) -> Unit = {},
    onInterpChanged: () -> Unit = {},
    onClose: () -> Unit,
) {
    val app = LocalApp.current
    val scope = rememberCoroutineScope()
    val cfg = LocalConfiguration.current
    val portrait = cfg.orientation == Configuration.ORIENTATION_PORTRAIT
    val displayHz = androidx.compose.ui.platform.LocalView.current.display?.refreshRate ?: 0f

    val drawerWidth = when {
        kind == "speed" -> if (portrait) (cfg.screenWidthDp * 0.62f).dp.coerceIn(210.dp, 260.dp) else 230.dp
        portrait -> (cfg.screenWidthDp * 0.84f).dp.coerceIn(300.dp, 400.dp)
        else -> (cfg.screenWidthDp * 0.45f).dp.coerceIn(340.dp, 420.dp)
    }

    // 统一设置抽屉的当前分页（视频 / 音频 / 字幕 / 弹幕）
    val initialTab = when (kind) {
        "audio" -> "audio"
        "subtitle", "substyle" -> "subtitle"
        "danmaku" -> "danmaku"
        else -> "video"
    }
    var activeTab by remember(kind) { mutableStateOf(initialTab) }

    LpDarkOverlay {
        Box(Modifier.fillMaxSize()) {
            // 左侧半透明压暗幕布（点空白区即关闭抽屉）
            Box(
                Modifier.fillMaxSize()
                    .background(Color.Black.copy(alpha = 0.44f))
                    .pointerInput(Unit) { detectTapGestures { onClose() } }
            )

            // 右侧通高贴边半透明抽屉（不画割裂悬浮边框，从顶到底融于同一影院图层）
            Column(
                Modifier.align(Alignment.CenterEnd)
                    .fillMaxHeight()
                    .width(drawerWidth)
                    .background(DrawerBg)
                    .pointerInput(Unit) { detectTapGestures { /* 吞掉抽屉内空白点击，防止误穿透关闭 */ } }
                    .windowInsetsPadding(WindowInsets.displayCutout)
                    .padding(horizontal = 20.dp, vertical = 14.dp),
            ) {
                when {
                    pluginPanel != null -> {
                        DrawerHeader(pluginPanel.title.ifBlank { pluginPanel.target })
                        Spacer(Modifier.height(10.dp))
                        xyz.linplayer.app.ui.plugin.PluginSurface(
                            pluginPanel.pluginId, pluginPanel.target, "panel",
                            modifier = Modifier.fillMaxWidth().weight(1f),
                            claimInitialFocus = false,
                            focusNs = "${pluginPanel.pluginId}/${pluginPanel.target}.",
                        )
                    }

                    kind == "episodes" -> {
                        EpisodesDrawerContent(
                            app = app,
                            itemId = itemId,
                            episodes = episodes,
                            onPick = { ep -> onPickEpisode(ep); onClose() },
                        )
                    }

                    kind == "speed" -> {
                        SpeedDrawerContent(
                            speed = speed,
                            onSpeed = { v -> onSpeed(v); onClose() },
                        )
                    }

                    else -> {
                        // VidHub 标志性顶部分页栏：视频 / 音频 / 字幕 / 弹幕
                        Row(
                            Modifier.fillMaxWidth().padding(bottom = 12.dp),
                            horizontalArrangement = Arrangement.spacedBy(24.dp, Alignment.CenterHorizontally),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            listOf(
                                "video" to "视频",
                                "audio" to "音频",
                                "subtitle" to "字幕",
                                "danmaku" to "弹幕",
                            ).forEach { (id, label) ->
                                val selected = activeTab == id
                                Text(
                                    label,
                                    Modifier.clip(RoundedCornerShape(8.dp))
                                        .pressable(onClick = { activeTab = id })
                                        .padding(horizontal = 6.dp, vertical = 4.dp),
                                    color = if (selected) VidHubGreen else Color.White.copy(alpha = 0.86f),
                                    fontSize = 15.5.sp,
                                    fontWeight = if (selected) FontWeight.Bold else FontWeight.Medium,
                                )
                            }
                        }

                        Box(Modifier.fillMaxWidth().weight(1f)) {
                            when (activeTab) {
                                "video" -> VideoTabContent(
                                    app = app,
                                    scope = scope,
                                    itemId = itemId,
                                    exo = exo,
                                    fit = fit,
                                    positionProvider = positionProvider,
                                    duration = duration,
                                    displayHz = displayHz,
                                    activeVersionId = activeVersionId,
                                    externalVersions = externalVersions,
                                    showStats = showStats,
                                    sleepTimerMode = sleepTimerMode,
                                    pluginPanels = pluginPanels,
                                    onFit = onFit,
                                    onPickVersion = onPickVersion,
                                    onSkipChanged = onSkipChanged,
                                    onToggleStats = onToggleStats,
                                    onSleepTimerMode = onSleepTimerMode,
                                    onInterpChanged = onInterpChanged,
                                    onOpenPlugin = { pKind -> onOpen(pKind) },
                                )
                                "audio" -> AudioTabContent(app, scope, itemId, exo)
                                "subtitle" -> SubtitleTabContent(app, scope, itemId, exo, onSubOffChange)
                                "danmaku" -> DanmakuTabContent(
                                    app = app,
                                    scope = scope,
                                    itemId = itemId,
                                    onSearch = { onClose(); onSearch() },
                                )
                            }
                        }
                    }
                }
            }
        }
    }
}

/* ───────────────────────────── 1. 视频分页（VidHub 风格） ───────────────────────────── */

@Composable
private fun VideoTabContent(
    app: xyz.linplayer.app.data.AppState,
    scope: kotlinx.coroutines.CoroutineScope,
    itemId: String,
    exo: androidx.media3.exoplayer.ExoPlayer?,
    fit: VideoFit,
    positionProvider: () -> Double,
    duration: Double,
    displayHz: Float,
    activeVersionId: String?,
    externalVersions: List<Triple<String, String?, String>>? = null,
    showStats: Boolean,
    sleepTimerMode: String,
    pluginPanels: List<xyz.linplayer.app.ui.plugin.PlayerSurfaceInfo>,
    onFit: (VideoFit) -> Unit,
    onPickVersion: (String) -> Unit,
    onSkipChanged: () -> Unit,
    onToggleStats: () -> Unit,
    onSleepTimerMode: (String) -> Unit,
    onInterpChanged: () -> Unit,
    onOpenPlugin: (String) -> Unit,
) {
    var skipIntro by remember { mutableStateOf(false) }
    var skipOutro by remember { mutableStateOf(false) }
    var skipAuto by remember { mutableStateOf(false) }
    var interpEcoMode by remember(itemId, exo) { mutableStateOf("balanced") }
    var introEnd by remember(itemId) { mutableStateOf(0) }
    var outroLen by remember(itemId) { mutableStateOf(0) }
    var versions by remember(itemId, externalVersions) {
        mutableStateOf(externalVersions ?: emptyList())
    }
    var shaders by remember(itemId, exo) { mutableStateOf<List<Triple<String, String?, String>>>(emptyList()) }
    var curShader by remember(itemId, exo) { mutableStateOf<String?>(null) }
    var interps by remember(itemId, exo) { mutableStateOf<List<Triple<String, String?, String>>>(emptyList()) }
    var curInterp by remember(itemId, exo) { mutableStateOf<String?>(null) }

    LaunchedEffect(itemId, exo, externalVersions) {
        launch {
            val pf = runCatching { app.call("player.getPlaybackPrefs") }.getOrNull().obj()
            skipIntro = pf.bool("skip_intro")
            skipOutro = pf.bool("skip_outro")
            skipAuto = pf.bool("skip_auto")
            interpEcoMode = pf.str("interp_eco_mode")?.ifBlank { "balanced" } ?: "balanced"
        }

        if (externalVersions != null) {
            versions = externalVersions
        } else {
            launch {
                val sr = runCatching { app.call("player.getSkipRange", args("item_id" to itemId)) }.getOrNull().obj()
                val r = sr?.get("range").obj()
                if (r != null) {
                    introEnd = (r.dbl("intro_end") ?: 0.0).toInt().coerceAtLeast(0)
                    outroLen = (r.dbl("outro_len") ?: 0.0).toInt().coerceAtLeast(0)
                }
            }
            launch {
                val m = app.cachedBlock(
                    "media:$itemId",
                    1_800_000L,
                    "emby.itemMedia",
                    args("item_id" to itemId),
                ).valueOrNull
                versions = m.arr().mapNotNull {
                    val o = it.obj() ?: return@mapNotNull null
                    Triple(
                        o.str("id") ?: return@mapNotNull null,
                        if (o.bool("preferred")) "推荐" else null,
                        o.str("name")?.takeIf { n -> n.isNotBlank() } ?: "版本",
                    )
                }
            }
        }

        if (exo == null) {
            launch {
                val lv = runCatching { app.call("player.shaderLevels") }.getOrNull().arr()
                shaders = lv.mapNotNull {
                    val o = it.obj() ?: return@mapNotNull null
                    val id = o.str("id") ?: return@mapNotNull null
                    if (id != "off" && o.boolOrNull("will_run") == false) return@mapNotNull null
                    Triple(id, o.str("group"), o.str("name")?.takeIf { n -> n.isNotBlank() } ?: "档位")
                }
                curShader = lv.firstOrNull { it.obj().bool("selected") }.obj().str("id")
            }
            launch {
                val st = runCatching {
                    app.call("player.interpLevels", args("display_hz" to displayHz.toDouble()))
                }.getOrNull().obj()
                if (st != null && st.bool("supported")) {
                    val il = st["levels"].arr()
                    interps = il.mapNotNull {
                        val o = it.obj() ?: return@mapNotNull null
                        val id = o.str("id") ?: return@mapNotNull null
                        if (id != "off" && o.boolOrNull("will_run") == false) return@mapNotNull null
                        val fps = o.str("fps")
                        Triple(
                            id,
                            o.str("group"),
                            (o.str("name")?.takeIf { n -> n.isNotBlank() } ?: "档位") + if (fps.isNullOrEmpty()) "" else " · $fps",
                        )
                    }
                    curInterp = il.firstOrNull { it.obj().bool("selected") }.obj().str("id")
                }
            }
        }
    }

    fun saveSkipAuto(enable: Boolean) {
        skipIntro = enable
        skipOutro = enable
        skipAuto = enable
        scope.launch {
            runCatching {
                app.call(
                    "player.setPlaybackPrefs",
                    args("skip_intro" to enable, "skip_outro" to enable, "skip_auto" to enable),
                )
            }.onSuccess { onSkipChanged() }.onFailure { app.report(it) }
        }
    }

    fun saveRange(newIntro: Int, newOutro: Int, msg: String? = null) {
        introEnd = newIntro.coerceIn(0, 600)
        outroLen = newOutro.coerceIn(0, 600)
        scope.launch {
            runCatching {
                app.call(
                    "player.setSkipRange",
                    args(
                        "item_id" to itemId,
                        "intro_start" to 0.0,
                        "intro_end" to introEnd.toDouble(),
                        "outro_start" to 0.0,
                        "outro_end" to 0.0,
                        "outro_len" to outroLen.toDouble(),
                        "outro_tail" to 0.0,
                    ),
                )
            }.onSuccess {
                onSkipChanged()
                if (msg != null) app.toast(msg, ToastKind.Ok)
            }.onFailure { app.report(it) }
        }
    }

    LazyColumn(
        Modifier.fillMaxSize(),
        verticalArrangement = Arrangement.spacedBy(14.dp),
    ) {
        // 1) 屏幕宽高比（VidHub 同款横向选项）
        item("ratio") {
            Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Text("屏幕宽高比", color = Color.White.copy(alpha = 0.56f), fontSize = 13.sp)
                Row(
                    Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()),
                    horizontalArrangement = Arrangement.spacedBy(20.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    VideoFit.entries.forEach { f ->
                        val on = f == fit
                        Text(
                            f.label,
                            Modifier.clip(RoundedCornerShape(8.dp))
                                .pressable(onClick = { onFit(f) })
                                .padding(horizontal = 4.dp, vertical = 4.dp),
                            color = if (on) VidHubGreen else Color.White.copy(alpha = 0.90f),
                            fontSize = 14.5.sp,
                            fontWeight = if (on) FontWeight.Bold else FontWeight.Medium,
                        )
                    }
                }
            }
        }

        item("div1") { DrawerLine() }

        // 2) 后台 / 熄屏播放 & 自动跳过片头片尾
        item("bg_play") {
            val ctx = androidx.compose.ui.platform.LocalContext.current
            VidHubSwitchRow("后台 / 熄屏播放", xyz.linplayer.app.data.UiPrefs.backgroundPlay.value) {
                xyz.linplayer.app.data.UiPrefs.setBackgroundPlay(ctx, it)
                app.toast(if (it) "已开启熄屏后台播放" else "已关闭后台播放", ToastKind.Ok)
            }
        }
        item("skip_auto") {
            val allOn = skipIntro && skipOutro && skipAuto
            VidHubSwitchRow("自动跳过片头片尾", allOn) { saveSkipAuto(it) }
        }

        item("div2") { DrawerLine() }

        // 3) 自定义片头秒数（完全复刻 VidHub：标题 + 右侧「使用当前时间」+ 下行数字框与 − | + 步进胶囊）
        item("skip_intro_sec") {
            VidHubSecAdjustBlock(
                label = "自定义片头秒数",
                valueText = "${introEnd}s",
                onUseCurrent = {
                    val p = positionProvider().toInt().coerceAtLeast(1)
                    if (!skipIntro) {
                        skipIntro = true
                        scope.launch { runCatching { app.call("player.setPlaybackPrefs", args("skip_intro" to true)) } }
                    }
                    saveRange(p, outroLen, "本剧片头已设为 ${p} 秒")
                },
                onMinus = { saveRange(introEnd - 5, outroLen) },
                onPlus = { saveRange(introEnd + 5, outroLen) },
            )
        }

        // 4) 自定义片尾秒数
        item("skip_outro_sec") {
            VidHubSecAdjustBlock(
                label = "自定义片尾秒数",
                valueText = "${outroLen}s",
                onUseCurrent = {
                    val rem = (duration - positionProvider()).toInt().coerceAtLeast(0)
                    if (rem > 0) {
                        if (!skipOutro) {
                            skipOutro = true
                            scope.launch { runCatching { app.call("player.setPlaybackPrefs", args("skip_outro" to true)) } }
                        }
                        saveRange(introEnd, rem, "本剧片尾已设为 ${rem} 秒")
                    }
                },
                onMinus = { saveRange(introEnd, outroLen - 5) },
                onPlus = { saveRange(introEnd, outroLen + 5) },
            )
        }

        item("div3") { DrawerLine() }

        // 5) 视频实时统计开关 + 睡眠定时（末 5 秒淡出音量）
        item("stats") {
            VidHubSwitchRow("视频实时统计", showStats) { onToggleStats() }
        }
        item("sleep_timer") {
            if (exo == null) {
                var remSecs by remember { mutableStateOf(0L) }
                // 仅在抽屉首次展开时同步一次核心层定时状态，避免乐观切换模式后被无参查询覆写回旧值
                LaunchedEffect(Unit) {
                    val r = runCatching { app.call("player.setSleepTimer") }.getOrNull().obj()
                    val m = r?.str("mode") ?: "off"
                    if (m != sleepTimerMode) onSleepTimerMode(m)
                    remSecs = r?.dbl("remaining_secs")?.toLong() ?: 0L
                }
                val counting = sleepTimerMode in setOf("15", "30", "60") && remSecs > 0L
                LaunchedEffect(sleepTimerMode, counting) {
                    if (!counting) return@LaunchedEffect
                    while (remSecs > 0L) {
                        kotlinx.coroutines.delay(1000L)
                        remSecs = (remSecs - 1L).coerceAtLeast(0L)
                    }
                }
                val label = when {
                    sleepTimerMode == "episode" -> "播完本集"
                    sleepTimerMode in setOf("15", "30", "60") && remSecs > 0L ->
                        "%02d:%02d".format(remSecs / 60L, remSecs % 60L)
                    sleepTimerMode in setOf("15", "30", "60") -> "${sleepTimerMode} 分钟"
                    else -> "关"
                }
                val opts = listOf("off" to "关", "15" to "15m", "30" to "30m", "60" to "60m", "episode" to "本集完")
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween, verticalAlignment = Alignment.CenterVertically) {
                        Text("睡眠定时（末 5 秒淡出）", color = Color.White.copy(alpha = 0.88f), fontSize = 13.5.sp)
                        Text(label, color = if (sleepTimerMode != "off") VidHubGreen else Color.White.copy(alpha = 0.56f), fontSize = 12.5.sp, fontWeight = FontWeight.Medium)
                    }
                    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                        opts.forEach { (id, text) ->
                            val selected = sleepTimerMode == id
                            Box(
                                Modifier.weight(1f)
                                    .height(34.dp)
                                    .clip(RoundedCornerShape(8.dp))
                                    .background(if (selected) Color.White else Color.White.copy(alpha = 0.12f))
                                    .pressable(onClick = {
                                        val prev = sleepTimerMode
                                        val prevRem = remSecs
                                        onSleepTimerMode(id)
                                        remSecs = when (id) {
                                            "15" -> 15L * 60L
                                            "30" -> 30L * 60L
                                            "60" -> 60L * 60L
                                            else -> 0L
                                        }
                                        scope.launch {
                                            runCatching { app.call("player.setSleepTimer", args("mode" to id)) }
                                                .onSuccess { res ->
                                                    val r = res.obj()
                                                    remSecs = r?.dbl("remaining_secs")?.toLong() ?: 0L
                                                }
                                                .onFailure {
                                                    onSleepTimerMode(prev)
                                                    remSecs = prevRem
                                                    app.report(it)
                                                }
                                        }
                                    }),
                                contentAlignment = Alignment.Center,
                            ) {
                                Text(
                                    text,
                                    color = if (selected) Color(0xFF0A0C12) else Color.White.copy(alpha = 0.9f),
                                    fontSize = 12.sp,
                                    fontWeight = if (selected) FontWeight.Bold else FontWeight.Medium,
                                    maxLines = 1,
                                )
                            }
                        }
                    }
                }
            } else {
                Text("睡眠定时仅 mpv 内核支持", color = Color.White.copy(alpha = 0.52f), fontSize = 12.sp)
            }
        }

        // 6) 版本切换（多版本时显示，兼容 ExoPlayer 与 mpv 并保留当前进度）
        if (versions.size > 1) {
            item("div_ver") { DrawerLine() }
            item("versions") {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text("版本与片源", color = Color.White.copy(alpha = 0.56f), fontSize = 13.sp)
                    versions.forEach { (id, badge, label) ->
                        DrawerOptionRow(
                            label = label,
                            badge = badge,
                            selected = id == activeVersionId,
                        ) {
                            onPickVersion(id)
                        }
                    }
                }
            }
        }

        // 7) 补帧省电策略 & 画面增强（仅 mpv 内核；补帧优先置前）
        if (exo == null && (interps.isNotEmpty() || shaders.isNotEmpty())) {
            item("div_enh") { DrawerLine() }
            if (interps.isNotEmpty()) {
                item("interps") {
                    val interpCtx = androidx.compose.ui.platform.LocalContext.current
                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        Text("视频补帧", color = Color.White.copy(alpha = 0.56f), fontSize = 13.sp)
                        Row(
                            Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()),
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            interps.forEach { (id, _, label) ->
                                val on = id == curInterp
                                DrawerPillChip(label, on) {
                                    curInterp = id
                                    if (id != "off" && xyz.linplayer.app.data.UiPrefs.fxfgMult.value != 0) {
                                        xyz.linplayer.app.data.UiPrefs.setFxfgMult(interpCtx, 0)
                                    }
                                    scope.launch {
                                        val res = runCatching {
                                            app.call("player.setInterpLevel", args("level" to id, "display_hz" to displayHz.toDouble()))
                                        }.getOrNull().obj()
                                        val note = res.str("note")
                                        when {
                                            res.bool("reverted") -> app.toast(note ?: "补帧开不了", ToastKind.Error)
                                            !note.isNullOrBlank() -> {
                                                curInterp = res.str("level") ?: id
                                                app.toast(note, ToastKind.Ok)
                                            }
                                            id == "mpv_smooth" -> app.toast("已开启原生平滑补帧（零拷贝极省电）", ToastKind.Ok)
                                            id != "off" -> app.toast("OpenCL 光流已开启（约 1–2 秒生效）", ToastKind.Ok)
                                        }
                                        onInterpChanged()
                                    }
                                }
                            }
                        }
                    }
                }
                if (xyz.linplayer.app.data.UiPrefs.fxfgMult.value == 0) {
                    item("interp_eco") {
                        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                            Text("补帧功耗档位", color = Color.White.copy(alpha = 0.56f), fontSize = 13.sp)
                            Row(
                                Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()),
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                            ) {
                                listOf(
                                    "ultra" to "极省电",
                                    "balanced" to "均衡省电",
                                    "quality" to "画质优先",
                                ).forEach { (mode, label) ->
                                    DrawerPillChip(label, interpEcoMode == mode) {
                                        interpEcoMode = mode
                                        scope.launch {
                                            runCatching {
                                                app.call("player.setPlaybackPrefs", args("interp_eco_mode" to mode))
                                            }.onSuccess {
                                                onInterpChanged()
                                            }.onFailure { app.report(it) }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if (FxfgController.isSupported) {
                item("fxfg_vulkan") {
                    val fxfgCtx = androidx.compose.ui.platform.LocalContext.current
                    val fxfgMult = xyz.linplayer.app.data.UiPrefs.fxfgMult.value
                    val resolvedM = FxfgController.resolvedMult.value
                    val fxfgSubtitle = when {
                        fxfgMult == FxfgController.AUTO_MULT && resolvedM in 2..4 -> "自动 → ${resolvedM}×"
                        fxfgMult == FxfgController.AUTO_MULT -> "自动匹配刷新率"
                        fxfgMult in 2..4 -> "${fxfgMult}× 固定倍率"
                        else -> ""
                    }
                    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                        Row(
                            Modifier.fillMaxWidth(),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.SpaceBetween,
                        ) {
                            Text("FXFG 补帧（Vulkan）", color = Color.White.copy(alpha = 0.56f), fontSize = 13.sp)
                            if (fxfgSubtitle.isNotEmpty()) {
                                Text(fxfgSubtitle, color = xyz.linplayer.app.ui.theme.Lp.colors.acc.copy(alpha = 0.9f), fontSize = 12.sp)
                            }
                        }
                        Row(
                            Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()),
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            listOf(
                                0 to "关",
                                FxfgController.AUTO_MULT to "自动",
                                2 to "2×",
                                3 to "3×",
                                4 to "4×",
                            ).forEach { (mult, label) ->
                                DrawerPillChip(label, fxfgMult == mult) {
                                    xyz.linplayer.app.data.UiPrefs.setFxfgMult(fxfgCtx, mult)
                                    if (mult != 0 && curInterp != "off") {
                                        curInterp = "off"
                                        scope.launch {
                                            runCatching { app.call("player.setInterpLevel", args("level" to "off", "display_hz" to displayHz.toDouble())) }
                                            onInterpChanged()
                                        }
                                    }
                                    app.toast(
                                        when (mult) {
                                            0 -> "已关闭 FXFG 补帧"
                                            FxfgController.AUTO_MULT -> "已开启 FXFG 自动倍率"
                                            else -> "已开启 FXFG ${mult}×"
                                        },
                                        ToastKind.Ok,
                                    )
                                }
                            }
                        }
                        if (fxfgMult != 0) {
                            Column(
                                Modifier.fillMaxWidth()
                                    .clip(RoundedCornerShape(12.dp))
                                    .background(Color.White.copy(alpha = 0.06f))
                                    .padding(horizontal = 12.dp, vertical = 4.dp),
                            ) {
                                VidHubSwitchRow("半分辨率光流", xyz.linplayer.app.data.UiPrefs.fxfgHalfFlow.value) {
                                    xyz.linplayer.app.data.UiPrefs.setFxfgHalfFlow(fxfgCtx, it)
                                }
                                DrawerLine()
                                VidHubSwitchRow("性能模式", xyz.linplayer.app.data.UiPrefs.fxfgPerf.value) {
                                    xyz.linplayer.app.data.UiPrefs.setFxfgPerf(fxfgCtx, it)
                                }
                                DrawerLine()
                                VidHubSwitchRow("宽域运动搜索", xyz.linplayer.app.data.UiPrefs.fxfgWide.value) {
                                    xyz.linplayer.app.data.UiPrefs.setFxfgWide(fxfgCtx, it)
                                }
                                DrawerLine()
                                VidHubSwitchRow("原画直通对比", xyz.linplayer.app.data.UiPrefs.fxfgBypass.value) {
                                    xyz.linplayer.app.data.UiPrefs.setFxfgBypass(fxfgCtx, it)
                                }
                            }
                        }
                    }
                }
            }
            item("match_fps") {
                val ctx = androidx.compose.ui.platform.LocalContext.current
                VidHubSwitchRow("屏幕刷新率自适应", xyz.linplayer.app.data.UiPrefs.matchFrameRate.value) {
                    xyz.linplayer.app.data.UiPrefs.setMatchFrameRate(ctx, it)
                    onInterpChanged()
                    app.toast(if (it) "已开启屏幕刷新率自适应" else "已关闭刷新率自适应", ToastKind.Ok)
                }
            }
            if (shaders.isNotEmpty()) {
                item("shaders") {
                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        Text("画面增强", color = Color.White.copy(alpha = 0.56f), fontSize = 13.sp)
                        Row(
                            Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()),
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            shaders.forEach { (id, _, label) ->
                                val on = id == curShader
                                DrawerPillChip(label, on) {
                                    curShader = id
                                    scope.launch {
                                        val res = runCatching { app.call("player.setShaderLevel", args("level" to id)) }
                                            .getOrNull().obj()
                                        if (res.bool("reverted")) {
                                            app.toast(res.str("note") ?: "这档在当前设备上跑不起来", ToastKind.Error)
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        if (pluginPanels.isNotEmpty()) {
            item("div_plg") { DrawerLine() }
            items(pluginPanels, key = { "plg_${it.pluginId}_${it.target}" }) { p ->
                DrawerOptionRow(p.title.ifBlank { p.target }, badge = "插件", selected = false) {
                    onOpenPlugin(xyz.linplayer.app.ui.plugin.pluginPanelKind(p))
                }
            }
        }

        item("tail_pad") { Spacer(Modifier.height(10.dp)) }
    }
}

/* ───────────────────────────── 2. 音频分页 ───────────────────────────── */

@Composable
private fun AudioTabContent(
    app: xyz.linplayer.app.data.AppState,
    scope: kotlinx.coroutines.CoroutineScope,
    itemId: String,
    exo: androidx.media3.exoplayer.ExoPlayer?,
) {
    var options by remember(itemId) { mutableStateOf<List<Triple<String, String?, String>>>(emptyList()) }
    var current by remember(itemId) { mutableStateOf<String?>(null) }
    var loading by remember(itemId) { mutableStateOf(true) }
    var loudnessNorm by remember(itemId) { mutableStateOf(false) }
    var voiceBoost by remember(itemId) { mutableStateOf(false) }

    LaunchedEffect(itemId, exo) {
        loading = true
        if (exo != null) {
            options = exoTracks(exo, "audio")
            current = exoCurrent(exo, "audio")
        } else {
            val fx = runCatching { app.call("player.setAudioEffects") }.getOrNull().obj()
            loudnessNorm = fx?.bool("loudness_norm") == true
            voiceBoost = fx?.bool("voice_boost") == true
            val t = runCatching { app.call("player.tracks") }.getOrNull()
            options = t.arr().mapNotNull {
                val o = it.obj() ?: return@mapNotNull null
                if (o.str("kind") != "audio") return@mapNotNull null
                parseMpvTrackOption(o, "音轨")
            }
            current = t.arr().firstOrNull { it.obj().str("kind") == "audio" && it.obj().bool("selected") }
                .obj().str("id")
        }
        loading = false
    }

    Column(Modifier.fillMaxSize()) {
        if (exo == null) {
            VidHubSwitchRow("响度均衡（防炸耳）", loudnessNorm) { next ->
                val prev = loudnessNorm
                loudnessNorm = next
                scope.launch {
                    runCatching { app.call("player.setAudioEffects", args("loudness_norm" to next)) }
                        .onFailure { loudnessNorm = prev; app.report(it) }
                }
            }
            VidHubSwitchRow("人声增强（对白提亮）", voiceBoost) { next ->
                val prev = voiceBoost
                voiceBoost = next
                scope.launch {
                    runCatching { app.call("player.setAudioEffects", args("voice_boost" to next)) }
                        .onFailure { voiceBoost = prev; app.report(it) }
                }
            }
            Spacer(Modifier.height(6.dp))
            DrawerLine()
            Spacer(Modifier.height(8.dp))
        } else {
            Text(
                "响度均衡与人声增强仅 mpv 内核支持",
                color = Color.White.copy(alpha = 0.55f),
                fontSize = 12.sp,
            )
            Spacer(Modifier.height(8.dp))
            DrawerLine()
            Spacer(Modifier.height(8.dp))
        }
        Box(Modifier.fillMaxWidth().weight(1f)) {
            when {
                loading -> Dim3("正在加载音轨…")
                options.isEmpty() -> Dim3("当前视频没有可切换的音轨")
                else -> LazyColumn(Modifier.fillMaxSize(), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    items(options, key = { it.first }) { (id, badge, label) ->
                        DrawerOptionRow(label = label, badge = badge, selected = id == current) {
                            current = id
                            scope.launch {
                                if (exo != null) runCatching { exoPick(exo, "audio", id) }.onFailure { app.report(it) }
                                else runCatching { app.call("player.setTrack", args("kind" to "audio", "id" to id)) }.onFailure { app.report(it) }
                            }
                        }
                    }
                }
            }
        }
    }
}

/* ───────────────────────────── 3. 字幕分页（含样式直调） ───────────────────────────── */

@Composable
private fun SubtitleTabContent(
    app: xyz.linplayer.app.data.AppState,
    scope: kotlinx.coroutines.CoroutineScope,
    itemId: String,
    exo: androidx.media3.exoplayer.ExoPlayer?,
    onSubOffChange: (Boolean) -> Unit,
) {
    var options by remember(itemId) { mutableStateOf<List<Triple<String, String?, String>>>(emptyList()) }
    var current by remember(itemId) { mutableStateOf<String?>(null) }
    var loading by remember(itemId) { mutableStateOf(true) }

    LaunchedEffect(itemId, exo) {
        loading = true
        if (!SubStyle.loaded.value) SubStyle.load(app)
        if (exo != null) {
            options = exoTracks(exo, "subtitle")
            current = exoCurrent(exo, "subtitle")
        } else {
            val t = runCatching { app.call("player.tracks") }.getOrNull()
            val off = listOf(Triple("", null, "关闭字幕"))
            options = off + t.arr().mapNotNull {
                val o = it.obj() ?: return@mapNotNull null
                if (o.str("kind") != "sub") return@mapNotNull null
                parseMpvTrackOption(o, "字幕")
            }
            current = t.arr().firstOrNull { it.obj().str("kind") == "sub" && it.obj().bool("selected") }
                .obj().str("id") ?: ""
        }
        loading = false
    }

    LazyColumn(Modifier.fillMaxSize(), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        item("tracks_hdr") {
            Text("字幕轨道", color = Color.White.copy(alpha = 0.56f), fontSize = 13.sp)
        }
        if (loading) {
            item("loading") { Dim3("正在加载字幕…") }
        } else {
            items(options, key = { "sub_${it.first}" }) { (id, badge, label) ->
                DrawerOptionRow(label = label, badge = badge, selected = id == current) {
                    current = id
                    val turningOff = id == EXO_TRACK_OFF || id.isEmpty()
                    onSubOffChange(turningOff)
                    if (turningOff) Libass.deactivate()
                    scope.launch {
                        if (exo != null) runCatching { exoPick(exo, "subtitle", id) }.onFailure { app.report(it) }
                        else runCatching { app.call("player.setTrack", args("kind" to "sub", "id" to id)) }.onFailure { app.report(it) }
                    }
                }
            }
        }

        item("div_style") { DrawerLine() }
        item("style_hdr") {
            Text("字幕样式", color = Color.White.copy(alpha = 0.56f), fontSize = 13.sp)
        }
        item("sub_scale") {
            VidHubInlineStepper("字幕大小", "%.2f×".format(SubStyle.scale.doubleValue)) { up ->
                scope.launch { SubStyle.set(app, "scale", SubStyle.stepScale(SubStyle.scale.doubleValue, up)) }
            }
        }
        item("sub_pos") {
            VidHubInlineStepper("字幕位置", SubStyle.position.intValue.toString()) { up ->
                scope.launch { SubStyle.set(app, "position", SubStyle.stepPos(SubStyle.position.intValue, up)) }
            }
        }
        item("sub_border") {
            VidHubInlineStepper("字幕描边", "%.1f".format(SubStyle.border.doubleValue)) { up ->
                scope.launch { SubStyle.set(app, "border_size", SubStyle.stepBorder(SubStyle.border.doubleValue, up)) }
            }
        }
        item("sub_bold") {
            VidHubSwitchRow("粗体字幕", SubStyle.bold.value) {
                scope.launch { SubStyle.set(app, "bold", it) }
            }
        }
        item("sub_bywin") {
            VidHubSwitchRow("字号随画面缩放", SubStyle.scaleByWindow.value) {
                scope.launch { SubStyle.set(app, "scale_by_window", it) }
            }
        }
        item("sub_note") {
            Dim3("描边与粗体对自带样式的 ASS 特效字幕不生效。", maxLines = 2)
        }
        item("sub_tail") { Spacer(Modifier.height(10.dp)) }
    }
}

/* ───────────────────────────── 4. 弹幕分页 ───────────────────────────── */

@Composable
private fun DanmakuTabContent(
    app: xyz.linplayer.app.data.AppState,
    scope: kotlinx.coroutines.CoroutineScope,
    itemId: String,
    onSearch: () -> Unit,
) {
    LaunchedEffect(Unit) { DanmakuStyle.load(app) }

    LazyColumn(Modifier.fillMaxSize(), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        item("dm_on") {
            VidHubSwitchRow("显示弹幕", DanmakuStyle.enabled.value) {
                scope.launch { toggleDanmaku(app, itemId, it) }
            }
        }
        item("dm_actions") {
            Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                DrawerOutlineBtn("搜索弹幕", Modifier.weight(1f), onClick = onSearch)
                DrawerOutlineBtn("重新匹配本集", Modifier.weight(1f)) {
                    scope.launch { loadDanmakuFor(app, itemId, loud = true) }
                }
            }
        }
        item("dm_div1") { DrawerLine() }
        item("dm_area") {
            Row(
                Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
            ) {
                Text("滚动范围", color = Color.White.copy(alpha = 0.90f), fontSize = 14.sp)
                Text(
                    DanmakuStyle.areaLabel(DanmakuStyle.area.doubleValue),
                    Modifier.clip(RoundedCornerShape(8.dp))
                        .background(DrawerPillBg)
                        .pressable(onClick = {
                            scope.launch {
                                DanmakuStyle.set(app, "area", DanmakuStyle.nextArea(DanmakuStyle.area.doubleValue))
                            }
                        })
                        .padding(horizontal = 12.dp, vertical = 6.dp),
                    color = VidHubGreen,
                    fontSize = 13.sp,
                    fontWeight = FontWeight.SemiBold,
                )
            }
        }
        item("dm_scale") {
            VidHubInlineStepper("弹幕缩放", "%.1f×".format(DanmakuStyle.scale.doubleValue)) { up ->
                scope.launch { DanmakuStyle.set(app, "scale", DanmakuStyle.step(DanmakuStyle.scale.doubleValue, up, 0.1, 0.1, 3.0)) }
            }
        }
        item("dm_opacity") {
            VidHubInlineStepper("透明度", "%.0f%%".format(DanmakuStyle.opacity.doubleValue * 100)) { up ->
                scope.launch { DanmakuStyle.set(app, "opacity", DanmakuStyle.step(DanmakuStyle.opacity.doubleValue, up, 0.1, 0.1, 1.0)) }
            }
        }
        item("dm_speed") {
            VidHubInlineStepper("滚动速度", "%.1f×".format(DanmakuStyle.speed.doubleValue)) { up ->
                scope.launch { DanmakuStyle.set(app, "speed", DanmakuStyle.step(DanmakuStyle.speed.doubleValue, up, 0.1, 0.1, 3.0)) }
            }
        }
        item("dm_top") {
            VidHubInlineStepper("置顶行数", DanmakuStyle.topLines.intValue.toString()) { up ->
                scope.launch {
                    DanmakuStyle.set(app, "top_lines", (DanmakuStyle.topLines.intValue + if (up) 1 else -1).coerceIn(0, 20))
                }
            }
        }
        item("dm_bottom") {
            VidHubInlineStepper("置底行数", DanmakuStyle.bottomLines.intValue.toString()) { up ->
                scope.launch {
                    DanmakuStyle.set(app, "bottom_lines", (DanmakuStyle.bottomLines.intValue + if (up) 1 else -1).coerceIn(0, 20))
                }
            }
        }
        item("dm_div2") { DrawerLine() }
        item("dm_merge") {
            VidHubSwitchRow("合并重复弹幕", DanmakuStyle.merge.value) {
                scope.launch { DanmakuStyle.set(app, "merge", it) }
            }
        }
        item("dm_bold") {
            VidHubSwitchRow("粗体弹幕", DanmakuStyle.bold.value) {
                scope.launch { DanmakuStyle.set(app, "bold", it) }
            }
        }
        item("dm_heat") {
            VidHubSwitchRow("进度条热力图", DanmakuStyle.heatmap.value) {
                scope.launch { DanmakuStyle.set(app, "heatmap", it) }
            }
        }
        item("dm_tail") { Spacer(Modifier.height(10.dp)) }
    }
}

/* ───────────────────────────── 5. 选集专用抽屉（含 25 集分段跳转） ───────────────────────────── */

@Composable
private fun EpisodesDrawerContent(
    app: xyz.linplayer.app.data.AppState,
    itemId: String,
    episodes: List<Item>,
    onPick: (Item) -> Unit,
) {
    val scope = rememberCoroutineScope()
    val listState = rememberLazyListState()
    var list by remember(itemId, episodes) { mutableStateOf(episodes) }
    var loading by remember(itemId, episodes) { mutableStateOf(episodes.isEmpty()) }

    LaunchedEffect(itemId, episodes) {
        if (episodes.isNotEmpty()) {
            list = episodes
            loading = false
            return@LaunchedEffect
        }
        loading = true
        val d = runCatching { app.call("emby.itemDetail", args("item_id" to itemId)) }.getOrNull().obj()
        val season = d.str("season_id")
        if (season != null) list = app.fetchSeasonEpisodesCached(season)
        loading = false
    }

    LaunchedEffect(list, itemId) {
        val idx = list.indexOfFirst { it.id == itemId }
        if (idx >= 0) listState.scrollToItem(idx)
    }

    val chunkSize = 25
    val chunkCount = if (list.isEmpty()) 0 else (list.size + chunkSize - 1) / chunkSize
    val activeChunk by remember(list) {
        derivedStateOf {
            if (list.isEmpty()) 0
            else (listState.firstVisibleItemIndex / chunkSize).coerceIn(0, (chunkCount - 1).coerceAtLeast(0))
        }
    }

    Column(Modifier.fillMaxSize()) {
        Row(
            Modifier.fillMaxWidth().padding(bottom = 10.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Text("选集", color = Color.White, fontSize = 16.sp, fontWeight = FontWeight.Bold)
            if (list.isNotEmpty()) {
                Text("共 ${list.size} 集", color = Color.White.copy(alpha = 0.56f), fontSize = 12.5.sp)
            }
        }

        if (chunkCount > 1) {
            Row(
                Modifier.fillMaxWidth()
                    .horizontalScroll(rememberScrollState())
                    .padding(bottom = 10.dp),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                repeat(chunkCount) { ci ->
                    val sNo = ci * chunkSize + 1
                    val eNo = minOf((ci + 1) * chunkSize, list.size)
                    DrawerPillChip("$sNo-$eNo", ci == activeChunk) {
                        scope.launch { listState.animateScrollToItem(ci * chunkSize) }
                    }
                }
            }
        }

        DrawerLine()
        Spacer(Modifier.height(8.dp))

        when {
            loading -> Dim3("正在加载分集…")
            list.isEmpty() -> Dim3("暂无分集列表")
            else -> LazyColumn(
                Modifier.fillMaxWidth().weight(1f),
                state = listState,
                verticalArrangement = Arrangement.spacedBy(4.dp),
            ) {
                items(list, key = { it.id }) { ep ->
                    val isCur = ep.id == itemId
                    val epTag = "S${ep.seasonNo ?: 1}E${ep.episodeNo ?: 1}"
                    val dur = if (ep.runtimeSecs > 0) "${(ep.runtimeSecs / 60).toInt()} 分钟" else null
                    DrawerOptionRow(
                        label = "$epTag · ${ep.name}",
                        badge = if (ep.played && !isCur) "已看" else dur,
                        selected = isCur,
                    ) { onPick(ep) }
                }
            }
        }
    }
}

/* ───────────────────────────── 6. 倍速专用抽屉 ───────────────────────────── */

@Composable
private fun SpeedDrawerContent(
    speed: Double,
    onSpeed: (Double) -> Unit,
) {
    val presets = listOf(0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0)
    Column(Modifier.fillMaxSize()) {
        DrawerHeader("倍速播放")
        Spacer(Modifier.height(8.dp))
        DrawerLine()
        Spacer(Modifier.height(6.dp))
        LazyColumn(Modifier.fillMaxWidth().weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            items(presets, key = { it.toString() }) { v ->
                val selected = kotlin.math.abs(v - speed) < 0.02
                val label = if (v == 1.0) "1.0x  正常" else "${"%.2f".format(v).trimEnd('0').trimEnd('.')}x"
                DrawerOptionRow(label = label, badge = null, selected = selected) { onSpeed(v) }
            }
        }
    }
}

/* ───────────────────────────── 通用 VidHub 抽屉原子控件 ───────────────────────────── */

@Composable
private fun DrawerHeader(title: String) {
    Text(title, color = Color.White, fontSize = 16.sp, fontWeight = FontWeight.Bold)
}

@Composable
private fun DrawerLine() {
    Box(Modifier.fillMaxWidth().height(0.6.dp).background(DrawerDivider))
}

@Composable
private fun VidHubSwitchRow(label: String, checked: Boolean, onCheckedChange: (Boolean) -> Unit) {
    Row(
        Modifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.SpaceBetween,
    ) {
        Text(
            label,
            color = Color.White.copy(alpha = 0.92f),
            fontSize = 14.5.sp,
            fontWeight = FontWeight.Medium,
        )
        Switch(
            checked = checked,
            onCheckedChange = onCheckedChange,
            colors = SwitchDefaults.colors(
                checkedThumbColor = Color.White,
                checkedTrackColor = VidHubGreen,
                uncheckedThumbColor = Color.White.copy(alpha = 0.85f),
                uncheckedTrackColor = Color.White.copy(alpha = 0.22f),
                uncheckedBorderColor = Color.Transparent,
            ),
        )
    }
}

/** VidHub 风格「自定义片头/片尾秒数」块：上行标题 +「使用当前时间」描边按钮，下行数值胶囊 + `− | +` 分段胶囊。 */
@Composable
private fun VidHubSecAdjustBlock(
    label: String,
    valueText: String,
    onUseCurrent: () -> Unit,
    onMinus: () -> Unit,
    onPlus: () -> Unit,
) {
    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Row(
            Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Text(label, color = Color.White.copy(alpha = 0.92f), fontSize = 14.sp, fontWeight = FontWeight.Medium)
            DrawerOutlineBtn("使用当前时间", onClick = onUseCurrent)
        }
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Box(
                Modifier.width(74.dp).height(34.dp)
                    .clip(RoundedCornerShape(8.dp))
                    .background(DrawerPillBg),
                contentAlignment = Alignment.Center,
            ) {
                Text(valueText, color = Color.White, fontSize = 13.5.sp, fontWeight = FontWeight.SemiBold)
            }
            Row(
                Modifier.height(34.dp)
                    .clip(RoundedCornerShape(8.dp))
                    .background(DrawerPillBg),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Box(
                    Modifier.width(44.dp).fillMaxHeight().pressable(onClick = onMinus),
                    contentAlignment = Alignment.Center,
                ) { Text("−", color = Color.White, fontSize = 18.sp) }
                Box(Modifier.width(0.8.dp).height(18.dp).background(Color.White.copy(alpha = 0.16f)))
                Box(
                    Modifier.width(44.dp).fillMaxHeight().pressable(onClick = onPlus),
                    contentAlignment = Alignment.Center,
                ) { Text("+", color = Color.White, fontSize = 17.sp) }
            }
        }
    }
}

@Composable
private fun VidHubInlineStepper(label: String, valueText: String, onStep: (Boolean) -> Unit) {
    Row(
        Modifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.SpaceBetween,
    ) {
        Text(label, color = Color.White.copy(alpha = 0.90f), fontSize = 14.sp)
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Text(
                valueText,
                Modifier.width(54.dp),
                color = Color.White.copy(alpha = 0.90f),
                fontSize = 13.sp,
                fontWeight = FontWeight.SemiBold,
                textAlign = TextAlign.Center,
            )
            Row(
                Modifier.height(32.dp)
                    .clip(RoundedCornerShape(8.dp))
                    .background(DrawerPillBg),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Box(
                    Modifier.width(38.dp).fillMaxHeight().pressable(onClick = { onStep(false) }),
                    contentAlignment = Alignment.Center,
                ) { Text("−", color = Color.White, fontSize = 17.sp) }
                Box(Modifier.width(0.8.dp).height(16.dp).background(Color.White.copy(alpha = 0.16f)))
                Box(
                    Modifier.width(38.dp).fillMaxHeight().pressable(onClick = { onStep(true) }),
                    contentAlignment = Alignment.Center,
                ) { Text("+", color = Color.White, fontSize = 16.sp) }
            }
        }
    }
}

@Composable
private fun DrawerOutlineBtn(label: String, m: Modifier = Modifier, onClick: () -> Unit) {
    Box(
        m.height(32.dp)
            .clip(RoundedCornerShape(8.dp))
            .border(0.8.dp, Color.White.copy(alpha = 0.36f), RoundedCornerShape(8.dp))
            .pressable(onClick = onClick)
            .padding(horizontal = 12.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(label, color = Color.White.copy(alpha = 0.92f), fontSize = 12.5.sp, fontWeight = FontWeight.Medium)
    }
}

@Composable
private fun DrawerPillChip(label: String, selected: Boolean, onClick: () -> Unit) {
    Box(
        Modifier.height(30.dp)
            .clip(RoundedCornerShape(8.dp))
            .background(if (selected) VidHubGreen.copy(alpha = 0.20f) else DrawerPillBg)
            .border(
                0.8.dp,
                if (selected) VidHubGreen else Color.Transparent,
                RoundedCornerShape(8.dp),
            )
            .pressable(onClick = onClick)
            .padding(horizontal = 12.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            label,
            color = if (selected) VidHubGreen else Color.White.copy(alpha = 0.88f),
            fontSize = 12.5.sp,
            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
            maxLines = 1,
        )
    }
}

@Composable
private fun DrawerOptionRow(
    label: String,
    badge: String?,
    selected: Boolean,
    onClick: () -> Unit,
) {
    Row(
        Modifier.fillMaxWidth()
            .clip(RoundedCornerShape(10.dp))
            .background(if (selected) VidHubGreen.copy(alpha = 0.14f) else Color.Transparent)
            .pressable(onClick = onClick)
            .padding(horizontal = 10.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Text(
            label,
            Modifier.weight(1f),
            color = if (selected) VidHubGreen else Color.White.copy(alpha = 0.90f),
            fontSize = 14.sp,
            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        if (!badge.isNullOrBlank()) {
            Text(
                badge,
                color = if (selected) VidHubGreen.copy(alpha = 0.85f) else Color.White.copy(alpha = 0.48f),
                fontSize = 11.5.sp,
                maxLines = 1,
            )
        }
        if (selected) {
            Icon(LpIcons.check, null, Modifier.size(16.dp), tint = VidHubGreen)
        }
    }
}

internal fun formatMpvCodec(raw: String?): String? {
    val c = raw?.trim()?.lowercase()?.takeIf { it.isNotEmpty() } ?: return null
    return when {
        "pgs" in c -> "PGS"
        c == "subrip" -> "SRT"
        c == "webvtt" -> "VTT"
        c == "ass" || c == "ssa" -> "ASS"
        c == "dvd_subtitle" || c == "vobsub" -> "VobSub"
        c == "dvb_subtitle" -> "DVB"
        c == "mov_text" -> "TX3G"
        else -> c.uppercase()
    }
}

/**
 * 解析 `player.tracks` 单条轨道为 `(id, badge, label)`。
 * 核心层 `Track` 的 `title` / `lang` / `codec` 无值时序列化为空串 `""` 而非 `null`，
 * 必须按 `isNotBlank()` 逐级回落，避免抽屉选项行渲染成无字黑行。
 */
internal fun parseMpvTrackOption(
    o: kotlinx.serialization.json.JsonObject,
    fallbackPrefix: String,
): Triple<String, String?, String>? {
    val id = o.str("id")?.trim()?.takeIf { it.isNotEmpty() } ?: return null
    val title = o.str("title")?.trim()?.takeIf { it.isNotEmpty() }
    val rawLang = o.str("lang")?.trim()?.takeIf { it.isNotEmpty() }
    val langLabel = rawLang
        ?.takeUnless { it.equals("und", ignoreCase = true) }
        ?.let { xyz.linplayer.app.ui.pages.langCn(it) ?: it }
    val codec = formatMpvCodec(o.str("codec"))
    val ext = o.bool("external")

    val label = title ?: langLabel ?: "$fallbackPrefix $id"
    val badgeParts = buildList {
        if (title != null && langLabel != null && !title.contains(langLabel, ignoreCase = true)) {
            add(langLabel)
        }
        if (codec != null && !label.contains(codec, ignoreCase = true)) {
            add(codec)
        }
        if (ext) add("外挂")
    }
    val badge = badgeParts.joinToString(" · ").takeIf { it.isNotEmpty() }
    return Triple(id, badge, label)
}
