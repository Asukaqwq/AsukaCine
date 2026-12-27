package xyz.linplayer.app.ui.pages

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.border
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
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.repeatOnLifecycle
import androidx.navigation.NavController
import coil3.compose.AsyncImagePainter
import coil3.compose.rememberAsyncImagePainter
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import xyz.linplayer.app.data.Account
import xyz.linplayer.app.data.Block
import xyz.linplayer.app.data.Item
import xyz.linplayer.app.data.LocalApp
import xyz.linplayer.app.data.MetaCache
import xyz.linplayer.app.data.View
import xyz.linplayer.app.data.block
import xyz.linplayer.app.data.cachedBlock
import xyz.linplayer.app.data.keepState
import xyz.linplayer.app.data.ToastKind
import xyz.linplayer.app.data.arr
import xyz.linplayer.app.data.obj
import xyz.linplayer.app.data.str
import xyz.linplayer.app.ui.Route
import xyz.linplayer.app.ui.switchTab
import xyz.linplayer.app.ui.components.LongShotTarget
import xyz.linplayer.app.ui.components.CardAction
import xyz.linplayer.app.ui.components.EmptyState
import xyz.linplayer.app.ui.components.ErrorState
import xyz.linplayer.app.ui.components.GlassIcon
import xyz.linplayer.app.ui.components.Hairline
import xyz.linplayer.app.ui.components.LpMenu
import xyz.linplayer.app.ui.components.LpMenuItem
import xyz.linplayer.app.ui.components.LpImmersive
import xyz.linplayer.app.ui.components.LpRow
import xyz.linplayer.app.ui.components.LpRowSkeleton
import xyz.linplayer.app.ui.components.NetImage
import xyz.linplayer.app.ui.components.RatingBadgesRow
import xyz.linplayer.app.ui.components.SectionTitle
import xyz.linplayer.app.ui.components.Skeleton
import xyz.linplayer.app.ui.components.pressable
import xyz.linplayer.app.ui.components.rememberExternalRatings
import xyz.linplayer.app.ui.theme.Dim
import xyz.linplayer.app.ui.theme.LocalMotionScale
import xyz.linplayer.app.ui.theme.heroHeight
import xyz.linplayer.app.ui.theme.rememberLogoIsMonochromeLight
import xyz.linplayer.app.ui.theme.rememberToneState
import xyz.linplayer.app.ui.theme.LpEasing
import xyz.linplayer.app.ui.theme.LpIcons
import xyz.linplayer.app.ui.theme.Lp
import xyz.linplayer.app.ui.theme.LpR as R
import xyz.linplayer.app.ui.theme.Sp
import xyz.linplayer.app.ui.theme.T
import xyz.linplayer.app.ui.theme.lpTween

/**
 * 首页(U1.3)。版式照草稿 01:**Hero 从 y=0 起铺,状态栏浮在图上**。
 *
 * ☠ **各块并发拉取、各自渲染,不设屏障**(SPEC §8.0 第 6 步)——
 * 这是**契约不是优化**。实测串行等待比并发慢 5.5 倍,而用户会把它描述成
 * 「不秒加载」并归咎于动画。
 *
 * ☠ 媒体库最新轨**并发不串行**:八个库串行 = 八次往返。
 */
