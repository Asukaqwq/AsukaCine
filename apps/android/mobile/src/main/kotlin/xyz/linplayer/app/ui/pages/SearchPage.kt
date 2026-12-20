package xyz.linplayer.app.ui.pages

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsTopHeight
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.navigation.NavBackStackEntry
import androidx.navigation.NavController
import androidx.navigation.toRoute
import kotlinx.coroutines.FlowPreview
import kotlinx.coroutines.flow.debounce
import kotlinx.coroutines.launch
import xyz.linplayer.app.data.Block
import xyz.linplayer.app.data.Item
import xyz.linplayer.app.data.LocalApp
import xyz.linplayer.app.data.Page
import xyz.linplayer.app.data.arr
import xyz.linplayer.app.data.block
import xyz.linplayer.app.data.obj
import xyz.linplayer.app.data.str
import xyz.linplayer.app.ui.Route
import xyz.linplayer.app.ui.components.Dim3
import xyz.linplayer.app.ui.components.EmptyState
import xyz.linplayer.app.ui.components.ErrorState
import xyz.linplayer.app.ui.components.Hairline
import xyz.linplayer.app.ui.components.LocalTabClearance
import xyz.linplayer.app.ui.components.LpIconButton
import xyz.linplayer.app.ui.components.LpRow
import xyz.linplayer.app.ui.components.MediaCard
import xyz.linplayer.app.ui.components.Panel
import xyz.linplayer.app.ui.components.Skeleton
import xyz.linplayer.app.ui.components.ToneChip
import xyz.linplayer.app.ui.components.pressable
import xyz.linplayer.app.ui.theme.Dim
import xyz.linplayer.app.ui.theme.LpIcons
import xyz.linplayer.app.ui.theme.Lp
import xyz.linplayer.app.ui.theme.LpR as R
import xyz.linplayer.app.ui.theme.Sp

/**
 * 搜索(U1.7)。三个入口共用这一页:首页右上角 / 聚合页顶部 / 库内搜索(带 `viewId`)。
 *
 * 三条开关规则【用户定】:
 * 1. **「包括集」默认关。** 搜「凡人」应该先看到那部剧,不是被 200 集分集淹掉。
 * 2. **「包括集」一拨就重搜;「聚合」一拨不重搜。** 聚合一次打 N 台,来回拨两下就是 2N 个请求;
 *    而「包括集」只多打一次当前服,**不重搜才是坏的**。
 * 3. **库内搜索与聚合互斥。** 有搜索范围时聚合开关**整个不出现**。
 */
