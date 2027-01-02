package xyz.linplayer.app.ui.pages

import androidx.activity.compose.BackHandler
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsTopHeight
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.LaunchedEffect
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
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.navigation.NavController
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.launch
import xyz.linplayer.app.data.Account
import xyz.linplayer.app.data.Item
import xyz.linplayer.app.data.LocalApp
import xyz.linplayer.app.data.Page
import xyz.linplayer.app.data.ToastKind
import xyz.linplayer.app.data.View
import xyz.linplayer.app.data.arr
import xyz.linplayer.app.data.bool
import xyz.linplayer.app.data.keepState
import xyz.linplayer.app.data.long
import xyz.linplayer.app.data.obj
import xyz.linplayer.app.data.str
import xyz.linplayer.app.ui.Route
import xyz.linplayer.app.ui.components.Dim3
import xyz.linplayer.app.ui.components.EmptyState
import xyz.linplayer.app.ui.components.LocalTabClearance
import xyz.linplayer.app.ui.components.LongShotTarget
import xyz.linplayer.app.ui.components.LpFloatingMenu
import xyz.linplayer.app.ui.components.LpFloatingMenuDivider
import xyz.linplayer.app.ui.components.LpFloatingMenuItem
import xyz.linplayer.app.ui.components.LpIconButton
import xyz.linplayer.app.ui.components.LpRowSkeleton
import xyz.linplayer.app.ui.components.MenuAnchor
import xyz.linplayer.app.ui.components.NetImage
import xyz.linplayer.app.ui.components.Skeleton
import xyz.linplayer.app.ui.components.ToneChip
import xyz.linplayer.app.ui.components.pressable
import xyz.linplayer.app.ui.switchTab
import xyz.linplayer.app.ui.theme.Dim
import xyz.linplayer.app.ui.theme.Lp
import xyz.linplayer.app.ui.theme.LpIcons
import xyz.linplayer.app.ui.theme.LpR as R
import xyz.linplayer.app.ui.theme.Sp

private val AGG_FAV_SORTS = listOf("更新时间", "名称", "评分", "年份")

