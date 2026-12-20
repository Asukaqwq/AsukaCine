package xyz.linplayer.app.ui.pages

import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.lazy.grid.GridCells
import androidx.compose.foundation.lazy.grid.GridItemSpan
import androidx.compose.foundation.lazy.grid.LazyVerticalGrid
import androidx.compose.foundation.lazy.grid.items
import androidx.compose.foundation.lazy.grid.rememberLazyGridState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.material3.Text
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.navigation.NavBackStackEntry
import androidx.navigation.NavController
import androidx.navigation.toRoute
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.launch
import xyz.linplayer.app.data.Block
import xyz.linplayer.app.data.Item
import xyz.linplayer.app.data.LocalApp
import xyz.linplayer.app.data.Page
import xyz.linplayer.app.data.block
import xyz.linplayer.app.data.cachedBlock
import xyz.linplayer.app.data.obj
import xyz.linplayer.app.data.strList
import xyz.linplayer.app.ui.Route
import xyz.linplayer.app.ui.components.LongShotTarget
import xyz.linplayer.app.ui.components.BlockBox
import xyz.linplayer.app.ui.components.BtnKind
import xyz.linplayer.app.ui.components.Dim2
import xyz.linplayer.app.ui.components.Dim3
import xyz.linplayer.app.ui.components.EmptyState
import xyz.linplayer.app.ui.components.GlassIcon
import xyz.linplayer.app.ui.components.Kicker
import xyz.linplayer.app.ui.components.LpButton
import xyz.linplayer.app.ui.components.LpDialog
import xyz.linplayer.app.ui.components.LpImmersive
import xyz.linplayer.app.ui.components.MediaCard
import xyz.linplayer.app.ui.components.NetImage
import xyz.linplayer.app.ui.components.OptRow
import xyz.linplayer.app.ui.components.Skeleton
import xyz.linplayer.app.ui.components.ToneChip
import xyz.linplayer.app.ui.components.bleed
import xyz.linplayer.app.ui.components.dissolve
import xyz.linplayer.app.ui.components.toneScene
import xyz.linplayer.app.ui.theme.Dim
import xyz.linplayer.app.ui.theme.LpIcons
import xyz.linplayer.app.ui.theme.Lp
import xyz.linplayer.app.ui.theme.Sp

/**
 * 排序档位。「更新时间」≠「加入时间」—— 前者是这部剧**最近一集**入库的时间,追更要的是它。
 *
 * 第一条就是默认档【用户定 2026-09-12:「默认从新到旧排序」】。追更的人进库要看的是
 * 「哪部剧刚更新」,而「加入时间」排出来的是「哪部剧刚被收进来」,老剧更了新集排不上去。
 */
private val SORTS = listOf(
    "更新时间" to "DateLastContentAdded",
    "加入时间" to "DateCreated",
    "上映日期" to "PremiereDate",
    "名称 A→Z" to "SortName",
    "年份" to "ProductionYear",
    "评分" to "CommunityRating",
)

/** 评分下限固定四档:服务端给的分级不是评分,**没有分面可列**。 */
private val RATINGS = listOf("不限" to 0, "9 分以上" to 9, "8 分以上" to 8, "7 分以上" to 7, "6 分以上" to 6)

private const val PAGE = 120

/**
 * 该不该重拉第一页。
 *
 * ☠ 这道闸原来只判「手里有没有结果」,于是**换了筛选也当成「已经有了」直接跳过** ——
 * 界面一动不动(用户 2026-09-12:「移动端媒体库页的筛选不生效,筛选了不会刷新出现筛选结果」)。
 * 判据必须带上「手里这份是按哪套筛选拉的」。
 *
 * @param fetchedAs 手里这份结果对应的筛选签名;还没拉过是 null
 * @param key 现在这套筛选的签名
 */
internal fun needRefetch(hasItems: Boolean, ok: Boolean, fetchedAs: String?, key: String): Boolean =
    !(hasItems && ok && fetchedAs == key)

