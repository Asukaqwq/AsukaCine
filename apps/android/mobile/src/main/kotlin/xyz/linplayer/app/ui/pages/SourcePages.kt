package xyz.linplayer.app.ui.pages

import android.content.Context
import androidx.activity.compose.BackHandler
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.navigation.NavController
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import xyz.linplayer.app.data.Account
import xyz.linplayer.app.data.AppState
import xyz.linplayer.app.data.Block
import xyz.linplayer.app.data.Item
import xyz.linplayer.app.data.dbl
import xyz.linplayer.app.data.LocalApp
import xyz.linplayer.app.data.ToastKind
import xyz.linplayer.app.data.arr
import xyz.linplayer.app.data.bool
import xyz.linplayer.app.data.long
import xyz.linplayer.app.data.obj
import xyz.linplayer.app.data.str
import xyz.linplayer.app.ui.Route
import xyz.linplayer.app.ui.switchTab
import xyz.linplayer.app.ui.components.Body
import xyz.linplayer.app.ui.components.BtnKind
import xyz.linplayer.app.ui.components.Dim3
import xyz.linplayer.app.ui.components.EmptyState
import xyz.linplayer.app.ui.components.ErrorState
import xyz.linplayer.app.ui.components.Hairline
import xyz.linplayer.app.ui.components.LocalTabClearance
import xyz.linplayer.app.ui.components.LpButton
import xyz.linplayer.app.ui.components.LpDialog
import xyz.linplayer.app.ui.components.LpField
import xyz.linplayer.app.ui.components.LpIconButton
import xyz.linplayer.app.ui.components.LpMenu
import xyz.linplayer.app.ui.components.LpMenuItem
import xyz.linplayer.app.ui.components.LpScaffold
import xyz.linplayer.app.ui.components.LucianBreadcrumbBar
import xyz.linplayer.app.ui.components.LucianFilterChip
import xyz.linplayer.app.ui.components.OptRow
import xyz.linplayer.app.ui.components.Skeleton
import xyz.linplayer.app.ui.components.ToneChip
import xyz.linplayer.app.ui.components.pressable
import xyz.linplayer.app.ui.components.rememberScrolled
import xyz.linplayer.app.ui.theme.Dim
import xyz.linplayer.app.ui.theme.LocalMotionScale
import xyz.linplayer.app.ui.theme.Lp
import xyz.linplayer.app.ui.theme.LpEasing
import xyz.linplayer.app.ui.theme.LpIcons
import xyz.linplayer.app.ui.theme.LpR as R
import xyz.linplayer.app.ui.theme.Sp

/** 网盘/文件源本地断点续播与默认流偏好存储（按 fid 本地持久化，零网络开销）。 */
object SourceProgressStore {
    private const val PREF_NAME = "asukacine_source_progress"
    private const val KEY_QUALITY_PREF = "_quark_quality_pref"

    fun getProgress(ctx: Context, key: String): Double {
        if (key.isBlank()) return 0.0
        val prefs = ctx.getSharedPreferences(PREF_NAME, Context.MODE_PRIVATE)
        return prefs.getFloat("p:$key", 0f).toDouble().coerceAtLeast(0.0)
    }

    fun saveProgress(ctx: Context, key: String, posSecs: Double, durSecs: Double = 0.0, finished: Boolean = false) {
        if (key.isBlank()) return
        val prefs = ctx.getSharedPreferences(PREF_NAME, Context.MODE_PRIVATE)
        val reset = finished || (durSecs > 30.0 && posSecs / durSecs >= 0.92)
        if (reset || posSecs < 5.0) {
            prefs.edit().remove("p:$key").apply()
        } else {
            prefs.edit().putFloat("p:$key", posSecs.toFloat()).apply()
        }
    }

    fun getQualityPref(ctx: Context): String {
        val prefs = ctx.getSharedPreferences(PREF_NAME, Context.MODE_PRIVATE)
        val v = prefs.getString(KEY_QUALITY_PREF, "original") ?: "original"
        return if (v == "transcode") "transcode" else "original"
    }

    fun setQualityPref(ctx: Context, mode: String) {
        val clean = if (mode == "transcode") "transcode" else "original"
        ctx.getSharedPreferences(PREF_NAME, Context.MODE_PRIVATE)
            .edit().putString(KEY_QUALITY_PREF, clean).apply()
    }
}

data class SourceEntryMeta(
    val id: String,
    val name: String,
    val isDir: Boolean,
    val isVideo: Boolean,
    val size: Long?,
    val raw: JsonElement?,
)

