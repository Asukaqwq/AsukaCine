package xyz.linplayer.app.ui.player

import android.app.Activity
import android.content.Context
import android.content.pm.ActivityInfo
import android.content.res.Configuration
import android.hardware.display.DisplayManager
import android.os.Handler
import android.os.Looper
import android.view.WindowManager
import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.background
import androidx.compose.foundation.basicMarquee
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Slider
import androidx.compose.material3.SliderDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.Stable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableDoubleStateOf
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import kotlinx.coroutines.flow.distinctUntilChanged
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.navigation.NavBackStackEntry
import androidx.navigation.NavController
import androidx.navigation.toRoute
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonObject
import xyz.linplayer.app.data.LocalApp
import xyz.linplayer.app.data.ToastKind
import xyz.linplayer.app.data.arr
import xyz.linplayer.app.data.bool
import xyz.linplayer.app.data.boolOrNull
import xyz.linplayer.app.data.cachedBlock
import xyz.linplayer.app.data.dbl
import xyz.linplayer.app.data.fetchSeasonEpisodesCached
import xyz.linplayer.app.data.long
import xyz.linplayer.app.data.obj
import xyz.linplayer.app.data.str
import xyz.linplayer.app.plugin.PluginPlayer
import xyz.linplayer.app.ui.Route
import xyz.linplayer.app.ui.components.Dim3
import xyz.linplayer.app.ui.components.GlassIcon
import xyz.linplayer.app.ui.components.LpIconButton
import xyz.linplayer.app.ui.components.LucianDynamicSkipPill
import xyz.linplayer.app.ui.components.LucianPlayPauseMorph
import xyz.linplayer.app.ui.components.LucianTiltingSeekBubble
import xyz.linplayer.app.ui.components.pressable
import xyz.linplayer.app.ui.pages.args
import xyz.linplayer.app.ui.pages.fmtTime
import xyz.linplayer.app.ui.theme.Dim
import xyz.linplayer.app.ui.theme.LpIcons
import xyz.linplayer.app.ui.theme.Lp
import xyz.linplayer.app.ui.theme.LpR as R
import xyz.linplayer.app.ui.theme.Sp

private const val OSD_HIDE_MS = 5000L

/**
 * 定方向要攒够的距离。
 *
 * ★ 比系统的 touchSlop(约 8dp,那是「算不算拖动」的阈值)大得多 ——
 *   这里要判的是「往哪个方向拖」,而人起手的那一小段几乎必然是斜的。
 */
private val DRAG_SLOP = 28.dp

/**
 * 竖滑走完整个量程要划几屏。1.4 = 比一屏还多划四成。
 *
 * ★ 1.0(上一版)意味着划过半屏音量就从 0 到满,而看片时手是搭在屏幕上的,
 *   稍微一动就是一大格 —— 用户说的「太敏感、拖泥带水」有一半是这个数。
 */
private const val VERTICAL_TRAVEL = 1.4f

/** 手势方向。定下来就不再改。 */
internal enum class DragAxis { H, V }

/**
 * 这一次手势往哪个方向走。`null` = 还没攒够,继续攒。
 *
 * ☠ 判据是「**累计**位移谁先攒够」,不是「这一帧谁大」。后者每帧重判,
 *   手指稍斜就在两个方向之间来回跳 —— 那正是「左右滑顺带把音量也调了」。
 * ★ [ratio] 要求主方向比副方向多出一截:45° 斜划什么都不该触发,
 *   而不是随机落到其中一边。
 */
internal fun lockAxis(dx: Float, dy: Float, slop: Float, ratio: Float = 1.7f): DragAxis? {
    val ax = kotlin.math.abs(dx)
    val ay = kotlin.math.abs(dy)
    return when {
        ax >= slop && ax >= ay * ratio -> DragAxis.H
        ay >= slop && ay >= ax * ratio -> DragAxis.V
        else -> null
    }
}

/** 转屏没落定就一直黑着不行,这是上限。分屏 / 折叠屏上方向请求可能根本不生效。 */
private const val TurnGiveUpMs = 900L

/** 退场时给系统转屏留的那一下。它只要够系统拍下「转之前那一帧」就行。 */
private const val TurnSettleMs = 150L

/**
 * 现在这个方向和想要的方向对不上,也就是「正在转 / 马上要转」。
 *
 * `want == null` 是**不知道**(strm / 网盘源拿不到宽高),那时什么都不做 ——
 * 不知道方向却把界面黑起来,是拿一个猜测去换一段黑屏。
 */
internal fun turningTo(want: Boolean?, portrait: Boolean): Boolean =
    want != null && want != !portrait

/**
 * 整机下行网速,一秒一采,采到就回调。
 *
 * ★ 口径是**整机**(TrafficStats 全设备计数),不是这一条流 —— 用户要看的是
 *   「现在到底还有没有在下东西」,而播放中同时还有封面、弹幕、上报在跑。
 * ★ 取不到(有的 ROM 返回 UNSUPPORTED)就一直不回调,界面上那一格整个不画。
 *   摆一个恒为 0 的读数比不摆更糟。
 */
private const val SP_MIN = 0.25
private const val SP_MAX = 4.0

/**
 * 播放页 + OSD(U1.6)。
 *
 * 横屏走**九宫格**【用户定 2026-07-28】,竖屏走「视频占顶部 16:9 + 下面内容区」——
 * 两套布局不是一套的缩放。
 *
 * ☠ 面板打开期间**上下栏一动不动**:「点出去闪一下」的根因是 scrim 盖在了 OSD 上面
 * (层级问题),不是显隐逻辑。OSD 必须抬到 scrim 之上。
 *
 * ★ **两个内核**【用户定 2026-09-06】:mpv(核心层里的 libmpv)与 ExoPlayer。
 *   分叉点**只有「谁去解码渲染」这一处** —— 取流、续播位置、上报全都还走核心层的
 *   `player.play`(带 `engine`)。整页只有三处 if:视频层、状态从哪来、控制发给谁。
 *   各写一个播放页的下场是「换个内核续播就不对了」。
 */
