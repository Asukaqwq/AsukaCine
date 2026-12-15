package xyz.linplayer.app.ui.pages

import androidx.compose.foundation.background
import androidx.compose.foundation.border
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
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.windowInsetsTopHeight
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.rememberLazyListState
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
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.navigation.NavController
import xyz.linplayer.app.data.Block
import xyz.linplayer.app.data.LocalApp
import xyz.linplayer.app.data.View
import xyz.linplayer.app.data.cachedBlock
import xyz.linplayer.app.data.keepState
import xyz.linplayer.app.ui.Route
import xyz.linplayer.app.ui.components.EmptyState
import xyz.linplayer.app.ui.components.ErrorState
import xyz.linplayer.app.ui.components.Hairline
import xyz.linplayer.app.ui.components.LocalTabClearance
import xyz.linplayer.app.ui.components.LpCell
import xyz.linplayer.app.ui.components.NetImage
import xyz.linplayer.app.ui.components.Panel
import xyz.linplayer.app.ui.components.Skeleton
import xyz.linplayer.app.ui.components.pressable
import xyz.linplayer.app.ui.theme.Dim
import xyz.linplayer.app.ui.theme.Lp
import xyz.linplayer.app.ui.theme.LpIcons
import xyz.linplayer.app.ui.theme.LpR as R
import xyz.linplayer.app.ui.theme.Sp