/** 网盘 / 夸克播放历史记录（由 Go 核心 source_history.json 持久化）。 */
@Immutable
data class SourceHistoryItem(
    val serverId: String,
    val serverName: String,
    val sourceKind: String,
    val fileId: String,
    val name: String,
    val dirPath: String,
    val posSecs: Double,
    val durSecs: Double,
    val finished: Boolean,
    val updatedAt: Long,
    val raw: JsonElement?,
) {
    val progress: Float
        get() = when {
            finished -> 1f
            durSecs > 0.0 && posSecs > 0.0 -> (posSecs / durSecs).toFloat().coerceIn(0f, 1f)
            else -> 0f
        }

    val progressLabel: String
        get() = when {
            finished -> "已看完"
            posSecs > 5.0 && durSecs > 0.0 -> "${formatProgressHms(posSecs)} / ${formatProgressHms(durSecs)}"
            posSecs > 5.0 -> "上次看到 ${formatProgressHms(posSecs)}"
            else -> "刚刚播放"
        }

    companion object {
        fun from(e: JsonElement?): SourceHistoryItem? {
            val o = e.obj() ?: return null
            val fid = o.str("file_id")?.takeIf { it.isNotBlank() } ?: return null
            return SourceHistoryItem(
                serverId = o.str("server_id").orEmpty(),
                serverName = o.str("server_name")?.takeIf { it.isNotBlank() } ?: "夸克网盘",
                sourceKind = o.str("source_kind")?.takeIf { it.isNotBlank() } ?: "quark",
                fileId = fid,
                name = o.str("name")?.takeIf { it.isNotBlank() } ?: fid,
                dirPath = o.str("dir_path").orEmpty(),
                posSecs = o.dbl("pos_secs") ?: 0.0,
                durSecs = o.dbl("dur_secs") ?: 0.0,
                finished = o.bool("finished"),
                updatedAt = o.long("updated_at") ?: 0L,
                raw = o["raw"],
            )
        }

        fun list(e: JsonElement?): List<SourceHistoryItem> = e.arr().mapNotNull { from(it) }
    }
}

private val sourceHistoryScope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

/** 后台异步写入网盘播放历史（使用独立 IO 协程，退出播放页 onDispose 时也不会被取消）。 */
fun saveSourceHistoryFireAndForget(
    app: AppState,
    serverId: String,
    serverName: String,
    sourceKind: String,
    fileId: String,
    name: String,
    dirPath: String,
    posSecs: Double,
    durSecs: Double,
    finished: Boolean = false,
    raw: JsonElement? = null,
) {
    if (fileId.isBlank()) return
    sourceHistoryScope.launch {
        runCatching {
            val payload = buildMap<String, JsonElement> {
                if (serverId.isNotBlank()) put("server_id", JsonPrimitive(serverId))
                if (serverName.isNotBlank()) put("server_name", JsonPrimitive(serverName))
                if (sourceKind.isNotBlank()) put("source_kind", JsonPrimitive(sourceKind))
                put("file_id", JsonPrimitive(fileId))
                if (name.isNotBlank()) put("name", JsonPrimitive(name))
                if (dirPath.isNotBlank()) put("dir_path", JsonPrimitive(dirPath))
                put("pos_secs", JsonPrimitive(posSecs.coerceAtLeast(0.0)))
                if (durSecs > 0.0) put("dur_secs", JsonPrimitive(durSecs))
                put("finished", JsonPrimitive(finished || (durSecs > 60.0 && posSecs >= durSecs * 0.92)))
                if (raw != null) put("raw", raw)
            }
            app.call("source.historySave", JsonObject(payload))
        }
    }
}

/** 从历史记录或聚合视界一键直接续播夸克/网盘视频（自动回填断点与 raw 元数据）。 */
fun launchSourceHistoryItem(ctx: Context, nav: NavController, item: SourceHistoryItem) {
    val qualityPref = SourceProgressStore.getQualityPref(ctx)
    if (item.finished) {
        SourceProgressStore.saveProgress(ctx, "quark:${item.fileId}", 0.0, item.durSecs, finished = true)
    } else if (item.posSecs > 5.0) {
        SourceProgressStore.saveProgress(ctx, "quark:${item.fileId}", item.posSecs, item.durSecs)
    }
    SourceBrowseQueue.setSingle(item, qualityPref)
    val fileSrcJson = JsonObject(buildMap {
        put("server_id", JsonPrimitive(item.serverId))
        put("server_name", JsonPrimitive(item.serverName))
        put("quality_id", JsonPrimitive(qualityPref))
        put("kind", JsonPrimitive(item.sourceKind))
        if (item.dirPath.isNotBlank()) put("dir_path", JsonPrimitive(item.dirPath))
    }).toString()
    nav.navigate(Route.Player(item.fileId, item.name, fileSrc = fileSrcJson))
}

/** 同目录视频列表与元数据内存交接箱（供 BrowsePage → PlayerPage 支持上下集、选集抽屉与同目录字幕）。 */
object SourceBrowseQueue {
    @Volatile var serverId: String = ""
    @Volatile var serverName: String = ""
    @Volatile var kind: String = ""
    @Volatile var dirPath: String = ""
    @Volatile var qualityPref: String = "original"
    @Volatile var siblings: List<SourceEntryMeta> = emptyList()
    @Volatile var rawById: Map<String, JsonElement> = emptyMap()

    fun set(
        serverId: String,
        kind: String,
        qualityPref: String,
        videos: List<SourceEntryMeta>,
        serverName: String = "",
        dirPath: String = "",
    ) {
        this.serverId = serverId
        this.serverName = serverName
        this.kind = kind
        this.dirPath = dirPath
        this.qualityPref = qualityPref
        this.siblings = videos
        this.rawById = videos.mapNotNull { e -> e.raw?.let { e.id to it } }.toMap()
    }