/**
 * 媒体库 + 筛选(U1.4)。版式照草稿 02:**库头也取色**。
 *
 * ★ 「动画」和「电影」两个库进去颜色就不一样 —— 库有了身份,而这只要一张图和一次取色。
 * ★ **排序一律走服务端。** 本地排只能排到已加载的那一页,翻页后顺序就乱了。
 * ★ 分页在核心层(offset/limit),UI 只负责**什么时候要下一页**(§10.2)。
 */
@OptIn(androidx.compose.material3.ExperimentalMaterial3Api::class)
@Composable
fun LibraryPage(nav: NavController, entry: NavBackStackEntry) {
    val route = entry.toRoute<Route.Library>()
    val app = LocalApp.current
    val c = Lp.colors
    val scope = rememberCoroutineScope()
    val grid = rememberLazyGridState()
    // 截长屏认的就是这个滚动容器(设置里开了才画按钮,见 LongShot)
    LongShotTarget(grid)


    // ★ 键必须带 viewId —— 库 A 和库 B 是两页,共用一个键会串数据
    val ck = "lib.${route.viewId}"
    // 排序/筛选也留住:返回后筛选条被重置回默认,和「白重拉一次」一样恼人
    var sort by xyz.linplayer.app.data.keepState("$ck.sort") { SORTS[0] }
    var minRating by xyz.linplayer.app.data.keepState("$ck.rating") { RATINGS[0] }
    var genre by xyz.linplayer.app.data.keepState<String?>("$ck.genre") { null }
    val filterKey = "${sort.second}|${minRating.second}|${genre.orEmpty()}"
    val prePage = remember(route.viewId, filterKey) {
        app.peekCached("lib_p0:${route.viewId}:$filterKey")?.let { Page.from(it) }
    }
    val preFilters = remember(route.viewId) {
        app.peekCached("lib_filters:${route.viewId}")?.obj()?.strList("genres")
    }
    var items by xyz.linplayer.app.data.keepState<List<Item>>("$ck.items") { prePage?.items?.distinctBy { it.id } ?: emptyList() }
    var total by xyz.linplayer.app.data.keepState<Long?>("$ck.total") { prePage?.total }
    var first by xyz.linplayer.app.data.keepState<Block<Unit>>("$ck.first") {
        if (prePage != null) Block.Ok(Unit) else Block.Loading
    }
    var loadingMore by remember { mutableStateOf(false) }
    var loadMoreErr by remember { mutableStateOf<String?>(null) }
    var refreshing by remember { mutableStateOf(false) }
    var reloadTick by remember { mutableStateOf(0) }
    var pendingScrollTop by remember { mutableStateOf(false) }
    var seenLibVer by xyz.linplayer.app.data.keepState("$ck.seenLibVer") { app.libraryVersion.value }
    val curLibVer by app.libraryVersion.collectAsState()
    LaunchedEffect(curLibVer) {
        if (curLibVer != seenLibVer) {
            seenLibVer = curLibVer
            reloadTick++
        }
    }
    var showFilter by remember { mutableStateOf(false) }
    var filters by remember { mutableStateOf<Block<List<String>>>(preFilters?.let { Block.Ok(it) } ?: Block.Loading) }
    /* 手里这份结果是**按哪套筛选**拉回来的。没有它就分不清「返回这一页」和
       「换了筛选」,而这两件事下面那道闸要走相反的路 —— 见 LaunchedEffect。 */
    var fetchedAs by xyz.linplayer.app.data.keepState<String?>("$ck.as") { null }

    val hasFilter = genre != null || minRating.second > 0

    /* ☠ **这条命令收的是 `parent_id` + 一个嵌套的 `query` 对象**,不是平铺参数。
       平铺传过去核心层一个都读不到:`parent_id` 空 = 不限库、`query` 缺 = 默认分页,
       于是**每个媒体库点进去都是同一份全站列表**,而且不报错。
       这个写法(buildMap 展开成 args)以前躲开了 check-android-args.py 的正则,
       闸门已经补上,别再改回平铺。 */
    suspend fun fetch(offset: Int, forceRefresh: Boolean = false) {
        val q = buildMap<String, Any> {
            put("start_index", offset); put("limit", PAGE)
            put("sort_by", sort.second)
            put("sort_order", if (sort.second == "SortName") "Ascending" else "Descending")
            if (minRating.second > 0) put("rating_min", minRating.second)
            genre?.let { put("genres", jsonArrayOf(listOf(it))) }
        }
        val a = buildMap<String, Any> {
            put("parent_id", route.viewId)
            put("query", args(*q.toList().toTypedArray()))
        }
        val cmdArgs = args(*a.toList().toTypedArray())
        val r = if (offset == 0) {
            app.cachedBlock(
                "lib_p0:${route.viewId}:$filterKey",
                300_000L,
                "emby.listItemsPage",
                cmdArgs,
                forceRefresh = forceRefresh,
                onFresh = { fresh ->
                    val p = Page.from(fresh)
                    items = p.items.distinctBy { it.id }
                    total = p.total
                    first = Block.Ok(Unit)
                },
            )
        } else {
            app.block("emby.listItemsPage", cmdArgs)
        }
        when (r) {
            is Block.Ok -> {
                val p = Page.from(r.value)
                items = if (offset == 0) p.items.distinctBy { it.id } else (items + p.items).distinctBy { it.id }
                total = p.total
                loadMoreErr = null
                first = Block.Ok(Unit)
            }
            is Block.Fail -> {
                if (offset == 0) first = r else loadMoreErr = r.message
            }
            else -> Unit
        }
    }

    // 进库时**并发**拉分面与第一页条目（首屏与筛选器走本地磁盘持久化 MetaCache + SWR 后台静默更新）
    LaunchedEffect(route.viewId, filterKey, reloadTick) {
        val force = reloadTick > 0
        val filterChanged = fetchedAs != null && fetchedAs != filterKey
        if (!force && !needRefetch(items.isNotEmpty(), first is Block.Ok, fetchedAs, filterKey)) {
            refreshing = false
            return@LaunchedEffect
        }
        if (filterChanged) {
            val cachedNext = app.peekCached("lib_p0:${route.viewId}:$filterKey")?.let { Page.from(it) }
            if (cachedNext != null) {
                items = cachedNext.items.distinctBy { it.id }
                total = cachedNext.total
                first = Block.Ok(Unit)
            } else {
                first = Block.Loading; items = emptyList(); total = null
            }
            loadMoreErr = null
            pendingScrollTop = true
        } else if (items.isEmpty()) {
            first = Block.Loading; total = null; loadMoreErr = null
        }
        fetchedAs = filterKey
        try {
            coroutineScope {
                launch { fetch(0, forceRefresh = force) }
                // 分面只跟库走,换筛选不必再拉一遍
                if (filters !is Block.Ok || force) launch {
                    filters = when (val r = app.cachedBlock(
                        "lib_filters:${route.viewId}",
                        1_800_000L,
                        "emby.getFilters",
                        args("parent_id" to route.viewId),
                        forceRefresh = force,
                        onFresh = { fresh -> filters = Block.Ok(fresh.obj().strList("genres")) },
                    )) {
                        is Block.Ok -> Block.Ok(r.value.obj().strList("genres"))
                        is Block.Fail -> r
                        else -> Block.Loading
                    }
                }
            }
        } finally {
            refreshing = false
        }
    }

    // 换筛选/排序后等 LazyVerticalGrid 真正挂载完再回顶，避免在 Block.Loading 未挂载时调用 scrollToItem 死锁挂起
    LaunchedEffect(pendingScrollTop, first is Block.Ok, items.isNotEmpty()) {
        if (pendingScrollTop && first is Block.Ok && items.isNotEmpty()) {
            pendingScrollTop = false
            runCatching { grid.scrollToItem(0) }
        }
    }

    val cols = posterColumns()
    val screenW = androidx.compose.ui.platform.LocalConfiguration.current.screenWidthDp
    val hPad = if (screenW >= 840) 24.dp else Sp.x16
    val gridGapX = if (screenW >= 840) 14.dp else Sp.x10
    val gridGapY = if (screenW >= 840) 16.dp else Sp.x12

    // 分页触发:**不用 Paging 3**(分页在核心层)。看 layoutInfo + 一个防重入的闩
    val needMore by remember(cols) {
        derivedStateOf {
            val last = grid.layoutInfo.visibleItemsInfo.lastOrNull()?.index ?: 0
            items.isNotEmpty() && last >= items.size - (cols * 2).coerceAtLeast(6)
        }
    }
    LaunchedEffect(Unit) {
        snapshotFlow { needMore }.collect { want ->
            if (!want || loadingMore || loadMoreErr != null) return@collect
            if (total != null && items.size >= (total ?: 0)) return@collect
            loadingMore = true
            fetch(items.size)
            loadingMore = false
        }
    }

    // 库头那张图和整页的底色都取自**这个库里最新的一部**（绘制阶段读取主色，零整页重组）
    val face = items.firstOrNull()
    val toneState = xyz.linplayer.app.ui.theme.rememberToneState(
        app.imageUrl(face?.id, "Primary", 120),
        c.acc.copy(alpha = .9f),
    )
    val baseBg = c.bg

    LpImmersive(bar = {
        GlassIcon(LpIcons.back, "返回") { nav.popBackStack() }
        Spacer(Modifier.weight(1f))
        GlassIcon(LpIcons.search, "在这个库里搜") { nav.navigate(Route.Search(route.viewId)) }
        GlassIcon(LpIcons.sort, "筛选与排序") { showFilter = true }
    }) { pad ->
        androidx.compose.material3.pulltorefresh.PullToRefreshBox(
            isRefreshing = refreshing,
            onRefresh = { refreshing = true; reloadTick++ },
            modifier = Modifier.fillMaxSize().drawBehind {
                drawRect(toneScene(toneState.value, baseBg, depth = 0.62f))
            },
        ) {
            BlockBox(
                first,
                onRetry = {
                    first = Block.Loading
                    scope.launch { fetch(0) }
                },
                skeleton = { GridSkeleton(pad) },
            ) {
                if (items.isEmpty()) {
                    // 空态区分三种:这里是「被筛掉了」
                    EmptyState(
                        if (hasFilter) "当前筛选没有结果" else "这个库还没有内容",
                        if (hasFilter) "把条件放宽一点,或者清除筛选。" else "服务器上这个库是空的。",
                        actionLabel = if (hasFilter) "清除筛选" else null,
                        onAction = if (hasFilter) ({ genre = null; minRating = RATINGS[0] }) else null,
                        m = Modifier.fillMaxSize().padding(top = pad.calculateTopPadding()),
                    )
                } else LazyVerticalGrid(
                    GridCells.Fixed(cols), Modifier.fillMaxSize(), grid,
                    contentPadding = PaddingValues(
                        start = hPad, end = hPad, bottom = pad.calculateBottomPadding()),
                    horizontalArrangement = Arrangement.spacedBy(gridGapX),
                    verticalArrangement = Arrangement.spacedBy(gridGapY),
                ) {
                    // ★ 库头要**铺到屏幕两边**,所以得钻出网格的水平内边距
                    item("head", span = { GridItemSpan(maxLineSpan) }) {
                        Box(Modifier.bleed(hPad)) {
                            LibraryHead(app, route.title, face, total, grid, toneState, baseBg, hPad)
                        }
                    }
                    item("chips", span = { GridItemSpan(maxLineSpan) }) {
                        FilterBar(
                            sort = sort.first, genre = genre, rating = minRating,
                            onOpen = { showFilter = true },
                            onClearGenre = { genre = null },
                            onClearRating = { minRating = RATINGS[0] },
                        )
                    }
                    items(items, key = { it.id }, contentType = { "poster" }) { it2 ->
                        MediaCard(
                            it2, app.imageUrl(it2.id, "Primary", 480),
                            { nav.navigate(Route.Detail(it2.id, it2.type)) },
                            Modifier.fillMaxWidth(),
                            menu = cardActions(app, scope, it2),
                        )
                    }
                    if (loadingMore || loadMoreErr != null) {
                        item("more_status", span = { GridItemSpan(maxLineSpan) }) {
                            Box(
                                Modifier.fillMaxWidth().padding(vertical = Sp.x12),
                                contentAlignment = Alignment.Center,
                            ) {
                                if (loadMoreErr != null) {
                                    LpButton(
                                        "加载更多失败 · 点击重试",
                                        {
                                            loadMoreErr = null
                                            scope.launch {
                                                loadingMore = true
                                                fetch(items.size)
                                                loadingMore = false
                                            }
                                        },
                                        kind = xyz.linplayer.app.ui.components.BtnKind.Secondary,
                                    )
                                } else {
                                    Dim3("正在加载更多…")
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if (showFilter) LpDialog({ showFilter = false }, "筛选与排序") {
        Column(Modifier.heightIn(max = 460.dp).verticalScroll(rememberScrollState())) {
            SectionLabel("排序")
            SORTS.forEach { s ->
                OptRow(s.first, { sort = s; showFilter = false }, selected = s == sort)
            }
            SectionLabel("评分下限")
            RATINGS.forEach { r ->
                OptRow(r.first, { minRating = r; showFilter = false }, selected = r == minRating)
            }
            SectionLabel("类型")
            when (val f = filters) {
                is Block.Loading -> Dim2("正在取分面…", Modifier.padding(Sp.x12))
                // 分面拉不到要**在筛选面板里明说**,不能静默变成「此库没有分面」
                is Block.Fail -> if (!f.isSilent) Dim2("分面取不到:${f.message}", Modifier.padding(Sp.x12))
                is Block.Ok -> if (f.value.isEmpty()) Dim2("这个库没有类型分面", Modifier.padding(Sp.x12))
                else f.value.forEach { g ->
                    OptRow(g, { genre = if (genre == g) null else g; showFilter = false },
                        selected = genre == g)
                }
            }
            Spacer(Modifier.height(Sp.x12))
            LpButton("关闭", { showFilter = false }, Modifier.fillMaxWidth(), BtnKind.Secondary)
        }
    }
}

/**
 * 库头(草稿 02)。
 *
 * ★ 图从 y=0 铺起,下沿溶进取色底 —— 和详情页同一套手法。
 * ★ 三级标题:眉标「媒体库」→ 库名 31sp → 统计一行。
 * ★ 往下滚时整块图上移淡出(M3 的折叠大标题,但折的是**一整块图**不是一行字)。
 */
@Composable
private fun LibraryHead(
    app: xyz.linplayer.app.data.AppState,
    title: String,
    face: Item?,
    total: Long?,
    grid: androidx.compose.foundation.lazy.grid.LazyGridState,
    toneState: androidx.compose.runtime.State<Color>,
    baseBg: Color,
    hPad: androidx.compose.ui.unit.Dp = Sp.x16,
) {
    val c = Lp.colors
    // 为顶部状态栏 + 悬浮返回按钮留足安全高度，避免平板上「媒体库」眉标与返回按钮重叠
    val topClear = WindowInsets.statusBars.asPaddingValues().calculateTopPadding() + 68.dp
    val h = maxOf(Dim.coverLib, topClear + 108.dp)
    Box(Modifier.fillMaxWidth().height(h)) {
        Box(
            Modifier.fillMaxSize()
                .graphicsLayer {
                    val off = if (grid.firstVisibleItemIndex == 0)
                        grid.firstVisibleItemScrollOffset.toFloat() else h.toPx()
                    translationY = off * 0.40f
                    alpha = (1f - off / (h.toPx() * 0.9f)).coerceIn(0f, 1f)
                }
        ) {
            NetImage(app.imageUrl(face?.id, "Backdrop", 1080), null, Modifier.fillMaxSize(), 0.dp)
            Box(
                Modifier.fillMaxSize().background(
                    Brush.verticalGradient(
                        0.00f to Color.Black.copy(alpha = .50f),
                        0.34f to Color.Transparent,
                        1.00f to Color.Black.copy(alpha = .45f),
                    )
                )
            )
        }
        // 使用绘制阶段渐变叠层替代 Offscreen+DstIn dissolve，避免每帧离屏渲染开销
        Box(
            Modifier.fillMaxSize().drawBehind {
                val edge = androidx.compose.ui.graphics.lerp(baseBg, toneState.value, 0.11f)
                drawRect(
                    Brush.verticalGradient(
                        0.52f to Color.Transparent,
                        0.99f to edge,
                    )
                )
            }
        )
        Column(
            Modifier.align(Alignment.BottomStart)
                .padding(start = hPad, end = hPad, top = topClear, bottom = Sp.x12)
        ) {
            Kicker("媒体库", color = c.fg2)
            Spacer(Modifier.height(Sp.x4))
            Text(title, color = c.fg, fontSize = 31.sp, fontWeight = FontWeight.Bold,
                lineHeight = 34.sp, maxLines = 2)
            // ☠ 只写服务端真给了的数。**「已看 132 / 未看 286」算不出来就不写** ——
            //    拿已加载那一页去算,翻页之后数字会自己变,那是界面在撒谎
            if (total != null) {
                Spacer(Modifier.height(Sp.x6))
                Text("$total 部", color = c.fg.copy(alpha = .72f), fontSize = 12.sp)
            }
        }
    }
}

/** 筛选条。**chip 没有描边**:未选中是一层白 10% 填充,选中才是琥珀。 */
@Composable
private fun FilterBar(
    sort: String,
    genre: String?,
    rating: Pair<String, Int>,
    onOpen: () -> Unit,
    onClearGenre: () -> Unit,
    onClearRating: () -> Unit,
) {
    Row(
        Modifier.fillMaxWidth().horizontalScroll(rememberScrollState())
            .padding(top = Sp.x12, bottom = Sp.x4),
        horizontalArrangement = Arrangement.spacedBy(Sp.x8),
    ) {
        ToneChip(sort, on = false, onClick = onOpen)
        genre?.let { ToneChip("$it ×", on = true, onClick = onClearGenre) }
        if (rating.second > 0) ToneChip("${rating.first} ×", on = true, onClick = onClearRating)
        ToneChip("筛选", on = false, onClick = onOpen)
    }
}

@Composable
private fun SectionLabel(t: String) =
    Text(t, color = Lp.colors.fg3, fontSize = 12.sp,
        modifier = Modifier.padding(start = Sp.x12, top = Sp.x12, bottom = Sp.x4))

@Composable
private fun GridSkeleton(pad: PaddingValues) {
    val cols = posterColumns()
    val screenW = androidx.compose.ui.platform.LocalConfiguration.current.screenWidthDp
    val hPad = if (screenW >= 840) 24.dp else Sp.x16
    val gridGapX = if (screenW >= 840) 14.dp else Sp.x10
    val gridGapY = if (screenW >= 840) 16.dp else Sp.x12
    LazyVerticalGrid(
        GridCells.Fixed(cols), Modifier.fillMaxSize(),
        contentPadding = PaddingValues(start = hPad, end = hPad, top = Dim.coverLib,
            bottom = pad.calculateBottomPadding()),
        horizontalArrangement = Arrangement.spacedBy(gridGapX),
        verticalArrangement = Arrangement.spacedBy(gridGapY),
    ) {
        items(List(cols * 3) { it }) {
            Column {
                Skeleton(Modifier.fillMaxWidth().aspectRatio(2f / 3f))
                Spacer(Modifier.height(Sp.x6))
                Skeleton(Modifier.fillMaxWidth(0.8f).height(12.dp))
            }
        }
    }
}

/** 海报列数：按屏幕宽度响应式适配手机/折叠屏/横屏平板，同时保留插件主题 `layout.posterColumns` 覆盖能力。 */
@Composable
private fun posterColumns(): Int {
    val w = androidx.compose.ui.platform.LocalConfiguration.current.screenWidthDp
    val official = when {
        w >= 1120 -> 7
        w >= 900 -> 6
        w >= 700 -> 5
        w >= 540 -> 4
        else -> 3
    }
    return xyz.linplayer.app.ui.theme.PluginTheme.posterColumns(w, official)
}