@Composable
fun PlayerPage(nav: NavController, entry: NavBackStackEntry) {
    val route = entry.toRoute<Route.Player>()
    val app = LocalApp.current
    val scope = rememberCoroutineScope()
    val ctx = LocalContext.current
    val activity = ctx as? Activity
    val portrait = LocalConfiguration.current.orientation == Configuration.ORIENTATION_PORTRAIT

    /* 壁纸的三个暂停条件之一(D443)。取**页面在不在**而不是插件的
       `player.start` / `player.end`:那两条事件只在核心层的插件运行时里发,
       过不了 FFI;而 ExoPlayer 那一路连 `player.status` 都不发。 */
    DisposableEffect(Unit) {
        xyz.linplayer.app.ui.plugin.WallpaperGate.set(xyz.linplayer.app.ui.plugin.WallpaperGate.PLAYER, true)
        onDispose { xyz.linplayer.app.ui.plugin.WallpaperGate.set(xyz.linplayer.app.ui.plugin.WallpaperGate.PLAYER, false) }
    }

    // 高频播放进度与网速装入 @Stable 时钟持有者，PlayerPage 组合期零读取，彻底消除 4Hz 整页重组风暴
    val clock = remember { PlaybackClock() }
    var duration by remember { mutableDoubleStateOf(0.0) }
    var paused by remember { mutableStateOf(false) }
    var buffering by remember { mutableStateOf(true) }
    /** ☠ 「时间真的往前走了」才撤黑幕,不是 `position > 0`。 */
    var everMoved by remember { mutableStateOf(false) }
    var speed by remember { mutableStateOf(1.0) }
    var osd by remember { mutableStateOf(true) }
    var locked by remember { mutableStateOf(false) }
    var panel by remember { mutableStateOf<String?>(null) }
    var showStats by remember { mutableStateOf(false) }
    var surfaceTargetFps by remember { mutableStateOf(0f) }
    var detectedSrcFps by remember { mutableStateOf(0.0) }
    var interpChangeTick by remember { mutableIntStateOf(0) }
    var dmSearch by remember { mutableStateOf(false) }
    var srcSwitch by remember { mutableStateOf(false) }

    // 页内连播/切集状态：不退回详情页即可直接切上一集/下一集/跳过片尾自动连播
    val fileSrcObj = remember(route.fileSrc) {
        route.fileSrc?.let { runCatching { kotlinx.serialization.json.Json.parseToJsonElement(it).obj() }.getOrNull() }
    }
    val isFileBrowse = fileSrcObj != null
    val fileServerId = remember(fileSrcObj) { fileSrcObj.str("server_id").orEmpty() }
    val fileServerName = remember(fileSrcObj) {
        fileSrcObj.str("server_name")?.takeIf { it.isNotBlank() }
            ?: xyz.linplayer.app.ui.pages.SourceBrowseQueue.serverName.ifBlank { "夸克网盘" }
    }
    val fileKind = remember(fileSrcObj) {
        fileSrcObj.str("kind")?.takeIf { it.isNotBlank() }
            ?: xyz.linplayer.app.ui.pages.SourceBrowseQueue.kind.ifBlank { "quark" }
    }
    val fileDirPath = remember(fileSrcObj) {
        fileSrcObj.str("dir_path")?.takeIf { it.isNotBlank() }
            ?: xyz.linplayer.app.ui.pages.SourceBrowseQueue.dirPath
    }
    var fileQualityPref by remember(route.itemId, fileSrcObj) {
        mutableStateOf(fileSrcObj.str("quality_id")?.ifBlank { "original" } ?: "original")
    }
    var sourceQualities by remember(route.itemId) {
        mutableStateOf<List<Triple<String, String?, String>>>(emptyList())
    }

    var activeItemId by remember(route.itemId) { mutableStateOf(route.itemId) }
    var activeTitle by remember(route.itemId) { mutableStateOf(route.title) }
    var activeVersionId by remember(route.itemId) { mutableStateOf(route.versionId) }
    var activeSeasonId by remember(route.itemId) { mutableStateOf<String?>(null) }
    var activeSeriesId by remember(route.itemId) { mutableStateOf<String?>(null) }
    var activeSeriesName by remember(route.itemId) { mutableStateOf<String?>(null) }
    var exitCommitted by remember(route.itemId) { mutableStateOf(false) }
    var seasonEpisodes by remember(route.itemId) {
        mutableStateOf(
            if (isFileBrowse) xyz.linplayer.app.ui.pages.SourceBrowseQueue.toItems()
            else emptyList()
        )
    }
    var switchingEpisode by remember(route.itemId) { mutableStateOf(false) }
    var pendingWatchedId by remember(route.itemId) { mutableStateOf<String?>(null) }
    var pendingWatchedDur by remember(route.itemId) { mutableStateOf(0.0) }

    /** 弹幕密度。空表 = 不画(关了热力图、或者这一集没弹幕)。 */
    var heat by remember { mutableStateOf<List<Float>>(emptyList()) }
    /* 语料换了要重取一次。**跟着弹幕开关和热力图开关走**,不做轮询 ——
       密度是一集一份的静态数据,每秒问一次纯属白烧。 */
    LaunchedEffect(DanmakuStyle.enabled.value, DanmakuStyle.heatmap.value, DanmakuStyle.layout.value, duration, activeItemId) {
        heat = if (!DanmakuStyle.enabled.value || !DanmakuStyle.heatmap.value) emptyList()
        else runCatching {
            app.call("player.danmakuHeatmap", args("buckets" to 120, "duration" to duration))
        }.getOrNull().arr().mapNotNull {
            (it as? kotlinx.serialization.json.JsonPrimitive)?.content?.toFloatOrNull()
        }
    }
    /* ☠ **弹幕要自己加载,不能等用户去拨那个开关。**
       上一版只有「拨开关」和「重新匹配」两条路会去匹配 —— 而开关是**落库**的:
       用户上一集打开过,这一集进来面板上写着「已打开」,却一条弹幕都没取。
       表现就是「不会自动加载弹幕」,而且看上去还像是开着的。
       ★ 挂在 activeItemId 上:换一集就重来一遍。匹配不上不弹错(九成片子没弹幕)。 */
    LaunchedEffect(activeItemId) {
        if (!isFileBrowse) startDanmakuFor(app, activeItemId)
    }
    val seekingActive by remember { derivedStateOf { clock.seekPreview.value != null } }
    var volume by remember { mutableFloatStateOf(1f) }
    /* 亮度自己存一份。**不能每次去读 `window.attributes`** —— 没设过时它是 -1
       (「跟随系统」),拿 -1 当起点算增量的话第一下会直接跳到最暗。 */
    var brightness by remember { mutableFloatStateOf(-1f) }
    /** 长按 2× 倍速状态与双击快退/快进短提示。 */
    var longPressBoost by remember { mutableStateOf(false) }
    var boostSavedSpeed by remember { mutableDoubleStateOf(1.0) }
    var tapFeedback by remember { mutableStateOf<String?>(null) }
    var osdInteractionTick by remember { mutableIntStateOf(0) }
    var sliderDragging by remember { mutableStateOf(false) }
    var lockIconVisible by remember { mutableStateOf(true) }
    var lastBackPressMs by remember { mutableLongStateOf(0L) }
    val inPip by app.inPip.collectAsState()
    /** 起播失败(一次都没出画就 eof)。**不许静默退回去**。 */
    var openFailed by remember { mutableStateOf(false) }
    /** 失败时给用户看的**具体原因**,不是「原因在日志里」。见 [failureDiag]。 */
    var failReason by remember { mutableStateOf<String?>(null) }

    /* 退场:**先松方向锁、等屏幕转回去,再 pop**。
       直接 pop 的话系统拍到的是详情页横着的第一帧,转过来就是用户说的「反之也有」;
       在这儿转,拍到的是播放页那块黑幕。等的这一下顺带把 OSD 撤了(见 [leaving])。 */
    fun persistFileHistory(id: String, titleStr: String, pos: Double, dur: Double, finished: Boolean = false) {
        if (!isFileBrowse || id.isBlank()) return
        xyz.linplayer.app.ui.pages.SourceProgressStore.saveProgress(ctx, "quark:$id", pos, dur, finished)
        xyz.linplayer.app.ui.pages.saveSourceHistoryFireAndForget(
            app = app,
            serverId = fileServerId,
            serverName = fileServerName,
            sourceKind = fileKind,
            fileId = id,
            name = titleStr,
            dirPath = fileDirPath,
            posSecs = pos,
            durSecs = dur,
            finished = finished,
            raw = xyz.linplayer.app.ui.pages.SourceBrowseQueue.rawById[id],
        )
    }

    var leaving by remember { mutableStateOf(false) }
    val leave: () -> Unit = { leaving = true }
    LaunchedEffect(leaving) {
        if (!leaving) return@LaunchedEffect
        // 先于 nav.popBackStack() 同步写入本地进度与播放事件，确保详情页退场动画第 1 帧即读到最新进度与当前集
        if (!exitCommitted) {
            val pos = clock.position.doubleValue
            val dur = duration
            val reported = if (dur > 0 && pos >= dur - 2) dur else pos
            if (everMoved || reported > 0.5) {
                exitCommitted = true
                if (isFileBrowse) {
                    persistFileHistory(activeItemId, activeTitle, reported, dur)
                } else {
                    app.updatePlaybackProgressLocal(
                        itemId = activeItemId,
                        seasonId = activeSeasonId,
                        posSecs = reported,
                        durSecs = dur,
                        seriesId = activeSeriesId,
                    )
                    app.notifyInvalidate("library")
                }
            }
        }
        activity?.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
        delay(TurnSettleMs)
        nav.popBackStack()
    }

    /* 内核。★ 进播放页时读一次就**钉住**(`remember` 不带 key):
       播到一半用户去设置里改了内核,回来时这一片的状态机会当场换一套
       —— 位置、时长、暂停三个值来源全变,而 ExoPlayer 手里根本没有这一片。
       所以设置页那一行明说「退出当前播放再进才生效」。 */
    // 数据源与网盘浏览源播放只走 mpv:取流、解析、请求头与多线程预取都在核心层,ExoPlayer 拿不到这些
    val engine = remember { if (route.src != null || isFileBrowse) "mpv" else route.engine ?: xyz.linplayer.app.data.UiPrefs.engine.value }
    /* 字幕样式要在**画第一句字幕之前**就位。晚一步的表现是「进来先按默认样式画几句,
       打开一次面板才变过来」—— 而用户明明上一集就调好了。
       只读一次:它落在核心层配置里,一次会话内不会自己变。 */
    LaunchedEffect(Unit) { if (!SubStyle.loaded.value) SubStyle.load(app) }
    /* 字幕语言偏好。**要在建 ExoPlayer 之前读到** —— ExoPlayer 的轨道选择是
       「参数变了才重选」,建完再补一次也行,但首帧那几秒会没有字幕。
       `null` = 还没读到,`""` = 没有语言偏好(那是**默认状态**,不是「关了字幕」)。 */
    var subLangPref by remember { mutableStateOf<String?>(null) }
    /* ☠ **「关字幕」的开关是 `sub_enabled`,不是「语言偏好为空」。**
       核心层的 `sub_lang` 是 `*string`、默认 null,含义是「没偏好,随便挑一条」;
       上一版拿它是不是空串当关闭判据,于是**从没设过语言的人**(绝大多数)
       整条字幕链被关死:libass 不开、兜底选轨不选、外挂 ASS 不取。
       真机日志里就是那句 `libass 不走这条路: available=true subOff=true`。 */
    var subOff by remember { mutableStateOf(false) }
    LaunchedEffect(Unit) {
        val p = runCatching { app.call("prefs.getPrefs") }.getOrNull().obj()
        subLangPref = p.str("sub_lang") ?: ""
        subOff = p.boolOrNull("sub_enabled") == false
    }
    val exo = rememberExoPlayer(engine == "exo", subLangPref)
    /* 画面比例【用户定 2026-09-07】。★ **不持久化** —— 和画面增强档位同一条口径:
       它是「这一片这一次这么看」,记住的话下一片莫名其妙就是 4:3。 */
    var videoFit by remember { mutableStateOf(VideoFit.Source) }
    /* 片源比例。**起手就是详情页带过来的那一份**(`Route.Player.ar`),
       0 = 详情页也不知道(strm / 网盘源常见),那时下面那个 LaunchedEffect 去问一次。 */
    var srcAr by remember(route.itemId) { mutableFloatStateOf(route.ar) }
    // 优先复用详情页已落盘的本地持久化缓存（0ms 拿整季分集与标题，零重复请求极空间）
    LaunchedEffect(activeItemId) {
        if (route.src != null || isFileBrowse) {
            PlaybackService.updateArtwork("", emptyList())
            return@LaunchedEffect
        }
        val detailObj = app.cachedBlock(
            "detail_v1:$activeItemId",
            300_000L,
            "emby.itemDetail",
            args("item_id" to activeItemId),
        ).valueOrNull.obj()
        val sid = detailObj.str("season_id")
        if (!sid.isNullOrBlank()) activeSeasonId = sid
        val serId = detailObj.str("series_id")?.takeIf { it.isNotBlank() }
        if (serId != null) activeSeriesId = serId
        val sName = detailObj.str("series_name")?.takeIf { it.isNotBlank() }
        if (sName != null) activeSeriesName = sName
        val epName = detailObj.str("name")?.takeIf { it.isNotBlank() }
        val sNo = detailObj.long("season_no")
        val eNo = detailObj.long("episode_no")
        if (sName != null && eNo != null) {
            val tag = if (sNo != null) "S${sNo}E${eNo}" else "E${eNo}"
            activeTitle = listOfNotNull(sName, tag, epName).joinToString(" · ")
        } else if (epName != null && activeTitle.isBlank()) {
            activeTitle = epName
        }
        // 更新通知栏/锁屏媒体封面（优先竖版 Primary 海报，适配状态栏 1:1 封面框；缺失时回落横版 Backdrop）
        val directPoster = detailObj.str("poster_url")?.takeIf { it.isNotBlank() }
        val directBackdrop = detailObj.str("backdrop_url")?.takeIf { it.isNotBlank() }
        val artUrls = if (serId != null) {
            listOfNotNull(
                app.imageUrl(serId, "Primary", 512),
                directPoster?.let { app.proxiedImage(it, 512) },
                app.imageUrl(activeItemId, "Primary", 512),
                app.imageUrl(serId, "Backdrop", 512),
                directBackdrop?.let { app.proxiedImage(it, 512) },
            )
        } else {
            listOfNotNull(
                directPoster?.let { app.proxiedImage(it, 512) },
                app.imageUrl(activeItemId, "Primary", 512),
                directBackdrop?.let { app.proxiedImage(it, 512) },
                app.imageUrl(activeItemId, "Backdrop", 512),
            )
        }.distinct()
        PlaybackService.updateArtwork(serId ?: activeItemId, artUrls)
    }
    LaunchedEffect(activeSeasonId) {
        val sid = activeSeasonId ?: return@LaunchedEffect
        seasonEpisodes = app.fetchSeasonEpisodesCached(sid) { updated ->
            if (activeSeasonId == sid) seasonEpisodes = updated
        }
    }
    val curEpIdx = remember(seasonEpisodes, activeItemId) {
        seasonEpisodes.indexOfFirst { it.id == activeItemId }
    }
    val prevEp = remember(seasonEpisodes, curEpIdx) {
        if (curEpIdx > 0) seasonEpisodes[curEpIdx - 1] else null
    }
    val nextEp = remember(seasonEpisodes, curEpIdx) {
        if (curEpIdx >= 0 && curEpIdx + 1 < seasonEpisodes.size) seasonEpisodes[curEpIdx + 1] else null
    }
    val hasEpisodes = seasonEpisodes.isNotEmpty()
    val latestNextEp by rememberUpdatedState(nextEp)
    val latestActiveId by rememberUpdatedState(activeItemId)
    val latestActiveSeason by rememberUpdatedState(activeSeasonId)
    val latestActiveSeries by rememberUpdatedState(activeSeriesId)
    val latestDur by rememberUpdatedState(duration)
    val latestEverMoved by rememberUpdatedState(everMoved)
    val latestExitCommitted by rememberUpdatedState(exitCommitted)

    // 跳过片头 / 片尾状态提前声明，便于切集函数统一重置
    var introRange by remember(route.itemId) { mutableStateOf<ClosedFloatingPointRange<Double>?>(null) }
    var outroRange by remember(route.itemId) { mutableStateOf<ClosedFloatingPointRange<Double>?>(null) }
    var skipAuto by remember(route.itemId) { mutableStateOf(false) }
    var skipWhat by remember(route.itemId) { mutableStateOf<String?>(null) }
    var skipRefreshTick by remember(route.itemId) { mutableStateOf(0) }
    var skippedIntro by remember(route.itemId) { mutableStateOf(false) }
    var skippedOutro by remember(route.itemId) { mutableStateOf(false) }
    var sleepTimerMode by remember { mutableStateOf("off") }
    var sleepEpStoppedId by remember { mutableStateOf<String?>(null) }

    fun switchToEpisode(ep: xyz.linplayer.app.data.Item, markCurrentWatched: Boolean = false, toastMsg: String? = null) {
        if (switchingEpisode || ep.id == activeItemId) return
        val outgoingPos = clock.position.doubleValue
        val outgoingId = activeItemId
        val outgoingTitle = activeTitle
        if (isFileBrowse) {
            persistFileHistory(outgoingId, outgoingTitle, outgoingPos, duration, finished = markCurrentWatched)
        } else if (markCurrentWatched) {
            pendingWatchedId = outgoingId
            pendingWatchedDur = duration
            // 播完/跳过片尾自动连播切下一集时，0ms 原地把上一集标为已看并清零断点，退回详情页立刻亮绿勾
            app.updatePlaybackProgressLocal(
                itemId = outgoingId,
                seasonId = activeSeasonId,
                posSecs = duration,
                durSecs = duration,
                forcePlayed = true,
                seriesId = activeSeriesId,
            )
            app.notifyInvalidate("library")
        } else if (outgoingPos > 2.0) {
            // 手动切集时先 0ms 原地更新本地缓存进度，再后台上报上一集断点
            app.updatePlaybackProgressLocal(
                itemId = outgoingId,
                seasonId = activeSeasonId,
                posSecs = outgoingPos,
                durSecs = duration,
                seriesId = activeSeriesId,
            )
            app.notifyInvalidate("library")
            app.bg.launch {
                runCatching { app.call("emby.reportProgress", args("pos" to outgoingPos, "paused" to true)) }
            }
        }
        // ExoPlayer 切集前先停掉旧流，避免新集加载期间继续播旧集声音并污染 everMoved/duration
        exo?.let { e ->
            e.stop()
            e.clearMediaItems()
        }
        switchingEpisode = true
        everMoved = false
        buffering = true
        clock.position.doubleValue = 0.0
        duration = 0.0
        clock.bufferedPos.doubleValue = 0.0
        clock.seekPreview.value = null
        introRange = null
        outroRange = null
        skipWhat = null
        skippedIntro = false
        skippedOutro = false
        panel = null
        activeVersionId = null
        val epTag = "S${ep.seasonNo ?: 1}E${ep.episodeNo ?: 1}"
        activeTitle = if (isFileBrowse) ep.name else listOfNotNull(
            activeSeriesName?.takeIf { it.isNotBlank() },
            epTag,
            ep.name.takeIf { it.isNotBlank() },
        ).joinToString(" · ")
        activeItemId = ep.id
        if (!toastMsg.isNullOrBlank()) app.toast(toastMsg, ToastKind.Ok)
    }

    /* 沉浸式:**两个内核都要**【用户报 2026-09-07】，并在 ON_RESUME 重新隐藏系统栏、ON_STOP 非画中画时自动暂停。 */
    val lifecycleOwner = androidx.lifecycle.compose.LocalLifecycleOwner.current
    DisposableEffect(activity, lifecycleOwner) {
        val w = activity?.window
        val ctl = w?.let { androidx.core.view.WindowInsetsControllerCompat(it, it.decorView) }
        fun hideBars() {
            ctl?.systemBarsBehavior =
                androidx.core.view.WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
            ctl?.hide(androidx.core.view.WindowInsetsCompat.Type.systemBars())
        }
        hideBars()
        val obs = androidx.lifecycle.LifecycleEventObserver { _, ev ->
            when (ev) {
                androidx.lifecycle.Lifecycle.Event.ON_RESUME -> {
                    app.inPip.value = activity?.isInPictureInPictureMode == true
                    PlaybackService.setForegroundState(false, xyz.linplayer.app.data.UiPrefs.backgroundPlay.value)
                    if (!app.inPip.value) hideBars()
                }
                androidx.lifecycle.Lifecycle.Event.ON_STOP -> {
                    val nowPip = activity?.isInPictureInPictureMode == true
                    app.inPip.value = nowPip
                    val bgPlay = xyz.linplayer.app.data.UiPrefs.backgroundPlay.value
                    PlaybackService.setForegroundState(!nowPip, bgPlay)
                    // 仅在非画中画且未开启「熄屏 / 后台播放」时自动暂停；开启后台播放则保持纯音频继续播放
                    if (!nowPip && !bgPlay) {
                        if (exo != null) exo.playWhenReady = false
                        else app.bg.launch { runCatching { app.call("player.setPause", args("paused" to true)) } }
                    }
                }
                else -> Unit
            }
        }
        lifecycleOwner.lifecycle.addObserver(obs)
        onDispose {
            lifecycleOwner.lifecycle.removeObserver(obs)
            PlaybackService.setForegroundState(false, xyz.linplayer.app.data.UiPrefs.backgroundPlay.value)
            app.inPip.value = false
            ctl?.show(androidx.core.view.WindowInsetsCompat.Type.systemBars())
        }
    }

    // 仅起播时启动一次前台服务与权限请求，避免切集重复分配 WakeLock / AudioFocus
    LaunchedEffect(Unit) {
        (activity as? xyz.linplayer.app.MainActivity)?.askNotificationPermission()
        activity?.let { runCatching { PlaybackService.start(it) } }
    }

    val stopFromNotification: () -> Unit = {
        if (exo != null) {
            exo.playWhenReady = false
            exo.stop()
        } else {
            val curPos = clock.position.doubleValue
            app.bg.launch { runCatching { app.call("player.stopPlayback", args("pos" to curPos)) } }
        }
        activity?.let { runCatching { PlaybackService.stop(it) } }
        leave()
    }

    // ExoPlayer 接入系统媒体通知与蓝牙/耳机线控
    DisposableEffect(exo) {
        if (exo != null) {
            PlaybackService.activeBridge = object : PlaybackService.ControlBridge {
                override fun onPlay() { exo.playWhenReady = true }
                override fun onPause() { exo.playWhenReady = false }
                override fun onSeekTo(posSecs: Double) { exo.seekTo((posSecs * 1000).toLong()) }
                override fun onStop() { stopFromNotification() }
            }
        } else {
            PlaybackService.activeBridge = null
        }
        onDispose {
            if (exo != null) PlaybackService.activeBridge = null
        }
    }
    val latestPrevEp by rememberUpdatedState(prevEp)
    val latestSwitchToEpisode by rememberUpdatedState { ep: xyz.linplayer.app.data.Item, msg: String ->
        switchToEpisode(ep, toastMsg = msg)
    }
    val latestStopFromNotification by rememberUpdatedState(stopFromNotification)
    DisposableEffect(prevEp != null, nextEp != null) {
        PlaybackService.setEpisodeNav(
            hasPrev = prevEp != null,
            hasNext = nextEp != null,
            onPrev = {
                latestPrevEp?.let { latestSwitchToEpisode(it, "上一集 · S${it.seasonNo ?: 1}E${it.episodeNo ?: 1}") }
            },
            onNext = {
                latestNextEp?.let { latestSwitchToEpisode(it, "下一集 · S${it.seasonNo ?: 1}E${it.episodeNo ?: 1}") }
            },
            onStop = { latestStopFromNotification() },
        )
        onDispose {
            PlaybackService.setEpisodeNav(false, false, null, null, null)
        }
    }
    LaunchedEffect(exo, activeTitle, paused, duration) {
        if (exo != null) {
            PlaybackService.updateExternalState(
                activeTitle,
                paused,
                (clock.position.doubleValue * 1000).toLong(),
                (duration * 1000).toLong(),
            )
        } else {
            PlaybackService.updateMpvMeta(activeTitle, (duration * 1000).toLong())
        }
    }
    LaunchedEffect(paused, xyz.linplayer.app.data.UiPrefs.autoPip.value) {
        app.wantsPip = !paused && xyz.linplayer.app.data.UiPrefs.autoPip.value
    }
    LaunchedEffect(srcAr) {
        app.pipAspectRatio = srcAr
    }

    // 屏幕常亮(U1.24):播放中不息屏,暂停 / 退出后恢复
    DisposableEffect(paused) {
        val w = activity?.window
        if (!paused) w?.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        else w?.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        onDispose { w?.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON) }
    }

    // 起播读取默认音量与默认倍速（ExoPlayer 与 mpv 口径一致），并复位 mpv 上一片残留比例
    LaunchedEffect(exo) {
        val pf = runCatching { app.call("prefs.getPrefs") }.getOrNull().obj()
        val saved = pf.dbl("player_volume")
        if (saved != null && saved in 0.0..130.0) {
            val v = (saved / 100.0).toFloat().coerceIn(0f, 1f)
            volume = v
            exo?.volume = v
        }
        val defSpeed = pf.dbl("default_speed")
        if (defSpeed != null && defSpeed in 0.5..3.0 && defSpeed != 1.0) {
            speed = defSpeed
            exo?.setPlaybackSpeed(defSpeed.toFloat())
        }
        if (exo == null) {
            runCatching { app.call("player.setAspectRatio", args("ratio" to VideoFit.Source.mpvRatio)) }
        }
    }
    LaunchedEffect(activeItemId) {
        everMoved = false; buffering = true; clock.position.doubleValue = 0.0; duration = 0.0; clock.bufferedPos.doubleValue = 0.0; openFailed = false
        // ☠ 换片必须连 libass 的事件缓存一起清:留着就是把上一集的字幕画给这一集
        Libass.reset()
        app.wantsPip = xyz.linplayer.app.data.UiPrefs.autoPip.value
        try {
            // 若是从上一集片尾/播完连播切过来的，先把上一集标记为已看再起播下一集（杜绝 stopPlayback 竞态）
            val prevId = pendingWatchedId
            if (prevId != null) {
                val prevDur = pendingWatchedDur
                pendingWatchedId = null
                pendingWatchedDur = 0.0
                if (prevDur > 0.0) {
                    runCatching { app.call("emby.reportProgress", args("pos" to prevDur, "paused" to false)) }
                }
                runCatching { app.call("emby.setPlayed", args("item_id" to prevId, "played" to true)) }
                app.invalidateItemMeta(prevId, activeSeasonId)
            }
            runCatching {
                // 详情页选了版本就带上。没选就传空 —— **不许自己回落 versions[0]**,
                // 那会把核心层的版本正则整个跳过
                val a = buildMap<String, Any> {
                    put("item_id", activeItemId)
                    put("engine", engine)
                    activeVersionId?.let { put("media_source_id", it) }
                }
                if (isFileBrowse) {
                    val savedResume = xyz.linplayer.app.ui.pages.SourceProgressStore.getProgress(ctx, "quark:$activeItemId")
                    val rawEl = xyz.linplayer.app.ui.pages.SourceBrowseQueue.rawById[activeItemId]
                    val payload = buildMap<String, kotlinx.serialization.json.JsonElement> {
                        if (fileServerId.isNotEmpty()) put("server_id", kotlinx.serialization.json.JsonPrimitive(fileServerId))
                        put("entry_id", kotlinx.serialization.json.JsonPrimitive(activeItemId))
                        put("entry_name", kotlinx.serialization.json.JsonPrimitive(activeTitle))
                        put("resume_secs", kotlinx.serialization.json.JsonPrimitive(savedResume))
                        put("quality_id", kotlinx.serialization.json.JsonPrimitive(fileQualityPref))
                        if (rawEl != null) put("raw", rawEl)
                    }
                    val resp = app.call("source.play", kotlinx.serialization.json.JsonObject(payload)).obj()
                    val selQ = resp.str("selected_quality_id").orEmpty()
                    if (selQ.isNotEmpty()) {
                        activeVersionId = selQ
                        fileQualityPref = selQ
                    }
                    sourceQualities = resp?.get("qualities").arr().mapNotNull { qe ->
                        val qo = qe.obj() ?: return@mapNotNull null
                        val qid = qo.str("id") ?: return@mapNotNull null
                        val qlbl = qo.str("label") ?: qid
                        val badge = if (qid == "original") "原画" else "转码"
                        Triple(qid, badge, qlbl)
                    }
                    if (speed != 1.0) {
                        runCatching { app.call("player.setSpeed", args("speed" to speed)) }
                    }
                    persistFileHistory(activeItemId, activeTitle, savedResume, duration)
                    return@runCatching
                }
                val src = if (activeItemId == route.itemId) {
                    route.src?.let { kotlinx.serialization.json.Json.parseToJsonElement(it).obj() }
                } else null
                if (src != null) {
                    val pos = src["resume_secs"]?.let { (it as? kotlinx.serialization.json.JsonPrimitive)?.content?.toDoubleOrNull() } ?: 0.0
                    app.call("source.playItem", kotlinx.serialization.json.JsonObject(src.filterKeys { k -> k != "resume_secs" || pos > 0 }))
                    return@runCatching
                }
                val r = app.call("player.play", args(*a.toList().toTypedArray())).obj()
                val url = r.str("play_url")
                if (exo != null && url != null) {
                    exo.load(url, r.dbl("resume_secs") ?: 0.0, r?.get("external_subs"))
                    if (speed != 1.0) exo.setPlaybackSpeed(speed.toFloat())
                    switchingEpisode = false
                    if (!subOff) launch { loadExternalAss(app, r?.get("external_subs")) }
                    launch { loadEmbeddedFonts(url) }
                } else if (exo == null && speed != 1.0) {
                    runCatching { app.call("player.setSpeed", args("speed" to speed)) }
                }
            }.onFailure { app.report(it); if (route.src != null) srcSwitch = true }
        } finally {
            switchingEpisode = false
        }
    }
    /* 数据源播放失败**不自动切线路**,直接弹换源列表让用户选(D263)。
       进度带过去:从别的源接着看同一集。 */
    if (srcSwitch) route.src?.let { raw -> xyz.linplayer.app.ui.pages.SourcePlayFailed(nav, raw, clock.position.doubleValue) { srcSwitch = false } }

    /* ExoPlayer 那条路的状态:**轮询 4 Hz**,和 mpv 的 `player.status` 同频。
       ★ 只能在主线程读 ExoPlayer(它是单线程模型),`LaunchedEffect` 正好跑在
         composition 的调度器上,也就是主线程 —— 挪到别的 dispatcher 会当场抛
         「Player is accessed on the wrong thread」。 */
    LaunchedEffect(exo, activeItemId) {
        val e = exo ?: return@LaunchedEffect
        while (true) {
            if (switchingEpisode) {
                delay(100)
                continue
            }
            val p = e.currentPosition / 1000.0
            if (advancedNaturally(clock.position.doubleValue, p)) everMoved = true
            clock.position.doubleValue = p
            e.duration.takeIf { it > 0 }?.let { duration = it / 1000.0 }
            clock.bufferedPos.doubleValue = (e.bufferedPosition.coerceAtLeast(0L) / 1000.0)
            paused = !e.playWhenReady
            buffering = e.playbackState == androidx.media3.common.Player.STATE_BUFFERING
            PlaybackService.updateExternalState(
                activeTitle,
                paused,
                (p * 1000).toLong(),
                (duration * 1000).toLong(),
            )
            // 起播失败要**说出来**,不许静默退回去 —— 和 mpv 那条同一条口径
            e.playerError?.let { err ->
                failReason = "ExoPlayer:" + (err.errorCodeName) + " " + (err.message ?: "")
                openFailed = true
                return@LaunchedEffect
            }
            if (e.playbackState == androidx.media3.common.Player.STATE_ENDED && !switchingEpisode) {
                if (everMoved) {
                    val nxt = if (xyz.linplayer.app.data.UiPrefs.mobileAutoNext.value) latestNextEp else null
                    if (nxt != null) {
                        switchToEpisode(nxt, markCurrentWatched = true, toastMsg = "即将播放下一集 · S${nxt.seasonNo ?: 1}E${nxt.episodeNo ?: 1}")
                    } else {
                        leave()
                    }
                } else {
                    openFailed = true
                }
                return@LaunchedEffect
            }
            delay(if (paused) 1000 else 250)
        }
    }

    // 补帧跑不动 / 这一集不该补:核心层撤档后发这条,原因原样给用户；同时同步刷新率目标
    LaunchedEffect(engine) {
        if (exo != null) return@LaunchedEffect
        app.core.events.collect { ev ->
            when (ev.name) {
                "player.fileLoaded" -> interpChangeTick++
                "player.interpReverted" -> {
                    interpChangeTick++
                    app.toast((ev.data as? JsonObject).str("note") ?: "补帧已关闭", ToastKind.Error)
                }
            }
        }
    }

    // 监听当前屏幕真实刷新率并上报核心层（供 mpv 原生平滑 override-display-fps 使用）
    val playerView = androidx.compose.ui.platform.LocalView.current
    val matchFrameRate = xyz.linplayer.app.data.UiPrefs.matchFrameRate.value
    DisposableEffect(engine, playerView) {
        if (exo != null) return@DisposableEffect onDispose { }
        val dm = playerView.context.getSystemService(Context.DISPLAY_SERVICE) as? DisplayManager
        val reportHz = {
            val hz = playerView.display?.refreshRate ?: 0f
            if (hz > 1f) {
                scope.launch {
                    runCatching { app.call("player.setDisplayHz", args("display_hz" to hz.toDouble())) }
                }
            }
        }
        reportHz()
        val listener = object : DisplayManager.DisplayListener {
            override fun onDisplayAdded(displayId: Int) = Unit
            override fun onDisplayRemoved(displayId: Int) = Unit
            override fun onDisplayChanged(displayId: Int) {
                val curId = playerView.display?.displayId
                if (curId == null || curId == displayId) reportHz()
            }
        }
        dm?.registerDisplayListener(listener, Handler(Looper.getMainLooper()))
        onDispose { dm?.unregisterDisplayListener(listener) }
    }

    // Android 11+ Surface.setFrameRate 目标帧率同步：
    // - FXFG Vulkan 开启时必须释放为 0f（默认高刷），否则按源帧率 24fps 锁屏会让 LTPO 降频到 24/48Hz，
    //   导致 FXFG 算出的 72/96fps 帧根本上不了屏。
    // - 有 OpenCL 倍数时按倍频，否则按源帧率交由 LTPO 整倍锁定。
    val fxfgMultNow = xyz.linplayer.app.data.UiPrefs.fxfgMult.value
    LaunchedEffect(engine, activeItemId, matchFrameRate, interpChangeTick, fxfgMultNow) {
        if (exo != null) return@LaunchedEffect
        val delays = longArrayOf(0L, 300L, 600L, 1200L)
        for (waitMs in delays) {
            if (waitMs > 0L) delay(waitMs)
            val opts = runCatching { app.call("player.opts") }.getOrNull().obj() ?: continue
            val srcFps = optDouble(opts, "container-fps")
            if (srcFps > 1.0) {
                detectedSrcFps = srcFps
                if (!matchFrameRate || fxfgMultNow != 0) {
                    surfaceTargetFps = 0f
                } else {
                    val vf = cleanOpt(opts, "vf")
                    val multi = if (vf.contains("lpinterp", ignoreCase = true)) {
                        Regex("""multi=([2-4])""").find(vf)?.groupValues?.get(1)?.toIntOrNull() ?: 1
                    } else {
                        1
                    }
                    surfaceTargetFps = (srcFps * multi).toFloat()
                }
                break
            }
        }
        if (!matchFrameRate || fxfgMultNow != 0) {
            surfaceTargetFps = 0f
        }
    }

    // 订阅 player.status(4 Hz)。**不轮询**
    LaunchedEffect(engine) {
        if (exo != null) return@LaunchedEffect
        app.core.events.collect { ev ->
            if (ev.name == "player.sleepTimer") {
                val o = ev.data as? JsonObject ?: return@collect
                val kind = o.str("event")
                val mode = o.str("mode") ?: "off"
                sleepTimerMode = if (kind == "triggered") "off" else mode
                if (kind == "triggered") app.toast("睡眠定时已到，已自动暂停", ToastKind.Ok)
                return@collect
            }
            if (ev.name != "player.status") return@collect
            if (switchingEpisode) return@collect
            val o = ev.data as? JsonObject
            val p = o.dbl("position") ?: 0.0
            if (advancedNaturally(clock.position.doubleValue, p)) everMoved = true
            clock.position.doubleValue = p
            duration = o.dbl("duration") ?: duration
            val cacheAhead = o.dbl("cache_secs") ?: 0.0
            if (cacheAhead > 0.0) clock.bufferedPos.doubleValue = (p + cacheAhead).coerceAtMost(duration.coerceAtLeast(p))
            paused = o.bool("paused")
            buffering = o.bool("buffering")
            /* ☠ 判播完必须读 eof —— keep-open 下 END_FILE 永远不发。
               ★ 播完一集优先无缝连播下一集；只有没有下一集（电影或季终）或开启「播完本集睡眠定时」才停止连播。 */
            if (o.bool("eof")) {
                if (sleepEpStoppedId == activeItemId) return@collect
                if (everMoved) {
                    if (sleepTimerMode == "episode") {
                        sleepEpStoppedId = activeItemId
                        sleepTimerMode = "off"
                        scope.launch {
                            runCatching { app.call("player.setPause", args("paused" to true)) }
                            runCatching { app.call("player.setSleepTimer", args("mode" to "off")) }
                        }
                        app.toast("睡眠定时：本集已播完，已停止连播", ToastKind.Ok)
                    } else {
                        val nxt = if (xyz.linplayer.app.data.UiPrefs.mobileAutoNext.value) latestNextEp else null
                        if (nxt != null) {
                            switchToEpisode(nxt, markCurrentWatched = true, toastMsg = "即将播放下一集 · S${nxt.seasonNo ?: 1}E${nxt.episodeNo ?: 1}")
                        } else {
                            leave()
                        }
                    }
                } else {
                    failReason = failureDiag(app)
                    openFailed = true
                }
            }
        }
    }

    // 4 秒兜底放行:但**放行前必须先确认不在等缓冲**
    LaunchedEffect(activeItemId) {
        delay(4000)
        if (!buffering) everMoved = true
    }
    /* 12 秒**无条件**撤黑幕。 */
    LaunchedEffect(activeItemId) {
        delay(12_000)
        everMoved = true
    }

    // OSD 自动收起 5000ms：面板开着、暂停、正在拖进度条/跟手滑动或刚发生点击交互时不收起
    LaunchedEffect(osd, panel, paused, sliderDragging, seekingActive, osdInteractionTick) {
        if (!osd || panel != null || paused || sliderDragging || seekingActive) return@LaunchedEffect
        delay(OSD_HIDE_MS)
        osd = false
    }

    // 锁屏解锁按钮 3 秒后自动隐藏，轻点画面重新唤出
    LaunchedEffect(locked, lockIconVisible) {
        if (!locked || !lockIconVisible) return@LaunchedEffect
        delay(3000)
        lockIconVisible = false
    }

    // 双击快退/快进短提示自动消隐
    LaunchedEffect(tapFeedback) {
        if (tapFeedback != null) {
            delay(800)
            tapFeedback = null
        }
    }

    // 进度上报:播放中每 10s 一次 + 暂停 / 退出各一次
    LaunchedEffect(activeItemId) {
        while (true) {
            delay(10_000)
            val curP = clock.position.doubleValue
            if (!paused && curP > 0) {
                if (isFileBrowse) {
                    persistFileHistory(activeItemId, activeTitle, curP, duration)
                } else runCatching {
                    app.call("emby.reportProgress", args("pos" to curP, "paused" to paused))
                }
            }
        }
    }
    val latestActiveTitle by rememberUpdatedState(activeTitle)
    DisposableEffect(route.itemId) {
        onDispose {
            app.wantsPip = false
            activity?.let { runCatching { PlaybackService.stop(it) } }
            Libass.reset()
            val finalPos = clock.position.doubleValue
            val finalDur = latestDur
            val finalId = latestActiveId
            val finalSeason = latestActiveSeason
            val finalSeries = latestActiveSeries
            val finalReported = if (finalDur > 0 && finalPos >= finalDur - 2) finalDur else finalPos
            // 兜底提交：若未通过 leave() 提前提交（例如系统关闭/通知栏停止），在 onDispose 时补写本地缓存
            var resolvedSeason = finalSeason
            if (!latestExitCommitted && (latestEverMoved || finalReported > 0.5)) {
                if (isFileBrowse) {
                    persistFileHistory(finalId, latestActiveTitle, finalReported, finalDur)
                } else {
                    resolvedSeason = app.updatePlaybackProgressLocal(
                        itemId = finalId,
                        seasonId = finalSeason,
                        posSecs = finalReported,
                        durSecs = finalDur,
                        seriesId = finalSeries,
                    )
                    app.notifyInvalidate("library")
                }
            }
            // ★ 走 app.bg 不走 scope:后者正在被取消,launch 出去的活一件都不跑
            app.bg.launch {
                runCatching {
                    app.call("player.stopPlayback", args("pos" to finalReported))
                }
                if (!isFileBrowse) {
                    // 上报完成后标记单集与整季分集缓存为待后台 SWR 静默校对（不删本地缓存，0 闪烁；不再重复触发第二次 library 刷新）
                    app.invalidateItemMeta(finalId, resolvedSeason)
                }
            }
        }
    }

    /* 控制分派:整页只有这四个动作要认内核。
       ★ 写成四个具名函数而不是在八个调用点各写一个 if —— 漏一个的表现是
         「换成 ExoPlayer 之后快进不动」,而其它按钮都好使,看着像手势坏了。 */
    var seekBypassTick by remember { mutableStateOf(0) }
    var seekBypassActive by remember { mutableStateOf(false) }
    LaunchedEffect(seekBypassTick) {
        if (seekBypassTick == 0) return@LaunchedEffect
        seekBypassActive = true
        delay(500)
        seekBypassActive = false
    }

    fun doSeek(t: Double, exact: Boolean = false) {
        if (exo != null) exo.seekTo((t * 1000).toLong())
        else {
            seekBypassTick++
            scope.launch {
                val a = if (exact) args("pos" to t, "exact" to true) else args("pos" to t)
                runCatching { app.call("player.seek", a) }
            }
        }
    }
    fun doPause(want: Boolean) {
        if (exo != null) exo.playWhenReady = !want
        else scope.launch { runCatching { app.call("player.setPause", args("paused" to want)) } }
    }
    fun doSpeed(v: Double) {
        if (exo != null) exo.setPlaybackSpeed(v.toFloat())
        else scope.launch { runCatching { app.call("player.setSpeed", args("speed" to v)) } }
    }
    fun doVolume(v: Float, persist: Boolean = true) {
        if (exo != null) {
            exo.volume = v
            if (persist) {
                scope.launch {
                    runCatching { app.call("prefs.setPrefs", args("player_volume" to (v * 100.0))) }
                }
            }
        } else {
            scope.launch {
                runCatching {
                    app.call("player.setVolume", args("volume" to (v * 100).toInt(), "persist" to persist))
                }
            }
        }
    }

    DisposableEffect(exo) {
        PluginPlayer.host = object : PluginPlayer.Host {
            override fun openPanel(which: String) {
                if (locked) return
                panel = PluginPlayer.phoneKind(which, exo != null)
                osd = true
            }
            override fun setOsdVisible(visible: Boolean) {
                if (!locked) osd = visible
            }
        }
        onDispose { PluginPlayer.host = null }
    }

    // 返回键保护：弹幕搜索 → 锁屏拦截 → 抽屉面板 → OSD → 双击返回防误触退出
    BackHandler {
        when {
            dmSearch -> dmSearch = false
            locked -> {
                lockIconVisible = true
                app.toast("已锁屏，请先点击左侧解锁")
            }
            panel != null -> panel = null
            osd -> osd = false
            else -> {
                val now = android.os.SystemClock.elapsedRealtime()
                if (now - lastBackPressMs <= 2000L) {
                    leave()
                } else {
                    lastBackPressMs = now
                    app.toast("再按一次返回退出播放")
                }
            }
        }
    }

    /* ☠ **方向跟着视频比例走,不让用户自己转**【用户定 2026-09-06】。
       横片点播放就自动横过来,竖片保持竖屏 —— 「竖屏起播、横屏观看」是脱裤子放屁。

       ★ 判据在**进这一页之前**就拿得到:详情页手里的 Version 带着 width / height,
         经 `Route.Player.ar` 送过来。上一版是进来之后自己再问一次 `emby.itemMedia` ——
         一次网络往返之后才转,用户看到的就是「竖屏的播放页画好了,再整块转过去」
         (用户 2026-09-12:「有一段从竖屏转向横屏的画面…只会觉得卡」)。
       ★ 拿不到宽高(strm / 网盘源常见)就**什么都不做**,按当前方向起播,
         首帧到了再纠正一次 —— 不许瞎猜一个方向锁上去。
       ★ 用户手动转了就交还系统:锁死会变成「我想竖着看都不行」。 */
    var wantLandscape by remember(route.itemId) {
        mutableStateOf(if (route.ar > 0f) route.ar > 1f else null)
    }
    LaunchedEffect(route.itemId) {
        if (route.ar > 0f || isFileBrowse || route.src != null) return@LaunchedEffect   // 详情页已传比例或非 Emby 片源不必请求 itemMedia
        val v = runCatching { app.call("emby.itemMedia", args("item_id" to route.itemId)) }
            .getOrNull().arr().firstOrNull().obj()
        val vid = v?.get("streams").arr().map { it.obj() }
            .firstOrNull { it.str("type_") == "Video" }
        val w = vid.long("width") ?: return@LaunchedEffect
        val h = vid.long("height") ?: return@LaunchedEffect
        if (w > 0 && h > 0) {
            wantLandscape = w > h
            /* ★ 同一次请求顺手把比例留下来交给 [ExoSurface]。
               它自己那两条(`videoSize` 事件 / 轮询)都要等首帧,而这里在**起播之前**
               就已经拿到了 —— 用户报了三轮的「哪怕选原始比例也还是拉伸」,
               根子就是首帧之前 ratio 恒 0,而 0 只能铺满。 */
            srcAr = w.toFloat() / h
        }
    }
    DisposableEffect(wantLandscape) {
        val a = activity
        val want = wantLandscape
        if (a != null && want != null) {
            // SENSOR_* 而不是 *_LANDSCAPE:锁的是「横着」,不锁是哪一头朝上
            a.requestedOrientation = if (want)
                ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
            else ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT
        }
        onDispose {
            // 退出播放页恢复原方向。留着锁的话整个 App 都跟着横过来了
            a?.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
        }
    }

    /* ☠ **转屏这一下不许让用户看见。**
       系统转屏动画拍的是**转之前那一帧**,再把那张图转过去。所以只要那一帧是
       一整块黑,转屏就等于黑转黑 —— 看不见。黑幕本来就铺着,差的只是 OSD:
       竖版排布先画出来再整块转,正是用户报的「那一段从竖屏转向横屏的画面」。
       转不动的场合(分屏 / 折叠屏 / 无视方向请求的 ROM)最多黑 [TurnGiveUpMs] 就照常画,
       不然那台设备上顶栏永远出不来。 */
    val turning = turningTo(wantLandscape, portrait)
    var turnGaveUp by remember(route.itemId) { mutableStateOf(false) }
    LaunchedEffect(turning) {
        if (turning) {
            turnGaveUp = false
            delay(TurnGiveUpMs)
            turnGaveUp = true
        } else {
            turnGaveUp = false
        }
    }

    /* 网速读数。**在这一层数,不在 OSD 里数**【用户定 2026-09-12:「网速显示要常驻,
       不需要打开再统计再显示,跟随状态栏显隐就行了」】。
       原来它长在 [Osd] 里,而 OSD 是 `AnimatedVisibility` —— 收起来整个退出组合,
       协程被取消;每叫出一次顶栏都是从零开始数一秒,先空着再跳出一个数。 */
    val needNetSpeed = (osd || showStats) && !inPip
    LaunchedEffect(needNetSpeed) {
        if (!needNetSpeed) return@LaunchedEffect
        sampleNetSpeed { clock.netSpeed.value = it }
    }

    // 跳过片头 / 片尾（支持 Emby 章节、在线库与本剧手动设定 skip_overrides）
    LaunchedEffect(activeItemId, duration > 0, skipRefreshTick) {
        if (duration <= 0) return@LaunchedEffect
        val c = runCatching {
            app.call("player.chapterInfo", args("item_id" to activeItemId, "runtime_secs" to duration))
        }.getOrNull().obj()
        fun rangeOf(k: String) = c?.get(k).obj()?.let { o ->
            val s = o.dbl("start"); val e = o.dbl("end")
            if (s != null && e != null && e > s) s..e else null
        }
        introRange = rangeOf("intro")
        outroRange = rangeOf("outro")
        skipAuto = c.bool("skip_auto")
    }

    // 跳过片头 / 片尾触发与越界自动清理（无片头/片尾区间时直接跳过，避免空跑 1Hz snapshotFlow）
    LaunchedEffect(activeItemId, introRange, outroRange, skipAuto, nextEp) {
        if (introRange == null && outroRange == null) {
            skipWhat = null
            return@LaunchedEffect
        }
        snapshotFlow { clock.position.doubleValue.toLong() }
            .distinctUntilChanged()
            .collect {
                if (switchingEpisode) return@collect
                val p = clock.position.doubleValue
                val intro = introRange
                val outro = outroRange
                if (skipWhat == "intro" && (intro == null || p >= intro.endInclusive)) {
                    skipWhat = null
                }
                if (skipWhat == "outro" && (outro == null || p < outro.start - 2.0)) {
                    skipWhat = null
                }
                when {
                    intro != null && !skippedIntro && p >= intro.start && p < intro.endInclusive - 1.0 -> {
                        skippedIntro = true
                        if (skipAuto) {
                            doSeek(intro.endInclusive, exact = true)
                            app.toast("已跳过片头", ToastKind.Ok)
                        } else {
                            skipWhat = "intro"
                        }
                    }
                    outro != null && !skippedOutro && p >= outro.start && p < outro.endInclusive - 1.0 -> {
                        skippedOutro = true
                        if (skipAuto) {
                            val nxt = nextEp
                            if (nxt != null && sleepTimerMode != "episode") {
                                switchToEpisode(nxt, markCurrentWatched = true, toastMsg = "已跳过片尾 · 播放下一集")
                            } else if (nxt != null) {
                                app.toast("睡眠定时：将在本集播完后自动停止", ToastKind.Ok)
                            } else {
                                val targetPos = outro.endInclusive.coerceAtMost((duration - 0.5).coerceAtLeast(0.0))
                                doSeek(targetPos, exact = true)
                                app.toast("已跳过片尾", ToastKind.Ok)
                            }
                        } else {
                            skipWhat = "outro"
                        }
                    }
                }
            }
    }
    LaunchedEffect(skipWhat) {
        val current = skipWhat ?: return@LaunchedEffect
        delay(12_000)
        if (skipWhat == current) skipWhat = null
    }

    // 插件的两个挂载点(SPEC 9.5)。拉不到是空表,播放页照放
    val pluginOverlays = xyz.linplayer.app.ui.plugin.rememberPlayerSurfaces("overlay")
    val pluginPanels = xyz.linplayer.app.ui.plugin.rememberPlayerSurfaces("panel")

    val c = Lp.colors
    /* ☠☠ **这一层不许有不透明底色。**
       `SurfaceView`(非 ZOrderOnTop)的画面是从**窗口下面**透上来的,靠它自己在
       View 树上按 `PorterDuff.CLEAR` 抠一个洞。在它上面刷一层
       `background(Color.Black)` 就是把那个洞重新填死 —— 表现是
       **有声音、没画面、一条错都不报**,和旧栈「透出链四层」记的是同一件事
       (docs/lessons/android.md)。黑底由 Activity 的 windowBackground 承担,
       它在整棵 View 树**下面**,不挡洞。
       这一条是 MP 内核「只有声音没有画面」的第一嫌疑。 */
    Box(Modifier.fillMaxSize()) {
        // 视频层:SurfaceView。Compose 内容天然画在它上面
        // ☠ 两条**互斥**:同时挂的话 mpv 和 ExoPlayer 会各画各的,上面那层赢
        if (exo != null)
            ExoSurface(exo, subOff = subOff, fit = videoFit, hintAr = srcAr,
                m = Modifier.fillMaxSize())
        else {
            val fxfgVideoReady = everMoved || detectedSrcFps > 1.0
            val fxfgAutoBypass = paused || sliderDragging || seekingActive ||
                seekBypassActive || longPressBoost || kotlin.math.abs(speed - 1.0) > 0.01
            VideoSurface(
                app.core,
                Modifier.fillMaxSize(),
                targetFps = surfaceTargetFps,
                matchFrameRate = matchFrameRate,
                fxfgMult = xyz.linplayer.app.data.UiPrefs.fxfgMult.value,
                fxfgHalfFlow = xyz.linplayer.app.data.UiPrefs.fxfgHalfFlow.value,
                fxfgPerf = xyz.linplayer.app.data.UiPrefs.fxfgPerf.value,
                fxfgWide = xyz.linplayer.app.data.UiPrefs.fxfgWide.value,
                fxfgBypass = xyz.linplayer.app.data.UiPrefs.fxfgBypass.value,
                autoBypass = fxfgAutoBypass,
                displayHz = playerView.display?.refreshRate ?: 0f,
                srcFps = detectedSrcFps,
                leaving = leaving,
                turning = turning && !turnGaveUp,
                videoReady = fxfgVideoReady,
                onFxfgError = { msg ->
                    if (!leaving) {
                        xyz.linplayer.app.data.UiPrefs.setFxfgMult(playerView.context, 0)
                        app.toast(msg, ToastKind.Error)
                    }
                },
            )
        }

        /* 弹幕层。**画在这儿而不是交给 mpv** —— 两个内核下都要有,
           而 mpv 的 osd-overlay 在 Exo 那条路上根本不存在(见 DanmakuLayer 顶上那段)。 */
        if (DanmakuStyle.enabled.value) DanmakuLayer(
            DanmakuStyle.layout.value, { clock.position.doubleValue }, paused, speed, Modifier.fillMaxSize(), buffering = buffering)

        /* 插件覆盖层 · 不拦交互的那批。**摆在手势层底下就是穿透**:
           Compose 的命中测试到不了被上层全屏手势盖住的节点,插件里有没有
           `clickable` 都一样 —— 单击呼 OSD、双击暂停、拖进度条照常。 */
        xyz.linplayer.app.ui.plugin.PlayerOverlays(pluginOverlays, interactive = false)


        /* 未出画时的黑幕。**判据是「时间真的往前走了」**。
           ☠☠ **这块布必须有一个撤不掉就自己撤的死线**(见 everMoved 那两个兜底)。
              它是不透明的,一旦「时间不往前走」这个判据被别的 bug 卡住,用户看到的
              就是「有声音、没画面、一直正在缓冲」—— 而画面其实一直在下面好好画着。
              2026-09-07 真出过这一次:安卓上 player.status 一条都发不出去
              (闸用错了标志,见 core/player/player.go 的 pumpStatus),
              位置永远是 0,这块布就永远撤不掉。修好了根因,死线也得留。 */
        if (!everMoved) Box(Modifier.fillMaxSize().background(Color.Black),
            contentAlignment = Alignment.Center) {
            if (openFailed) Column(
                Modifier.padding(horizontal = Sp.x26),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                Text("这一片没能播起来", color = Color.White, fontSize = 16.sp)
                Spacer(Modifier.height(Sp.x8))
                /* ★ **把真正的原因摆在这里**,不是一句「原因在日志里」。
                   上一版那句话等于让用户去导诊断包,而他只想知道是不是自己的问题;
                   对我们这边也一样 —— 「有声音没画面」这类报告拿不到 vo / 解码器
                   的实际取值就只能靠猜,一来一回好几轮。 */
                Dim3(failReason ?: "原因还没拿到。设置 → 存储与数据目录 → 导出日志。", maxLines = 6)
                Spacer(Modifier.height(Sp.x16))
                xyz.linplayer.app.ui.components.LpButton("返回", leave,
                    kind = xyz.linplayer.app.ui.components.BtnKind.Secondary)
            } else Dim3(if (buffering) "正在缓冲…" else "正在打开…")
        }

        // 手势读取最新状态，避免 duration 变化重建 pointerInput 导致拖拽中断或 seekPreview 卡死
        val gestureDur by rememberUpdatedState(duration)
        val gesturePaused by rememberUpdatedState(paused)
        val gestureSpeed by rememberUpdatedState(speed)
        val gestureVol by rememberUpdatedState(volume)
        val gestureBri by rememberUpdatedState(brightness)

        /* 三区手势 + 长按 2× 倍速 + 左右双击 ±10s + 屏幕边缘避让系统手势 */
        if (!locked && !inPip) Box(
            Modifier.fillMaxSize().pointerInput(Unit) {
                detectTapGestures(
                    onPress = {
                        try {
                            awaitRelease()
                        } finally {
                            if (longPressBoost) {
                                longPressBoost = false
                                doSpeed(boostSavedSpeed)
                            }
                        }
                    },
                    onLongPress = {
                        if (!gesturePaused) {
                            boostSavedSpeed = gestureSpeed
                            longPressBoost = true
                            doSpeed(xyz.linplayer.app.data.UiPrefs.mobileHoldSpeed.value)
                        }
                    },
                    onTap = {
                        osd = !osd
                        osdInteractionTick++
                    },
                    onDoubleTap = { offset ->
                        val w = size.width.coerceAtLeast(1)
                        val stepSecs = xyz.linplayer.app.data.UiPrefs.mobileSeekStep.value
                        when {
                            offset.x < w * 0.30f && gestureDur > 0 -> {
                                val target = (clock.position.doubleValue - stepSecs).coerceAtLeast(0.0)
                                doSeek(target)
                                tapFeedback = "« 快退 $stepSecs 秒"
                            }
                            offset.x > w * 0.70f && gestureDur > 0 -> {
                                val target = (clock.position.doubleValue + stepSecs).coerceAtMost(gestureDur)
                                doSeek(target)
                                tapFeedback = "快进 $stepSecs 秒 »"
                            }
                            else -> doPause(!gesturePaused)
                        }
                        osdInteractionTick++
                    },
                )
            }.pointerInput(Unit) {
                val slop = DRAG_SLOP.toPx()
                val edgeGuard = 24.dp.toPx()
                var ax = 0f
                var ay = 0f
                var axis: DragAxis? = null
                var startX = 0f
                var pos0 = 0.0
                var vol0 = 0f
                var bri0 = 0f
                var edgeIgnored = false
                var volTouched = false
                var lastMpvVolMs = 0L
                fun reset() {
                    ax = 0f; ay = 0f; axis = null
                    edgeIgnored = false; volTouched = false
                }
                detectDragGestures(
                    onDragStart = { p ->
                        reset()
                        // 避让顶部/底部/左右 24dp 边缘，防止拉通知栏或系统侧滑返回误触发亮度/音量/快进
                        if (p.x < edgeGuard || p.x > size.width - edgeGuard ||
                            p.y < edgeGuard || p.y > size.height - edgeGuard
                        ) {
                            edgeIgnored = true
                            return@detectDragGestures
                        }
                        startX = p.x
                        pos0 = clock.position.doubleValue
                        clock.seekDragStartPos.doubleValue = pos0
                        vol0 = gestureVol
                        bri0 = if (gestureBri >= 0f) {
                            gestureBri
                        } else {
                            runCatching {
                                android.provider.Settings.System.getInt(
                                    ctx.contentResolver,
                                    android.provider.Settings.System.SCREEN_BRIGHTNESS,
                                ) / 255f
                            }.getOrDefault(0.5f).coerceIn(0.05f, 1f)
                        }
                    },
                    onDragEnd = {
                        clock.seekPreview.value?.let { t -> doSeek(t) }
                        clock.seekPreview.value = null
                        clock.hudActive.value = false
                        if (volTouched) doVolume(volume, persist = true)
                        reset()
                    },
                    onDragCancel = {
                        clock.seekPreview.value = null
                        clock.hudActive.value = false
                        if (volTouched) doVolume(volume, persist = true)
                        reset()
                    },
                ) { change, drag ->
                    if (edgeIgnored || longPressBoost) return@detectDragGestures
                    ax += drag.x
                    ay += drag.y
                    if (axis == null) {
                        axis = lockAxis(ax, ay, slop) ?: return@detectDragGestures
                    }
                    change.consume()
                    if (axis == DragAxis.H) {
                        val dur = gestureDur
                        if (dur > 0) {
                            val d = ax - slop * kotlin.math.sign(ax)
                            // 整屏横滑上限 180 秒（3 分钟），长电影微调 ±15~30 秒更跟手
                            val span = minOf(dur * 0.5, 180.0).coerceAtLeast(30.0)
                            clock.seekPreview.value = (pos0 + d / size.width.coerceAtLeast(1) * span)
                                .coerceIn(0.0, dur)
                            if (!osd) osd = true
                        }
                    } else {
                        val d = (ay - slop * kotlin.math.sign(ay)) / (size.height.coerceAtLeast(1) * VERTICAL_TRAVEL)
                        if (startX > size.width / 2) {
                            volume = (vol0 - d).coerceIn(0f, 1f)
                            volTouched = true
                            // 滑动期间仅即时改播放音量、不每帧落盘写配置；松手时统一持久化
                            if (exo != null) {
                                doVolume(volume, persist = false)
                            } else {
                                val now = android.os.SystemClock.elapsedRealtime()
                                if (now - lastMpvVolMs >= 80L) {
                                    lastMpvVolMs = now
                                    doVolume(volume, persist = false)
                                }
                            }
                            if (!clock.hudActive.value) clock.hudActive.value = true
                            clock.hud.value = false to volume
                        } else {
                            brightness = (bri0 - d).coerceIn(0.01f, 1f)
                            activity?.window?.let { w ->
                                w.attributes = w.attributes.apply {
                                    screenBrightness = brightness
                                }
                            }
                            if (!clock.hudActive.value) clock.hudActive.value = true
                            clock.hud.value = true to brightness
                        }
                    }
                }
            }
        )

        /* 锁屏时拦截全部触摸：轻点任意处重新唤出解锁按钮 3 秒。 */
        if (locked && !inPip) Box(
            Modifier.fillMaxSize().pointerInput(Unit) {
                detectTapGestures { lockIconVisible = !lockIconVisible }
            }
        )

        // 声明了 interactive 的才挂在手势层之上；锁屏或画中画时隐藏，防止穿透误点
        if (!locked && !inPip) xyz.linplayer.app.ui.plugin.PlayerOverlays(pluginOverlays, interactive = true)

        /* 出画之后的缓冲提示：VidHub 风格暗色毛玻璃胶囊 */
        if (everMoved && buffering && !inPip) Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
            Row(
                Modifier.clip(RoundedCornerShape(R.pill))
                    .background(Color(0xD814161C))
                    .border(1.dp, Color.White.copy(alpha = 0.14f), RoundedCornerShape(R.pill))
                    .padding(horizontal = 16.dp, vertical = 8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text("正在缓冲…", color = Color.White, fontSize = 13.sp, fontWeight = FontWeight.Medium)
            }
        }

        // 长按 2× 倍速提示胶囊
        if (longPressBoost && !inPip) Box(
            Modifier.align(Alignment.TopCenter).safeDrawingPadding().padding(top = 24.dp),
        ) {
            Row(
                Modifier.clip(RoundedCornerShape(R.pill))
                    .background(Color(0xE014161C))
                    .border(1.dp, Color(0x8830D158), RoundedCornerShape(R.pill))
                    .padding(horizontal = 14.dp, vertical = 7.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                Icon(LpIcons.forward, null, Modifier.size(15.dp), tint = Color(0xFF30D158))
                val holdSpd = xyz.linplayer.app.data.UiPrefs.mobileHoldSpeed.value
                Text("${holdSpd}× 倍速播放中", color = Color.White, fontSize = 12.5.sp, fontWeight = FontWeight.SemiBold)
            }
        }

        // 左右双击快退 / 快进短提示
        tapFeedback?.takeIf { !inPip }?.let { msg ->
            Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                Text(
                    msg,
                    Modifier.clip(RoundedCornerShape(R.pill))
                        .background(Color(0xE014161C))
                        .border(1.dp, Color.White.copy(alpha = 0.14f), RoundedCornerShape(R.pill))
                        .padding(horizontal = 16.dp, vertical = 8.dp),
                    color = Color.White,
                    fontSize = 13.5.sp,
                    fontWeight = FontWeight.SemiBold,
                )
            }
        }

        // Lucian UX/UI Prompt #017 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#017
        // seek 预览与亮度/音量指示隔离在独立叶组件中，60–120Hz 手势滑动零整页重组
        SeekBubbleHost(clock = clock, inPip = inPip)
        AdjustHudHost(clock = clock, inPip = inPip)

        // ★ OSD 抬在 scrim 之上:面板开关期间上下栏**一动不动**；画中画时全隐
        AnimatedVisibility(
            !inPip && (osd && !locked || panel != null) && !(leaving || turning && !turnGaveUp),
            enter = fadeIn(), exit = fadeOut(),
        ) {
            Osd(
                portrait = portrait,
                netSpeedProvider = { clock.netSpeed.value },
                title = activeTitle,
                positionProvider = { clock.seekPreview.value ?: clock.position.doubleValue },
                duration = duration,
                bufferedProvider = { clock.bufferedPos.doubleValue },
                paused = paused,
                speed = speed,
                hasEpisodes = hasEpisodes,
                hasPrevEp = prevEp != null,
                hasNextEp = nextEp != null,
                danmakuOn = DanmakuStyle.enabled.value,
                introRange = introRange,
                outroRange = outroRange,
                heat = heat,
                onInteract = { osdInteractionTick++ },
                onDraggingChange = { sliderDragging = it },
                onBack = leave,
                onToggle = { osdInteractionTick++; doPause(!paused) },
                onSeek = { t -> osdInteractionTick++; doSeek(t) },
                onPrevEp = {
                    osdInteractionTick++
                    prevEp?.let { switchToEpisode(it, toastMsg = "上一集 · S${it.seasonNo ?: 1}E${it.episodeNo ?: 1}") }
                },
                onNextEp = {
                    osdInteractionTick++
                    nextEp?.let { switchToEpisode(it, toastMsg = "下一集 · S${it.seasonNo ?: 1}E${it.episodeNo ?: 1}") }
                },
                onLock = {
                    locked = true
                    osd = false
                    panel = null
                    lockIconVisible = true
                },
                onRotate = {
                    osdInteractionTick++
                    wantLandscape = portrait
                },
                onShot = {
                    osdInteractionTick++
                    scope.launch {
                        val where = Shot.take(ctx, app, activeItemId)
                        if (where != null) app.toast("已截屏 · $where", ToastKind.Ok)
                        else app.toast("这一帧截不下来", ToastKind.Error)
                    }
                },
                onPip = {
                    val a = activity as? xyz.linplayer.app.MainActivity
                    if (a != null && android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.O) {
                        osd = false
                        panel = null
                        skipWhat = null
                        a.enterPipWithAspect(srcAr)
                    } else {
                        app.toast("当前系统版本不支持画中画", ToastKind.Error)
                    }
                },
                onPanel = { osdInteractionTick++; panel = it },
            )
        }

        // 锁屏后只有解锁按钮 —— 3 秒自动隐身，点屏幕重新唤出
        AnimatedVisibility(
            visible = locked && lockIconVisible && !inPip,
            modifier = Modifier.align(Alignment.CenterStart).safeDrawingPadding().padding(start = 16.dp),
            enter = fadeIn(),
            exit = fadeOut(),
        ) {
            VidHubIconBtn(LpIcons.lock, "解锁", size = 42.dp, iconSize = 22.dp) {
                locked = false
                osd = true
                osdInteractionTick++
            }
        }

        // Lucian UX/UI Prompt #459 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#459
        // 跳过片头 / 片尾灵动岛胶囊（纯黑灵动环 + 暖橙徽章 + 弹性浮现）
        val activeSkip = skipWhat
        AnimatedVisibility(
            visible = activeSkip != null && !locked && !inPip && panel == null,
            modifier = Modifier.align(Alignment.BottomEnd)
                .safeDrawingPadding()
                .padding(end = 18.dp, bottom = 104.dp),
            enter = fadeIn(androidx.compose.animation.core.tween(240, easing = xyz.linplayer.app.ui.theme.LpEasing.uxEase)),
            exit = fadeOut(androidx.compose.animation.core.tween(180, easing = xyz.linplayer.app.ui.theme.LpEasing.uxEase)),
        ) {
            val kind = activeSkip ?: "intro"
            LucianDynamicSkipPill(
                label = when {
                    kind == "intro" -> "跳过片头"
                    nextEp != null -> "跳过片尾 · 下一集"
                    else -> "跳过片尾"
                },
                onClick = {
                    if (kind == "intro") {
                        introRange?.let { doSeek(it.endInclusive, exact = true) }
                    } else {
                        val nxt = nextEp
                        if (nxt != null) {
                            switchToEpisode(nxt, markCurrentWatched = true, toastMsg = "已跳过片尾 · 播放下一集")
                        } else {
                            outroRange?.let {
                                doSeek(it.endInclusive.coerceAtMost((duration - 0.5).coerceAtLeast(0.0)), exact = true)
                            }
                        }
                    }
                    skipWhat = null
                },
            )
        }

        // 左上角实时播放统计浮层（「更多 → 视频实时统计」开关，1Hz 轮询隔离在叶组件内）
        AnimatedVisibility(
            visible = showStats && !inPip,
            modifier = Modifier.align(Alignment.TopStart)
                .safeDrawingPadding()
                .padding(start = 14.dp, top = if (osd && !locked) 86.dp else 14.dp),
            enter = fadeIn(),
            exit = fadeOut(),
        ) {
            PlayerStatsOverlay(
                active = showStats && !inPip,
                app = app,
                exo = exo,
                clock = clock,
                speed = speed,
                matchFrameRate = matchFrameRate,
                activeItemId = activeItemId,
                onClose = { if (!locked) showStats = false },
            )
        }

        if (!inPip) panel?.let {
            PlayerPanel(
                it, activeItemId, exo,
                fit = videoFit,
                positionProvider = { clock.position.doubleValue },
                duration = duration,
                speed = speed,
                episodes = seasonEpisodes,
                activeVersionId = activeVersionId,
                externalVersions = if (isFileBrowse) sourceQualities else null,
                pluginPanel = pluginPanels.firstOrNull { p ->
                    xyz.linplayer.app.ui.plugin.pluginPanelKind(p) == it
                },
                pluginPanels = pluginPanels,
                onOpen = { k -> panel = k },
                onSpeed = { v -> speed = v; doSpeed(v) },
                onPickEpisode = { ep ->
                    switchToEpisode(
                        ep,
                        toastMsg = if (isFileBrowse) "正在切换 · ${ep.name}" else "正在切换 · S${ep.seasonNo ?: 1}E${ep.episodeNo ?: 1}",
                    )
                },
                onPickVersion = { verId ->
                    activeVersionId = verId
                    val keepPos = clock.position.doubleValue
                    panel = null
                    scope.launch {
                        runCatching {
                            if (isFileBrowse) {
                                fileQualityPref = verId
                                val rawEl = xyz.linplayer.app.ui.pages.SourceBrowseQueue.rawById[activeItemId]
                                val payload = buildMap<String, kotlinx.serialization.json.JsonElement> {
                                    if (fileServerId.isNotEmpty()) put("server_id", kotlinx.serialization.json.JsonPrimitive(fileServerId))
                                    put("entry_id", kotlinx.serialization.json.JsonPrimitive(activeItemId))
                                    put("entry_name", kotlinx.serialization.json.JsonPrimitive(activeTitle))
                                    put("resume_secs", kotlinx.serialization.json.JsonPrimitive(keepPos))
                                    put("quality_id", kotlinx.serialization.json.JsonPrimitive(verId))
                                    if (rawEl != null) put("raw", rawEl)
                                }
                                val resp = app.call("source.play", kotlinx.serialization.json.JsonObject(payload)).obj()
                                val selQ = resp.str("selected_quality_id").orEmpty()
                                if (selQ.isNotEmpty()) {
                                    activeVersionId = selQ
                                    fileQualityPref = selQ
                                }
                                sourceQualities = resp?.get("qualities").arr().mapNotNull { qe ->
                                    val qo = qe.obj() ?: return@mapNotNull null
                                    val qid = qo.str("id") ?: return@mapNotNull null
                                    val qlbl = qo.str("label") ?: qid
                                    Triple(qid, if (qid == "original") "原画" else "转码", qlbl)
                                }
                                if (speed != 1.0) app.call("player.setSpeed", args("speed" to speed))
                                app.toast("已切换播放流", ToastKind.Ok)
                                return@runCatching
                            }
                            val r = app.call(
                                "player.play",
                                args("item_id" to activeItemId, "media_source_id" to verId, "engine" to engine),
                            ).obj()
                            val url = r.str("play_url")
                            if (exo != null && url != null) {
                                Libass.reset()
                                exo.load(url, keepPos, r?.get("external_subs"))
                                if (speed != 1.0) exo.setPlaybackSpeed(speed.toFloat())
                                if (!subOff) launch { loadExternalAss(app, r?.get("external_subs")) }
                                launch { loadEmbeddedFonts(url) }
                            } else if (exo == null) {
                                if (keepPos > 2.0) app.call("player.seek", args("pos" to keepPos, "exact" to true))
                                if (speed != 1.0) app.call("player.setSpeed", args("speed" to speed))
                            }
                        }.onFailure { app.report(it) }
                    }
                },
                onSubOffChange = { off -> subOff = off },
                onSearch = { dmSearch = true },
                onSkipChanged = {
                    skippedIntro = false
                    skippedOutro = false
                    skipWhat = null
                    skipRefreshTick++
                },
                showStats = showStats,
                onToggleStats = { showStats = !showStats },
                sleepTimerMode = sleepTimerMode,
                onSleepTimerMode = { m -> sleepTimerMode = m },
                onInterpChanged = { interpChangeTick++ },
                onFit = { f ->
                    videoFit = f
                    if (exo == null) scope.launch {
                        runCatching { app.call("player.setAspectRatio", args("ratio" to f.mpvRatio)) }
                    }
                },
            ) { panel = null }
        }

        // 弹幕搜索是**居中模态**,所以挂在整页最上面,不在那个小面板里
        if (dmSearch && !inPip) DanmakuSearchDialog(activeItemId, activeTitle) { dmSearch = false }
    }
}