    fun setSingle(item: SourceHistoryItem, qualityPref: String) {
        val entry = SourceEntryMeta(
            id = item.fileId,
            name = item.name,
            isDir = false,
            isVideo = true,
            size = null,
            raw = item.raw,
        )
        set(
            serverId = item.serverId,
            kind = item.sourceKind,
            qualityPref = qualityPref,
            videos = listOf(entry),
            serverName = item.serverName,
            dirPath = item.dirPath,
        )
    }

    fun toItems(): List<Item> = siblings.mapIndexed { idx, e ->
        Item(
            id = e.id,
            name = e.name,
            type = "Episode",
            seasonNo = 1L,
            episodeNo = (idx + 1).toLong(),
        )
    }
}

private fun formatFileSize(bytes: Long?): String {
    if (bytes == null || bytes <= 0L) return ""
    val kb = 1024.0
    val mb = kb * 1024.0
    val gb = mb * 1024.0
    val b = bytes.toDouble()
    return when {
        b >= gb -> "%.2f GB".format(b / gb)
        b >= mb -> "%.1f MB".format(b / mb)
        b >= kb -> "%.0f KB".format(b / kb)
        else -> "$bytes B"
    }
}

private fun formatProgressHms(secs: Double): String {
    val s = secs.toLong().coerceAtLeast(0L)
    val h = s / 3600
    val m = (s % 3600) / 60
    val sec = s % 60
    return if (h > 0) "%d:%02d:%02d".format(h, m, sec) else "%02d:%02d".format(m, sec)
}

/**
 * 网盘 / 文件浏览页跨播放页往返的进程级状态快照（单槽位存入 PageCache，
 * 避免从播放器返回时 composition 重建导致目录栈与滚动位置退回根目录）。
 */
private data class BrowsePageSavedState(
    val source: JsonObject? = null,
    val allAccounts: List<Account> = emptyList(),
    val browseSources: List<Account> = emptyList(),
    val stack: List<Pair<String?, String>> = emptyList(),
    val entries: List<SourceEntryMeta> = emptyList(),
    val state: Block<Unit> = Block.Loading,
    val fetchedKey: String? = null,
    val fetchedReload: Int = -1,
    val loadedAccVer: Long = -1L,
    val searchOpen: Boolean = false,
    val searchInput: String = "",
    val activeSearch: String = "",
    val scrollIndex: Int = 0,
    val scrollOffset: Int = 0,
)

/**
 * 网盘 / 文件浏览页（支持夸克网盘直挂与本机文件夹）。
 *
 * - `homeMode = true`：当前活跃账号是夸克网盘等文件源时直接作为「首页」呈现，
 *   顶部保留与 Emby 首页一致的服务器快切胶囊（含夸克官方图标），可一键切回极影视/Emby。
 * - `homeMode = false`：独立路由 `Route.Browse` 推入，带返回箭头。
 */