/**
 * 聚合视界（底栏 Tab 1）：跨多台服务器的「继续观看」「收藏」「媒体库」统一工作台。
 *
 * - 继续观看 / 收藏均按服务器紧凑单行横向预览，每台附「查看全部 >」按钮展开该服完整多列网格，
 *   避免单台服务器条目过多霸屏导致看不到其它服务器。
 * - 每条记录支持点击右上「⋮」或长按呼出操作菜单（继续播放 / 详情 / 从继续观看移除 / 收藏 / 已播放 / 刷新元数据 / 屏蔽）。
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun AggregatePage(nav: NavController) {
    val app = LocalApp.current
    val ctx = LocalContext.current
    val c = Lp.colors
    val scope = rememberCoroutineScope()
    val list = rememberLazyListState()
    LongShotTarget(list)

    var subTab by keepState("agg.subTab") { 0 } // 0=继续观看, 1=收藏, 2=媒体库
    var groups by keepState<List<Overview>>("agg.groups") { emptyList() }
    var sourceHistory by keepState<List<SourceHistoryItem>>("agg.srcHistory") { emptyList() }
    var done by keepState("agg.done") { false }
    var filterServerId by keepState<String?>("agg.filterServer") { null }

    // 收藏子页按服聚合缓存
    var favSort by keepState("agg.favSort") { AGG_FAV_SORTS[0] }
    var favGroups by keepState<List<ServerItemsGroup>>("agg.favGroups") { emptyList() }
    var favLoadedSort by keepState<String?>("agg.favLoadedSort") { null }
    var favLoading by remember { mutableStateOf(false) }

    // 媒体库子页按服聚合缓存
    var libGroups by keepState<List<ServerViewsGroup>>("agg.libGroups") { emptyList() }
    var libLoaded by keepState("agg.libLoaded") { false }
    var libLoading by remember { mutableStateOf(false) }

    // 「查看全部」展开态（单服完整列表，按系统返回键一键退回多服总览）
    var expandedResume by remember { mutableStateOf<Overview?>(null) }
    var expandedResumeItems by remember { mutableStateOf<List<Item>>(emptyList()) }
    var expandedResumeLoading by remember { mutableStateOf(false) }
    var expandedFav by remember { mutableStateOf<ServerItemsGroup?>(null) }
    var expandedSourceHistServer by remember { mutableStateOf<Pair<String, String>?>(null) } // (serverId, serverName)

    // 悬浮操作菜单状态（锚定在具体卡片或按钮上，无全屏压暗弹窗）
    var showFilterMenu by remember { mutableStateOf(false) }
    var openMenuKey by remember { mutableStateOf<String?>(null) }

    // 单服「查看全部继续观看」多选批量移除态（同时支持 Emby 与夸克网盘）
    var selectMode by remember { mutableStateOf(false) }
    var selectedIds by remember { mutableStateOf<Set<String>>(emptySet()) }
    var batchBusy by remember { mutableStateOf(false) }
    val haptic = LocalHapticFeedback.current

    var reload by remember { mutableIntStateOf(0) }
    var srcHistTick by remember { mutableIntStateOf(0) }
    var refreshing by remember { mutableStateOf(false) }
    val curAccVer by app.accountsVersion.collectAsState()
    val curLibVer by app.libraryVersion.collectAsState()
    val coverEpoch by app.viewCoverEpoch.collectAsState()
    val localReady by app.localReady.collectAsState()
    var seenAccVer by keepState("agg.seenAccVer") { curAccVer }
    var seenLibVer by keepState("agg.seenLibVer") { curLibVer }

    val lifecycleOwner = LocalLifecycleOwner.current
    DisposableEffect(lifecycleOwner) {
        val obs = LifecycleEventObserver { _, ev ->
            if (ev == Lifecycle.Event.ON_RESUME) srcHistTick++
        }
        lifecycleOwner.lifecycle.addObserver(obs)
        onDispose { lifecycleOwner.lifecycle.removeObserver(obs) }
    }

    LaunchedEffect(reload, srcHistTick) {
        sourceHistory = SourceHistoryItem.list(
            runCatching {
                app.call("source.historyList", args("include_finished" to false, "limit" to 40))
            }.getOrNull()
        )
    }

    LaunchedEffect(curAccVer, curLibVer) {
        if (curAccVer != seenAccVer || curLibVer != seenLibVer) {
            seenAccVer = curAccVer
            seenLibVer = curLibVer
            favLoadedSort = null
            libLoaded = false
            reload++
        }
    }

    // 拉取多服总览（继续观看 + 统计）
    LaunchedEffect(reload) {
        if (reload == 0 && done && groups.isNotEmpty()) {
            refreshing = false
            return@LaunchedEffect
        }
        if (groups.isEmpty()) done = false
        try {
            val loaded = runCatching { app.call("emby.aggregateOverview") }.getOrNull()
                .arr().mapNotNull { Overview.from(it) }
            groups = loaded
            done = true
        } finally {
            refreshing = false
        }
    }

    // 切到「收藏」子页时并发拉取各 Emby 服务器的收藏
    LaunchedEffect(subTab, groups, favSort, reload) {
        if (subTab != 1 || !done) return@LaunchedEffect
        val embyServers = groups.filter { !it.isFileBrowse }
        if (embyServers.isEmpty()) {
            favGroups = emptyList()
            favLoadedSort = favSort
            return@LaunchedEffect
        }
        if (reload == 0 && favLoadedSort == favSort && favGroups.isNotEmpty()) return@LaunchedEffect
        favLoading = true
        try {
            favGroups = coroutineScope {
                embyServers.map { g ->
                    async {
                        val r = runCatching {
                            app.call("emby.listFavorites", args("server_id" to g.serverId, "sort" to favSort))
                        }
                        ServerItemsGroup(
                            serverId = g.serverId,
                            serverUrl = g.imageBase,
                            serverName = g.serverName,
                            active = g.active,
                            items = r.getOrNull()?.let { Page.from(it).items.distinctBy { x -> x.id } } ?: emptyList(),
                            error = r.exceptionOrNull()?.message,
                        )
                    }
                }.awaitAll()
            }
            favLoadedSort = favSort
        } finally {
            favLoading = false
        }
    }

    // 切到「媒体库」子页时并发拉取各 Emby 服务器的媒体库列表
    LaunchedEffect(subTab, groups, reload) {
        if (subTab != 2 || !done) return@LaunchedEffect
        val embyServers = groups.filter { !it.isFileBrowse }
        if (embyServers.isEmpty()) {
            libGroups = emptyList()
            libLoaded = true
            return@LaunchedEffect
        }
        if (reload == 0 && libLoaded && libGroups.isNotEmpty()) return@LaunchedEffect
        libLoading = true
        try {
            libGroups = coroutineScope {
                embyServers.map { g ->
                    async {
                        val r = runCatching {
                            app.call("emby.views", args("server_id" to g.serverId))
                        }
                        ServerViewsGroup(
                            serverId = g.serverId,
                            serverUrl = g.imageBase,
                            serverName = g.serverName,
                            active = g.active,
                            views = r.getOrNull()?.let { View.list(it) } ?: emptyList(),
                            error = r.exceptionOrNull()?.message,
                        )
                    }
                }.awaitAll()
            }
            libLoaded = true
        } finally {
            libLoading = false
        }
    }

    // 展开某台服务器的「查看全部继续观看」时，拉取最多 36 条完整列表
    LaunchedEffect(expandedResume?.serverId) {
        val target = expandedResume ?: return@LaunchedEffect
        expandedResumeItems = target.resume
        expandedResumeLoading = true
        try {
            val fresh = runCatching {
                app.call("emby.listResume", args("server_id" to target.serverId, "limit" to 36))
            }.getOrNull()?.let { Item.list(it).distinctBy { x -> x.id } }
            if (!fresh.isNullOrEmpty()) expandedResumeItems = fresh
        } finally {
            expandedResumeLoading = false
        }
    }

    LaunchedEffect(expandedResume?.serverId, expandedSourceHistServer?.first) {
        selectMode = false
        selectedIds = emptySet()
    }

    BackHandler(enabled = selectMode || expandedResume != null || expandedFav != null || expandedSourceHistServer != null) {
        if (selectMode) {
            selectMode = false
            selectedIds = emptySet()
        } else {
            expandedResume = null
            expandedFav = null
            expandedSourceHistServer = null
        }
    }

    val toggleSelected: (String) -> Unit = { id ->
        haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove)
        selectedIds = if (id in selectedIds) selectedIds - id else selectedIds + id
    }

    val runBatchEmby: (Boolean) -> Unit = { markPlayed ->
        val target = expandedResume
        val ids = selectedIds.toList()
        if (target != null && ids.isNotEmpty() && !batchBusy) {
            batchBusy = true
            scope.launch {
                val okIds = mutableSetOf<String>()
                var failCount = 0
                try {
                    ids.chunked(4).forEach { chunk ->
                        val results = coroutineScope {
                            chunk.map { id ->
                                async {
                                    val r = runCatching {
                                        if (markPlayed) {
                                            app.call(
                                                "emby.setPlayed",
                                                args("server_id" to target.serverId, "item_id" to id, "played" to true),
                                            )
                                        } else {
                                            app.call(
                                                "emby.hideResume",
                                                args("server_id" to target.serverId, "item_id" to id, "hide" to true),
                                            )
                                        }
                                    }
                                    id to r.isSuccess
                                }
                            }.awaitAll()
                        }
                        results.forEach { (id, ok) ->
                            if (ok) okIds += id else failCount++
                        }
                    }
                    if (okIds.isNotEmpty()) {
                        groups = groups.map { g ->
                            if (g.serverId == target.serverId) g.copy(resume = g.resume.filterNot { x -> x.id in okIds })
                            else g
                        }
                        expandedResumeItems = expandedResumeItems.filterNot { x -> x.id in okIds }
                        app.notifyInvalidate("library")
                    }
                    selectMode = false
                    selectedIds = emptySet()
                    val verb = if (markPlayed) "标记已播放" else "移除"
                    val msg = when {
                        okIds.isEmpty() -> "操作失败，请稍后重试"
                        failCount == 0 -> "已${verb} ${okIds.size} 条继续观看记录"
                        else -> "已${verb} ${okIds.size} 条，${failCount} 条失败"
                    }
                    app.toast(msg, if (okIds.isNotEmpty() && failCount == 0) ToastKind.Ok else ToastKind.Error)
                } finally {
                    batchBusy = false
                }
            }
        }
    }

    val runBatchSource: (Boolean) -> Unit = { markPlayed ->
        val target = expandedSourceHistServer
        val ids = selectedIds.toList()
        if (target != null && ids.isNotEmpty() && !batchBusy) {
            val sid = target.first
            batchBusy = true
            scope.launch {
                val okIds = mutableSetOf<String>()
                var failCount = 0
                try {
                    ids.chunked(4).forEach { chunk ->
                        val results = coroutineScope {
                            chunk.map { fid ->
                                async {
                                    val r = runCatching {
                                        if (markPlayed) {
                                            app.call(
                                                "source.historySave",
                                                args("server_id" to sid, "file_id" to fid, "finished" to true),
                                            )
                                        } else {
                                            app.call(
                                                "source.historyDelete",
                                                args("server_id" to sid, "file_id" to fid),
                                            )
                                        }
                                    }
                                    fid to r.isSuccess
                                }
                            }.awaitAll()
                        }
                        results.forEach { (fid, ok) ->
                            if (ok) {
                                okIds += fid
                                SourceProgressStore.saveProgress(ctx, "quark:$fid", 0.0, 0.0, finished = true)
                            } else {
                                failCount++
                            }
                        }
                    }
                    if (okIds.isNotEmpty()) {
                        sourceHistory = sourceHistory.filterNot { x -> x.serverId == sid && x.fileId in okIds }
                    }
                    selectMode = false
                    selectedIds = emptySet()
                    val verb = if (markPlayed) "标记已播放" else "删除"
                    val msg = when {
                        okIds.isEmpty() -> "操作失败，请稍后重试"
                        failCount == 0 -> "已${verb} ${okIds.size} 条网盘记录"
                        else -> "已${verb} ${okIds.size} 条，${failCount} 条失败"
                    }
                    app.toast(msg, if (okIds.isNotEmpty() && failCount == 0) ToastKind.Ok else ToastKind.Error)
                } finally {
                    batchBusy = false
                }
            }
        }
    }

    val ensureServerThen: (String, Boolean, () -> Unit) -> Unit = { serverId, alreadyActive, after ->
        if (alreadyActive) {
            after()
        } else {
            scope.launch {
                app.switchServer(serverId)
                    .onSuccess { after() }
                    .onFailure { app.report(it) }
            }
        }
    }

    val openDetail: (String, Boolean, Item) -> Unit = { serverId, active, picked ->
        ensureServerThen(serverId, active) {
            nav.navigate(Route.Detail(picked.id, picked.type))
        }
    }

    val playDirect: (String, Boolean, Item) -> Unit = { serverId, active, picked ->
        ensureServerThen(serverId, active) {
            val label = if (picked.isEpisode && !picked.seriesName.isNullOrBlank()) {
                "${picked.seriesName} · ${picked.name}"
            } else {
                picked.name
            }
            nav.navigate(Route.Player(picked.id, label))
        }
    }

    val renderEmbyMenu: @Composable ColumnScope.(AggActionTarget) -> Unit = { target ->
        val it2 = target.item
        LpFloatingMenuItem(LpIcons.play, if (target.fromResume) "继续播放" else "立即播放") {
            openMenuKey = null
            playDirect(target.serverId, target.active, it2)
        }
        LpFloatingMenuItem(LpIcons.info, "查看详情") {
            openMenuKey = null
            openDetail(target.serverId, target.active, it2)
        }
        LpFloatingMenuDivider()
        if (target.fromResume) {
            if (expandedResume?.serverId == target.serverId) {
                LpFloatingMenuItem(LpIcons.checkCircle, "多选批量移除") {
                    openMenuKey = null
                    selectMode = true
                    selectedIds = setOf(it2.id)
                }
            }
            LpFloatingMenuItem(LpIcons.minusCircle, "从继续观看中移除") {
                openMenuKey = null
                scope.launch {
                    runCatching {
                        app.call(
                            "emby.hideResume",
                            args("server_id" to target.serverId, "item_id" to it2.id, "hide" to true),
                        )
                    }.onSuccess {
                        groups = groups.map { g ->
                            if (g.serverId == target.serverId) g.copy(resume = g.resume.filterNot { x -> x.id == it2.id })
                            else g
                        }
                        expandedResumeItems = expandedResumeItems.filterNot { x -> x.id == it2.id }
                        app.notifyInvalidate("library")
                        app.toast("已从继续观看中移除", ToastKind.Ok)
                    }.onFailure { app.report(it) }
                }
            }
        }
        LpFloatingMenuItem(
            if (target.fromFavorite) LpIcons.heartOn else LpIcons.heart,
            if (target.fromFavorite) "取消收藏" else "添加到收藏",
        ) {
            val wantFav = !target.fromFavorite
            openMenuKey = null
            scope.launch {
                runCatching {
                    app.call(
                        "emby.setFavorite",
                        args("server_id" to target.serverId, "item_id" to it2.id, "fav" to wantFav),
                    )
                }.onSuccess {
                    if (!wantFav) {
                        favGroups = favGroups.map { fg ->
                            if (fg.serverId == target.serverId) fg.copy(items = fg.items.filterNot { x -> x.id == it2.id })
                            else fg
                        }
                        expandedFav = expandedFav?.let { ef ->
                            if (ef.serverId == target.serverId) ef.copy(items = ef.items.filterNot { x -> x.id == it2.id })
                            else ef
                        }
                    } else {
                        favLoadedSort = null
                    }
                    app.notifyInvalidate("library")
                    app.toast(if (wantFav) "已添加到收藏" else "已取消收藏", ToastKind.Ok)
                }.onFailure { app.report(it) }
            }
        }
        LpFloatingMenuItem(LpIcons.checkCircle, "标记为已播放") {
            openMenuKey = null
            scope.launch {
                runCatching {
                    app.call(
                        "emby.setPlayed",
                        args("server_id" to target.serverId, "item_id" to it2.id, "played" to true),
                    )
                }.onSuccess {
                    groups = groups.map { g ->
                        if (g.serverId == target.serverId) g.copy(resume = g.resume.filterNot { x -> x.id == it2.id })
                        else g
                    }
                    expandedResumeItems = expandedResumeItems.filterNot { x -> x.id == it2.id }
                    app.notifyInvalidate("library")
                    app.toast("已标记为已播放", ToastKind.Ok)
                }.onFailure { app.report(it) }
            }
        }
        LpFloatingMenuDivider()
        LpFloatingMenuItem(LpIcons.refresh, "刷新元数据") {
            openMenuKey = null
            scope.launch {
                runCatching {
                    app.call(
                        "emby.refreshItem",
                        args("server_id" to target.serverId, "item_id" to it2.id, "full" to false),
                    )
                }.onSuccess {
                    app.invalidateItemMeta(it2.id)
                    app.toast("已触发服务端刷新元数据", ToastKind.Ok)
                }.onFailure { app.report(it) }
            }
        }
        LpFloatingMenuItem(LpIcons.trash, "屏蔽此条目", danger = true) {
            openMenuKey = null
            scope.launch {
                val blockId = it2.seriesId?.takeIf { s -> s.isNotBlank() } ?: it2.id
                val blockName = it2.cardTitle
                runCatching {
                    app.call("emby.setBlocked", args("id" to blockId, "name" to blockName, "blocked" to true))
                }.onSuccess {
                    groups = groups.map { g ->
                        if (g.serverId == target.serverId) g.copy(resume = g.resume.filterNot { x -> x.id == it2.id })
                        else g
                    }
                    expandedResumeItems = expandedResumeItems.filterNot { x -> x.id == it2.id }
                    app.notifyInvalidate("library")
                    app.toast("已屏蔽「$blockName」", ToastKind.Ok)
                }.onFailure { app.report(it) }
            }
        }
    }

    val renderSourceMenu: @Composable ColumnScope.(SourceHistoryItem) -> Unit = { sh ->
        LpFloatingMenuItem(LpIcons.play, "继续播放") {
            openMenuKey = null
            launchSourceHistoryItem(ctx, nav, sh)
        }
        LpFloatingMenuItem(LpIcons.checkCircle, "标记为已播放") {
            openMenuKey = null
            scope.launch {
                runCatching {
                    app.call(
                        "source.historySave",
                        args(
                            "server_id" to sh.serverId,
                            "file_id" to sh.fileId,
                            "finished" to true,
                        ),
                    )
                }.onSuccess {
                    SourceProgressStore.saveProgress(ctx, "quark:${sh.fileId}", sh.posSecs, sh.durSecs, finished = true)
                    sourceHistory = sourceHistory.filterNot { x -> x.serverId == sh.serverId && x.fileId == sh.fileId }
                    app.toast("已标记为已播放", ToastKind.Ok)
                }.onFailure { app.report(it) }
            }
        }
        LpFloatingMenuDivider()
        if (expandedSourceHistServer?.first == sh.serverId) {
            LpFloatingMenuItem(LpIcons.checkCircle, "多选批量删除") {
                openMenuKey = null
                selectMode = true
                selectedIds = setOf(sh.fileId)
            }
        }
        LpFloatingMenuItem(LpIcons.trash, "删除此播放记录", danger = true) {
            openMenuKey = null
            scope.launch {
                runCatching {
                    app.call("source.historyDelete", args("server_id" to sh.serverId, "file_id" to sh.fileId))
                }.onSuccess {
                    SourceProgressStore.saveProgress(ctx, "quark:${sh.fileId}", 0.0, 0.0, finished = true)
                    sourceHistory = sourceHistory.filterNot { x -> x.serverId == sh.serverId && x.fileId == sh.fileId }
                    app.toast("已删除记录", ToastKind.Ok)
                }.onFailure { app.report(it) }
            }
        }
    }

    val screenW = LocalConfiguration.current.screenWidthDp
    val hPad = if (screenW >= 840) 24.dp else Sp.x16
    val bottomPad = WindowInsets.navigationBars.asPaddingValues().calculateBottomPadding() +
        LocalTabClearance.current + Sp.x16
    val resumeGridCols = when {
        screenW >= 1000 -> 4
        screenW >= 680 -> 3
        else -> 2
    }
    val posterGridCols = when {
        screenW >= 1120 -> 7
        screenW >= 900 -> 6
        screenW >= 700 -> 5
        screenW >= 540 -> 4
        else -> 3
    }
    val libGridCols = when {
        screenW >= 900 -> 4
        screenW >= 600 -> 3
        else -> 2
    }

    val activeExpandTitle = expandedResume?.let { "${it.serverName} · 继续观看" }
        ?: expandedFav?.let { "${it.serverName} · 收藏" }
        ?: expandedSourceHistServer?.let { "${it.second} · 继续观看" }

    val selectableIds: List<String> = when {
        expandedResume != null -> expandedResumeItems.map { it.id }
        expandedSourceHistServer != null -> {
            val sid = expandedSourceHistServer!!.first
            sourceHistory.filter { it.serverId == sid }.map { it.fileId }
        }
        else -> emptyList()
    }
    val canMultiSelect = (expandedResume != null || expandedSourceHistServer != null) && selectableIds.isNotEmpty()
    val allSelected = canMultiSelect && selectableIds.all { it in selectedIds }
    val expandedBottomPad = bottomPad + if (selectMode) 82.dp else 0.dp

    Box(Modifier.fillMaxSize().background(c.bg)) {
    Column(Modifier.fillMaxSize()) {
        Spacer(Modifier.windowInsetsTopHeight(WindowInsets.statusBars))

        if (activeExpandTitle != null) {
            // 「查看全部」单服全量视图顶栏（支持继续观看多选批量移除 / 全选）
            Row(
                Modifier.fillMaxWidth().padding(start = Sp.x8, end = Sp.x12, top = Sp.x8, bottom = Sp.x8),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                if (selectMode) {
                    LpIconButton(LpIcons.close, "退出多选") {
                        selectMode = false
                        selectedIds = emptySet()
                    }
                    Text(
                        if (selectedIds.isEmpty()) "选择要移除的记录" else "已选 ${selectedIds.size} 项",
                        Modifier.weight(1f).padding(start = Sp.x4),
                        color = c.fg,
                        fontSize = 18.sp,
                        fontWeight = FontWeight.Bold,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    ToneChip(
                        if (allSelected) "取消全选" else "全选",
                        on = allSelected,
                    ) {
                        selectedIds = if (allSelected) emptySet() else selectableIds.toSet()
                    }
                } else {
                    LpIconButton(LpIcons.back, "返回聚合总览") {
                        expandedResume = null
                        expandedFav = null
                        expandedSourceHistServer = null
                    }
                    Text(
                        activeExpandTitle,
                        Modifier.weight(1f).padding(start = Sp.x4),
                        color = c.fg,
                        fontSize = 20.sp,
                        fontWeight = FontWeight.Bold,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                    if (canMultiSelect) {
                        Row(
                            Modifier.clip(RoundedCornerShape(R.pill))
                                .background(c.s1)
                                .border(Dim.hairline, c.line, RoundedCornerShape(R.pill))
                                .pressable({
                                    openMenuKey = null
                                    selectMode = true
                                    selectedIds = emptySet()
                                })
                                .padding(horizontal = 12.dp, vertical = 6.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Icon(LpIcons.checkCircle, null, Modifier.size(14.dp), tint = c.fg2)
                            Spacer(Modifier.width(4.dp))
                            Text("多选", color = c.fg, fontSize = 12.5.sp, fontWeight = FontWeight.Medium)
                        }
                    }
                }
            }
        } else {
            // Hills 风格顶部大标题 + 右侧搜索与筛选入口
            Row(
                Modifier.fillMaxWidth().padding(start = hPad, end = Sp.x8, top = Sp.x12, bottom = Sp.x6),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    "聚合视界",
                    Modifier.weight(1f),
                    color = c.fg,
                    fontSize = 28.sp,
                    fontWeight = FontWeight.Bold,
                )
                LpIconButton(LpIcons.search, "跨服搜索") { nav.navigate(Route.Search()) }
                Box {
                    LpIconButton(LpIcons.sliders, "服务器筛选与历史") { showFilterMenu = true }
                    LpFloatingMenu(showFilterMenu, { showFilterMenu = false }, MenuAnchor.DropdownEnd) {
                        val embyServers = groups.filter { !it.isFileBrowse }
                        LpFloatingMenuItem(
                            LpIcons.infinity,
                            "全部服务器",
                            selected = filterServerId == null,
                        ) { filterServerId = null; showFilterMenu = false }
                        embyServers.forEach { g ->
                            LpFloatingMenuItem(
                                LpIcons.serverPlay,
                                g.serverName,
                                selected = filterServerId == g.serverId,
                            ) { filterServerId = g.serverId; showFilterMenu = false }
                        }
                        LpFloatingMenuDivider()
                        LpFloatingMenuItem(LpIcons.clock, "本地观看历史") {
                            showFilterMenu = false
                            nav.navigate(Route.History)
                        }
                        LpFloatingMenuItem(LpIcons.refresh, "刷新全部服务器") {
                            showFilterMenu = false
                            favLoadedSort = null
                            libLoaded = false
                            refreshing = true
                            reload++
                        }
                    }
                }
            }

            // 三颗紧凑胶囊子导航：继续观看 · 收藏 · 媒体库
            Row(
                Modifier.fillMaxWidth()
                    .horizontalScroll(rememberScrollState())
                    .padding(horizontal = hPad, vertical = Sp.x6),
                horizontalArrangement = Arrangement.spacedBy(Sp.x8),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                listOf("继续观看", "收藏", "媒体库").forEachIndexed { idx, label ->
                    AggSubTabPill(label, selected = subTab == idx) { subTab = idx }
                }
                filterServerId?.let { fid ->
                    val fname = groups.firstOrNull { it.serverId == fid }?.serverName ?: "已筛选"
                    ToneChip("$fname ×", on = true) { filterServerId = null }
                }
            }
        }

        PullToRefreshBox(
            isRefreshing = refreshing,
            onRefresh = {
                app.bumpViewCoverEpoch()
                refreshing = true
                favLoadedSort = null
                libLoaded = false
                reload++
            },
            modifier = Modifier.weight(1f).fillMaxWidth(),
        ) {
            when {
                // ── 展开态：某台服务器的全部继续观看（2–4 列网格，支持多选批量移除） ──
                expandedResume != null -> {
                    val g = expandedResume!!
                    val expResumeRows = remember(expandedResumeItems, resumeGridCols) {
                        expandedResumeItems.chunked(resumeGridCols)
                    }
                    LazyColumn(
                        Modifier.fillMaxSize(),
                        contentPadding = PaddingValues(start = hPad, end = hPad, top = Sp.x8, bottom = expandedBottomPad),
                        verticalArrangement = Arrangement.spacedBy(14.dp),
                    ) {
                        if (expandedResumeLoading && expandedResumeItems.isEmpty()) {
                            item("exp-skel") { LpRowSkeleton(thumb = true) }
                        } else if (expandedResumeItems.isEmpty()) {
                            item("exp-empty") {
                                EmptyState("暂无继续观看记录", "在「${g.serverName}」播放影片后会自动同步到这里。", LpIcons.clock)
                            }
                        } else {
                            items(
                                items = expResumeRows,
                                key = { row -> "exp-res-row:${g.serverId}:${row.first().id}" },
                                contentType = { "exp-res-row" },
                            ) { row ->
                                Row(
                                    Modifier.fillMaxWidth(),
                                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                                ) {
                                    row.forEach { it2 ->
                                        val mKey = "exp-res:${g.serverId}:${it2.id}"
                                        val target = AggActionTarget(
                                            serverId = g.serverId,
                                            serverName = g.serverName,
                                            active = g.active,
                                            item = it2,
                                            fromResume = true,
                                            fromFavorite = false,
                                        )
                                        AggResumeCard(
                                            item = it2,
                                            imageUrl = aggThumbUrl(app, g.imageBase, it2),
                                            menuOpen = !selectMode && openMenuKey == mKey,
                                            onDismissMenu = { openMenuKey = null },
                                            menuContent = { renderEmbyMenu(target) },
                                            selectable = selectMode,
                                            selected = it2.id in selectedIds,
                                            modifier = Modifier.weight(1f),
                                            onClick = {
                                                if (selectMode) toggleSelected(it2.id)
                                                else openDetail(g.serverId, g.active, it2)
                                            },
                                            onMenu = {
                                                if (selectMode) toggleSelected(it2.id)
                                                else openMenuKey = mKey
                                            },
                                        )
                                    }
                                    repeat(resumeGridCols - row.size) { Spacer(Modifier.weight(1f)) }
                                }
                            }
                        }
                    }
                }

                // ── 展开态：某台服务器的全部收藏（3–7 列海报网格） ──
                expandedFav != null -> {
                    val fg = expandedFav!!
                    val expFavRows = remember(fg.items, posterGridCols) {
                        fg.items.chunked(posterGridCols)
                    }
                    LazyColumn(
                        Modifier.fillMaxSize(),
                        contentPadding = PaddingValues(start = hPad, end = hPad, top = Sp.x8, bottom = bottomPad),
                        verticalArrangement = Arrangement.spacedBy(14.dp),
                    ) {
                        if (fg.items.isEmpty()) {
                            item("exp-fav-empty") {
                                EmptyState("暂无收藏", "「${fg.serverName}」下还没有收藏任何影片。", LpIcons.heart)
                            }
                        } else {
                            items(
                                items = expFavRows,
                                key = { row -> "exp-fav-row:${fg.serverId}:${row.first().id}" },
                                contentType = { "exp-fav-row" },
                            ) { row ->
                                Row(
                                    Modifier.fillMaxWidth(),
                                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                                ) {
                                    row.forEach { it2 ->
                                        val mKey = "exp-fav:${fg.serverId}:${it2.id}"
                                        val target = AggActionTarget(
                                            serverId = fg.serverId,
                                            serverName = fg.serverName,
                                            active = fg.active,
                                            item = it2,
                                            fromResume = false,
                                            fromFavorite = true,
                                        )
                                        AggPosterCard(
                                            item = it2,
                                            imageUrl = aggPosterUrl(app, fg.serverUrl, it2),
                                            menuOpen = openMenuKey == mKey,
                                            onDismissMenu = { openMenuKey = null },
                                            menuContent = { renderEmbyMenu(target) },
                                            modifier = Modifier.weight(1f),
                                            onClick = { openDetail(fg.serverId, fg.active, it2) },
                                            onMenu = { openMenuKey = mKey },
                                        )
                                    }
                                    repeat(posterGridCols - row.size) { Spacer(Modifier.weight(1f)) }
                                }
                            }
                        }
                    }
                }

                // ── 展开态：夸克/网盘源的全部继续观看（支持多选批量删除） ──
                expandedSourceHistServer != null -> {
                    val (sid, sname) = expandedSourceHistServer!!
                    val listForSrv = remember(sourceHistory, sid) { sourceHistory.filter { it.serverId == sid } }
                    val srcHistRows = remember(listForSrv, resumeGridCols) { listForSrv.chunked(resumeGridCols) }
                    LazyColumn(
                        Modifier.fillMaxSize(),
                        contentPadding = PaddingValues(start = hPad, end = hPad, top = Sp.x8, bottom = expandedBottomPad),
                        verticalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        if (listForSrv.isEmpty()) {
                            item("exp-src-empty") {
                                EmptyState("暂无继续观看记录", "在「$sname」播放视频后会自动同步到这里。", LpIcons.clock)
                            }
                        } else {
                            items(
                                items = srcHistRows,
                                key = { row -> "exp-src-row:${sid}:${row.first().fileId}" },
                                contentType = { "exp-src-row" },
                            ) { row ->
                                Row(
                                    Modifier.fillMaxWidth(),
                                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                                ) {
                                    row.forEach { sh ->
                                        val mKey = "exp-src:${sh.serverId}:${sh.fileId}"
                                        AggSourceHistoryCard(
                                            item = sh,
                                            menuOpen = !selectMode && openMenuKey == mKey,
                                            onDismissMenu = { openMenuKey = null },
                                            menuContent = { renderSourceMenu(sh) },
                                            selectable = selectMode,
                                            selected = sh.fileId in selectedIds,
                                            modifier = Modifier.weight(1f),
                                            onClick = {
                                                if (selectMode) toggleSelected(sh.fileId)
                                                else launchSourceHistoryItem(ctx, nav, sh)
                                            },
                                            onMenu = {
                                                if (selectMode) toggleSelected(sh.fileId)
                                                else openMenuKey = mKey
                                            },
                                        )
                                    }
                                    repeat(resumeGridCols - row.size) { Spacer(Modifier.weight(1f)) }
                                }
                            }
                        }
                    }
                }

                // ── 子页 0：多服继续观看（每台紧凑单行横向预览 + 查看全部按钮） ──
                subTab == 0 -> {
                    val visibleGroups = groups
                        .filter { !it.isFileBrowse }
                        .filter { filterServerId == null || it.serverId == filterServerId }
                    val sourceGroups = sourceHistory
                        .filter { filterServerId == null || it.serverId == filterServerId }
                        .groupBy { it.serverId }
                    LazyColumn(
                        Modifier.fillMaxSize(),
                        state = list,
                        contentPadding = PaddingValues(top = Sp.x4, bottom = bottomPad),
                    ) {
                        if (!done && groups.isEmpty() && sourceGroups.isEmpty()) {
                            item("skel-0") { LpRowSkeleton(thumb = true); LpRowSkeleton(thumb = true) }
                        } else if (visibleGroups.isEmpty() && sourceGroups.isEmpty()) {
                            item("empty-0") {
                                EmptyState(
                                    "还没有已接入的媒体服务器",
                                    "去「服务器」页添加 Emby、极影视或夸克网盘后，这里会汇总各源的继续观看。",
                                    LpIcons.infinity,
                                    actionLabel = "前往服务器",
                                    onAction = { nav.switchTab(Route.Servers) },
                                )
                            }
                        } else {
                            val withContent = visibleGroups.filter { it.resume.isNotEmpty() || it.error != null }
                            val emptyServers = visibleGroups.filter { it.resume.isEmpty() && it.error == null }

                            withContent.forEach { g ->
                                item("head-${g.serverId}") {
                                    AggServerSectionHeader(
                                        serverId = g.serverId,
                                        serverName = g.serverName,
                                        active = g.active,
                                        countLabel = if (g.resume.isNotEmpty()) "${g.resume.size} 项" else null,
                                        showViewAll = g.resume.isNotEmpty(),
                                        hPad = hPad,
                                        onViewAll = { expandedResume = g },
                                    )
                                }
                                g.error?.let { err ->
                                    item("err-${g.serverId}") {
                                        Text(
                                            "暂时无法连接：$err",
                                            color = c.fg3,
                                            fontSize = 12.sp,
                                            modifier = Modifier.padding(horizontal = hPad, vertical = Sp.x4),
                                        )
                                    }
                                }
                                if (g.resume.isNotEmpty()) {
                                    item("row-${g.serverId}") {
                                        val cardW = if (screenW >= 840) 218.dp else 182.dp
                                        LazyRow(
                                            contentPadding = PaddingValues(horizontal = hPad, vertical = Sp.x4),
                                            horizontalArrangement = Arrangement.spacedBy(10.dp),
                                        ) {
                                            items(g.resume, key = { "${g.serverId}:${it.id}" }) { it2 ->
                                                val mKey = "res:${g.serverId}:${it2.id}"
                                                val target = AggActionTarget(
                                                    serverId = g.serverId,
                                                    serverName = g.serverName,
                                                    active = g.active,
                                                    item = it2,
                                                    fromResume = true,
                                                    fromFavorite = false,
                                                )
                                                AggResumeCard(
                                                    item = it2,
                                                    imageUrl = aggThumbUrl(app, g.imageBase, it2),
                                                    menuOpen = openMenuKey == mKey,
                                                    onDismissMenu = { openMenuKey = null },
                                                    menuContent = { renderEmbyMenu(target) },
                                                    modifier = Modifier.width(cardW),
                                                    onClick = { openDetail(g.serverId, g.active, it2) },
                                                    onMenu = { openMenuKey = mKey },
                                                )
                                            }
                                        }
                                    }
                                }
                            }

                            // 夸克网盘 / 本机网盘的继续观看分组（与 Emby 服务器并列，带「查看全部 >」与操作子菜单）
                            sourceGroups.forEach { (sid, histList) ->
                                val sname = histList.firstOrNull()?.serverName ?: "夸克网盘"
                                val activeSrc = groups.firstOrNull { it.serverId == sid }?.active == true
                                item("src-head-$sid") {
                                    AggServerSectionHeader(
                                        serverId = sid,
                                        serverName = sname,
                                        active = activeSrc,
                                        countLabel = "${histList.size} 项",
                                        showViewAll = true,
                                        hPad = hPad,
                                        onViewAll = { expandedSourceHistServer = sid to sname },
                                    )
                                }
                                item("src-row-$sid") {
                                    val cardW = if (screenW >= 840) 224.dp else 196.dp
                                    LazyRow(
                                        contentPadding = PaddingValues(horizontal = hPad, vertical = Sp.x4),
                                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                                    ) {
                                        items(histList, key = { "sh:${it.serverId}:${it.fileId}" }) { sh ->
                                            val mKey = "src:${sh.serverId}:${sh.fileId}"
                                            AggSourceHistoryCard(
                                                item = sh,
                                                menuOpen = openMenuKey == mKey,
                                                onDismissMenu = { openMenuKey = null },
                                                menuContent = { renderSourceMenu(sh) },
                                                modifier = Modifier.width(cardW),
                                                onClick = { launchSourceHistoryItem(ctx, nav, sh) },
                                                onMenu = { openMenuKey = mKey },
                                            )
                                        }
                                    }
                                }
                            }

                            if (withContent.isEmpty() && sourceGroups.isEmpty() && emptyServers.isNotEmpty()) {
                                item("all-empty-resume") {
                                    EmptyState(
                                        "各服务器暂无正在观看的影片",
                                        "在任意媒体服务器或夸克网盘开始播放影片后，进度会实时汇总到这里。",
                                        LpIcons.clock,
                                    )
                                }
                            } else if (emptyServers.isNotEmpty()) {
                                item("idle-servers") {
                                    Dim3(
                                        "暂无续播记录：${emptyServers.joinToString("、") { it.serverName }}",
                                        Modifier.padding(horizontal = hPad, vertical = Sp.x16),
                                    )
                                }
                            }
                        }
                    }
                }

                // ── 子页 1：多服收藏（按服务器横向预览 + 查看全部按钮） ──
                subTab == 1 -> {
                    val visibleFavs = favGroups.filter { filterServerId == null || it.serverId == filterServerId }
                    LazyColumn(
                        Modifier.fillMaxSize(),
                        contentPadding = PaddingValues(top = Sp.x4, bottom = bottomPad),
                    ) {
                        item("fav-sort") {
                            Row(
                                Modifier.fillMaxWidth()
                                    .horizontalScroll(rememberScrollState())
                                    .padding(horizontal = hPad, vertical = Sp.x6),
                                horizontalArrangement = Arrangement.spacedBy(Sp.x8),
                            ) {
                                AGG_FAV_SORTS.forEach { s ->
                                    ToneChip(s, on = s == favSort) { favSort = s }
                                }
                            }
                        }
                        if (favLoading && visibleFavs.isEmpty()) {
                            item("fav-skel") { LpRowSkeleton(thumb = false); LpRowSkeleton(thumb = false) }
                        } else if (visibleFavs.all { it.items.isEmpty() && it.error == null }) {
                            item("fav-empty") {
                                EmptyState(
                                    "还没有收藏任何影片",
                                    "在影片详情页点击心形按钮，或在继续观看卡片菜单中点击「添加到收藏」。",
                                    LpIcons.heart,
                                )
                            }
                        } else {
                            visibleFavs.filter { it.items.isNotEmpty() || it.error != null }.forEach { fg ->
                                item("fav-head-${fg.serverId}") {
                                    AggServerSectionHeader(
                                        serverId = fg.serverId,
                                        serverName = fg.serverName,
                                        active = fg.active,
                                        countLabel = if (fg.items.isNotEmpty()) "${fg.items.size} 部" else null,
                                        showViewAll = fg.items.isNotEmpty(),
                                        hPad = hPad,
                                        onViewAll = { expandedFav = fg },
                                    )
                                }
                                fg.error?.let { err ->
                                    item("fav-err-${fg.serverId}") {
                                        Text(
                                            "读取收藏失败：$err",
                                            color = c.fg3,
                                            fontSize = 12.sp,
                                            modifier = Modifier.padding(horizontal = hPad, vertical = Sp.x4),
                                        )
                                    }
                                }
                                if (fg.items.isNotEmpty()) {
                                    item("fav-row-${fg.serverId}") {
                                        val cardW = if (screenW >= 840) 130.dp else 108.dp
                                        LazyRow(
                                            contentPadding = PaddingValues(horizontal = hPad, vertical = Sp.x4),
                                            horizontalArrangement = Arrangement.spacedBy(10.dp),
                                        ) {
                                            items(fg.items, key = { "${fg.serverId}:${it.id}" }) { it2 ->
                                                val mKey = "fav:${fg.serverId}:${it2.id}"
                                                val target = AggActionTarget(
                                                    serverId = fg.serverId,
                                                    serverName = fg.serverName,
                                                    active = fg.active,
                                                    item = it2,
                                                    fromResume = false,
                                                    fromFavorite = true,
                                                )
                                                AggPosterCard(
                                                    item = it2,
                                                    imageUrl = aggPosterUrl(app, fg.serverUrl, it2),
                                                    menuOpen = openMenuKey == mKey,
                                                    onDismissMenu = { openMenuKey = null },
                                                    menuContent = { renderEmbyMenu(target) },
                                                    modifier = Modifier.width(cardW),
                                                    onClick = { openDetail(fg.serverId, fg.active, it2) },
                                                    onMenu = { openMenuKey = mKey },
                                                )
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                // ── 子页 2：多服媒体库（每台 Emby 的媒体库 16:10 卡片 + 夸克/本机网盘直达） ──
                else -> {
                    val visibleLibs = libGroups.filter { filterServerId == null || it.serverId == filterServerId }
                    val fileSources = groups.filter { it.isFileBrowse }
                    LazyColumn(
                        Modifier.fillMaxSize(),
                        contentPadding = PaddingValues(top = Sp.x4, bottom = bottomPad),
                    ) {
                        if (libLoading && visibleLibs.isEmpty()) {
                            item("lib-skel") {
                                Row(
                                    Modifier.fillMaxWidth().padding(horizontal = hPad, vertical = Sp.x12),
                                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                                ) {
                                    repeat(libGridCols) {
                                        Skeleton(Modifier.weight(1f).aspectRatio(16f / 10f), R.md)
                                    }
                                }
                            }
                        } else if (visibleLibs.isEmpty() && fileSources.isEmpty()) {
                            item("lib-empty") {
                                EmptyState(
                                    "暂无可浏览的媒体库",
                                    "在「服务器」页接入 Emby / 极影视或夸克网盘即可在这里统一浏览。",
                                    LpIcons.grid,
                                    actionLabel = "前往服务器",
                                    onAction = { nav.switchTab(Route.Servers) },
                                )
                            }
                        } else {
                            visibleLibs.forEach { lg ->
                                item("lib-head-${lg.serverId}") {
                                    AggServerSectionHeader(
                                        serverId = lg.serverId,
                                        serverName = lg.serverName,
                                        active = lg.active,
                                        countLabel = if (lg.views.isNotEmpty()) "${lg.views.size} 个媒体库" else null,
                                        showViewAll = false,
                                        hPad = hPad,
                                        onViewAll = {},
                                    )
                                }
                                lg.error?.let { err ->
                                    item("lib-err-${lg.serverId}") {
                                        Text(
                                            "读取媒体库失败：$err",
                                            color = c.fg3,
                                            fontSize = 12.sp,
                                            modifier = Modifier.padding(horizontal = hPad, vertical = Sp.x4),
                                        )
                                    }
                                }
                                if (lg.views.isNotEmpty()) {
                                    item("lib-grid-${lg.serverId}") {
                                        Column(
                                            Modifier.fillMaxWidth().padding(horizontal = hPad, vertical = Sp.x4),
                                            verticalArrangement = Arrangement.spacedBy(12.dp),
                                        ) {
                                            lg.views.chunked(libGridCols).forEach { row ->
                                                Row(
                                                    Modifier.fillMaxWidth(),
                                                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                                                ) {
                                                    row.forEach { v ->
                                                        AggLibraryCard(
                                                            view = v,
                                                            imageUrl = if (localReady < 0) {
                                                                null
                                                            } else if (!v.posterUrl.isNullOrEmpty()) {
                                                                app.proxiedImage(v.posterUrl, 720)
                                                            } else {
                                                                app.imageUrlForServer(
                                                                    lg.serverUrl,
                                                                    v.id,
                                                                    "Primary",
                                                                    720,
                                                                    tag = v.primaryTag,
                                                                    refreshEpoch = coverEpoch,
                                                                )
                                                            },
                                                            modifier = Modifier.weight(1f),
                                                            onClick = {
                                                                ensureServerThen(lg.serverId, lg.active) {
                                                                    nav.navigate(Route.Library(v.id, v.name))
                                                                }
                                                            },
                                                        )
                                                    }
                                                    repeat(libGridCols - row.size) { Spacer(Modifier.weight(1f)) }
                                                }
                                            }
                                        }
                                    }
                                }
                            }

                            if (fileSources.isNotEmpty() && filterServerId == null) {
                                item("file-src-head") {
                                    Text(
                                        "网盘与本机文件夹",
                                        Modifier.padding(start = hPad, end = hPad, top = Sp.x20, bottom = Sp.x8),
                                        color = c.fg2,
                                        fontSize = 13.sp,
                                        fontWeight = FontWeight.SemiBold,
                                    )
                                }
                                items(fileSources, key = { "fs:${it.serverId}" }) { fs ->
                                    val icon = rememberServerIcon(fs.serverId)
                                    val shape = RoundedCornerShape(14.dp)
                                    Row(
                                        Modifier.fillMaxWidth()
                                            .padding(horizontal = hPad, vertical = 4.dp)
                                            .clip(shape)
                                            .background(c.s1)
                                            .border(Dim.hairline, c.line, shape)
                                            .pressable({
                                                ensureServerThen(fs.serverId, fs.active) {
                                                    nav.switchTab(Route.Home)
                                                }
                                            })
                                            .padding(horizontal = 14.dp, vertical = 12.dp),
                                        verticalAlignment = Alignment.CenterVertically,
                                    ) {
                                        Box(Modifier.size(30.dp), contentAlignment = Alignment.Center) {
                                            if (icon != null) Image(icon, null, Modifier.fillMaxSize(), contentScale = ContentScale.Fit)
                                            else ServerBrandBadge(
                                                Account(fs.serverId, fs.serverId, fs.serverName, null, null, fs.active, fs.sourceKind),
                                                Modifier.size(26.dp),
                                            )
                                        }
                                        Spacer(Modifier.width(12.dp))
                                        Column(Modifier.weight(1f)) {
                                            Text(fs.serverName, color = c.fg, fontSize = 14.5.sp, fontWeight = FontWeight.SemiBold)
                                            Text(
                                                if (fs.sourceKind == "quark") "夸克网盘直挂 · 点击浏览" else "本机文件夹 · 点击浏览",
                                                color = c.fg3,
                                                fontSize = 12.sp,
                                            )
                                        }
                                        Icon(LpIcons.chevR, null, Modifier.size(16.dp), tint = c.fg3)
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // ── 多选底部轻悬浮操作条（无暗幕，悬浮在底栏上方，支持一键批量移除 / 标记已播） ──
    val barBottomPad = WindowInsets.navigationBars.asPaddingValues().calculateBottomPadding() +
        LocalTabClearance.current + Sp.x8
    AnimatedVisibility(
        visible = selectMode && (expandedResume != null || expandedSourceHistServer != null),
        enter = fadeIn() + slideInVertically { it / 2 },
        exit = fadeOut() + slideOutVertically { it / 2 },
        modifier = Modifier
            .align(Alignment.BottomCenter)
            .padding(start = hPad, end = hPad, bottom = barBottomPad),
    ) {
        val count = selectedIds.size
        val enabled = count > 0 && !batchBusy
        val isSourceMode = expandedSourceHistServer != null
        val barShape = RoundedCornerShape(18.dp)
        val barBg = if (c.isDark) Color(0xF223252C) else Color(0xF7FFFFFF)
        Row(
            Modifier.fillMaxWidth()
                .shadow(16.dp, barShape, ambientColor = Color.Black.copy(alpha = 0.22f), spotColor = Color.Black.copy(alpha = 0.24f))
                .clip(barShape)
                .background(barBg)
                .border(Dim.hairline, c.line2, barShape)
                .padding(horizontal = 12.dp, vertical = 10.dp),
            horizontalArrangement = Arrangement.spacedBy(10.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Row(
                Modifier.weight(1f)
                    .height(42.dp)
                    .clip(RoundedCornerShape(12.dp))
                    .background(if (enabled) c.s2 else c.s2.copy(alpha = 0.55f))
                    .then(
                        if (enabled) Modifier.pressable({
                            if (isSourceMode) runBatchSource(true) else runBatchEmby(true)
                        }) else Modifier
                    ),
                horizontalArrangement = Arrangement.Center,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Icon(
                    LpIcons.checkCircle,
                    null,
                    Modifier.size(16.dp),
                    tint = if (enabled) c.fg else c.fg3,
                )
                Spacer(Modifier.width(6.dp))
                Text(
                    if (batchBusy) "处理中…" else "标为已播",
                    color = if (enabled) c.fg else c.fg3,
                    fontSize = 13.5.sp,
                    fontWeight = FontWeight.SemiBold,
                    maxLines = 1,
                )
            }

            Row(
                Modifier.weight(1.25f)
                    .height(42.dp)
                    .clip(RoundedCornerShape(12.dp))
                    .background(if (enabled) c.bad else c.s2.copy(alpha = 0.55f))
                    .then(
                        if (enabled) Modifier.pressable({
                            if (isSourceMode) runBatchSource(false) else runBatchEmby(false)
                        }) else Modifier
                    ),
                horizontalArrangement = Arrangement.Center,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Icon(
                    if (isSourceMode) LpIcons.trash else LpIcons.minusCircle,
                    null,
                    Modifier.size(16.dp),
                    tint = if (enabled) Color.White else c.fg3,
                )
                Spacer(Modifier.width(6.dp))
                Text(
                    when {
                        batchBusy -> "处理中…"
                        count > 0 -> (if (isSourceMode) "删除记录" else "移除记录") + " ($count)"
                        else -> if (isSourceMode) "删除记录" else "移除记录"
                    },
                    color = if (enabled) Color.White else c.fg3,
                    fontSize = 13.5.sp,
                    fontWeight = FontWeight.SemiBold,
                    maxLines = 1,
                )
            }
        }
    }
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun AggSourceHistoryCard(
    item: SourceHistoryItem,
    menuOpen: Boolean,
    onDismissMenu: () -> Unit,
    menuContent: @Composable ColumnScope.() -> Unit,
    selectable: Boolean = false,
    selected: Boolean = false,
    modifier: Modifier = Modifier,
    onClick: () -> Unit,
    onMenu: () -> Unit,
) {
    val c = Lp.colors
    val haptic = LocalHapticFeedback.current
    val shape = RoundedCornerShape(12.dp)
    val cardBg = if (selectable && selected) c.acc.copy(alpha = if (c.isDark) 0.14f else 0.08f) else c.s1
    val cardBorder = if (selectable && selected) c.acc else c.line
    Box(modifier) {
        Column(
            Modifier.fillMaxWidth()
                .clip(shape)
                .background(cardBg)
                .border(if (selectable && selected) 1.5.dp else Dim.hairline, cardBorder, shape)
                .combinedClickable(
                    onClick = onClick,
                    onLongClick = {
                        if (!selectable) {
                            haptic.performHapticFeedback(HapticFeedbackType.LongPress)
                            onMenu()
                        } else {
                            onClick()
                        }
                    },
                )
                .padding(horizontal = 12.dp, vertical = 10.dp),
        ) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Box(
                    Modifier.size(26.dp)
                        .clip(RoundedCornerShape(8.dp))
                        .background(c.acc.copy(alpha = 0.16f)),
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(LpIcons.play, null, Modifier.size(13.dp), tint = c.acc)
                }
                Spacer(Modifier.width(8.dp))
                Text(
                    item.name,
                    Modifier.weight(1f),
                    color = c.fg,
                    fontSize = 13.5.sp,
                    fontWeight = FontWeight.Medium,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                if (selectable) {
                    Box(
                        Modifier.size(22.dp)
                            .clip(RoundedCornerShape(R.pill))
                            .background(if (selected) c.acc else Color.Transparent)
                            .border(1.5.dp, if (selected) c.acc else c.line2, RoundedCornerShape(R.pill)),
                        contentAlignment = Alignment.Center,
                    ) {
                        if (selected) {
                            Icon(LpIcons.check, null, Modifier.size(13.dp), tint = Color.White)
                        }
                    }
                } else {
                    Box(
                        Modifier.size(24.dp)
                            .clip(RoundedCornerShape(R.pill))
                            .pressable(onMenu),
                        contentAlignment = Alignment.Center,
                    ) {
                        Icon(LpIcons.more, "更多操作", Modifier.size(14.dp), tint = c.fg3)
                    }
                }
            }
            Spacer(Modifier.height(6.dp))
            Text(
                item.progressLabel,
                color = if (item.finished) c.fg3 else c.acc,
                fontSize = 11.5.sp,
                fontWeight = FontWeight.Medium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            if (item.dirPath.isNotBlank()) {
                Text(
                    item.dirPath,
                    color = c.fg3,
                    fontSize = 10.5.sp,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.padding(top = 1.dp),
                )
            }
            if (item.progress > 0f) {
                Spacer(Modifier.height(6.dp))
                Box(
                    Modifier.fillMaxWidth()
                        .height(3.dp)
                        .clip(RoundedCornerShape(R.pill))
                        .background(c.s3),
                ) {
                    Box(
                        Modifier.fillMaxWidth(item.progress.coerceIn(0.05f, 1f))
                            .fillMaxHeight()
                            .background(if (item.finished) c.ok else c.acc),
                    )
                }
            }
        }
        LpFloatingMenu(
            open = menuOpen,
            onDismiss = onDismissMenu,
            anchor = MenuAnchor.CardCenter,
            content = menuContent,
        )
    }
}

private data class AggActionTarget(
    val serverId: String,
    val serverName: String,
    val active: Boolean,
    val item: Item,
    val fromResume: Boolean,
    val fromFavorite: Boolean,
)

@Immutable
private data class Overview(
    val serverId: String,
    val serverUrl: String,
    val serverName: String,
    val sourceKind: String,
    val isFileBrowse: Boolean,
    val active: Boolean,
    val movie: Long,
    val series: Long,
    val episode: Long,
    val resume: List<Item>,
    val error: String?,
) {
    val imageBase: String get() = serverUrl.ifBlank { serverId }

    companion object {
        fun from(e: kotlinx.serialization.json.JsonElement?): Overview? {
            val o = e.obj() ?: return null
            val sid = o.str("server_id") ?: return null
            val counts = o["counts"].obj()
            return Overview(
                serverId = sid,
                serverUrl = o.str("server_url")?.takeIf { it.isNotBlank() } ?: sid,
                serverName = o.str("server_name")?.takeIf { it.isNotBlank() } ?: "服务器",
                sourceKind = o.str("source_kind").orEmpty(),
                isFileBrowse = o.bool("is_file_browse"),
                active = o.bool("active"),
                movie = counts.long("movie") ?: 0,
                series = counts.long("series") ?: 0,
                episode = counts.long("episode") ?: 0,
                resume = Item.list(o["resume"]),
                error = o.str("error"),
            )
        }
    }
}

@Immutable
private data class ServerItemsGroup(
    val serverId: String,
    val serverUrl: String,
    val serverName: String,
    val active: Boolean,
    val items: List<Item>,
    val error: String?,
)

@Immutable
private data class ServerViewsGroup(
    val serverId: String,
    val serverUrl: String,
    val serverName: String,
    val active: Boolean,
    val views: List<View>,
    val error: String?,
)

private fun aggThumbUrl(app: xyz.linplayer.app.data.AppState, serverBase: String, it: Item): String? {
    val direct = it.backdropUrl ?: it.posterUrl
    if (!direct.isNullOrEmpty()) return app.proxiedImage(direct, 480)
    val sid = it.seriesId
    return if (it.isEpisode && !sid.isNullOrEmpty()) {
        app.imageUrlForServer(serverBase, sid, "Backdrop", 480)
    } else if (!it.isEpisode) {
        app.imageUrlForServer(serverBase, it.id, "Backdrop", 480)
    } else {
        app.imageUrlForServer(serverBase, it.id, "Primary", 330)
    }
}

private fun aggPosterUrl(app: xyz.linplayer.app.data.AppState, serverBase: String, it: Item): String? {
    val direct = it.posterUrl ?: it.backdropUrl
    if (!direct.isNullOrEmpty()) return app.proxiedImage(direct, 360)
    return app.imageUrlForServer(serverBase, it.id, "Primary", 360)
}

@Composable
private fun AggSubTabPill(label: String, selected: Boolean, onClick: () -> Unit) {
    val c = Lp.colors
    val shape = RoundedCornerShape(R.pill)
    val bg = when {
        selected && c.isDark -> c.acc.copy(alpha = 0.22f)
        selected -> c.s2
        else -> Color.Transparent
    }
    val fg = when {
        selected && c.isDark -> c.acc
        selected -> c.fg
        else -> c.fg2
    }
    Text(
        label,
        Modifier.clip(shape)
            .background(bg)
            .then(if (selected && c.isDark) Modifier.border(Dim.hairline, c.acc.copy(alpha = 0.35f), shape) else Modifier)
            .pressable(onClick)
            .padding(horizontal = 16.dp, vertical = 7.dp),
        color = fg,
        fontSize = 14.sp,
        fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
        maxLines = 1,
    )
}

@Composable
private fun AggServerSectionHeader(
    serverId: String,
    serverName: String,
    active: Boolean,
    countLabel: String?,
    showViewAll: Boolean,
    hPad: androidx.compose.ui.unit.Dp,
    onViewAll: () -> Unit,
) {
    val c = Lp.colors
    val icon = rememberServerIcon(serverId)
    Row(
        Modifier.fillMaxWidth()
            .padding(start = hPad, end = hPad, top = Sp.x16, bottom = Sp.x6),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Row(
            Modifier.weight(1f)
                .clip(RoundedCornerShape(8.dp))
                .then(if (showViewAll) Modifier.pressable(onViewAll) else Modifier)
                .padding(vertical = 2.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (icon != null) {
                Image(icon, null, Modifier.size(20.dp), contentScale = ContentScale.Fit)
                Spacer(Modifier.width(7.dp))
            } else if (active) {
                Box(Modifier.size(7.dp).clip(RoundedCornerShape(R.pill)).background(c.acc))
                Spacer(Modifier.width(7.dp))
            }
            Text(
                serverName,
                color = c.fg,
                fontSize = 16.5.sp,
                fontWeight = FontWeight.Bold,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            if (active && icon != null) {
                Spacer(Modifier.width(6.dp))
                Box(Modifier.size(6.dp).clip(RoundedCornerShape(R.pill)).background(c.acc))
            }
            if (!countLabel.isNullOrEmpty()) {
                Spacer(Modifier.width(8.dp))
                Text(countLabel, color = c.fg3, fontSize = 12.sp, maxLines = 1)
            }
        }
        if (showViewAll) {
            Row(
                Modifier.clip(RoundedCornerShape(R.pill))
                    .background(c.s1)
                    .border(Dim.hairline, c.line, RoundedCornerShape(R.pill))
                    .pressable(onViewAll)
                    .padding(horizontal = 10.dp, vertical = 4.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text("查看全部", color = c.fg2, fontSize = 12.sp, fontWeight = FontWeight.Medium)
                Spacer(Modifier.width(2.dp))
                Icon(LpIcons.chevR, null, Modifier.size(13.dp), tint = c.fg3)
            }
        }
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun AggResumeCard(
    item: Item,
    imageUrl: String?,
    menuOpen: Boolean,
    onDismissMenu: () -> Unit,
    menuContent: @Composable ColumnScope.() -> Unit,
    selectable: Boolean = false,
    selected: Boolean = false,
    modifier: Modifier = Modifier,
    onClick: () -> Unit,
    onMenu: () -> Unit,
) {
    val c = Lp.colors
    val haptic = LocalHapticFeedback.current
    val shape = RoundedCornerShape(12.dp)
    val sub = remember(item) {
        when {
            item.isEpisode && item.seasonNo != null && item.episodeNo != null -> {
                val ep = "S${item.seasonNo}E${item.episodeNo}"
                val epName = item.name.takeIf { it.isNotBlank() && it != item.seriesName }
                if (epName != null) "$ep · $epName" else ep
            }
            else -> item.cardSub
        }
    }
    Box(modifier) {
        Column(
            Modifier.fillMaxWidth().combinedClickable(
                onClick = onClick,
                onLongClick = {
                    if (!selectable) {
                        haptic.performHapticFeedback(HapticFeedbackType.LongPress)
                        onMenu()
                    } else {
                        onClick()
                    }
                },
            ),
        ) {
            Box(
                Modifier.fillMaxWidth()
                    .aspectRatio(16f / 9f)
                    .clip(shape)
                    .background(c.s1)
                    .then(
                        if (selectable && selected) Modifier.border(2.dp, c.acc, shape)
                        else Modifier
                    ),
            ) {
                NetImage(imageUrl, item.cardTitle, Modifier.fillMaxSize(), corner = 12.dp)
                if (selectable && selected) {
                    Box(Modifier.fillMaxSize().background(c.acc.copy(alpha = 0.16f)))
                }
                // 底部微暗过渡用于衬托进度条
                Box(
                    Modifier.fillMaxWidth()
                        .height(28.dp)
                        .align(Alignment.BottomCenter)
                        .background(Brush.verticalGradient(listOf(Color.Transparent, Color.Black.copy(alpha = 0.55f)))),
                )
                // 右上角：多选态展示圆点勾选框，常规态展示轻巧子菜单触发键
                if (selectable) {
                    Box(
                        Modifier.align(Alignment.TopEnd)
                            .padding(7.dp)
                            .size(24.dp)
                            .clip(RoundedCornerShape(R.pill))
                            .background(if (selected) c.acc else Color(0x78141519))
                            .border(
                                1.5.dp,
                                if (selected) c.acc else Color.White.copy(alpha = 0.80f),
                                RoundedCornerShape(R.pill),
                            ),
                        contentAlignment = Alignment.Center,
                    ) {
                        if (selected) {
                            Icon(LpIcons.check, null, Modifier.size(14.dp), tint = Color.White)
                        }
                    }
                } else {
                    Box(
                        Modifier.align(Alignment.TopEnd)
                            .padding(6.dp)
                            .size(26.dp)
                            .clip(RoundedCornerShape(R.pill))
                            .background(Color(0x70141519))
                            .pressable(onMenu),
                        contentAlignment = Alignment.Center,
                    ) {
                        Icon(LpIcons.more, "更多操作", Modifier.size(14.dp), tint = Color.White)
                    }
                }
                if (item.progress > 0f) {
                    Box(
                        Modifier.align(Alignment.BottomStart)
                            .fillMaxWidth()
                            .padding(horizontal = 8.dp, vertical = 6.dp)
                            .height(3.dp)
                            .clip(RoundedCornerShape(R.pill))
                            .background(Color.White.copy(alpha = 0.28f)),
                    ) {
                        Box(
                            Modifier.fillMaxWidth(item.progress.coerceIn(0.04f, 1f))
                                .fillMaxHeight()
                                .background(c.acc),
                        )
                    }
                }
            }
            Spacer(Modifier.height(6.dp))
            Text(
                item.cardTitle,
                color = c.fg,
                fontSize = 13.5.sp,
                fontWeight = FontWeight.Medium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            if (!sub.isNullOrBlank()) {
                Text(
                    sub,
                    color = c.fg3,
                    fontSize = 11.5.sp,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.padding(top = 1.dp),
                )
            }
        }
        LpFloatingMenu(
            open = menuOpen,
            onDismiss = onDismissMenu,
            anchor = MenuAnchor.CardCenter,
            content = menuContent,
        )
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun AggPosterCard(
    item: Item,
    imageUrl: String?,
    menuOpen: Boolean,
    onDismissMenu: () -> Unit,
    menuContent: @Composable ColumnScope.() -> Unit,
    modifier: Modifier = Modifier,
    onClick: () -> Unit,
    onMenu: () -> Unit,
) {
    val c = Lp.colors
    val haptic = LocalHapticFeedback.current
    val shape = RoundedCornerShape(10.dp)
    Box(modifier) {
        Column(
            Modifier.fillMaxWidth().combinedClickable(
                onClick = onClick,
                onLongClick = {
                    haptic.performHapticFeedback(HapticFeedbackType.LongPress)
                    onMenu()
                },
            ),
        ) {
            Box(
                Modifier.fillMaxWidth()
                    .aspectRatio(2f / 3f)
                    .clip(shape)
                    .background(c.s1),
            ) {
                NetImage(imageUrl, item.cardTitle, Modifier.fillMaxSize(), corner = 10.dp)
                Box(
                    Modifier.align(Alignment.TopEnd)
                        .padding(5.dp)
                        .size(24.dp)
                        .clip(RoundedCornerShape(R.pill))
                        .background(Color(0x6E141519))
                        .pressable(onMenu),
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(LpIcons.more, "更多操作", Modifier.size(13.dp), tint = Color.White)
                }
            }
            Spacer(Modifier.height(5.dp))
            Text(
                item.cardTitle,
                color = c.fg,
                fontSize = 12.5.sp,
                fontWeight = FontWeight.Medium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
            item.cardSub?.let {
                Text(it, color = c.fg3, fontSize = 11.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
        }
        LpFloatingMenu(
            open = menuOpen,
            onDismiss = onDismissMenu,
            anchor = MenuAnchor.CardCenter,
            content = menuContent,
        )
    }
}

@Composable
private fun AggLibraryCard(
    view: View,
    imageUrl: String?,
    modifier: Modifier = Modifier,
    onClick: () -> Unit,
) {
    val c = Lp.colors
    val shape = RoundedCornerShape(14.dp)
    Box(
        modifier.aspectRatio(16f / 10f)
            .clip(shape)
            .background(c.s1)
            .border(Dim.hairline, c.line, shape)
            .pressable(onClick),
    ) {
        NetImage(imageUrl, view.name, Modifier.fillMaxSize(), corner = 14.dp)
        Box(
            Modifier.fillMaxSize().background(
                Brush.verticalGradient(0.35f to Color.Transparent, 1f to Color.Black.copy(alpha = 0.78f))
            ),
        )
        Text(
            view.name,
            Modifier.align(Alignment.BottomStart).padding(horizontal = 12.dp, vertical = 10.dp),
            color = Color.White,
            fontSize = 15.sp,
            fontWeight = FontWeight.SemiBold,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
    }
}