/* ── OSD ────────────────────────────────────────────────────────────────────
   ☠☠ **控件和进度条必须在同一个 Column 里,不能各自 align 到底边。**
   上一版就是各自 align 的:进度条 `fillMaxWidth` 贴底、又是最后一个子节点(在最上层),
   而下排那些按钮 `padding(bottom = 44.dp)` 正好落在 Slider 那 48dp 的命中区里 ——
   表现是「下面一整排按钮点不到」,而按钮本身看得见、也没禁用。
   叠成 Column 之后这类事**结构上就不可能再发生**,不是靠调数值躲开。   */

/** 两条柔暗渐变幕布：VidHub 影院风格，自然过渡不割裂画面。 */
private val TopVeil = Brush.verticalGradient(
    0.0f to Color.Black.copy(alpha = 0.72f),
    0.55f to Color.Black.copy(alpha = 0.28f),
    1.0f to Color.Transparent,
)
private val BottomVeil = Brush.verticalGradient(
    0.0f to Color.Transparent,
    0.35f to Color.Black.copy(alpha = 0.36f),
    1.0f to Color.Black.copy(alpha = 0.84f),
)

/** VidHub 风格极简无边框图标按钮（透明按压态，让画面保持纯粹通透）。 */
@Composable
private fun VidHubIconBtn(
    icon: androidx.compose.ui.graphics.vector.ImageVector,
    desc: String,
    size: androidx.compose.ui.unit.Dp = 40.dp,
    iconSize: androidx.compose.ui.unit.Dp = 22.dp,
    tint: Color = Color.White,
    enabled: Boolean = true,
    onClick: () -> Unit,
) {
    Box(
        Modifier.size(size)
            .clip(CircleShape)
            .let { if (enabled) it.pressable(onClick = onClick) else it },
        contentAlignment = Alignment.Center,
    ) {
        Icon(icon, desc, Modifier.size(iconSize), tint = if (enabled) tint else tint.copy(alpha = 0.34f))
    }
}