@Composable
fun BrowsePage(nav: NavController, homeMode: Boolean = false) {
    val app = LocalApp.current
    val scope = rememberCoroutineScope()
    val ctx = LocalContext.current
    val tabClearance = LocalTabClearance.current

    val cacheKey = if (homeMode) "browse.home" else "browse.route"
    var saved by xyz.linplayer.app.data.keepState(cacheKey) { BrowsePageSavedState() }
    val list = rememberLazyListState(saved.scrollIndex, saved.scrollOffset)

    var source by remember(cacheKey) { mutableStateOf(saved.source) }
    var allAccounts by remember(cacheKey) { mutableStateOf(saved.allAccounts) }
    var browseSources by remember(cacheKey) { mutableStateOf(saved.browseSources) }
    var stack by remember(cacheKey) { mutableStateOf(saved.stack) }
    var entries by remember(cacheKey) { mutableStateOf(saved.entries) }
    var state by remember(cacheKey) { mutableStateOf(saved.state) }
    var fetchedKey by remember(cacheKey) { mutableStateOf(saved.fetchedKey) }
    var fetchedReload by remember(cacheKey) { mutableIntStateOf(saved.fetchedReload) }
    var loadedAccVer by remember(cacheKey) { mutableStateOf(saved.loadedAccVer) }
    var adding by remember { mutableStateOf(false) }
    var reload by remember(cacheKey) { mutableIntStateOf(saved.fetchedReload.coerceAtLeast(0)) }
    var progressTick by remember { mutableIntStateOf(0) }

    var searchOpen by remember(cacheKey) { mutableStateOf(saved.searchOpen) }
    var searchInput by remember(cacheKey) { mutableStateOf(saved.searchInput) }
    var activeSearch by remember(cacheKey) { mutableStateOf(saved.activeSearch) }
    var qualityPref by remember { mutableStateOf(SourceProgressStore.getQualityPref(ctx)) }

    var pickServer by remember { mutableStateOf(false) }
    var chipH by remember { mutableIntStateOf(0) }
    var switchingServer by remember { mutableStateOf(false) }

    val accVer by app.accountsVersion.collectAsState()

    SideEffect {
        saved = saved.copy(
            source = source,
            allAccounts = allAccounts,
            browseSources = browseSources,
            stack = stack,
            entries = entries,
            state = state,
            fetchedKey = fetchedKey,
            fetchedReload = fetchedReload,
            loadedAccVer = loadedAccVer,
            searchOpen = searchOpen,
            searchInput = searchInput,
            activeSearch = activeSearch,
            scrollIndex = list.firstVisibleItemIndex,
            scrollOffset = list.firstVisibleItemScrollOffset,
        )
    }

    // 从播放页返回时刷新本地断点标签；离开组合时保住当前滚动位置
    val lifecycleOwner = LocalLifecycleOwner.current
    DisposableEffect(lifecycleOwner) {
        val obs = LifecycleEventObserver { _, ev ->
            if (ev == Lifecycle.Event.ON_RESUME) progressTick++
        }
        lifecycleOwner.lifecycle.addObserver(obs)
        onDispose {
            lifecycleOwner.lifecycle.removeObserver(obs)
            saved = saved.copy(
                scrollIndex = list.firstVisibleItemIndex,
                scrollOffset = list.firstVisibleItemScrollOffset,
            )
        }
    }

    LaunchedEffect(reload, accVer) {
        if (source != null && reload == fetchedReload && loadedAccVer == accVer && stack.isNotEmpty()) {
            return@LaunchedEffect
        }
        val cur = runCatching { app.call("source.currentSource") }.getOrNull().obj()
            ?.takeIf { it.bool("active") && !it.str("server_id").isNullOrBlank() }
        val accs = Account.list(runCatching { app.call("account.listAccounts") }.getOrNull())
        allAccounts = accs
        browseSources = accs.filter {
            it.plugin == null && it.kind.orEmpty().lowercase().let { k -> k == "quark" || k == "local" }
        }
        val prevServerId = source.str("server_id")
        val nextServerId = cur.str("server_id")
        source = cur
        loadedAccVer = accVer
        if (cur == null) {
            stack = emptyList()
            entries = emptyList()
            fetchedKey = null
            activeSearch = ""
            searchInput = ""
            searchOpen = false
        } else if (stack.isEmpty() || prevServerId != nextServerId) {
            val rootLabel = if (cur.str("source_kind") == "quark") "全部文件"
            else cur.str("server_name")?.takeIf { it.isNotBlank() } ?: folderName(nextServerId ?: "")
            stack = listOf(null to rootLabel)
            fetchedKey = null
            activeSearch = ""
            searchInput = ""
        }
    }

    val curServerId = source.str("server_id").orEmpty()
    val curSourceKind = source.str("source_kind").orEmpty()
    val isQuark = curSourceKind == "quark"
    val activeAccount = allAccounts.firstOrNull { it.isActive } ?: allAccounts.firstOrNull { it.id == curServerId }
    var recentHistory by remember(cacheKey) { mutableStateOf<List<SourceHistoryItem>>(emptyList()) }

    LaunchedEffect(curServerId, reload, progressTick) {
        if (curServerId.isEmpty()) {
            recentHistory = emptyList()
            return@LaunchedEffect
        }
        recentHistory = SourceHistoryItem.list(
            runCatching {
                app.call("source.historyList", args("server_id" to curServerId, "limit" to 12))
            }.getOrNull()
        )
    }

    LaunchedEffect(curServerId, stack, activeSearch, reload) {
        if (stack.isEmpty() || curServerId.isEmpty()) {
            state = Block.Ok(Unit)
            entries = emptyList()
            return@LaunchedEffect
        }
        val dir = stack.last().first
        val reqKey = "$curServerId|${dir.orEmpty()}|$activeSearch"
        val forceRefresh = reload != fetchedReload
        if (!forceRefresh && state is Block.Ok && fetchedKey == reqKey) {
            return@LaunchedEffect
        }
        val switchedDir = fetchedKey != null && fetchedKey != reqKey
        state = Block.Loading
        entries = emptyList()
        val r = runCatching {
            if (activeSearch.isNotBlank()) {
                app.call("source.search", args("server_id" to curServerId, "query" to activeSearch))
            } else {
                val a = buildMap<String, Any> {
                    put("server_id", curServerId)
                    if (dir != null) put("dir_id", dir)
                }
                app.call("source.listDir", args(*a.toList().toTypedArray()))
            }
        }
        state = r.fold({ v ->
            entries = v.arr().mapNotNull { e ->
                val o = e.obj() ?: return@mapNotNull null
                val id = o.str("id") ?: return@mapNotNull null
                SourceEntryMeta(
                    id = id,
                    name = o.str("name") ?: "",
                    isDir = o.bool("is_dir"),
                    isVideo = o.bool("is_video"),
                    size = o.long("size"),
                    raw = o["raw"],
                )
            }
            fetchedKey = reqKey
            fetchedReload = reload
            if (switchedDir) runCatching { list.scrollToItem(0) }
            Block.Ok(Unit)
        }, { e ->
            val ce = e as? xyz.linplayer.app.core.CoreException
            Block.Fail(ce?.code ?: "E_INTERNAL", ce?.advice ?: (e.message ?: "无法读取目录"))
        })
    }

    val canGoUp = activeSearch.isNotBlank() || stack.size > 1
    val goUp: () -> Unit = {
        if (activeSearch.isNotBlank()) {
            activeSearch = ""
            searchInput = ""
            searchOpen = false
        } else if (stack.size > 1) {
            stack = stack.dropLast(1)
        }
    }
    BackHandler(enabled = canGoUp) { goUp() }

    val openVideo: (SourceEntryMeta) -> Unit = { e ->
        saved = saved.copy(
            scrollIndex = list.firstVisibleItemIndex,
            scrollOffset = list.firstVisibleItemScrollOffset,
        )
        val srvName = activeAccount?.name ?: source.str("server_name") ?: "夸克网盘"
        val dirPath = stack.map { it.second }.filter { it.isNotBlank() }.joinToString(" / ")
        val videos = entries.filter { !it.isDir && it.isVideo }
        SourceBrowseQueue.set(curServerId, curSourceKind, qualityPref, videos, srvName, dirPath)
        val fileSrcJson = JsonObject(buildMap {
            put("server_id", JsonPrimitive(curServerId))
            put("server_name", JsonPrimitive(srvName))
            put("quality_id", JsonPrimitive(qualityPref))
            put("kind", JsonPrimitive(curSourceKind))
            if (dirPath.isNotBlank()) put("dir_path", JsonPrimitive(dirPath))
        }).toString()
        nav.navigate(Route.Player(e.id, e.name, fileSrc = fileSrcJson))
    }

    val addFolder: (String) -> Unit = { raw ->
        val path = raw.trim()
        scope.launch {
            runCatching {
                app.call("source.login", args("kind" to "local", "base_url" to path))
            }.onSuccess {
                adding = false
                app.refreshSession()
                reload++
                app.toast("已添加「" + folderName(path) + "」", ToastKind.Ok)
            }.onFailure { app.report(it) }
        }
    }

    val contentBody: @Composable (PaddingValues) -> Unit = { pad ->
        val st = state
        val c = Lp.colors
        val bottomPad = pad.calculateBottomPadding() + if (homeMode) tabClearance else Sp.x16

        Column(
            Modifier.fillMaxSize().padding(top = pad.calculateTopPadding()),
        ) {
            if (stack.isNotEmpty()) {
                // 搜索栏（展开时）
                if (searchOpen) {
                    Row(
                        Modifier.fillMaxWidth().padding(horizontal = Sp.x16, vertical = Sp.x6),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(Sp.x8),
                    ) {
                        Box(Modifier.weight(1f)) {
                            LpField(searchInput, { searchInput = it }, "搜索网盘文件名...")
                        }
                        LpButton("搜索", {
                            val q = searchInput.trim()
                            activeSearch = q
                        })
                        if (activeSearch.isNotBlank()) {
                            LpButton("清除", {
                                activeSearch = ""
                                searchInput = ""
                                searchOpen = false
                            }, kind = BtnKind.Secondary)
                        }
                    }
                }

                // 夸克专属默认流模式切换（Lucian #019 对勾弹性滑入筛选胶囊）
                // Lucian UX/UI Prompt #019 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#019
                if (isQuark) {
                    Row(
                        Modifier.fillMaxWidth()
                            .horizontalScroll(rememberScrollState())
                            .padding(horizontal = Sp.x16, vertical = Sp.x4),
                        horizontalArrangement = Arrangement.spacedBy(Sp.x8),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        LucianFilterChip("原画多线程", selected = qualityPref == "original", onClick = {
                            qualityPref = "original"
                            SourceProgressStore.setQualityPref(ctx, "original")
                            app.toast("默认优先原画多线程预取", ToastKind.Info)
                        })
                        LucianFilterChip("云端转码优先", selected = qualityPref == "transcode", onClick = {
                            qualityPref = "transcode"
                            SourceProgressStore.setQualityPref(ctx, "transcode")
                            app.toast("默认优先云端转码流（起播快）", ToastKind.Info)
                        })
                    }
                }

                // 面包屑路径条（Lucian #415 磨砂路径托盘 + 柔光当前页胶囊）
                // Lucian UX/UI Prompt #415 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#415
                Row(
                    Modifier.fillMaxWidth()
                        .padding(horizontal = Sp.x16, vertical = Sp.x6),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(Sp.x8),
                ) {
                    if (canGoUp) {
                        Box(
                            Modifier.clip(RoundedCornerShape(R.pill))
                                .background(c.s2)
                                .border(Dim.hairline, c.line, RoundedCornerShape(R.pill))
                                .pressable(goUp)
                                .padding(horizontal = 11.dp, vertical = 7.dp),
                        ) {
                            Text("← 上级", color = c.fg, fontSize = 12.sp, fontWeight = FontWeight.Medium)
                        }
                    }
                    val crumbLabels = remember(stack, activeSearch) {
                        val base = stack.map { it.second }
                        if (activeSearch.isNotBlank()) base + "搜索「$activeSearch」" else base
                    }
                    LucianBreadcrumbBar(
                        crumbs = crumbLabels,
                        onJump = { idx ->
                            if (idx < stack.size) {
                                activeSearch = ""
                                searchInput = ""
                                stack = stack.take(idx + 1)
                            }
                        },
                        modifier = Modifier.weight(1f),
                    )
                }
                Hairline()
            }

            when {
                stack.isEmpty() -> Column(
                    Modifier.fillMaxSize().padding(horizontal = Sp.x16),
                    verticalArrangement = Arrangement.Center,
                    horizontalAlignment = Alignment.CenterHorizontally,
                ) {
                    EmptyState(
                        "还没有选择网盘或本机文件夹",
                        "可以挂载夸克网盘直看视频，或添加一个本机视频目录。",
                        LpIcons.folder, "添加夸克网盘", onAction = { nav.navigate(Route.AddServer) },
                    )
                    Spacer(Modifier.height(Sp.x10))
                    LpButton("添加本机文件夹", { adding = true }, kind = BtnKind.Secondary)
                    if (browseSources.isNotEmpty()) {
                        Spacer(Modifier.height(Sp.x20))
                        Dim3("已添加的文件源（点一下切过去）")
                        Spacer(Modifier.height(Sp.x6))
                        browseSources.forEach { acc ->
                            OptRow(acc.name, sub = acc.userName?.takeIf { it.isNotBlank() } ?: acc.id, onClick = {
                                scope.launch {
                                    app.switchServer(acc.id)
                                        .onSuccess { reload++ }
                                        .onFailure { app.report(it) }
                                }
                            })
                        }
                    }
                }

                st is Block.Loading -> Column(Modifier.padding(Sp.x16)) {
                    repeat(7) {
                        Skeleton(Modifier.fillMaxWidth().height(52.dp))
                        Spacer(Modifier.height(Sp.x8))
                    }
                }

                st is Block.Fail -> if (!st.isSilent) Column(
                    Modifier.fillMaxSize().padding(Sp.x16),
                    verticalArrangement = Arrangement.Center,
                    horizontalAlignment = Alignment.CenterHorizontally,
                ) {
                    ErrorState(st.message, { reload++ })
                    if (st.code == "E_AUTH" && isQuark) {
                        Spacer(Modifier.height(Sp.x12))
                        LpButton("重新扫码 / 更新 Cookie", { nav.navigate(Route.AddServer) })
                    }
                }

                entries.isEmpty() -> EmptyState(
                    if (activeSearch.isNotBlank()) "未搜到匹配的网盘文件" else "这个文件夹是空的",
                    if (activeSearch.isNotBlank()) "换个关键词试试，或清除搜索返回目录。" else "里面没有影片，也没有子文件夹。",
                    LpIcons.folder,
                )

                else -> {
                    // 读取 progressTick 触发返回后刷新断点标签
                    val tick = progressTick
                    val showRecent = stack.size <= 1 && activeSearch.isBlank() && recentHistory.isNotEmpty()
                    LazyColumn(
                        Modifier.fillMaxSize(),
                        list,
                        contentPadding = PaddingValues(bottom = bottomPad),
                    ) {
                        if (showRecent) {
                            item("quark-recent") {
                                BrowseRecentHistoryStrip(
                                    items = recentHistory,
                                    onPlay = { h -> launchSourceHistoryItem(ctx, nav, h) },
                                    onDelete = { h ->
                                        scope.launch {
                                            runCatching {
                                                app.call(
                                                    "source.historyDelete",
                                                    args("server_id" to h.serverId, "file_id" to h.fileId),
                                                )
                                            }.onSuccess {
                                                recentHistory = recentHistory.filterNot { x -> x.fileId == h.fileId }
                                            }.onFailure { app.report(it) }
                                        }
                                    },
                                )
                            }
                        }
                        items(entries, key = { it.id }) { e ->
                            val progSecs = remember(e.id, tick) {
                                if (e.isVideo) SourceProgressStore.getProgress(ctx, "quark:${e.id}") else 0.0
                            }
                            Row(
                                Modifier.fillMaxWidth()
                                    .pressable({
                                        if (e.isDir) {
                                            activeSearch = ""
                                            searchInput = ""
                                            stack = stack + (e.id to e.name)
                                        } else if (e.isVideo) {
                                            openVideo(e)
                                        } else {
                                            app.toast("仅支持播放视频文件", ToastKind.Info)
                                        }
                                    })
                                    .padding(horizontal = Sp.x16, vertical = 12.dp),
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                Box(
                                    Modifier.size(36.dp)
                                        .clip(RoundedCornerShape(10.dp))
                                        .background(
                                            when {
                                                e.isDir -> Color(0xFFF59E0B).copy(alpha = 0.16f)
                                                e.isVideo -> c.acc.copy(alpha = 0.16f)
                                                else -> c.fg.copy(alpha = 0.06f)
                                            }
                                        ),
                                    contentAlignment = Alignment.Center,
                                ) {
                                    Icon(
                                        when {
                                            e.isDir -> LpIcons.folder
                                            e.isVideo -> LpIcons.play
                                            else -> LpIcons.file
                                        },
                                        null,
                                        Modifier.size(18.dp),
                                        tint = when {
                                            e.isDir -> Color(0xFFF59E0B)
                                            e.isVideo -> c.acc
                                            else -> c.fg3
                                        },
                                    )
                                }
                                Spacer(Modifier.width(12.dp))
                                Column(Modifier.weight(1f)) {
                                    Text(
                                        e.name,
                                        color = if (e.isDir || e.isVideo) c.fg else c.fg3,
                                        fontSize = 14.5.sp,
                                        fontWeight = if (e.isDir) FontWeight.SemiBold else FontWeight.Normal,
                                        maxLines = 2,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                    val sizeStr = formatFileSize(e.size)
                                    if (sizeStr.isNotEmpty() || progSecs > 10.0) {
                                        Row(
                                            Modifier.padding(top = 3.dp),
                                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                                            verticalAlignment = Alignment.CenterVertically,
                                        ) {
                                            if (sizeStr.isNotEmpty()) {
                                                Text(sizeStr, color = c.fg3, fontSize = 11.5.sp)
                                            }
                                            if (progSecs > 10.0) {
                                                Text(
                                                    "上次看到 ${formatProgressHms(progSecs)}",
                                                    color = c.acc,
                                                    fontSize = 11.5.sp,
                                                    fontWeight = FontWeight.Medium,
                                                )
                                            }
                                        }
                                    }
                                }
                                if (e.isDir) {
                                    Icon(LpIcons.chevR, null, Modifier.size(16.dp), tint = c.fg3)
                                }
                            }
                            Hairline(Modifier.padding(start = 64.dp))
                        }
                    }
                }
            }
        }
    }

    if (homeMode) {
        val c = Lp.colors
        Column(Modifier.fillMaxSize().background(c.bg)) {
            Row(
                Modifier.fillMaxWidth()
                    .statusBarsPadding()
                    .padding(horizontal = Sp.x16, vertical = 10.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween,
            ) {
                Box(Modifier.weight(1f, fill = false).onSizeChanged { chipH = it.height }) {
                    // Lucian UX/UI Prompt #001, #413 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#413
                    val motion = LocalMotionScale.current
                    val chipShape = RoundedCornerShape(R.pill)
                    val chipBg = if (c.isDark) Color.White.copy(alpha = 0.15f) else Color.White.copy(alpha = 0.86f)
                    val chipBorder = if (c.isDark) Color.White.copy(alpha = 0.18f) else Color(0x141C1C1E)
                    val chevRot by animateFloatAsState(
                        targetValue = if (pickServer) 180f else 0f,
                        animationSpec = tween((360 * motion).toInt().coerceAtLeast(0), easing = LpEasing.uxSpring),
                        label = "browseChevRot",
                    )
                    val aIcon = activeAccount?.id?.let { rememberServerIcon(it) }
                    Row(
                        Modifier.height(38.dp)
                            .clip(chipShape)
                            .background(chipBg)
                            .border(Dim.hairline, chipBorder, chipShape)
                            .pressable({ pickServer = !pickServer })
                            .padding(start = 8.dp, end = 12.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Box(Modifier.size(22.dp), contentAlignment = Alignment.Center) {
                            if (aIcon != null) Image(
                                aIcon, null, Modifier.fillMaxSize(), contentScale = ContentScale.Fit,
                            ) else ServerBrandBadge(activeAccount, Modifier.size(20.dp))
                        }
                        Spacer(Modifier.width(7.dp))
                        Text(
                            activeAccount?.name ?: source.str("server_name") ?: "夸克网盘",
                            Modifier.weight(1f, fill = false),
                            color = c.fg,
                            fontSize = 14.sp,
                            fontWeight = FontWeight.SemiBold,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                        Icon(
                            LpIcons.chevD, null,
                            Modifier.padding(start = Sp.x4).size(14.dp).graphicsLayer { rotationZ = chevRot },
                            tint = c.fg2,
                        )
                    }

                    LpMenu(pickServer, { pickServer = false }, Alignment.TopStart, IntOffset(0, chipH + 8)) {
                        allAccounts.forEach { a ->
                            val ic = rememberServerIcon(a.id)
                            LpMenuItem(
                                a.name,
                                {
                                    pickServer = false
                                    if (!a.isActive && !switchingServer) scope.launch {
                                        switchingServer = true
                                        try {
                                            app.switchServer(a.id)
                                                .onSuccess { app.toast("已切到「${a.name}」", ToastKind.Ok) }
                                                .onFailure { app.report(it) }
                                        } finally {
                                            switchingServer = false
                                        }
                                    }
                                },
                                sub = a.remark?.takeIf { it.isNotBlank() } ?: a.userName,
                                selected = a.isActive,
                                leading = {
                                    Box(Modifier.size(22.dp), contentAlignment = Alignment.Center) {
                                        if (ic != null) Image(ic, null, Modifier.fillMaxSize(), contentScale = ContentScale.Fit)
                                        else ServerBrandBadge(a, Modifier.size(20.dp))
                                    }
                                },
                            )
                        }
                        if (allAccounts.isNotEmpty()) Hairline(Modifier.padding(vertical = Sp.x6))
                        LpMenuItem("管理服务器…", { pickServer = false; nav.switchTab(Route.Servers) })
                        LpMenuItem("添加服务器…", { pickServer = false; nav.navigate(Route.AddServer) })
                    }
                }

                Row(horizontalArrangement = Arrangement.spacedBy(4.dp), verticalAlignment = Alignment.CenterVertically) {
                    if (isQuark) {
                        LpIconButton(LpIcons.search, "搜索网盘") {
                            searchOpen = !searchOpen
                            if (!searchOpen && activeSearch.isNotBlank()) {
                                activeSearch = ""
                                searchInput = ""
                            }
                        }
                    }
                    LpIconButton(LpIcons.refresh, "刷新") { reload++ }
                }
            }
            contentBody(PaddingValues(0.dp))
        }
    } else {
        LpScaffold(
            stack.lastOrNull()?.second ?: "文件浏览",
            subtitle = if (isQuark) "夸克网盘" else "文件浏览",
            onBack = { if (canGoUp) goUp() else nav.popBackStack() },
            scrolled = rememberScrolled(list),
            actions = {
                if (isQuark) LpIconButton(LpIcons.search, "搜索网盘") { searchOpen = !searchOpen }
                LpIconButton(LpIcons.refresh, "刷新") { reload++ }
                LpIconButton(LpIcons.plus, "添加文件夹") { adding = true }
            },
        ) { pad -> contentBody(pad) }
    }

    if (adding) AddFolderDialog(ctx, onDismiss = { adding = false }, onPick = addFolder)
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun BrowseRecentHistoryStrip(
    items: List<SourceHistoryItem>,
    onPlay: (SourceHistoryItem) -> Unit,
    onDelete: (SourceHistoryItem) -> Unit,
) {
    val c = Lp.colors
    val haptic = LocalHapticFeedback.current
    Column(Modifier.fillMaxWidth().padding(top = Sp.x10, bottom = Sp.x6)) {
        Row(
            Modifier.fillMaxWidth().padding(horizontal = Sp.x16, vertical = Sp.x4),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Text("最近观看", color = c.fg, fontSize = 14.5.sp, fontWeight = FontWeight.SemiBold)
            Text("${items.size} 条 · 点击续播", color = c.fg3, fontSize = 11.5.sp)
        }
        LazyRow(
            contentPadding = PaddingValues(horizontal = Sp.x16, vertical = Sp.x4),
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            items(items, key = { "rh:${it.serverId}:${it.fileId}" }) { h ->
                val shape = RoundedCornerShape(12.dp)
                Column(
                    Modifier.width(196.dp)
                        .clip(shape)
                        .background(c.s1)
                        .border(Dim.hairline, c.line, shape)
                        .combinedClickable(
                            onClick = { onPlay(h) },
                            onLongClick = {
                                haptic.performHapticFeedback(HapticFeedbackType.LongPress)
                                onDelete(h)
                            },
                        )
                        .padding(horizontal = 12.dp, vertical = 10.dp),
                ) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Box(
                            Modifier.size(22.dp)
                                .clip(RoundedCornerShape(7.dp))
                                .background(c.acc.copy(alpha = 0.16f)),
                            contentAlignment = Alignment.Center,
                        ) {
                            Icon(LpIcons.play, null, Modifier.size(12.dp), tint = c.acc)
                        }
                        Spacer(Modifier.width(8.dp))
                        Text(
                            h.name,
                            Modifier.weight(1f),
                            color = c.fg,
                            fontSize = 13.sp,
                            fontWeight = FontWeight.Medium,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                        Box(
                            Modifier.size(22.dp)
                                .clip(RoundedCornerShape(R.pill))
                                .pressable({ onDelete(h) }),
                            contentAlignment = Alignment.Center,
                        ) {
                            Icon(LpIcons.close, "移除记录", Modifier.size(12.dp), tint = c.fg3)
                        }
                    }
                    Spacer(Modifier.height(6.dp))
                    Text(
                        h.progressLabel,
                        color = if (h.finished) c.fg3 else c.acc,
                        fontSize = 11.5.sp,
                        fontWeight = FontWeight.Medium,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    if (h.dirPath.isNotBlank()) {
                        Text(
                            h.dirPath,
                            color = c.fg3,
                            fontSize = 10.5.sp,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.padding(top = 1.dp),
                        )
                    }
                    if (h.progress > 0f) {
                        Spacer(Modifier.height(6.dp))
                        Box(
                            Modifier.fillMaxWidth()
                                .height(3.dp)
                                .clip(RoundedCornerShape(R.pill))
                                .background(c.s3),
                        ) {
                            Box(
                                Modifier.fillMaxWidth(h.progress.coerceIn(0.05f, 1f))
                                    .fillMaxHeight()
                                    .background(if (h.finished) c.ok else c.acc),
                            )
                        }
                    }
                }
            }
        }
        Hairline(Modifier.padding(top = Sp.x8))
    }
}

@Composable
private fun AddFolderDialog(
    ctx: Context,
    onDismiss: () -> Unit,
    onPick: (String) -> Unit,
) {
    var path by remember { mutableStateOf("") }
    val activity = ctx as? xyz.linplayer.app.MainActivity
    LaunchedEffect(Unit) { activity?.askStoragePermission() }

    LpDialog(onDismiss, "添加本机文件夹") {
        Dim3("填一个装着影片的文件夹路径。添加之后它会像一台服务器那样出现在列表里。")
        Spacer(Modifier.height(Sp.x12))
        LpField(path, { path = it }, "/storage/emulated/0/Movies", label = "文件夹路径")
        val common = remember { commonFolders() }
        if (common.isNotEmpty()) {
            Spacer(Modifier.height(Sp.x10))
            Dim3("常用位置")
            Spacer(Modifier.height(Sp.x6))
            common.forEach { p -> OptRow(p, onClick = { path = p }, selected = path == p) }
        }
        Spacer(Modifier.height(Sp.x16))
        Row(horizontalArrangement = Arrangement.spacedBy(Sp.x10)) {
            LpButton("取消", onDismiss, kind = BtnKind.Secondary)
            LpButton("添加", { if (path.isNotBlank()) onPick(path) })
        }
    }
}

private fun commonFolders(): List<String> {
    val ext = android.os.Environment.getExternalStorageDirectory().absolutePath
    return listOf(ext, ext + "/Movies", ext + "/Download", ext + "/DCIM", ext + "/Videos")
        .distinct().filter { java.io.File(it).isDirectory }
}