/**
 * VidHub 风格「媒体库」主 Tab：大标题 + 搜索条 + 2 列媒体库卡片网格 + 发现与工具分组。
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun MediaHubPage(nav: NavController) {
    val app = LocalApp.current
    val c = Lp.colors
    val list = rememberLazyListState()
    val session by app.session.collectAsStateWithLifecycle()
    val activeSource by app.activeSource.collectAsState()
    val curAccVer by app.accountsVersion.collectAsState()

    var views by keepState<Block<List<View>>>("hub.views") {
        app.peekCached("home:views", 600_000L)?.let { Block.Ok(View.list(it)) } ?: Block.Loading
    }
    var fetchedScope by keepState<String?>("hub.scope") { null }
    var seenAccVer by keepState("hub.seenAccVer") { curAccVer }
    var reload by remember { mutableStateOf(0) }
    var refreshing by remember { mutableStateOf(false) }

    LaunchedEffect(curAccVer) {
        if (curAccVer != seenAccVer) {
            seenAccVer = curAccVer
            reload++
        }
    }

    LaunchedEffect(session?.server, session?.userId, activeSource?.id, reload) {
        if (activeSource != null) {
            views = Block.Ok(emptyList())
            refreshing = false
            return@LaunchedEffect
        }
        val scopeKey = "${session?.server.orEmpty()}|${session?.userId.orEmpty()}"
        val force = reload > 0 && refreshing
        if (reload == 0 && views is Block.Ok && fetchedScope == scopeKey) {
            refreshing = false
            return@LaunchedEffect
        }
        if (views !is Block.Ok) views = Block.Loading
        try {
            views = app.cachedBlock(
                "home:views",
                600_000L,
                "emby.views",
                null,
                forceRefresh = force,
            ) { fresh -> views = Block.Ok(View.list(fresh)) }.map { View.list(it) }
            fetchedScope = scopeKey
        } finally {
            refreshing = false
        }
    }

    val screenW = LocalConfiguration.current.screenWidthDp
    val viewCols = when {
        screenW >= 900 -> 4
        screenW >= 600 -> 3
        else -> 2
    }
    val hPad = if (screenW >= 840) 24.dp else Sp.x16
    val cardGap = if (screenW >= 840) 14.dp else 12.dp
    val bottomPad = WindowInsets.navigationBars.asPaddingValues().calculateBottomPadding() +
        LocalTabClearance.current + Sp.x16

    PullToRefreshBox(
        isRefreshing = refreshing,
        onRefresh = { app.bumpViewCoverEpoch(); refreshing = true; reload++ },
        modifier = Modifier.fillMaxSize().background(c.bg),
    ) {
        LazyColumn(
            Modifier.fillMaxSize(),
            state = list,
            contentPadding = PaddingValues(bottom = bottomPad),
        ) {
            item("top-insets") {
                Spacer(Modifier.windowInsetsTopHeight(WindowInsets.statusBars))
            }
            item("header") {
                Column(Modifier.fillMaxWidth().padding(horizontal = hPad, vertical = Sp.x12)) {
                    Text(
                        "媒体库",
                        color = c.fg,
                        fontSize = 28.sp,
                        fontWeight = FontWeight.Bold,
                    )
                    Spacer(Modifier.height(14.dp))
                    // VidHub 风格圆角搜索入口
                    Row(
                        Modifier.fillMaxWidth()
                            .height(44.dp)
                            .clip(RoundedCornerShape(12.dp))
                            .background(c.s1)
                            .border(Dim.hairline, c.line, RoundedCornerShape(12.dp))
                            .pressable(onClick = { nav.navigate(Route.Search()) })
                            .padding(horizontal = 14.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Icon(LpIcons.search, "搜索", Modifier.size(18.dp), tint = c.fg3)
                        Spacer(Modifier.width(10.dp))
                        Text("搜索电影、剧集、演员…", color = c.fg3, fontSize = 14.sp)
                    }
                }
            }

            item("views-title") {
                Text(
                    "我的媒体库",
                    Modifier.padding(start = hPad + 4.dp, end = hPad, top = Sp.x12, bottom = Sp.x10),
                    color = c.fg2,
                    fontSize = 13.sp,
                    fontWeight = FontWeight.SemiBold,
                )
            }

            item("views-grid") {
                when (val v = views) {
                    is Block.Loading -> {
                        Row(
                            Modifier.fillMaxWidth().padding(horizontal = hPad),
                            horizontalArrangement = Arrangement.spacedBy(cardGap),
                        ) {
                            repeat(viewCols) {
                                Skeleton(Modifier.weight(1f).aspectRatio(16f / 10f), R.md)
                            }
                        }
                    }
                    is Block.Ok -> {
                        if (activeSource != null) {
                            EmptyState("当前使用插件数据源", "切回 Emby 服务器后这里会展示对应媒体库，或直接点上方搜索跨源查找。")
                        } else if (v.value.isEmpty()) {
                            EmptyState("暂无媒体库", "请确认当前 Emby 服务器已配置媒体库")
                        } else {
                            Column(
                                Modifier.fillMaxWidth().padding(horizontal = hPad),
                                verticalArrangement = Arrangement.spacedBy(cardGap),
                            ) {
                                v.value.chunked(viewCols).forEach { row ->
                                    Row(
                                        Modifier.fillMaxWidth(),
                                        horizontalArrangement = Arrangement.spacedBy(cardGap),
                                    ) {
                                        row.forEach { view ->
                                            MediaViewCard(view, Modifier.weight(1f)) {
                                                nav.navigate(Route.Library(view.id, view.name))
                                            }
                                        }
                                        repeat(viewCols - row.size) { Spacer(Modifier.weight(1f)) }
                                    }
                                }
                            }
                        }
                    }
                    is Block.Fail -> ErrorState(
                        v.message,
                        onRetry = {
                            views = Block.Loading
                            refreshing = true
                            reload++
                        },
                    )
                }
            }

            item("tools-title") {
                Text(
                    "发现与工具",
                    Modifier.padding(start = hPad + 4.dp, end = hPad, top = 24.dp, bottom = Sp.x10),
                    color = c.fg2,
                    fontSize = 13.sp,
                    fontWeight = FontWeight.SemiBold,
                )
            }

            item("tools-panel") {
                Panel(Modifier.padding(horizontal = hPad)) {
                    LpCell("排行榜", icon = LpIcons.trophy, iconBg = Color(0xFFFF9F0A)) {
                        nav.navigate(Route.Ranking)
                    }
                    Hairline(indent = 60.dp)
                    LpCell("观看历史", icon = LpIcons.list, iconBg = Color(0xFF32ADE6)) {
                        nav.navigate(Route.History)
                    }
                    Hairline(indent = 60.dp)
                    LpCell("离线下载", icon = LpIcons.download, iconBg = Color(0xFF30D158)) {
                        nav.navigate(Route.Downloads)
                    }
                    Hairline(indent = 60.dp)
                    LpCell("聚合视界", icon = LpIcons.globe, iconBg = Color(0xFFAF52DE)) {
                        nav.navigate(Route.Aggregate)
                    }
                    Hairline(indent = 60.dp)
                    LpCell("文件浏览", icon = LpIcons.folder, iconBg = Color(0xFFFF6B35)) {
                        nav.navigate(Route.Browse)
                    }
                }
            }
        }
    }
}

@Composable
private fun MediaViewCard(view: View, m: Modifier = Modifier, onClick: () -> Unit) {
    val app = LocalApp.current
    val coverEpoch by app.viewCoverEpoch.collectAsState()
    val c = Lp.colors
    val shape = RoundedCornerShape(14.dp)
    Box(
        m.aspectRatio(16f / 10f)
            .clip(shape)
            .background(c.s1)
            .border(Dim.hairline, c.line, shape)
            .pressable(onClick),
    ) {
        NetImage(app.viewImageUrl(view, 720, coverEpoch), view.name, Modifier.fillMaxSize(), corner = 14.dp)
        Box(
            Modifier.fillMaxSize().background(
                Brush.verticalGradient(
                    0.35f to Color.Transparent,
                    1f to Color.Black.copy(alpha = 0.78f),
                )
            )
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