@Stable
private class PlaybackClock {
    val position = mutableDoubleStateOf(0.0)
    val bufferedPos = mutableDoubleStateOf(0.0)
    val netSpeed = mutableStateOf("")
    val seekPreview = mutableStateOf<Double?>(null)
    val seekDragStartPos = mutableDoubleStateOf(0.0)
    val hud = mutableStateOf<Pair<Boolean, Float>?>(null)
    val hudActive = mutableStateOf(false)
}

@Composable
private fun SeekBubbleHost(clock: PlaybackClock, inPip: Boolean) {
    if (inPip) return
    val t = clock.seekPreview.value ?: return
    val delta = t - clock.seekDragStartPos.doubleValue
    Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
        LucianTiltingSeekBubble(
            currentSecs = t,
            deltaSecs = delta,
            formattedTime = fmtTime(t),
            formattedDelta = fmtTime(kotlin.math.abs(delta)),
        )
    }
}

@Composable
private fun AdjustHudHost(clock: PlaybackClock, inPip: Boolean) {
    val hud = clock.hud.value
    val active = clock.hudActive.value
    LaunchedEffect(active, hud != null) {
        if (!active && hud != null) {
            delay(900)
            if (!clock.hudActive.value) clock.hud.value = null
        }
    }
    if (!inPip && hud != null) AdjustHud(hud.first, hud.second)
}