@Composable
fun HomePage(nav: NavController) {
    val app = LocalApp.current
    val scope = rememberCoroutineScope()
    val list = rememberLazyListState()
    // 截长屏认的就是这个滚动容器(设置里开了才画按钮,见 LongShot)
    LongShotTarget(list)


    /* ☠ 这几份数据以前是 `remember`,而 `remember` 的寿命是 composition ——
       点进任何一页再返回,首页**整个重拉一遍**(骨架闪一次、Hero 从第一张重来)。
       底栏的 saveState/restoreState 保得住滚动位置(rememberSaveable),保不住它们。 */
    var hero by keepState<Block<List<Item>>>("home.hero") { Block.Loading }
    var resume by keepState<Block<List<Item>>>("home.resume") { Block.Loading }
    var nextUp by keepState<Block<List<Item>>>("home.nextUp") { Block.Loading }
    var views by keepState<Block<List<View>>>("home.views") { Block.Loading }
    var latest by keepState<Map<String, List<Item>>>("home.latest") { emptyMap() }
    var latestFailed by keepState<Set<String>>("home.latestFailed") { emptySet() }
    var accounts by keepState<List<Account>>("home.accounts") { emptyList() }
    var reload by remember { mutableStateOf(0) }
    var forceSeq by remember { mutableStateOf(0) }
    var handledForceSeq by remember { mutableStateOf(0) }
    var refreshing by remember { mutableStateOf(false) }
    var switchingServer by remember { mutableStateOf(false) }
    val resumeRowState = rememberLazyListState()
    var pendingResumeReset by remember { mutableStateOf(false) }
    val resumeHeadId = (resume as? Block.Ok)?.value?.firstOrNull()?.id
    var lastResumeHeadId by remember { mutableStateOf(resumeHeadId) }
    LaunchedEffect(resumeHeadId, pendingResumeReset, refreshing) {
        val headChanged = resumeHeadId != null && lastResumeHeadId != null && resumeHeadId != lastResumeHeadId
        if (resumeHeadId != null) lastResumeHeadId = resumeHeadId
        if (headChanged || (pendingResumeReset && !refreshing)) {
            if (pendingResumeReset && !refreshing) pendingResumeReset = false
            runCatching { resumeRowState.scrollToItem(0) }
        }
    }
    var seenLibVer by keepState("home.seenLibVer") { app.libraryVersion.value }
    var seenAccVer by keepState("home.seenAccVer") { app.accountsVersion.value }
    val curLibVer by app.libraryVersion.collectAsState()
    val curAccVer by app.accountsVersion.collectAsState()
    LaunchedEffect(curLibVer, curAccVer) {
        if (curAccVer != seenAccVer) {
            seenAccVer = curAccVer
            seenLibVer = curLibVer
            refreshing = true
            pendingResumeReset = true
            forceSeq++
        } else if (curLibVer != seenLibVer) {
            seenLibVer = curLibVer
            reload++
        }
    }
    /* 插件声明的首页栏目(SPEC 6.1,D156 D303)。
       ☠ 这张表以前**声明了没人画** —— 插件写了 homeSections,核心层没有取它的命令,
       壳自然也画不出来,而 manifest 合法、lp check 通过、贡献点清单里还列着它。 */
    var pluginSections by keepState<List<JsonObject>>("home.pluginSections") { emptyList() }
    LaunchedEffect(reload) {
        pluginSections = runCatching { app.call("plugin.homeSections") }.getOrNull()
            .arr().mapNotNull { it.obj() }
            .filter { !it.str("id").isNullOrEmpty() && !it.str("plugin_id").isNullOrEmpty() }
    }
    /** 顶栏那颗胶囊点开的**服务器选择弹窗**。全站没有 bottom sheet,一律居中弹窗。 */
    var pickServer by remember { mutableStateOf(false) }

    // 每一块独立走持久化磁盘 MetaCache + SWR 后台静默更新：
    // 杀后台冷启动也能 ~2ms 秒显本地缓存，新鲜期内 0 次请求极空间；仅下拉刷新/切服时强制全量重拉。
    LaunchedEffect(reload, forceSeq) {
        val thisForce = forceSeq
        val forceAll = thisForce > handledForceSeq
        if (forceAll) handledForceSeq = thisForce
        if (reload == 0 && thisForce == 0 && views is Block.Ok) {
            refreshing = false
            return@LaunchedEffect
        }
        val reqScope = app.cacheScope()
        if (forceAll) latestFailed = emptySet()
        try {
            coroutineScope {
                launch {
                    val r = app.cachedBlock(
                        "home:hero", 600_000L, "emby.listRandom", args("limit" to 5), forceAll,
                    ) { fresh -> if (app.cacheScope() == reqScope) hero = Block.Ok(Item.list(fresh)) }.map { Item.list(it) }
                    if (app.cacheScope() == reqScope) hero = r
                }
                launch {
                    val r = app.cachedBlock(
                        "home:resume", 45_000L, "emby.listResume", args("limit" to 12), forceAll || reload > 0,
                    ) { fresh -> if (app.cacheScope() == reqScope) resume = Block.Ok(Item.list(fresh)) }.map { Item.list(it) }
                    if (app.cacheScope() == reqScope) resume = r
                }
                launch {
                    val r = app.cachedBlock(
                        "home:nextup", 90_000L, "emby.listNextUp", args("limit" to 20), forceAll || reload > 0,
                    ) { fresh -> if (app.cacheScope() == reqScope) nextUp = Block.Ok(Item.list(fresh)) }.map { Item.list(it) }
                    if (app.cacheScope() == reqScope) nextUp = r
                }
                launch {
                    val res = app.block("account.listAccounts")
                    if (res is Block.Ok) accounts = Account.list(res.value)
                }
                launch {
                    val v = app.cachedBlock(
                        "home:views", 600_000L, "emby.views", null, forceAll,
                    ) { fresh -> if (app.cacheScope() == reqScope) views = Block.Ok(View.list(fresh)) }.map { View.list(it) }
                    if (app.cacheScope() != reqScope) return@launch
                    views = v
                    v.valueOrNull?.forEach { view ->
                        launch {
                            val r = app.cachedBlock(
                                "home:latest:${view.id}", 600_000L,
                                "emby.listLatest", args("parent_id" to view.id, "limit" to 16), forceAll,
                            ) { fresh ->
                                if (app.cacheScope() == reqScope) {
                                    latest = latest + (view.id to Item.list(fresh))
                                    latestFailed = latestFailed - view.id
                                }
                            }
                            if (app.cacheScope() != reqScope) return@launch
                            when (r) {
                                is Block.Ok -> {
                                    latest = latest + (view.id to Item.list(r.value))
                                    latestFailed = latestFailed - view.id
                                }
                                is Block.Fail -> {
                                    // 失败不再让该行永久卡在骨架屏
                                    latestFailed = latestFailed + view.id
                                }
                                is Block.Loading -> Unit
                            }
                        }
                    }
                }
            }
        } finally {
            if (forceSeq == thisForce) refreshing = false
        }
    }

    val open: (Item) -> Unit = { nav.navigate(Route.Detail(it.id, it.type)) }
    val menu: (Item) -> List<CardAction> = { cardActions(app, scope, it) }
    // 继续观看多一项「取消观看记录」(用户 2026-09-18:「我不想看 我也不想标记为已观看」)。
    // 打 HideFromResume,进度和已看状态都不动;成功后只从这一条里摘掉,别的块不受影响。
    val resumeMenu: (Item) -> List<CardAction> = { item ->
        cardActions(app, scope, item) + CardAction("取消观看记录") {
            scope.launch {
                runCatching { app.call("emby.hideResume", args("item_id" to item.id, "hide" to true)) }
                    .onSuccess {
                        resume = resume.map { l -> l.filter { it.id != item.id } }
                        app.invalidateItemMeta(item.id)
                        app.toast("已从继续观看中移除", ToastKind.Ok)
                    }
                    .onFailure { app.report(it) }
            }
        }
    }

    val switchServer: (Account) -> Unit = { a ->
        // 已经是这一台或正在切换时不再重复发命令
        if (!a.isActive && !switchingServer) scope.launch {
            switchingServer = true
            val prevAccounts = accounts
            val prevHero = hero
            val prevResume = resume
            val prevNextUp = nextUp
            val prevViews = views
            val prevLatest = latest
            val prevLatestFailed = latestFailed
            // 立刻乐观更新顶栏胶囊与骨架态，切服成功后由 curAccVer 唯一触发一次拉取
            accounts = accounts.map { it.copy(isActive = it.id == a.id) }
            hero = Block.Loading; resume = Block.Loading
            nextUp = Block.Loading; views = Block.Loading
            latest = emptyMap(); latestFailed = emptySet()
            refreshing = true
            try {
                app.switchServer(a.id)
                    .onSuccess {
                        app.toast("已切到「${a.name}」", ToastKind.Ok)
                    }
                    .onFailure {
                        accounts = prevAccounts
                        hero = prevHero; resume = prevResume
                        nextUp = prevNextUp; views = prevViews
                        latest = prevLatest; latestFailed = prevLatestFailed
                        refreshing = false
                        app.report(it)
                    }
            } finally {
                switchingServer = false
            }
        }
    }

    var activeHeroBackdrop by remember { mutableStateOf<String?>(null) }

    // 统一跟随全站深浅主题 + 封面动态主色柔和浸润（主色仅在 drawBehind 绘制阶段读取，零 60-120fps 整页重组）
    val c = Lp.colors
    val appIsDark = c.isDark
    val heroToneState = rememberToneState(activeHeroBackdrop, if (appIsDark) Color(0xFF1A1A1E) else Color(0xFFE5E6EB))
    val baseBg = c.bg
    LpImmersive(topScrim = false, bar = {
        /* ☠ **胶囊必须由 Row 给它定宽**【用户定 2026-09-07】。
           原来它后面跟一个 `Spacer(weight(1f))`,自己不带权重 —— Row 先按
           「要多少给多少」量它,于是长服务器名会把右边两颗按钮整个挤出屏幕。
           改成它自己吃掉剩余宽度,名字放不下就省略号。 */
        var anchorH by remember { mutableStateOf(0) }
        Box(Modifier.weight(1f).onSizeChanged { anchorH = it.height }) {
            ServerChip(accounts.firstOrNull { it.isActive }, expanded = pickServer) { pickServer = !pickServer }
            ServerMenu(
                open = pickServer, anchorH = anchorH, accounts = accounts,
                onClose = { pickServer = false },
                onPick = { a -> pickServer = false; switchServer(a) },
                // ☠ 这里必须是 navigate 不是 switchTab:2026-09-12 起服务器**不是 Tab 了**,
                //    switchTab 会把它当成一根平级栈弹到起点 —— 表现是返回键回不到首页
                onManage = { pickServer = false; nav.navigate(Route.Servers) },
                onAdd = { pickServer = false; nav.navigate(Route.AddServer) },
            )
        }
        GlassIcon(LpIcons.search, "搜索") { nav.navigate(Route.Search()) }
    }) { pad ->
        // 地基块失败才整页报错:只有 emby.views 是地基
        val v = views
        if (v is Block.Fail && !v.isSilent) {
            ErrorState(v.message, { reload++ }, Modifier.fillMaxSize())
            return@LpImmersive
        }

        @OptIn(ExperimentalMaterial3Api::class)
        PullToRefreshBox(
            isRefreshing = refreshing,
            onRefresh = {
                app.bumpViewCoverEpoch()
                refreshing = true
                pendingResumeReset = true
                forceSeq++
            },
            modifier = Modifier.fillMaxSize().drawBehind {
                val heroTone = heroToneState.value
                val topTone = androidx.compose.ui.graphics.lerp(baseBg, heroTone, if (appIsDark) 0.42f else 0.26f)
                val midTone = androidx.compose.ui.graphics.lerp(baseBg, heroTone, if (appIsDark) 0.20f else 0.11f)
                drawRect(
                    Brush.verticalGradient(
                        0.00f to topTone,
                        0.58f to topTone,
                        0.82f to midTone,
                        1.00f to baseBg,
                    )
                )
            },
        ) {
        LazyColumn(Modifier.fillMaxSize(), list, contentPadding = pad) {
            item("hero", contentType = "hero") {
                Hero(
                    block = hero,
                    list = list,
                    onActiveBackdrop = { activeHeroBackdrop = it },
                    open = open,
                )
            }

            // 顺序:Hero → 继续观看 → 接下来看 → 媒体库 → 各库最新
            item("resume", contentType = "row_thumb") {
                RowBlock("继续观看", resume, thumb = true, app = app, open = open, menu = resumeMenu, state = resumeRowState)
            }
            item("nextup", contentType = "row_poster") {
                RowBlock("接下来看", nextUp, thumb = false, app = app, open = open, menu = menu)
            }

            item("views", contentType = "views") {
                when (v) {
                    is Block.Loading -> LpRowSkeleton("媒体库")
                    is Block.Ok -> if (v.value.isEmpty()) EmptyState(
                        "这个账号下没有媒体库", "在服务器上建一个库,或者换一台服务器试试。",
                    ) else ViewsRow(v.value, nav)
                    is Block.Fail -> Unit
                }
            }

            // 每个媒体库一条「最新」轨。未到的画骨架 —— 否则首屏下半是空的
            v.valueOrNull.orEmpty().forEach { view ->
                item("latest-${view.id}", contentType = "row_poster") {
                    /* ☠ 影片轨道用 **2:3 竖版海报**,`thumb` 是「16:9 剧照卡」的开关,
                       只有分集(继续观看)才该开。传成 true 的话首页下半整片变横图,
                       而 Emby 给的 Primary 本来就是竖的,横过来是被 Crop 裁掉一条。 */
                    /* ★ 轨道标题就是**库名本身**,不缀「· 最新」【用户定 2026-09-06】:
                       首页从上到下五六条轨全带同一个后缀,那个词一个字的信息都不提供,
                       只是把每条标题拉长、把库名挤窄。 */
                    val items = latest[view.id]
                    if (items == null) {
                        if (view.id !in latestFailed) LpRowSkeleton(view.name, thumb = false)
                    } else if (items.isNotEmpty()) LpRow(
                        view.name, items,
                        { app.itemImageUrl(it, "Primary", 330) }, open, thumb = false, menu = menu,
                        onMore = { nav.navigate(Route.Library(view.id, view.name)) },
                    )
                }
            }
            // 插件栏目排在官方栏目**后面**(D156:新装的追加到末尾)
            items(
                pluginSections,
                key = { "ps:" + it.str("plugin_id") + ":" + it.str("id") },
                contentType = { "plugin_section" },
            ) { sec ->
                PluginHomeSection(sec, nav)
            }
            item("tail", contentType = "spacer") { Spacer(Modifier.height(Sp.x26)) }
        }
        }
    }

}