@OptIn(FlowPreview::class)
@Composable
fun SearchPage(nav: NavController, entry: NavBackStackEntry) {
    val route = entry.toRoute<Route.Search>()
    val app = LocalApp.current
    val scope = rememberCoroutineScope()
    val focusManager = LocalFocusManager.current
    val keyboard = LocalSoftwareKeyboardController.current
    val ck = "search.${route.viewId ?: "all"}"

    // 通过 PageCache 保留关键词、结果与历史：点进详情页再返回不再清空重搜，也不乱弹键盘
    var q by xyz.linplayer.app.data.keepState("$ck.q") { route.q.orEmpty() }
    LaunchedEffect(route.q) {
        if (!route.q.isNullOrBlank()) q = route.q
    }
    var includeEpisodes by xyz.linplayer.app.data.keepState("$ck.eps") { false }
    // 当前是插件数据源:没有 Emby 会话,只能聚合搜(数据源一起,D258)
    val onSource = app.activeSource.collectAsState().value != null
    var aggregate by xyz.linplayer.app.data.keepState("$ck.agg") { onSource }
    /** 聚合结果,一个来源一行,谁先回来谁先显示(source.aggregateSearch 的 partial)。 */
    var aggRows by xyz.linplayer.app.data.keepState<List<kotlinx.serialization.json.JsonObject>>("$ck.aggRows") { emptyList() }
    var aggRun by xyz.linplayer.app.data.keepState("$ck.aggRun") { 0 }
    var aggBusy by remember { mutableStateOf(false) }
    var result by xyz.linplayer.app.data.keepState<Block<List<Item>>?>("$ck.result") { null }
    var fetchedKey by xyz.linplayer.app.data.keepState<String?>("$ck.fetchedKey") { null }
    var retryTick by remember { mutableStateOf(0) }
    var history by xyz.linplayer.app.data.keepState<List<String>>("search.history") { emptyList() }
    val focus = remember { FocusRequester() }
    val dismissKeyboard: () -> Unit = {
        focusManager.clearFocus()
        keyboard?.hide()
    }

    // 已有搜索词（预填或从详情页返回）不抢焦点弹键盘
    LaunchedEffect(Unit) { if (q.isBlank()) focus.requestFocus() }

    // 防抖 250ms 后打**服务端**搜索。**不许**「拉全部库 → 全量拉条目 → 本地过滤」
    LaunchedEffect(retryTick) {
        snapshotFlow { Triple(q.trim(), includeEpisodes, aggregate) }
            .debounce(250)
            .collect { (text, eps, agg) ->
                if (text.length < 1) { result = null; fetchedKey = null; return@collect }
                if (agg && route.viewId == null) {
                    // 聚合**按按钮/键盘搜索才发**(D258):每停一下就把请求撒给所有来源太重
                    result = null
                } else {
                    val key = "$text|$eps|${route.viewId.orEmpty()}"
                    if (retryTick == 0 && fetchedKey == key && result is Block.Ok) return@collect
                    result = Block.Loading
                    val a = buildMap<String, Any> {
                        put("query", text)
                        put("types", jsonArrayOf(
                            if (eps) listOf("Series", "Movie", "Episode") else listOf("Series", "Movie")))
                        route.viewId?.let { put("parent_id", it) }
                    }
                    val next = when (val r = app.block("emby.search", args(*a.toList().toTypedArray()))) {
                        is Block.Ok -> Block.Ok(Page.from(r.value).items.distinctBy { it.id })
                        is Block.Fail -> r
                        else -> Block.Loading
                    }
                    result = next
                    if (next is Block.Ok) fetchedKey = key
                }
            }
    }

    LaunchedEffect(aggRun) {
        val runId = aggRun
        if (runId == 0 || q.trim().isEmpty()) return@LaunchedEffect
        aggRows = emptyList()
        aggBusy = true
        runCatching {
            app.call("source.aggregateSearch", args("query" to q.trim())) { part ->
                part.obj()?.let { row ->
                    scope.launch {
                        if (aggRun == runId) aggRows = aggRows + row
                    }
                }
            }
        }.onFailure { app.report(it) }
        if (aggRun == runId) aggBusy = false
    }

    val c = Lp.colors
    val screenW = androidx.compose.ui.platform.LocalConfiguration.current.screenWidthDp
    val hPad = if (screenW >= 840) 24.dp else Sp.x16
    val pad = PaddingValues(
        bottom = WindowInsets.navigationBars.asPaddingValues().calculateBottomPadding() +
            LocalTabClearance.current + Sp.x16,
    )

    Column(Modifier.fillMaxSize().background(c.bg).imePadding()) {
        Spacer(Modifier.windowInsetsTopHeight(WindowInsets.statusBars))
        // 与媒体库页同款的 VidHub 一体化圆角搜索顶栏
        Row(
            Modifier.fillMaxWidth().padding(start = Sp.x4, end = hPad, top = Sp.x8, bottom = Sp.x6),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            LpIconButton(LpIcons.back, "返回", onClick = { nav.popBackStack() })
            Row(
                Modifier.weight(1f)
                    .height(42.dp)
                    .clip(RoundedCornerShape(12.dp))
                    .background(c.s1)
                    .border(Dim.hairline, c.line, RoundedCornerShape(12.dp))
                    .padding(horizontal = 12.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Icon(LpIcons.search, null, Modifier.size(18.dp), tint = c.fg3)
                Spacer(Modifier.width(8.dp))
                Box(Modifier.weight(1f), contentAlignment = Alignment.CenterStart) {
                    if (q.isEmpty()) {
                        Text(
                            if (route.viewId != null) "在这个库里搜…" else "搜索电影、剧集、演员…",
                            color = c.fg3,
                            fontSize = 14.sp,
                            maxLines = 1,
                        )
                    }
                    BasicTextField(
                        value = q,
                        onValueChange = { q = it },
                        singleLine = true,
                        textStyle = TextStyle(color = c.fg, fontSize = 14.sp),
                        cursorBrush = SolidColor(c.acc),
                        keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search),
                        keyboardActions = KeyboardActions(
                            onSearch = {
                                dismissKeyboard()
                                val t = q.trim()
                                if (t.isNotEmpty()) {
                                    history = (listOf(t) + history).distinct().take(8)
                                    if (aggregate && route.viewId == null) aggRun++ else retryTick++
                                }
                            },
                        ),
                        modifier = Modifier.fillMaxWidth().focusRequester(focus),
                    )
                }
                if (q.isNotEmpty()) {
                    Box(
                        Modifier.size(28.dp).clip(RoundedCornerShape(R.pill)).pressable({ q = "" }),
                        contentAlignment = Alignment.Center,
                    ) {
                        Icon(LpIcons.close, "清空", Modifier.size(15.dp), tint = c.fg3)
                    }
                }
            }
        }

        Row(
            Modifier.fillMaxWidth()
                .horizontalScroll(rememberScrollState())
                .padding(horizontal = hPad, vertical = Sp.x6),
            horizontalArrangement = Arrangement.spacedBy(Sp.x8),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (!(aggregate && route.viewId == null)) {
                ToneChip("包括分集", includeEpisodes) { includeEpisodes = !includeEpisodes }
            }
            // 库内搜索与聚合互斥:有搜索范围时这个开关**整个不出现**
            if (route.viewId == null && !onSource) {
                ToneChip("跨服聚合", aggregate) { aggregate = !aggregate }
            }
            if (aggregate && route.viewId == null) {
                ToneChip("立即搜索", on = true) {
                    dismissKeyboard()
                    val t = q.trim()
                    if (t.isNotEmpty()) {
                        history = (listOf(t) + history).distinct().take(8)
                        aggRun++
                    }
                }
            }
        }

        /* 插件的搜索快捷动作(D242)。摆在搜索框下面、结果上面 —— 结果列表本身不动。
           一条都没有时整行不画,不在搜索框下面留一条空白。 */
        val actions = xyz.linplayer.app.ui.plugin.rememberSearchActions(q)
        if (actions.isNotEmpty()) Row(
            Modifier.horizontalScroll(rememberScrollState()).padding(horizontal = hPad, vertical = Sp.x2),
            horizontalArrangement = Arrangement.spacedBy(Sp.x8),
        ) {
            actions.forEach { a ->
                ToneChip(a.str("title") ?: "", on = false) {
                    scope.launch { xyz.linplayer.app.ui.plugin.runSearchAction(app, a) }
                }
            }
        }

        val r = result
        when {
            aggregate && route.viewId == null -> LazyColumn(Modifier.fillMaxSize(), contentPadding = pad) {
                if (aggRun == 0) item("hint") {
                    EmptyState("在所有来源里搜", "输好关键词点「立即搜索」：每个来源各占一行，谁先回来谁先显示。", LpIcons.search)
                }
                items(
                    count = aggRows.size,
                    key = { i -> "agg:${aggRows[i].str("server_id") ?: i}:${aggRows[i].str("kind") ?: ""}" },
                    contentType = { i -> aggRows[i].str("kind") ?: "emby" },
                ) { i ->
                    val g = aggRows[i]
                    val name = g.str("server_name") ?: g.str("server_id") ?: ""
                    val sid = g.str("server_id") ?: ""
                    when {
                        g.str("error") != null -> Dim3("$name 没搜成:${g.str("error")}", Modifier.padding(hPad), maxLines = 2)
                        g.str("kind") == "plugin" -> Column(Modifier.padding(vertical = Sp.x8)) {
                            xyz.linplayer.app.ui.components.SectionTitle("$name · ${g["items"].arr().size} 条")
                            val pluginItems = g["items"].arr().mapNotNull { it.obj() }
                            androidx.compose.foundation.lazy.LazyRow(
                                Modifier.fillMaxWidth(),
                                contentPadding = PaddingValues(horizontal = hPad),
                                horizontalArrangement = Arrangement.spacedBy(Sp.x10),
                            ) {
                                items(
                                    count = pluginItems.size,
                                    key = { j -> "${pluginItems[j].str("source") ?: sid}:${pluginItems[j].str("id") ?: j}" },
                                    contentType = { "source_card" },
                                ) { j ->
                                    val srcItem = pluginItems[j]
                                    SourceCard(
                                        srcItem,
                                        { nav.navigate(Route.SourceDetail(srcItem.str("source") ?: sid, srcItem.str("id") ?: "")) },
                                        Modifier.width(108.dp),
                                    )
                                }
                            }
                        }
                        // 跨服结果**不给长按菜单**:收藏 / 标已看是对当前活跃服务器写的；点击非当前服结果先切服再进详情
                        else -> LpRow(
                            name,
                            Item.list(g["emby_items"]),
                            { app.imageUrlForServer(sid, it.id, "Primary", 480) },
                            { picked ->
                                dismissKeyboard()
                                val curServer = app.session.value?.server
                                if (sid.isNotEmpty() && curServer != null && sid.trimEnd('/') != curServer.trimEnd('/')) {
                                    scope.launch {
                                        runCatching {
                                            app.call("account.setActiveServer", args("server_id" to sid))
                                        }.onSuccess {
                                            app.refreshSession()
                                            nav.navigate(Route.Detail(picked.id, picked.type))
                                        }.onFailure { app.report(it) }
                                    }
                                } else {
                                    nav.navigate(Route.Detail(picked.id, picked.type))
                                }
                            },
                            menu = null,
                        )
                    }
                }
                if (aggBusy) item("busy") { Dim3("还有来源在搜…", Modifier.padding(hPad)) }
                else if (aggRun > 0 && aggRows.isEmpty()) item("none") { EmptyState("「${q.trim()}」没搜到东西", "只包括打开了「允许聚合」的来源。") }
            }

            r == null -> if (history.isEmpty()) EmptyState(
                "搜索电影、剧集或演员", "默认搜索当前服务器；开启「跨服聚合」可一次搜全部来源。",
                LpIcons.search,
            ) else HistoryList(history, hPad, onClear = { history = emptyList() }) { q = it }

            r is Block.Loading -> Column(Modifier.padding(hPad)) {
                repeat(3) {
                    Skeleton(Modifier.fillMaxWidth().height(72.dp))
                    Spacer(Modifier.height(Sp.x10))
                }
            }

            r is Block.Fail -> ErrorState(r.message, onRetry = { retryTick++ })

            else -> {
                val items = (r as Block.Ok).value
                if (items.isEmpty()) EmptyState(
                    "「${q.trim()}」没搜到东西",
                    "检查一下有没有打错字，或者换个关键词 —— 有些片源用的是英文原名。",
                ) else {
                    // 分集**单独一栏横版**;剧和影走网格
                    val eps = items.filter { it.isEpisode }
                    val rest = items.filterNot { it.isEpisode }
                    val screenW = androidx.compose.ui.platform.LocalConfiguration.current.screenWidthDp
                    val cols = when {
                        screenW >= 1120 -> 7
                        screenW >= 900 -> 6
                        screenW >= 700 -> 5
                        screenW >= 540 -> 4
                        else -> 3
                    }
                    val gapX = if (screenW >= 840) 14.dp else Sp.x10
                    val rowCount = (rest.size + cols - 1) / cols
                    val onOpenRest: (Item) -> Unit = { picked ->
                        dismissKeyboard()
                        val t = q.trim()
                        if (t.isNotEmpty()) history = (listOf(t) + history).distinct().take(8)
                        nav.navigate(Route.Detail(picked.id, picked.type))
                    }
                    LazyColumn(Modifier.fillMaxSize(), contentPadding = pad) {
                        if (rest.isNotEmpty()) {
                            item("grid_top_sp") { Spacer(Modifier.height(Sp.x6)) }
                            items(
                                count = rowCount,
                                key = { r -> "row_${r}_${rest[r * cols].id}" },
                                contentType = { "grid_row" },
                            ) { r ->
                                Row(
                                    Modifier
                                        .fillMaxWidth()
                                        .padding(
                                            start = hPad,
                                            end = hPad,
                                            bottom = if (r + 1 < rowCount) Sp.x16 else 0.dp,
                                        ),
                                    horizontalArrangement = Arrangement.spacedBy(gapX),
                                ) {
                                    for (cIdx in 0 until cols) {
                                        val i = r * cols + cIdx
                                        if (i < rest.size) {
                                            val it2 = rest[i]
                                            MediaCard(
                                                it2,
                                                app.imageUrl(it2.id, "Primary", 480),
                                                { onOpenRest(it2) },
                                                Modifier.weight(1f),
                                                menu = null,
                                            )
                                        } else {
                                            Spacer(Modifier.weight(1f))
                                        }
                                    }
                                }
                            }
                        }
                        if (eps.isNotEmpty()) item("eps") {
                            LpRow("分集", eps, { app.imageUrl(it.id, "Primary", 330) },
                                {
                                    dismissKeyboard()
                                    val t = q.trim()
                                    if (t.isNotEmpty()) history = (listOf(t) + history).distinct().take(8)
                                    nav.navigate(Route.Detail(it.id, "Episode"))
                                }, thumb = true,
                                menu = { cardActions(app, scope, it) })
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun HistoryList(
    history: List<String>,
    hPad: androidx.compose.ui.unit.Dp,
    onClear: () -> Unit,
    onPick: (String) -> Unit,
) {
    val c = Lp.colors
    Column(Modifier.fillMaxWidth().padding(horizontal = hPad, vertical = Sp.x10)) {
        Row(
            Modifier.fillMaxWidth().padding(start = 4.dp, bottom = Sp.x8),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(
                "最近搜过",
                color = c.fg2,
                fontSize = 13.sp,
                fontWeight = FontWeight.SemiBold,
                modifier = Modifier.weight(1f),
            )
            Text(
                "清空",
                color = c.fg3,
                fontSize = 12.5.sp,
                modifier = Modifier.clip(RoundedCornerShape(R.sm)).pressable(onClear).padding(horizontal = 8.dp, vertical = 4.dp),
            )
        }
        Panel {
            history.forEachIndexed { idx, word ->
                if (idx > 0) Hairline(indent = 44.dp)
                Row(
                    Modifier.fillMaxWidth()
                        .pressable({ onPick(word) })
                        .padding(horizontal = 14.dp, vertical = 13.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Icon(LpIcons.search, null, Modifier.size(16.dp), tint = c.fg3)
                    Spacer(Modifier.width(12.dp))
                    Text(word, color = c.fg, fontSize = 14.sp, maxLines = 1)
                }
            }
        }
    }
}