/** 顶部系统信息栏（左侧实时网速 + 右侧时钟与电池电量，与 VidHub 布局一致）。 */
@Composable
private fun PlayerStatusStrip(netSpeedProvider: () -> String) {
    val ctx = LocalContext.current
    var clock by remember { mutableStateOf("") }
    var batteryPct by remember { mutableStateOf(100) }
    var charging by remember { mutableStateOf(false) }

    LaunchedEffect(Unit) {
        val fmt = java.text.SimpleDateFormat("HH:mm", java.util.Locale.getDefault())
        while (true) {
            clock = fmt.format(java.util.Date())
            runCatching {
                val intent = ctx.registerReceiver(null, android.content.IntentFilter(android.content.Intent.ACTION_BATTERY_CHANGED))
                if (intent != null) {
                    val lvl = intent.getIntExtra(android.os.BatteryManager.EXTRA_LEVEL, -1)
                    val scale = intent.getIntExtra(android.os.BatteryManager.EXTRA_SCALE, 100).coerceAtLeast(1)
                    if (lvl >= 0) batteryPct = (lvl * 100 / scale).coerceIn(0, 100)
                    val st = intent.getIntExtra(android.os.BatteryManager.EXTRA_STATUS, -1)
                    charging = st == android.os.BatteryManager.BATTERY_STATUS_CHARGING ||
                        st == android.os.BatteryManager.BATTERY_STATUS_FULL
                }
            }
            delay(15_000)
        }
    }

    Row(
        Modifier.fillMaxWidth().padding(horizontal = 20.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.SpaceBetween,
    ) {
        NetSpeedBadge(netSpeedProvider)
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(7.dp),
        ) {
            if (clock.isNotEmpty()) {
                Text(
                    clock,
                    color = Color.White.copy(alpha = 0.92f),
                    fontSize = 12.sp,
                    fontWeight = FontWeight.SemiBold,
                )
            }
            BatteryGauge(batteryPct, charging)
        }
    }
}