/**
 * 顶栏那颗服务器胶囊。名字没到之前写「服务器」,**不画骨架** —— 一颗抖动的小胶囊比一个静字更吵。
 *
 * ☠ 图标位上一版是**一块渐变色块** —— 不是「图标没加载出来」,是压根没去取过图标。
 *   现在和服务器页共用 [rememberServerIcon],而且**透明底不垫色块**【用户定 2026-09-07】。
 * ★ 尺寸跟着顶栏另外两颗按钮一起放大到 44dp 高【用户定 2026-09-07】。
 * ★ 名字那一段 `weight(1f, fill = false)`:**能省略,但不占满** ——
 *   短名字的胶囊就该是短的,不该拉成一整条。
 */
// Lucian UX/UI Prompt #001, #413 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#413
@Composable
private fun ServerChip(account: Account?, expanded: Boolean = false, onClick: () -> Unit) {
    val c = Lp.colors
    val motion = LocalMotionScale.current
    val icon = account?.id?.let { rememberServerIcon(it) }
    val shape = RoundedCornerShape(R.pill)
    val chipBg = if (c.isDark) Color.Black.copy(alpha = .32f) else Color.White.copy(alpha = .82f)
    val chipBorder = if (c.isDark) Color.White.copy(alpha = .24f) else Color.Black.copy(alpha = .11f)
    val sheen = Brush.verticalGradient(
        0f to Color.White.copy(alpha = if (c.isDark) .16f else .52f),
        0.55f to Color.Transparent,
    )
    val chipFg = if (c.isDark) Color.White else c.fg
    val chevRot by animateFloatAsState(
        targetValue = if (expanded) 180f else 0f,
        animationSpec = tween((360 * motion).toInt().coerceAtLeast(0), easing = LpEasing.uxSpring),
        label = "srvChevRot",
    )
    Row(
        Modifier.height(38.dp)
            .shadow(
                elevation = if (c.isDark) 8.dp else 6.dp,
                shape = shape,
                ambientColor = Color.Black.copy(alpha = if (c.isDark) 0.32f else 0.12f),
                spotColor = Color.Black.copy(alpha = if (c.isDark) 0.40f else 0.14f),
            )
            .clip(shape)
            .background(chipBg)
            .background(sheen)
            .border(Dim.hairline, chipBorder, shape)
            .pressable(onClick)
            .padding(start = 8.dp, end = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(Modifier.size(22.dp), contentAlignment = Alignment.Center) {
            if (icon != null) androidx.compose.foundation.Image(
                icon, null, Modifier.fillMaxSize(), contentScale = ContentScale.Fit,
            ) else ServerBrandBadge(account, Modifier.size(20.dp))
        }
        Spacer(Modifier.width(7.dp))
        Text(
            account?.name ?: "服务器", Modifier.weight(1f, fill = false),
            color = chipFg, fontSize = 13.5.sp, fontWeight = FontWeight.Medium,
            maxLines = 1, overflow = TextOverflow.Ellipsis,
        )
        Icon(
            LpIcons.chevD, null,
            Modifier.padding(start = Sp.x4).size(14.dp).graphicsLayer { rotationZ = chevRot },
            tint = chipFg.copy(alpha = .82f),
        )
    }
}

/**
 * 换服务器 = **从胶囊底下掉下来的一张列表**【用户定 2026-09-07】。
 *
 * ☠ 上一版是一个居中弹窗。弹窗是「打断你,让你回答一个问题」;而换服务器是
 *   顶栏那颗按钮的**展开态** —— 它不该盖住整页,也不该让人先看一遍标题。
 */
@Composable
private fun ServerMenu(
    open: Boolean,
    anchorH: Int,
    accounts: List<Account>,
    onClose: () -> Unit,
    onPick: (Account) -> Unit,
    onManage: () -> Unit,
    onAdd: () -> Unit,
) {
    LpMenu(open, onClose, Alignment.TopStart, androidx.compose.ui.unit.IntOffset(0, anchorH + 8)) {
        accounts.forEach { a ->
            val aIcon = rememberServerIcon(a.id)
            LpMenuItem(
                a.name, { onPick(a) },
                sub = a.remark?.takeIf { it.isNotBlank() } ?: a.userName,
                selected = a.isActive,
                leading = {
                    Box(Modifier.size(22.dp), contentAlignment = Alignment.Center) {
                        if (aIcon != null) androidx.compose.foundation.Image(
                            aIcon, null, Modifier.fillMaxSize(), contentScale = ContentScale.Fit,
                        ) else ServerBrandBadge(a, Modifier.size(20.dp))
                    }
                },
            )
        }
        if (accounts.isNotEmpty()) Hairline(Modifier.padding(vertical = Sp.x6))
        LpMenuItem("管理服务器…", onManage)
        LpMenuItem("添加服务器…", onAdd)
    }
}

@Composable
private fun RowBlock(
    title: String,
    block: Block<List<Item>>,
    thumb: Boolean,
    app: xyz.linplayer.app.data.AppState,
    open: (Item) -> Unit,
    menu: (Item) -> List<CardAction>,
    state: LazyListState = rememberLazyListState(),
) {
    when (block) {
        is Block.Loading -> LpRowSkeleton(title, thumb)
        // 空轨整条不画:一条只有标题的空轨比没有它更让人困惑
        is Block.Ok -> if (block.value.isNotEmpty()) LpRow(
            title, block.value,
            {
                if (thumb) {
                    val direct = it.backdropUrl ?: it.posterUrl
                    if (!direct.isNullOrEmpty()) {
                        app.proxiedImage(direct, 330)
                    } else {
                        val sid = it.seriesId
                        if (it.type == "Episode" && !sid.isNullOrEmpty()) {
                            app.imageUrl(sid, "Backdrop", 330)
                        } else if (it.type != "Episode") {
                            app.imageUrl(it.id, "Backdrop", 330)
                        } else {
                            app.imageUrl(it.id, "Primary", 220)
                        }
                    }
                } else {
                    app.itemImageUrl(it, "Primary", 330)
                }
            },
            open, thumb = thumb, menu = menu, state = state,
        )
        // 各块各自 catch:一个区块失败不整页报错
        is Block.Fail -> Unit
    }
}

/**
 * Hero(草稿 01):**铺到屏幕物理顶端**,状态栏浮在它上面。
 *
 * ★ **手指能左右翻**【用户定 2026-09-06】。轮播不给手是「看得见摸不着」——
 *   自动换片留着,但手一碰就停:抢走用户正在看的那一张比不自动播更糟。
 * ★ 标题走 **TMDB 艺术字**(Emby 的 `Logo` 图),取不到才回落成排版字。
 * ★ **上面没有播放按钮**【用户定 2026-09-06】—— 整块可点,进详情页。
 * ★ 动效三层:Ken Burns 恒速缓推 + 翻页视差 + 随滚动的整块上移淡出。
 * ★ 元信息只有「评分 · 年份 · 类型」——**画质标签整个去掉**【用户定 2026-07-28】。
 */
@Composable
private fun Hero(
    block: Block<List<Item>>,
    list: LazyListState,
    onActiveBackdrop: (String?) -> Unit,
    open: (Item) -> Unit,
) {
    val c = Lp.colors
    val cfg = androidx.compose.ui.platform.LocalConfiguration.current
    val wide = xyz.linplayer.app.ui.components.isTabletLandscape()
    val h = if (wide) {
        (cfg.screenHeightDp * 0.58f).dp.coerceIn(370.dp, 480.dp)
    } else {
        (cfg.screenHeightDp * 0.57f).dp.coerceIn(440.dp, 515.dp)
    }
    val wideBackdropW = minOf(cfg.screenWidthDp.dp * 0.78f, h * 1.85f)
    val phoneBackdropH = (cfg.screenWidthDp * 0.74f).dp.coerceIn(270.dp, 335.dp)
    when (block) {
        is Block.Loading -> Skeleton(Modifier.fillMaxWidth().height(h), R.none)
        is Block.Fail -> Unit
        is Block.Ok -> {
            val items = block.value
            if (items.isEmpty()) return
            val app = LocalApp.current
            val scope = rememberCoroutineScope()
            val pager = rememberPagerState(pageCount = { items.size })
            /* 手动翻过就不再自动轮播。**一次就够,不设「几秒后恢复」**——
               定时恢复的表现是:用户翻到想看的那张、看了两眼,它又自己走掉。 */
            var manual by remember { mutableStateOf(false) }

            val currentItem = items.getOrNull(pager.currentPage)
            LaunchedEffect(currentItem?.id) {
                onActiveBackdrop(currentItem?.let { app.itemImageUrl(it, "Backdrop", 120) })
            }

            /* 视差:往下滚时整块跟着走一半、并且淡出。
               ★ 读滚动位置只能在 `graphicsLayer` 的 lambda 里读 —— 它在 draw 阶段求值,
                 每帧只是重画;写在外面读就是**每帧重组整条首页**。 */
            Box(
                Modifier.fillMaxWidth().height(h)
                    .graphicsLayer {
                        val off = if (list.firstVisibleItemIndex == 0)
                            list.firstVisibleItemScrollOffset.toFloat() else h.toPx()
                        translationY = off * 0.42f
                        alpha = (1f - off / (h.toPx() * 0.85f)).coerceIn(0f, 1f)
                    }
                    .clipToBounds()
            ) {
                /* ☠☠ **相邻那一页要提前composition。** `HorizontalPager` 默认
                   `beyondViewportPageCount = 0` —— 下一页是**开始滑的那一刻**才挂上去的,
                   于是它的背景图这时才开始下载:滑进来的是一块空页,上面压着渐变幕布和
                   已经从缓存里出来的艺术字,图晚半秒才「啪」地补上。
                   用户看到的就是「切封面时有一块黑色遮罩,好像和艺术字一块」。
                   预挂一页,图在上一页还在看的时候就取好了。 */
                HorizontalPager(pager, Modifier.fillMaxSize(), beyondViewportPageCount = 1) { page ->
                    val cur = items[page]
                    val extRatings = rememberExternalRatings(app, cur.type, cur.tmdbId, cur.imdbId)
                    val backdropUrl = app.itemImageUrl(cur, "Backdrop", if (wide) 1600 else 1280)
                    Box(Modifier.fillMaxSize().pressable({ open(cur) })) {
                        val isDark = c.isDark
                        if (wide) {
                            // 平板横屏：右置自然 16:9 高清剧照舞台 + 左/底双向 DstIn 羽化融进封面主色背景
                            Box(
                                Modifier.align(Alignment.TopEnd)
                                    .width(wideBackdropW)
                                    .fillMaxHeight()
                                    .graphicsLayer { compositingStrategy = CompositingStrategy.Offscreen }
                                    .drawWithContent {
                                        drawContent()
                                        drawRect(
                                            brush = Brush.horizontalGradient(
                                                0.00f to Color.Transparent,
                                                0.14f to Color.Black.copy(alpha = 0.24f),
                                                0.36f to Color.Black.copy(alpha = 0.84f),
                                                0.54f to Color.Black,
                                                1.00f to Color.Black,
                                            ),
                                            blendMode = BlendMode.DstIn,
                                        )
                                        drawRect(
                                            brush = if (isDark) {
                                                Brush.verticalGradient(
                                                    0.00f to Color.Black.copy(alpha = 0.80f),
                                                    0.16f to Color.Black,
                                                    0.64f to Color.Black,
                                                    0.86f to Color.Black.copy(alpha = 0.28f),
                                                    0.97f to Color.Transparent,
                                                    1.00f to Color.Transparent,
                                                )
                                            } else {
                                                Brush.verticalGradient(
                                                    0.00f to Color.Black.copy(alpha = 0.68f),
                                                    0.16f to Color.Black,
                                                    0.62f to Color.Black.copy(alpha = 0.94f),
                                                    0.84f to Color.Black.copy(alpha = 0.26f),
                                                    0.97f to Color.Transparent,
                                                    1.00f to Color.Transparent,
                                                )
                                            },
                                            blendMode = BlendMode.DstIn,
                                        )
                                    },
                            ) {
                                NetImage(
                                    backdropUrl, null,
                                    Modifier.fillMaxSize(), corner = 0.dp,
                                    scale = ContentScale.Crop, alignment = Alignment.TopCenter,
                                )
                            }
                        } else {
                            // 手机竖屏：顶部自然宽画幅展现 16:9 剧照主体（保留 ~82% 原画宽度，彻底告别左右严重裁切）
                            Box(
                                Modifier.align(Alignment.TopCenter)
                                    .fillMaxWidth()
                                    .height(phoneBackdropH)
                                    .graphicsLayer { compositingStrategy = CompositingStrategy.Offscreen }
                                    .drawWithContent {
                                        drawContent()
                                        drawRect(
                                            brush = if (isDark) {
                                                Brush.verticalGradient(
                                                    0.00f to Color.Black.copy(alpha = 0.72f),
                                                    0.16f to Color.Black,
                                                    0.56f to Color.Black,
                                                    0.80f to Color.Black.copy(alpha = 0.30f),
                                                    0.97f to Color.Transparent,
                                                    1.00f to Color.Transparent,
                                                )
                                            } else {
                                                Brush.verticalGradient(
                                                    0.00f to Color.Black.copy(alpha = 0.48f),
                                                    0.16f to Color.Black.copy(alpha = 0.92f),
                                                    0.54f to Color.Black.copy(alpha = 0.92f),
                                                    0.78f to Color.Black.copy(alpha = 0.26f),
                                                    0.97f to Color.Transparent,
                                                    1.00f to Color.Transparent,
                                                )
                                            },
                                            blendMode = BlendMode.DstIn,
                                        )
                                    },
                            ) {
                                NetImage(
                                    backdropUrl, null,
                                    Modifier.fillMaxSize(), corner = 0.dp,
                                    scale = ContentScale.Crop, alignment = Alignment.TopCenter,
                                )
                            }
                        }
                        Column(
                            if (wide) {
                                Modifier.align(Alignment.BottomStart)
                                    .widthIn(max = 520.dp)
                                    .padding(start = 28.dp, end = 24.dp, top = Sp.x8, bottom = 28.dp)
                            } else {
                                Modifier.align(Alignment.BottomCenter)
                                    .fillMaxWidth()
                                    .padding(start = Sp.x20, end = Sp.x20, top = Sp.x8, bottom = 26.dp)
                            },
                            horizontalAlignment = if (wide) Alignment.Start else Alignment.CenterHorizontally,
                        ) {
                            ArtTitle(
                                app.imageUrl(cur.id, "Logo", 360),
                                cur.cardTitle,
                                align = if (wide) Alignment.Start else Alignment.CenterHorizontally,
                                maxW = if (wide) 320f else ART_MAX_W,
                                maxH = if (wide) 88f else ART_MAX_H,
                            )
                            Spacer(Modifier.height(10.dp))
                            val curRating = cur.rating?.takeIf { r -> r > 0 }
                            val curOverview = cur.overview?.takeIf { it.isNotBlank() }
                            val heroFg = if (c.isDark) Color.White else c.fg
                            val heroSub = if (c.isDark) Color.White.copy(alpha = 0.84f) else c.fg2
                            val heroDiv = if (c.isDark) Color.White.copy(alpha = 0.38f) else c.fg3.copy(alpha = 0.45f)
                            Row(
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                curRating?.let { r ->
                                    Text(
                                        "★ %.1f".format(r),
                                        color = if (c.isDark) Color(0xFFF5C518) else Color(0xFFD49200),
                                        fontSize = 13.sp,
                                        fontWeight = FontWeight.Bold,
                                    )
                                }
                                val metaParts = listOfNotNull(
                                    cur.year?.toString(),
                                    cur.genres.take(3).joinToString(",").takeIf { g -> g.isNotEmpty() },
                                )
                                metaParts.forEachIndexed { idx, part ->
                                    if (idx > 0 || curRating != null) {
                                        Text("|", color = heroDiv, fontSize = 11.5.sp)
                                    }
                                    Text(
                                        part,
                                        color = heroFg.copy(alpha = 0.92f),
                                        fontSize = 12.5.sp,
                                        fontWeight = FontWeight.Medium,
                                        maxLines = 1,
                                        overflow = TextOverflow.Ellipsis,
                                    )
                                }
                            }
                            if (curOverview != null) {
                                Spacer(Modifier.height(8.dp))
                                Text(
                                    curOverview,
                                    Modifier.fillMaxWidth(),
                                    color = heroSub,
                                    fontSize = if (wide) 13.sp else 12.5.sp,
                                    lineHeight = if (wide) 19.sp else 18.sp,
                                    maxLines = 3,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }
                            if (extRatings.isNotEmpty()) {
                                Spacer(Modifier.height(10.dp))
                                RatingBadgesRow(
                                    ratings = extRatings,
                                    modifier = Modifier.fillMaxWidth(),
                                    textColor = if (c.isDark) Color.White.copy(alpha = 0.90f) else c.fg.copy(alpha = 0.86f),
                                    horizontalAlignment = if (wide) Alignment.Start else Alignment.CenterHorizontally,
                                )
                            }
                        }
                    }
                }
                // 点位:选中那颗以 Lucian #043 弹性拉长成暖橙胶囊（与 Windows 端 Hero 指示器统一语言）
                // Lucian UX/UI Prompt #043 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#043
                Row(
                    if (wide) {
                        Modifier.align(Alignment.BottomEnd).padding(end = 28.dp, bottom = 18.dp)
                    } else {
                        Modifier.align(Alignment.BottomCenter).padding(bottom = 10.dp)
                    },
                    horizontalArrangement = Arrangement.spacedBy(5.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    val motion = LocalMotionScale.current
                    val idleDotColor = (if (c.isDark) Color.White else c.fg).copy(alpha = .32f)
                    items.indices.forEach { i ->
                        val on = i == pager.currentPage
                        val w by animateDpAsState(
                            if (on) 22.dp else 5.dp,
                            tween((360 * motion).toInt().coerceAtLeast(0), easing = LpEasing.uxTab),
                            label = "dotW",
                        )
                        val dotBg by animateColorAsState(
                            if (on) c.acc else idleDotColor,
                            tween((220 * motion).toInt().coerceAtLeast(0), easing = LpEasing.uxEase),
                            label = "dotBg",
                        )
                        Box(
                            Modifier.size(w, 5.dp).clip(RoundedCornerShape(R.pill))
                                .background(dotBg)
                                .pressable({ manual = true; scope.launch { pager.animateScrollToPage(i) } })
                        )
                    }
                }
            }
            /* 手指一碰就停自动轮播。
               ☠ 判据是 **interactionSource(只有真手势才发)**,不是 `isScrollInProgress` ——
                 后者对 `animateScrollToPage` 也是 true,于是**第一次自动换片就把自己关掉了**,
                 表现是「轮播只走一格然后再也不动」,而且看起来像自动播压根没做。 */
            LaunchedEffect(pager) {
                pager.interactionSource.interactions.collect { manual = true }
            }
            /* ☠ **动画曲线要自己给。** `animateScrollToPage` 默认是 spring,
               大图翻页时那条曲线尾巴很长、还会回弹 —— 用户原话「最垃圾的推拉效果」。
               换成一条 350ms 的 emphasized:推过去,到位,结束。 */
            val push = lpTween<Float>(T.T7, LpEasing.emphasized)
            val lifecycleOwner = androidx.lifecycle.compose.LocalLifecycleOwner.current
            LaunchedEffect(items, manual, push, lifecycleOwner) {
                if (manual) return@LaunchedEffect
                lifecycleOwner.lifecycle.repeatOnLifecycle(Lifecycle.State.RESUMED) {
                    while (true) {
                        kotlinx.coroutines.delay(7000)
                        if (list.firstVisibleItemIndex == 0) {
                            pager.animateScrollToPage(
                                (pager.currentPage + 1) % items.size, animationSpec = push,
                            )
                        }
                    }
                }
            }
        }
    }
}

/** 艺术字的最大占位(dp)。改这两个数就是改 Hero 标题的分量。 */
private const val ART_MAX_W = 290f
private const val ART_MAX_H = 86f

/**
 * 艺术字实际要占的宽高(dp)—— 就是 `Fit` 之后**画出来**的那块。
 *
 * 抽成纯函数是为了能在 JVM 上钉:算错了不报错,只是标题和下面的标签之间
 * 多出一段说不清哪来的空白,而那只有真机上肉眼才看得见。
 * 原图尺寸未知(还没解出来)时按 3:1 给一个中庸值,不返回 0 ——
 * 返回 0 的表现是标题闪一下才出来。
 */
internal fun artLogoSize(imgW: Float, imgH: Float, maxW: Float, maxH: Float): Pair<Float, Float> {
    val ar = if (imgW > 0f && imgH > 0f && imgW.isFinite() && imgH.isFinite()) imgW / imgH else 3f
    val h = minOf(maxH, maxW / ar)
    return Pair(h * ar, h)
}

/**
 * 艺术字标题。
 *
 * ★ TMDB 的片名艺术字在 Emby 里是 `Logo` 图。**不是每部片都有** ——
 *   没有的那些回落成排版字,而不是留一块空白或者一个碎图标。
 * ★ 判据是**图真的解出来了**,不是「地址拼得出来」:地址永远拼得出来,
 *   拼出来的那条 404 才是常态。
 * ★ 按**高度**定尺寸、宽度随原图 —— 按宽度定会把横长的片名压成一条。
 * ☠ 尺寸自己算,不交给 `heightIn`/`widthIn`:那两个只**约束**布局框,
 *   `Fit` 画出来的图比框小的时候,小掉的那部分是**框里的空白**。
 *   宽长条的片名会在下面留出一大片空 —— 用户报的「艺术字和下面的标签离得很远」。
 */
@Composable
private fun ArtTitle(
    logoUrl: String?,
    fallback: String,
    align: Alignment.Horizontal = Alignment.CenterHorizontally,
    maxW: Float = ART_MAX_W,
    maxH: Float = ART_MAX_H,
) {
    val c = Lp.colors
    val ctx = androidx.compose.ui.platform.LocalContext.current
    val density = androidx.compose.ui.platform.LocalDensity.current
    val monoLight = rememberLogoIsMonochromeLight(if (!c.isDark) logoUrl else null)
    val logoReq = remember(logoUrl, maxW, maxH, density) {
        if (logoUrl.isNullOrEmpty()) null
        else with(density) {
            coil3.request.ImageRequest.Builder(ctx)
                .data(logoUrl)
                .size(maxW.dp.roundToPx().coerceAtLeast(1), maxH.dp.roundToPx().coerceAtLeast(1))
                .build()
        }
    }
    val painter = rememberAsyncImagePainter(model = logoReq, filterQuality = FilterQuality.High)
    val st by painter.state.collectAsState()
    val sz = painter.intrinsicSize
    if (st is AsyncImagePainter.State.Success) {
        val (w, h) = artLogoSize(sz.width, sz.height, maxW, maxH)
        androidx.compose.foundation.Image(
            painter, fallback, Modifier.size(w.dp, h.dp), contentScale = ContentScale.Fit,
            colorFilter = if (!c.isDark && monoLight) androidx.compose.ui.graphics.ColorFilter.tint(c.fg) else null,
        )
    } else Text(
        fallback, color = c.fg, fontSize = 29.sp,
        fontWeight = FontWeight.Bold, lineHeight = 33.sp,
        textAlign = if (align == Alignment.Start) TextAlign.Start else TextAlign.Center,
        maxLines = 2, overflow = TextOverflow.Ellipsis,
    )
}

/**
 * 媒体库入口条(照 PC 端:**封面卡,不是一行图标加一行字**)。
 *
 * ☠ **封面严禁裁剪**【用户定 2026-09-06】:各家库的封面比例五花八门(方的、16:9 的、
 *   海报比例的),`Crop` 会把库名的字直接切掉半边。所以是 `Fit` + 一块底色垫底,
 *   宁可两侧留边也不切。
 * ★ 没有封面的库回落成图标 —— 一块灰底比一张碎图好。
 */
/**
 * 插件的一条首页栏目(D303)。
 *
 * `kind=custom` 整块交给插件自己画(轮播、日历、流量这类);
 * `kind=items` 插件只给条目,由壳画成和数据源一样的海报行 —— 主题自动跟随。
 *
 * ★ 拿不到就**整条不画**:插件栏目是锦上添花,不该在首页上留一行空标题,
 *   更不该因为某个插件抽风就把首页弄坏。
 */
@Composable
private fun PluginHomeSection(sec: JsonObject, nav: NavController) {
    val app = LocalApp.current
    val pid = sec.str("plugin_id") ?: return
    val sid = sec.str("id") ?: return
    val title = sec.str("title")?.takeIf { it.isNotEmpty() } ?: sid
    if (sec.str("kind") == "custom") {
        Column(Modifier.fillMaxWidth().padding(top = Sp.x20)) {
            SectionTitle(title)
            xyz.linplayer.app.ui.plugin.PluginSurface(pid, sec.str("block")?.takeIf { it.isNotEmpty() } ?: sid,
                modifier = Modifier.padding(horizontal = Sp.x16))
        }
        return
    }
    var items by remember(pid, sid) { mutableStateOf<List<JsonObject>?>(null) }
    LaunchedEffect(pid, sid) {
        items = runCatching { app.call("plugin.homeItems", args("plugin_id" to pid, "id" to sid)) }
            .getOrNull().arr().mapNotNull { it.obj() }
    }
    val got = items ?: return
    if (got.isEmpty()) return
    val shape = sec.str("shape") ?: "portrait"
    Column(Modifier.fillMaxWidth().padding(top = Sp.x20)) {
        SectionTitle(title)
        LazyRow(
            contentPadding = PaddingValues(horizontal = Sp.x16),
            horizontalArrangement = Arrangement.spacedBy(Sp.x10),
        ) {
            items(got, key = { it.str("id") ?: "" }) { x ->
                SourceCard(x, {
                    // 条目带来源(D282),按它回到对应数据源的详情页
                    nav.navigate(Route.SourceDetail(x.str("source") ?: "", x.str("id") ?: ""))
                }, Modifier.width(if (shape == "landscape") 200.dp else 120.dp), shape = shape)
            }
        }
    }
}

@Composable
private fun ViewsRow(views: List<View>, nav: NavController) {
    val c = Lp.colors
    val app = LocalApp.current
    val coverEpoch by app.viewCoverEpoch.collectAsState()
    val wide = xyz.linplayer.app.ui.components.isTabletLandscape()
    val cardW = if (wide) 196.dp else 164.dp
    val cardH = if (wide) 122.dp else 102.dp
    val shape = RoundedCornerShape(14.dp)
    Column(Modifier.fillMaxWidth()) {
        SectionTitle("媒体库")
        LazyRow(
            Modifier.fillMaxWidth(),
            contentPadding = PaddingValues(horizontal = if (wide) 24.dp else Sp.x16),
            horizontalArrangement = Arrangement.spacedBy(if (wide) 14.dp else Sp.x10),
        ) {
            items(views, key = { it.id }) { v ->
                // 与媒体库总览页 MediaViewCard 保持统一：16:10 满幅封面 + 底部柔暗渐变 + 白色库名
                Box(
                    Modifier.width(cardW).height(cardH)
                        .clip(shape)
                        .background(c.s1)
                        .border(Dim.hairline, c.line, shape)
                        .pressable({ nav.navigate(Route.Library(v.id, v.name)) }),
                ) {
                    Icon(
                        iconFor(v.collectionType), null,
                        Modifier.align(Alignment.Center).size(26.dp), tint = c.fg3,
                    )
                    NetImage(
                        app.viewImageUrl(v, 480, coverEpoch), v.name,
                        Modifier.fillMaxSize(), 14.dp, ContentScale.Crop,
                    )
                    Box(
                        Modifier.fillMaxSize().background(
                            Brush.verticalGradient(
                                0.35f to Color.Transparent,
                                1f to Color.Black.copy(alpha = 0.78f),
                            )
                        )
                    )
                    Text(
                        v.name,
                        Modifier.align(Alignment.BottomStart).padding(horizontal = 10.dp, vertical = 8.dp),
                        color = Color.White,
                        fontSize = 13.5.sp,
                        fontWeight = FontWeight.SemiBold,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
        }
    }
}

private fun iconFor(type: String?) = when (type) {
    "movies" -> LpIcons.file
    "tvshows" -> LpIcons.version
    "boxsets" -> LpIcons.folder
    "music" -> LpIcons.audio
    else -> LpIcons.grid
}

/**
 * 命令参数。
 *
 * ☠ **JsonElement 必须原样透传。** 少了这一支的时候,数组和对象会走 `toString()`
 *   变成一个**字符串** —— 核心层那边 `strList` 只认 JSON 数组,拿到字符串直接当空表。
 *   表现是 `emby.search` 的「包括集」开关点了没反应,而且两边都不报错。
 */


/**
 * 卡片长按菜单。**这份定义是全站唯一的**(UI_MOBILE.md §4.3)——
 * 各页自己拼一套会长出「A 页有『标记已看』B 页没有」这种不一致。
 */
internal fun cardActions(
    app: xyz.linplayer.app.data.AppState,
    scope: kotlinx.coroutines.CoroutineScope,
    item: Item,
): List<CardAction> = listOf(
    CardAction(if (item.played) "标为未看" else "标为已看") {
        scope.launch {
            val next = !item.played
            runCatching {
                app.call("emby.setPlayed", args("item_id" to item.id, "played" to next))
            }.onSuccess {
                app.invalidateItemMeta(item.id)
                app.notifyInvalidate("library")
                app.toast(if (next) "已标为已看" else "已标为未看", xyz.linplayer.app.data.ToastKind.Ok)
            }.onFailure { app.report(it) }
        }
    },
    CardAction("收藏") {
        scope.launch {
            runCatching {
                app.call("emby.setFavorite", args("item_id" to item.id, "fav" to true))
            }.onSuccess {
                app.invalidateItemMeta(item.id)
                app.notifyInvalidate("library")
                app.toast("已加入收藏", xyz.linplayer.app.data.ToastKind.Ok)
            }.onFailure { app.report(it) }
        }
    },
    CardAction("下载") {
        scope.launch {
            runCatching { app.call("download.enqueue", args("item_id" to item.id)) }
                .onSuccess { app.toast("已加入下载队列", xyz.linplayer.app.data.ToastKind.Ok) }
                .onFailure { app.report(it) }
        }
    },
    CardAction("屏蔽这个条目", danger = true) {
        scope.launch {
            runCatching {
                app.call("emby.setBlocked",
                    args("id" to item.id, "name" to item.name, "blocked" to true))
            }.onSuccess {
                app.invalidateItemMeta(item.id)
                app.notifyInvalidate("library")
                app.toast("已屏蔽「${item.name}」", xyz.linplayer.app.data.ToastKind.Ok)
            }.onFailure { app.report(it) }
        }
    },
)