@Composable
private fun BatteryGauge(pct: Int, charging: Boolean) {
    val fillColor = when {
        charging -> Color(0xFF34C759)
        pct <= 20 -> Color(0xFFFF453A)
        else -> Color(0xFF34C759)
    }
    androidx.compose.foundation.Canvas(Modifier.size(22.dp, 11.dp)) {
        val bodyW = size.width - 2.5.dp.toPx()
        val bodyH = size.height
        val r = androidx.compose.ui.geometry.CornerRadius(2.5.dp.toPx(), 2.5.dp.toPx())
        drawRoundRect(
            color = Color.White.copy(alpha = 0.55f),
            size = androidx.compose.ui.geometry.Size(bodyW, bodyH),
            cornerRadius = r,
            style = androidx.compose.ui.graphics.drawscope.Stroke(width = 1.dp.toPx()),
        )
        // 电池正极凸起
        drawRoundRect(
            color = Color.White.copy(alpha = 0.55f),
            topLeft = Offset(bodyW + 0.8.dp.toPx(), bodyH * 0.28f),
            size = androidx.compose.ui.geometry.Size(1.6.dp.toPx(), bodyH * 0.44f),
            cornerRadius = androidx.compose.ui.geometry.CornerRadius(1.dp.toPx(), 1.dp.toPx()),
        )
        val pad = 1.8.dp.toPx()
        val maxFillW = (bodyW - pad * 2f).coerceAtLeast(0f)
        val fillW = maxFillW * (pct / 100f).coerceIn(0.08f, 1f)
        drawRoundRect(
            color = fillColor,
            topLeft = Offset(pad, pad),
            size = androidx.compose.ui.geometry.Size(fillW, (bodyH - pad * 2f).coerceAtLeast(0f)),
            cornerRadius = androidx.compose.ui.geometry.CornerRadius(1.4.dp.toPx(), 1.4.dp.toPx()),
        )
    }
}

/**
 * VidHub 风格移动端播放 OSD：
 * - 顶部状态栏：左网速 + 右时间/电量；
 * - 顶栏：左返回 + 标题，右弹幕 + 更多；
 * - 两侧居中：左（锁屏 + 旋转），右（截屏 + 画中画），中央画面完全无遮挡；
 * - 底栏：全宽纤细白条进度条（左当前时间 / 右总时长）+ 左选集 · 中央五键播控（上一集/快退/播停/快进/下一集）· 右倍速/字幕/比例。
 */
@Composable
private fun NetSpeedBadge(netSpeedProvider: () -> String) {
    val netSpeed = netSpeedProvider()
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp),
    ) {
        if (netSpeed.isNotBlank()) {
            Icon(LpIcons.line, null, Modifier.size(14.dp), tint = Color.White.copy(alpha = 0.90f))
            Text(
                netSpeed,
                color = Color.White.copy(alpha = 0.92f),
                fontSize = 11.5.sp,
                fontWeight = FontWeight.Medium,
                maxLines = 1,
            )
        }
    }
}

@Composable
private fun Osd(
    portrait: Boolean,
    netSpeedProvider: () -> String,
    title: String,
    positionProvider: () -> Double,
    duration: Double,
    bufferedProvider: () -> Double,
    paused: Boolean,
    speed: Double,
    hasEpisodes: Boolean,
    hasPrevEp: Boolean,
    hasNextEp: Boolean,
    danmakuOn: Boolean,
    introRange: ClosedFloatingPointRange<Double>?,
    outroRange: ClosedFloatingPointRange<Double>?,
    heat: List<Float>,
    onInteract: () -> Unit,
    onDraggingChange: (Boolean) -> Unit,
    onBack: () -> Unit,
    onToggle: () -> Unit,
    onSeek: (Double) -> Unit,
    onPrevEp: () -> Unit,
    onNextEp: () -> Unit,
    onLock: () -> Unit,
    onRotate: () -> Unit,
    onShot: () -> Unit,
    onPip: () -> Unit,
    onPanel: (String) -> Unit,
) {
    val speedText = if (speed == speed.toInt().toDouble()) {
        "%.1fx".format(speed)
    } else {
        "%.2f".format(speed).trimEnd('0').trimEnd('.') + "x"
    }
    Box(Modifier.fillMaxSize()) {
        // 顶部状态带 + 顶栏（消费空白区触摸，防止点空处误穿透到底层手势）
        Column(
            Modifier.align(Alignment.TopCenter)
                .fillMaxWidth()
                .background(TopVeil)
                .pointerInput(Unit) { detectTapGestures { onInteract() } }
                .safeDrawingPadding()
                .padding(top = 6.dp, bottom = 14.dp),
        ) {
            PlayerStatusStrip(netSpeedProvider)
            Spacer(Modifier.height(4.dp))
            Row(
                Modifier.fillMaxWidth().padding(horizontal = 12.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp),
            ) {
                VidHubIconBtn(LpIcons.back, "返回", size = 40.dp, iconSize = 22.dp, onClick = onBack)
                Marquee(title, Modifier.weight(1f))
                VidHubIconBtn(
                    LpIcons.danmaku,
                    "弹幕",
                    size = 40.dp,
                    iconSize = 21.dp,
                    tint = if (danmakuOn) Color(0xFF34C759) else Color.White,
                ) { onPanel("danmaku") }
                VidHubIconBtn(LpIcons.more, "更多", size = 40.dp, iconSize = 21.dp) { onPanel("more") }
            }
        }

        // 左侧悬浮功能列：锁屏 + 屏幕旋转切换
        Column(
            Modifier.align(Alignment.CenterStart)
                .safeDrawingPadding()
                .padding(start = 16.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            VidHubIconBtn(LpIcons.unlock, "锁屏", size = 42.dp, iconSize = 22.dp, onClick = onLock)
            VidHubIconBtn(
                LpIcons.rotateScreen,
                "切换横竖屏",
                size = 42.dp,
                iconSize = 22.dp,
                tint = if (!portrait) Color(0xFF34C759) else Color.White,
                onClick = onRotate,
            )
        }

        // 右侧悬浮功能列：截屏 + 画中画（与 VidHub 右侧图标一一对应）
        Column(
            Modifier.align(Alignment.CenterEnd)
                .safeDrawingPadding()
                .padding(end = 16.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            VidHubIconBtn(LpIcons.image, "截屏", size = 42.dp, iconSize = 22.dp, onClick = onShot)
            VidHubIconBtn(LpIcons.pip, "画中画", size = 42.dp, iconSize = 22.dp, onClick = onPip)
        }

        // 底栏：横屏采用 VidHub 单行三区，竖屏自动分两行避免 360dp 手机上按钮重叠
        Column(
            Modifier.align(Alignment.BottomCenter)
                .fillMaxWidth()
                .background(BottomVeil)
                .pointerInput(Unit) { detectTapGestures { onInteract() } }
                .safeDrawingPadding()
                .padding(top = 14.dp, bottom = 8.dp),
        ) {
            ProgressRow(positionProvider, duration, bufferedProvider, introRange, outroRange, heat, onSeek, onDraggingChange)
            Spacer(Modifier.height(4.dp))
            if (portrait) {
                // 竖屏第 1 行：居中播控
                Row(
                    Modifier.fillMaxWidth().padding(horizontal = 16.dp),
                    horizontalArrangement = Arrangement.spacedBy(14.dp, Alignment.CenterHorizontally),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    if (hasEpisodes) {
                        VidHubIconBtn(LpIcons.skipPrev, "上一集", size = 38.dp, iconSize = 20.dp, enabled = hasPrevEp, onClick = onPrevEp)
                    }
                    VidHubIconBtn(LpIcons.rewind, "快退 10 秒", size = 40.dp, iconSize = 21.dp) {
                        onSeek((positionProvider() - 10).coerceAtLeast(0.0))
                    }
                    // Lucian UX/UI Prompt #007 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#007
                    Box(
                        Modifier.size(44.dp).clip(RoundedCornerShape(R.pill)).pressable(onToggle),
                        contentAlignment = Alignment.Center,
                    ) {
                        LucianPlayPauseMorph(playing = !paused, tint = Color.White, modifier = Modifier.size(28.dp))
                    }
                    VidHubIconBtn(LpIcons.forward, "快进 10 秒", size = 40.dp, iconSize = 21.dp) {
                        val p = positionProvider()
                        onSeek(if (duration > 0) (p + 10).coerceAtMost(duration) else p + 10)
                    }
                    if (hasEpisodes) {
                        VidHubIconBtn(LpIcons.skipNext, "下一集", size = 38.dp, iconSize = 20.dp, enabled = hasNextEp, onClick = onNextEp)
                    }
                }
                Spacer(Modifier.height(4.dp))
                // 竖屏第 2 行：选集 / 倍速 / 字幕 / 画面比例，零重叠
                Row(
                    Modifier.fillMaxWidth().padding(horizontal = 20.dp),
                    horizontalArrangement = Arrangement.SpaceEvenly,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    if (hasEpisodes) {
                        VidHubIconBtn(LpIcons.playlistPlay, "选集", size = 38.dp, iconSize = 21.dp) { onPanel("episodes") }
                    }
                    Box(
                        Modifier.height(36.dp)
                            .clip(RoundedCornerShape(8.dp))
                            .pressable(onClick = { onPanel("speed") })
                            .padding(horizontal = 10.dp),
                        contentAlignment = Alignment.Center,
                    ) {
                        Text(speedText, color = Color.White, fontSize = 14.sp, fontWeight = FontWeight.SemiBold, maxLines = 1)
                    }
                    VidHubIconBtn(LpIcons.sub, "字幕与音轨", size = 38.dp, iconSize = 21.dp) { onPanel("subtitle") }
                    VidHubIconBtn(LpIcons.fullscreenFit, "画面比例", size = 38.dp, iconSize = 21.dp) { onPanel("ratio") }
                }
            } else {
                Box(
                    Modifier.fillMaxWidth()
                        .height(44.dp)
                        .padding(horizontal = 16.dp),
                ) {
                    // 左侧：选集入口（电影无分集时留空，保持中央严格居中）
                    Row(
                        Modifier.align(Alignment.CenterStart),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        if (hasEpisodes) {
                            VidHubIconBtn(LpIcons.playlistPlay, "选集", size = 40.dp, iconSize = 22.dp) {
                                onPanel("episodes")
                            }
                        }
                    }

                    // 中央：上一集 / 快退10秒 / 播放暂停 / 快进10秒 / 下一集
                    Row(
                        Modifier.align(Alignment.Center),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(18.dp),
                    ) {
                        if (hasEpisodes) {
                            VidHubIconBtn(
                                LpIcons.skipPrev, "上一集",
                                size = 38.dp, iconSize = 20.dp,
                                enabled = hasPrevEp,
                                onClick = onPrevEp,
                            )
                        }
                        VidHubIconBtn(
                            LpIcons.rewind, "快退 10 秒",
                            size = 40.dp, iconSize = 21.dp,
                            onClick = { onSeek((positionProvider() - 10).coerceAtLeast(0.0)) },
                        )
                        // Lucian UX/UI Prompt #007 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#007
                        Box(
                            Modifier.size(44.dp).clip(RoundedCornerShape(R.pill)).pressable(onToggle),
                            contentAlignment = Alignment.Center,
                        ) {
                            LucianPlayPauseMorph(playing = !paused, tint = Color.White, modifier = Modifier.size(28.dp))
                        }
                        VidHubIconBtn(
                            LpIcons.forward, "快进 10 秒",
                            size = 40.dp, iconSize = 21.dp,
                            onClick = {
                                val p = positionProvider()
                                onSeek(if (duration > 0) (p + 10).coerceAtMost(duration) else p + 10)
                            },
                        )
                        if (hasEpisodes) {
                            VidHubIconBtn(
                                LpIcons.skipNext, "下一集",
                                size = 38.dp, iconSize = 20.dp,
                                enabled = hasNextEp,
                                onClick = onNextEp,
                            )
                        }
                    }

                    // 右侧：倍速文字 + 字幕 + 画面比例
                    Row(
                        Modifier.align(Alignment.CenterEnd),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Box(
                            Modifier.height(36.dp)
                                .clip(RoundedCornerShape(8.dp))
                                .pressable(onClick = { onPanel("speed") })
                                .padding(horizontal = 8.dp),
                            contentAlignment = Alignment.Center,
                        ) {
                            Text(
                                speedText,
                                color = Color.White,
                                fontSize = 14.sp,
                                fontWeight = FontWeight.SemiBold,
                                maxLines = 1,
                            )
                        }
                        VidHubIconBtn(LpIcons.sub, "字幕与音轨", size = 38.dp, iconSize = 21.dp) {
                            onPanel("subtitle")
                        }
                        VidHubIconBtn(LpIcons.fullscreenFit, "画面比例", size = 38.dp, iconSize = 21.dp) {
                            onPanel("ratio")
                        }
                    }
                }
            }
        }
    }
}

/** 音量 / 亮度指示：VidHub 风格暗色玻璃横向进度胶囊。 */
@Composable
private fun AdjustHud(brightness: Boolean, value: Float) {
    Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
        Row(
            Modifier.clip(RoundedCornerShape(14.dp))
                .background(Color(0xE014161C))
                .border(1.dp, Color.White.copy(alpha = 0.14f), RoundedCornerShape(14.dp))
                .padding(horizontal = 16.dp, vertical = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Icon(
                if (brightness) LpIcons.sun else LpIcons.audio,
                if (brightness) "亮度" else "音量",
                Modifier.size(20.dp), tint = Color.White,
            )
            Box(
                Modifier.width(120.dp).height(5.dp)
                    .clip(RoundedCornerShape(R.pill))
                    .background(Color.White.copy(alpha = 0.22f)),
            ) {
                Box(
                    Modifier.fillMaxWidth(value.coerceIn(0f, 1f))
                        .height(5.dp)
                        .clip(RoundedCornerShape(R.pill))
                        .background(Color.White),
                )
            }
            Text(
                "${(value * 100).toInt()}%",
                color = Color.White,
                fontSize = 12.5.sp,
                fontWeight = FontWeight.Medium,
            )
        }
    }
}

/**
 * 纤细 VidHub 风格进度条：
 * - 左侧当前时间 / 右侧总时长，纯白进度填充 + 缓冲条 + 精巧白点；
 * - 支持片头/片尾区段微标与弹幕热力图叠加，支持点按与拖动松手 seek。
 */
@Composable
private fun ProgressTimeLabel(
    enabled: Boolean,
    duration: Double,
    dragging: Boolean,
    dragRatioProvider: () -> Float,
    positionProvider: () -> Double,
) {
    val sec by remember(enabled, duration, dragging, positionProvider) {
        derivedStateOf {
            val shown = if (enabled && dragging) dragRatioProvider() * duration else positionProvider()
            shown.toLong().coerceAtLeast(0L)
        }
    }
    Text(
        fmtTime(sec.toDouble()),
        color = Color.White.copy(alpha = 0.94f),
        fontSize = 12.sp,
        fontWeight = FontWeight.Medium,
    )
}

@Composable
private fun ProgressRow(
    positionProvider: () -> Double,
    duration: Double,
    bufferedProvider: () -> Double,
    introRange: ClosedFloatingPointRange<Double>?,
    outroRange: ClosedFloatingPointRange<Double>?,
    heat: List<Float>,
    onSeek: (Double) -> Unit,
    onDraggingChange: (Boolean) -> Unit = {},
) {
    val enabled = duration > 0
    var dragging by remember { mutableStateOf(false) }
    val dragRatio = remember { mutableFloatStateOf(0f) }
    DisposableEffect(Unit) { onDispose { onDraggingChange(false) } }

    Row(
        Modifier.fillMaxWidth().padding(horizontal = 20.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        ProgressTimeLabel(
            enabled = enabled,
            duration = duration,
            dragging = dragging,
            dragRatioProvider = { dragRatio.floatValue },
            positionProvider = positionProvider,
        )
        Box(
            Modifier.weight(1f).height(30.dp)
                .pointerInput(enabled, duration) {
                    if (!enabled) return@pointerInput
                    detectTapGestures { offset ->
                        val r = (offset.x / size.width.coerceAtLeast(1)).coerceIn(0f, 1f)
                        onSeek(r * duration)
                    }
                }
                .pointerInput(enabled, duration) {
                    if (!enabled) return@pointerInput
                    detectHorizontalDragGestures(
                        onDragStart = { offset ->
                            dragging = true
                            onDraggingChange(true)
                            dragRatio.floatValue = (offset.x / size.width.coerceAtLeast(1)).coerceIn(0f, 1f)
                        },
                        onDragEnd = {
                            if (dragging) onSeek(dragRatio.floatValue * duration)
                            dragging = false
                            onDraggingChange(false)
                        },
                        onDragCancel = {
                            dragging = false
                            onDraggingChange(false)
                        },
                    ) { change, _ ->
                        change.consume()
                        dragRatio.floatValue = (change.position.x / size.width.coerceAtLeast(1)).coerceIn(0f, 1f)
                    }
                },
            contentAlignment = Alignment.Center,
        ) {
            if (heat.isNotEmpty()) androidx.compose.foundation.Canvas(
                Modifier.fillMaxWidth().height(9.dp).align(Alignment.TopCenter),
            ) {
                val cw = size.width / heat.size
                heat.forEachIndexed { i, v ->
                    val h = v.coerceIn(0f, 1f) * size.height
                    if (h > 0.5f) drawRect(
                        Color(0xFFFF9F0A).copy(alpha = 0.45f),
                        topLeft = Offset(i * cw, size.height - h),
                        size = androidx.compose.ui.geometry.Size(cw + 0.5f, h),
                    )
                }
            }
            androidx.compose.foundation.Canvas(Modifier.fillMaxWidth().height(16.dp)) {
                val shownPos = if (enabled && dragging) dragRatio.floatValue * duration else positionProvider()
                val frac = if (enabled) (shownPos / duration).toFloat().coerceIn(0f, 1f) else 0f
                val bufFrac = if (enabled) (bufferedProvider() / duration).toFloat().coerceIn(frac, 1f) else 0f
                val cy = size.height / 2f
                val trackH = if (dragging) 5.dp.toPx() else 3.5.dp.toPx()
                val corner = androidx.compose.ui.geometry.CornerRadius(trackH / 2f, trackH / 2f)
                drawRoundRect(
                    color = Color.White.copy(alpha = 0.24f),
                    topLeft = Offset(0f, cy - trackH / 2f),
                    size = androidx.compose.ui.geometry.Size(size.width, trackH),
                    cornerRadius = corner,
                )
                val bufW = (size.width * bufFrac).coerceIn(0f, size.width)
                if (bufW > 0f) {
                    drawRoundRect(
                        color = Color.White.copy(alpha = 0.42f),
                        topLeft = Offset(0f, cy - trackH / 2f),
                        size = androidx.compose.ui.geometry.Size(bufW, trackH),
                        cornerRadius = corner,
                    )
                }
                // 片头/片尾区间淡琥珀标记（零每帧 List 分配）
                if (enabled) {
                    fun drawSeg(seg: ClosedFloatingPointRange<Double>?) {
                        if (seg == null) return
                        val sx = ((seg.start / duration).toFloat().coerceIn(0f, 1f)) * size.width
                        val ex = ((seg.endInclusive / duration).toFloat().coerceIn(0f, 1f)) * size.width
                        if (ex > sx) {
                            drawRoundRect(
                                color = Color(0xFFFFD60A).copy(alpha = 0.52f),
                                topLeft = Offset(sx, cy - trackH / 2f),
                                size = androidx.compose.ui.geometry.Size(ex - sx, trackH),
                                cornerRadius = corner,
                            )
                        }
                    }
                    drawSeg(introRange)
                    drawSeg(outroRange)
                }
                val activeW = (size.width * frac).coerceIn(0f, size.width)
                if (activeW > 0f) {
                    drawRoundRect(
                        color = Color.White,
                        topLeft = Offset(0f, cy - trackH / 2f),
                        size = androidx.compose.ui.geometry.Size(activeW, trackH),
                        cornerRadius = corner,
                    )
                }
                val thumbR = if (dragging) 7.dp.toPx() else 5.dp.toPx()
                drawCircle(
                    color = Color.Black.copy(alpha = 0.32f),
                    radius = thumbR + 1.dp.toPx(),
                    center = Offset(activeW.coerceIn(thumbR, (size.width - thumbR).coerceAtLeast(thumbR)), cy),
                )
                drawCircle(
                    color = Color.White,
                    radius = thumbR,
                    center = Offset(activeW.coerceIn(thumbR, (size.width - thumbR).coerceAtLeast(thumbR)), cy),
                )
            }
        }
        Text(
            if (enabled) fmtTime(duration) else "--:--",
            color = Color.White.copy(alpha = 0.90f),
            fontSize = 12.sp,
            fontWeight = FontWeight.Medium,
        )
    }
}

/** 标题跑马灯。 */
@Composable
private fun Marquee(text: String, m: Modifier = Modifier) {
    Text(
        text,
        m.basicMarqueeCompat(),
        color = Color.White, fontSize = 15.sp, fontWeight = FontWeight.SemiBold,
        maxLines = 1, overflow = TextOverflow.Clip,
    )
}

/**
 * 跑马灯。**速度写成 dp/s,不写死总时长** —— 写死的话标题越长划得越快,
 * 长剧名根本来不及看清。放得下时 basicMarquee 自己不滚。
 */
private fun Modifier.basicMarqueeCompat(): Modifier =
    this.basicMarquee(iterations = Int.MAX_VALUE, repeatDelayMillis = 2000, velocity = 30.dp)

@Composable
private fun PlayerStatsOverlay(
    active: Boolean,
    app: xyz.linplayer.app.data.AppState,
    exo: androidx.media3.exoplayer.ExoPlayer?,
    clock: PlaybackClock,
    speed: Double,
    matchFrameRate: Boolean,
    activeItemId: String,
    onClose: () -> Unit,
) {
    val ctx = LocalContext.current
    var rows by remember { mutableStateOf<List<Pair<String, String>>>(emptyList()) }
    val curSpeed by rememberUpdatedState(speed)
    val curMatchFps by rememberUpdatedState(matchFrameRate)
    LaunchedEffect(active, exo, activeItemId) {
        if (!active) return@LaunchedEffect
        val powerSampler = PowerSampler(ctx.applicationContext)
        while (true) {
            val spd = clock.netSpeed.value
            val powerRows = kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.IO) { powerSampler.rows() }
            rows = if (exo != null) {
                buildExoStatsRows(exo, curSpeed, spd, powerRows)
            } else {
                FxfgController.updateStats()
                val opts = runCatching { app.call("player.opts") }.getOrNull().obj()
                buildMpvStatsRows(opts, curSpeed, spd, curMatchFps, powerRows)
            }
            delay(1_000)
        }
    }
    Column(
        Modifier.widthIn(min = 248.dp, max = 312.dp)
            .clip(RoundedCornerShape(12.dp))
            .background(Color(0xCC0B0D13))
            .border(1.dp, Color.White.copy(alpha = 0.15f), RoundedCornerShape(12.dp))
            .padding(horizontal = 12.dp, vertical = 9.dp),
        verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        Row(
            Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Text(
                "视频实时统计",
                color = Color.White,
                fontSize = 12.sp,
                fontWeight = FontWeight.Bold,
            )
            Text(
                "关闭",
                Modifier.clip(RoundedCornerShape(6.dp))
                    .background(Color.White.copy(alpha = 0.12f))
                    .pressable(onClick = onClose)
                    .padding(horizontal = 7.dp, vertical = 2.dp),
                color = Color(0xFFD1D1D6),
                fontSize = 10.5.sp,
                fontWeight = FontWeight.Medium,
            )
        }
        Box(Modifier.fillMaxWidth().height(0.5.dp).background(Color.White.copy(alpha = 0.12f)))
        val list = if (rows.isEmpty()) listOf("状态" to "正在读取实时参数…") else rows
        list.forEach { (k, v) ->
            Row(
                Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    k,
                    color = Color(0xFF9A9AA6),
                    fontSize = 11.sp,
                    maxLines = 1,
                )
                Spacer(Modifier.width(10.dp))
                Text(
                    v,
                    Modifier.weight(1f),
                    color = Color(0xFFF2F2F7),
                    fontSize = 11.sp,
                    fontWeight = FontWeight.SemiBold,
                    textAlign = TextAlign.End,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        }
    }
}

private fun fmtStatsBitrate(bps: Double): String {
    if (bps <= 0.0) return ""
    return if (bps >= 1_000_000.0) String.format(java.util.Locale.US, "%.2f Mbps", bps / 1_000_000.0)
    else String.format(java.util.Locale.US, "%.0f kbps", bps / 1_000.0)
}

private fun cleanOpt(o: JsonObject?, key: String): String =
    o.str(key)?.trim()?.takeIf { it.isNotEmpty() && it != "no" && it != "none" && it != "nil" } ?: ""

private fun optDouble(o: JsonObject?, key: String): Double =
    o.dbl(key) ?: o.str(key)?.trim()?.toDoubleOrNull() ?: 0.0

private class PowerSampler(private val context: android.content.Context) {
    private val bm = context.getSystemService(android.content.Context.BATTERY_SERVICE) as? android.os.BatteryManager
    private val historyWatts = ArrayDeque<Double>()

    fun rows(): List<Pair<String, String>> {
        val intent = runCatching {
            context.registerReceiver(null, android.content.IntentFilter(android.content.Intent.ACTION_BATTERY_CHANGED))
        }.getOrNull()
        val status = intent?.getIntExtra(android.os.BatteryManager.EXTRA_STATUS, -1) ?: -1
        val plugged = intent?.getIntExtra(android.os.BatteryManager.EXTRA_PLUGGED, 0) ?: 0
        val charging = plugged != 0 || status == android.os.BatteryManager.BATTERY_STATUS_CHARGING
        val mv = intent?.getIntExtra(android.os.BatteryManager.EXTRA_VOLTAGE, -1) ?: -1
        val voltageV = if (mv > 1000) mv / 1000.0 else null
        val tempTenths = intent?.getIntExtra(android.os.BatteryManager.EXTRA_TEMPERATURE, Int.MIN_VALUE) ?: Int.MIN_VALUE
        val tempC = if (tempTenths in -200..1000) tempTenths / 10.0 else null
        val level = intent?.getIntExtra(android.os.BatteryManager.EXTRA_LEVEL, -1) ?: -1
        val scale = intent?.getIntExtra(android.os.BatteryManager.EXTRA_SCALE, -1) ?: -1
        val levelPct = if (level >= 0 && scale > 0) (level * 100 / scale) else null

        val rawNow = runCatching {
            bm?.getIntProperty(android.os.BatteryManager.BATTERY_PROPERTY_CURRENT_NOW) ?: Int.MIN_VALUE
        }.getOrDefault(Int.MIN_VALUE)
        val rawAvg = runCatching {
            bm?.getIntProperty(android.os.BatteryManager.BATTERY_PROPERTY_CURRENT_AVERAGE) ?: Int.MIN_VALUE
        }.getOrDefault(Int.MIN_VALUE)
        val raw = when {
            rawNow != Int.MIN_VALUE && rawNow != Int.MAX_VALUE && rawNow != 0 -> rawNow
            rawAvg != Int.MIN_VALUE && rawAvg != Int.MAX_VALUE && rawAvg != 0 -> rawAvg
            else -> 0
        }
        val currentMa = if (raw != 0) {
            val absRaw = kotlin.math.abs(raw.toDouble())
            when {
                absRaw > 100_000_000.0 -> null
                // 部分手机/内核直接以 mA 上报电流；< 20_000 按 mA 处理，否则按 µA 折算
                absRaw >= 20_000.0 -> absRaw / 1000.0
                else -> absRaw
            }
        } else {
            null
        }
        val watts = if (!charging && currentMa != null && voltageV != null) {
            (currentMa / 1000.0) * voltageV
        } else {
            historyWatts.clear()
            null
        }
        val avgWatts = if (watts != null) {
            historyWatts.addLast(watts)
            if (historyWatts.size > 10) historyWatts.removeFirst()
            historyWatts.average()
        } else {
            null
        }

        val powerText = when {
            charging -> if (currentMa != null) String.format(java.util.Locale.US, "充电中 · %.0f mA", currentMa) else "充电中（请拔线测放电）"
            watts != null && avgWatts != null -> String.format(java.util.Locale.US, "%.2f W · 均 %.2f W", watts, avgWatts)
            currentMa != null -> String.format(java.util.Locale.US, "%.0f mA", currentMa)
            else -> "当前机型未提供电流"
        }
        val battParts = buildList {
            if (!charging && currentMa != null) add(String.format(java.util.Locale.US, "%.0f mA", currentMa))
            if (voltageV != null) add(String.format(java.util.Locale.US, "%.2f V", voltageV))
            if (tempC != null) add(String.format(java.util.Locale.US, "%.1f℃", tempC))
            if (levelPct != null) add("${levelPct}%")
        }
        return buildList {
            add("整机功耗" to powerText)
            if (battParts.isNotEmpty()) add("电池状态" to battParts.joinToString(" · "))
        }
    }
}

private fun buildMpvStatsRows(
    o: JsonObject?,
    speed: Double,
    netSpeed: String,
    matchFrameRate: Boolean = false,
    powerRows: List<Pair<String, String>> = emptyList(),
): List<Pair<String, String>> = buildList {
    val hwdec = cleanOpt(o, "hwdec-current")
    val vo = cleanOpt(o, "current-vo")
    val dec = if (hwdec.isNotEmpty()) "$hwdec (硬解)" else "软解 (CPU)"
    add("内核 / 解码" to listOfNotNull("mpv", dec, vo.takeIf { it.isNotEmpty() }).joinToString(" · "))

    val vcodec = cleanOpt(o, "video-codec").ifEmpty { cleanOpt(o, "video-format").uppercase() }
    val ffmt = cleanOpt(o, "file-format").substringBefore(",")
    if (vcodec.isNotEmpty()) {
        val label = if (ffmt.isNotEmpty() && !vcodec.contains(ffmt, ignoreCase = true)) "$vcodec ($ffmt)" else vcodec
        add("视频编码" to label)
    }

    val vw = cleanOpt(o, "video-params/w").ifEmpty { cleanOpt(o, "dwidth") }
    val vh = cleanOpt(o, "video-params/h").ifEmpty { cleanOpt(o, "dheight") }
    if (vw.isNotEmpty() && vh.isNotEmpty()) add("画面分辨率" to "${vw}×${vh}")

    val pix = cleanOpt(o, "video-params/hw-pixelformat").ifEmpty { cleanOpt(o, "video-params/pixelformat") }
    val prim = cleanOpt(o, "video-params/primaries")
    val gamma = cleanOpt(o, "video-params/gamma")
    val color = buildList {
        if (pix.isNotEmpty()) add(pix)
        val cg = listOf(prim, gamma).filter { it.isNotEmpty() }.joinToString("/")
        if (cg.isNotEmpty()) {
            val hdr = gamma in setOf("pq", "hlg", "dovi")
            add(if (hdr) "$cg HDR" else cg)
        }
    }.joinToString(" · ")
    if (color.isNotEmpty()) add("像素 / 色彩" to color)

    val srcFps = optDouble(o, "container-fps")
    val outFps = optDouble(o, "estimated-vf-fps")
    val fxfgOn = FxfgController.active.value
    if (fxfgOn) {
        val prefM = xyz.linplayer.app.data.UiPrefs.fxfgMult.value
        val activeM = FxfgController.resolvedMult.value.let { if (it in 2..4) it else prefM }
        val bypassed = xyz.linplayer.app.data.UiPrefs.fxfgBypass.value
        val fxIn = FxfgController.inputFps.value.let { if (it > 0.5) it else srcFps }
        val fxOut = FxfgController.postedFps.value
        val modeTag = if (prefM == FxfgController.AUTO_MULT) "自动·${activeM}×" else "${activeM}×"
        val suffix = if (bypassed) " (FXFG 直通)" else " (FXFG $modeTag)"
        val fpsText = when {
            fxIn > 0.5 && fxOut > 0.5 -> String.format(java.util.Locale.US, "%.2f → %.1f fps%s", fxIn, fxOut, suffix)
            fxOut > 0.5 -> String.format(java.util.Locale.US, "%.1f fps%s", fxOut, suffix)
            srcFps > 0.0 -> String.format(java.util.Locale.US, "%.2f → 统计中…%s", srcFps, suffix)
            else -> "统计中…$suffix"
        }
        add("帧率 (原→实)" to fpsText)
    } else if (srcFps > 0.0 || outFps > 0.0) {
        val fpsText = when {
            srcFps > 0.0 && outFps > 0.0 -> String.format(java.util.Locale.US, "%.2f → %.2f fps", srcFps, outFps)
            outFps > 0.0 -> String.format(java.util.Locale.US, "%.2f fps", outFps)
            else -> String.format(java.util.Locale.US, "%.2f fps", srcFps)
        }
        add("帧率 (原→实)" to fpsText)
    }

    val dispHz = optDouble(o, "display-fps")
    val hzText = buildList {
        if (dispHz > 0.0) add(String.format(java.util.Locale.US, "%.1f Hz", dispHz))
        add(if (matchFrameRate) "自适应已开" else "自适应已关")
    }.joinToString(" · ")
    add("屏幕刷新率" to hzText)

    val dropVo = optDouble(o, "frame-drop-count").toLong()
    val dropDec = optDouble(o, "decoder-frame-drop-count").toLong()
    add("丢帧统计" to "渲染 $dropVo · 解码 $dropDec")

    if (fxfgOn) {
        add(
            "FXFG 耗时" to String.format(
                java.util.Locale.US,
                "光流 %.1fms · 融合 %.1fms · %d 帧",
                FxfgController.flowMs.value,
                FxfgController.fusionMs.value,
                FxfgController.generatedCount.value,
            ),
        )
    }

    addAll(powerRows)

    val vb = optDouble(o, "video-bitrate")
    val ab = optDouble(o, "audio-bitrate")
    val rates = buildList {
        if (vb > 0.0) add("视频 ${fmtStatsBitrate(vb)}")
        if (ab > 0.0) add("音频 ${fmtStatsBitrate(ab)}")
    }.joinToString(" · ")
    if (rates.isNotEmpty()) add("实时码率" to rates)

    val acodec = cleanOpt(o, "audio-codec-name")
    val ch = cleanOpt(o, "audio-params/channel-count")
    val sr = optDouble(o, "audio-params/samplerate")
    if (acodec.isNotEmpty()) {
        val ap = buildList {
            add(acodec.uppercase())
            if (ch.isNotEmpty()) add("${ch}ch")
            if (sr > 0.0) add(String.format(java.util.Locale.US, "%.1f kHz", sr / 1000.0))
        }.joinToString(" · ")
        add("音频参数" to ap)
    }

    val shaders = cleanOpt(o, "glsl-shaders")
    val vf = cleanOpt(o, "vf")
    val interpOn = cleanOpt(o, "interpolation") == "yes"
    val tscale = cleanOpt(o, "tscale")
    val enh = buildList {
        if (shaders.isNotEmpty()) {
            val cnt = shaders.split(';', ',').count { it.trim().isNotEmpty() }
            add(if (shaders.contains("anime4k", ignoreCase = true)) "Anime4K ($cnt 链)" else "着色器 ($cnt)")
        }
        when {
            FxfgController.active.value -> {
                val prefM = xyz.linplayer.app.data.UiPrefs.fxfgMult.value
                val activeM = FxfgController.resolvedMult.value.let { if (it in 2..4) it else prefM }
                val bypassed = xyz.linplayer.app.data.UiPrefs.fxfgBypass.value
                val modeTag = if (prefM == FxfgController.AUTO_MULT) "自动·${activeM}×" else "${activeM}×"
                add(if (bypassed) "FXFG $modeTag (直通)" else "FXFG $modeTag")
            }
            vf.contains("lpinterp", ignoreCase = true) || vf.contains("rife", ignoreCase = true) -> add("OpenCL 光流")
            vf.isNotEmpty() -> add(vf)
            interpOn -> add(if (tscale.isNotEmpty()) "原生平滑 · $tscale" else "原生平滑")
        }
    }.joinToString(" + ").ifEmpty { "未开启" }
    add("画质 / 补帧" to enh)

    val cacheS = optDouble(o, "demuxer-cache-duration").coerceAtLeast(0.0)
    val tail = buildList {
        add(String.format(java.util.Locale.US, "缓冲 %.1fs", cacheS))
        if (netSpeed.isNotBlank()) add(netSpeed)
        add(String.format(java.util.Locale.US, "%.2fx", speed))
    }.joinToString(" · ")
    add("缓冲 / 速率" to tail)
}

private fun buildExoStatsRows(
    exo: androidx.media3.exoplayer.ExoPlayer,
    speed: Double,
    netSpeed: String,
    powerRows: List<Pair<String, String>> = emptyList(),
): List<Pair<String, String>> = buildList {
    add("播放内核" to "ExoPlayer (Media3)")
    addAll(powerRows)
    val vf = exo.videoFormat
    if (vf != null) {
        val codec = (vf.sampleMimeType ?: vf.codecs ?: "").substringAfter("/").uppercase()
        if (codec.isNotEmpty()) add("视频编码" to codec)
        if (vf.width > 0 && vf.height > 0) add("画面分辨率" to "${vf.width}×${vf.height}")
        if (vf.frameRate > 0f) add("视频帧率" to String.format(java.util.Locale.US, "%.2f fps", vf.frameRate))
        if (vf.bitrate > 0) add("视频码率" to fmtStatsBitrate(vf.bitrate.toDouble()))
    }
    val af = exo.audioFormat
    if (af != null) {
        val ac = (af.sampleMimeType ?: af.codecs ?: "").substringAfter("/").uppercase()
        val parts = buildList {
            if (ac.isNotEmpty()) add(ac)
            if (af.channelCount > 0) add("${af.channelCount}ch")
            if (af.sampleRate > 0) add(String.format(java.util.Locale.US, "%.1f kHz", af.sampleRate / 1000.0))
        }.joinToString(" · ")
        if (parts.isNotEmpty()) add("音频参数" to parts)
    }
    val bufSec = ((exo.bufferedPosition - exo.currentPosition).coerceAtLeast(0L)) / 1000.0
    val tail = buildList {
        add(String.format(java.util.Locale.US, "缓冲 %.1fs", bufSec))
        if (netSpeed.isNotBlank()) add(netSpeed)
        add(String.format(java.util.Locale.US, "%.2fx", speed))
    }.joinToString(" · ")
    add("缓冲 / 速率" to tail)
}

/**
 * 起播失败时回读一次播放器的真实状态。
 *
 * ☠☠ **「有声音没画面」和「什么都没打开」在界面上长得一模一样**,而两者的根因
 * 完全不同(前者是 vo 没起来 / 画面被挡住,后者是流没打开)。不回读的话这类报告
 * 只能靠猜 —— 上一版那句「原因在日志里」实测白烧过好几轮。
 *
 * 用的是既有的 `player.opts`(它回读的是 mpv 的**当前值**,不是我们设进去的值),
 * 不新开命令:命令名是字符串,新增一条要同时动 COMMANDS.md 和三端绑定,
 * 而这里要的东西那条命令已经全有了。
 *
 * ★ 取不到就说取不到,**不编**。
 */

