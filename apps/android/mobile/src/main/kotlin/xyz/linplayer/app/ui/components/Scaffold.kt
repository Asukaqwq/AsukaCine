package xyz.linplayer.app.ui.components

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.asPaddingValues
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsTopHeight
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import xyz.linplayer.app.ui.theme.Dim
import xyz.linplayer.app.ui.theme.LpEasing
import xyz.linplayer.app.ui.theme.LpIcons
import xyz.linplayer.app.ui.theme.LpSpring
import xyz.linplayer.app.ui.theme.Lp
import xyz.linplayer.app.ui.theme.LpR as R
import xyz.linplayer.app.ui.theme.Sp
import xyz.linplayer.app.ui.theme.T

/**
 * 底栏占掉的高度。**内容从底栏下面穿过去**,所以每个列表都要按它留白。
 *
 * ★ 挂在 CompositionLocal 上而不是让每页自己判:漏一页的表现是
 *   「最后一张卡被底栏压住一半」—— 那种 bug 只有滚到底才看得见。
 */
val LocalTabClearance = compositionLocalOf { 0.dp }

/** 平板/大屏断点：宽度 >= 600dp 视为平板。 */
@Composable
fun isTablet(): Boolean =
    androidx.compose.ui.platform.LocalConfiguration.current.screenWidthDp >= 600

/** 平板横屏断点：宽度 >= 720dp 且宽大于高，启用左侧导航栏、影院左对齐 Hero 与设置双栏。 */
@Composable
fun isTabletLandscape(): Boolean {
    val cfg = androidx.compose.ui.platform.LocalConfiguration.current
    return cfg.screenWidthDp >= 720 && cfg.screenWidthDp > cfg.screenHeightDp
}

/**
 * 每一页的外壳。
 *
 * ★ **topbar 随滚动实体化**:一上来不画线,滚了才出底 —— 一上来就画会把首屏切一刀。
 * ★ 安全区:内容画到底,只给列表的 contentPadding 加导航条 + 底栏高度 ——
 *   整体 `safeDrawing` 会让内容在导航条上方戛然而止。
 */
@Composable
fun LpScaffold(
    title: String? = null,
    m: Modifier = Modifier,
    subtitle: String? = null,
    onBack: (() -> Unit)? = null,
    scrolled: Boolean = false,
    actions: @Composable () -> Unit = {},
    bottomBar: @Composable () -> Unit = {},
    content: @Composable (PaddingValues) -> Unit,
) {
    val c = Lp.colors
    Box(m.fillMaxSize().background(xyz.linplayer.app.ui.plugin.pageBg(c.bg))) {
        Column(Modifier.fillMaxSize()) {
            // ★ 没有标题**不等于没有 topbar**:首页就是「无标题但右上角有入口」。
            LpTopBar(title, subtitle, onBack, scrolled, actions)
            Box(Modifier.weight(1f)) { content(contentInsets()) }
            bottomBar()
        }
    }
}

/**
 * 沉浸外壳(草稿 01/02/03/04):**内容从 y=0 开始**,顶栏浮在图上。
 *
 * ☠ 这是「把状态栏那块黑顶飞」的做法【用户定 2026-09-06】。
 *   用 [LpScaffold] 的话状态栏是一条 `Spacer` 占位 —— 图只能从它下面开始,
 *   于是屏幕顶上永远留着一条纯色带,那就是用户说的「方寸感、边界感」。
 *   这里改成 `Box` 叠层:图铺满,顶栏连同状态栏高度一起浮在上面。
 */
@Composable
fun LpImmersive(
    m: Modifier = Modifier,
    topScrim: Boolean = true,
    bar: @Composable RowScope.() -> Unit = {},
    content: @Composable (PaddingValues) -> Unit,
) {
    val c = Lp.colors
    val scrimMod = if (topScrim) {
        val topColor = if (c.isDark) Color.Black.copy(alpha = .16f) else c.bg.copy(alpha = .42f)
        val midColor = if (c.isDark) Color.Black.copy(alpha = .04f) else c.bg.copy(alpha = .10f)
        Modifier.background(
            Brush.verticalGradient(
                0f to topColor,
                0.70f to midColor,
                1f to Color.Transparent,
            )
        )
    } else Modifier
    Box(m.fillMaxSize().background(xyz.linplayer.app.ui.plugin.pageBg(c.bg))) {
        content(contentInsets())
        Column(Modifier.fillMaxWidth().then(scrimMod)) {
            Spacer(Modifier.windowInsetsTopHeight(WindowInsets.statusBars))
            Row(
                Modifier.fillMaxWidth().height(Dim.topBar).padding(horizontal = Sp.x16),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(Sp.x8),
            ) { bar() }
        }
    }
}

/** 内容区该留的白:系统导航条 + 底栏。 */
@Composable
private fun contentInsets(): PaddingValues = PaddingValues(
    bottom = WindowInsets.navigationBars.asPaddingValues().calculateBottomPadding() +
        LocalTabClearance.current + Sp.x12
)

@Composable
fun LpTopBar(
    title: String?,
    subtitle: String? = null,
    onBack: (() -> Unit)? = null,
    scrolled: Boolean = false,
    actions: @Composable () -> Unit = {},
) {
    val c = Lp.colors
    val bg by animateColorAsState(
        if (scrolled) c.bg else Color.Transparent,
        androidx.compose.animation.core.tween(T.T4, easing = LpEasing.standard),
        label = "tbBg",
    )
    Column(Modifier.fillMaxWidth().background(bg)) {
        Spacer(Modifier.windowInsetsTopHeight(WindowInsets.statusBars))
        Row(
            Modifier.fillMaxWidth().height(Dim.topBar).padding(horizontal = Sp.x4),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (onBack != null) {
                LpIconButton(LpIcons.back, "返回", onClick = onBack)
            } else {
                Spacer(Modifier.width(Sp.x12))
            }
            Column(Modifier.weight(1f)) {
                if (title != null) Text(
                    title, color = c.fg, fontSize = 18.sp, fontWeight = FontWeight.Bold,
                    maxLines = 1, overflow = TextOverflow.Ellipsis,
                )
                if (subtitle != null) Text(
                    subtitle, color = c.fg3, fontSize = 12.sp, maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
            }
            actions()
        }
        if (scrolled) Box(
            Modifier.fillMaxWidth().height(Dim.hairline).background(c.line)
        )
    }
}

/** 滚了没有。**只看「有没有滚出第一项的顶」**,不看具体偏移 —— 每帧读偏移会每帧重组。 */
@Composable
fun rememberScrolled(state: LazyListState): Boolean {
    val v by remember(state) {
        derivedStateOf { state.firstVisibleItemIndex > 0 || state.firstVisibleItemScrollOffset > 4 }
    }
    return v
}

@Composable
fun rememberScrolled(state: androidx.compose.foundation.lazy.grid.LazyGridState): Boolean {
    val v by remember(state) {
        derivedStateOf { state.firstVisibleItemIndex > 0 || state.firstVisibleItemScrollOffset > 4 }
    }
    return v
}

/**
 * VidHub 悬浮磨砂胶囊 4 栏底栏：首页 / 媒体库 / 收藏 / 设置。
 * 悬浮于内容上方同一视觉层级：封面主色沉浸页下采用柔和烟灰磨砂玻璃，常规浅色页切为通透白玻璃。
 */
@Composable
fun LpTabBar(current: Int, coverTonedSurface: Boolean = false, onPick: (Int) -> Unit) {
    val c = Lp.colors
    val useLightInk = c.isDark
    val navBottom = WindowInsets.navigationBars.asPaddingValues().calculateBottomPadding()
    val dockShape = RoundedCornerShape(28.dp)
    val dockBg = if (c.isDark) Color(0xDC1C1E24) else Color(0xECFFFFFF)
    val dockBorder = if (useLightInk) Color.White.copy(alpha = 0.16f) else c.line

    Box(
        Modifier
            .fillMaxWidth()
            .padding(start = 18.dp, end = 18.dp, bottom = navBottom + 8.dp),
        contentAlignment = Alignment.Center,
    ) {
        Row(
            Modifier
                .widthIn(max = 460.dp)
                .fillMaxWidth()
                .height(54.dp)
                .clip(dockShape)
                .background(dockBg)
                .border(0.6.dp, dockBorder, dockShape)
                .padding(horizontal = 6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Tab("首页", if (current == 0) LpIcons.homeOn else LpIcons.home, current == 0,
                useLightInk, Modifier.weight(1f), badge("home")) { onPick(0) }
            Tab("媒体库", LpIcons.grid, current == 1,
                useLightInk, Modifier.weight(1f), badge("library")) { onPick(1) }
            Tab("收藏", if (current == 2) LpIcons.heartOn else LpIcons.heart, current == 2,
                useLightInk, Modifier.weight(1f), badge("favorites")) { onPick(2) }
            Tab("设置", LpIcons.settings, current == 3,
                useLightInk, Modifier.weight(1f), badge("settings")) { onPick(3) }
        }
    }
}

/**
 * 平板横屏左侧悬浮影院导航栏（对标 iPad VidHub / Apple TV 侧边栏）：
 * 释放底部纵向视野，图标+短标签纵向居中排布，支持首页封面深色沉浸与常规主题自动切换。
 */
@Composable
fun LpSideRail(current: Int, coverTonedSurface: Boolean = false, onPick: (Int) -> Unit) {
    val c = Lp.colors
    val useLightInk = c.isDark
    val railBg = if (c.isDark) Color(0xFF14161C) else c.s1
    val dividerColor = if (useLightInk) Color.White.copy(alpha = 0.10f) else c.line
    val topPad = WindowInsets.statusBars.asPaddingValues().calculateTopPadding()
    val botPad = WindowInsets.navigationBars.asPaddingValues().calculateBottomPadding()

    Row(Modifier.fillMaxHeight().background(railBg)) {
        Column(
            Modifier
                .width(76.dp)
                .fillMaxHeight()
                .padding(top = topPad + 16.dp, bottom = botPad + 16.dp, start = 8.dp, end = 8.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(10.dp, Alignment.CenterVertically),
        ) {
            RailTab("首页", if (current == 0) LpIcons.homeOn else LpIcons.home, current == 0,
                useLightInk, badge("home")) { onPick(0) }
            RailTab("媒体库", LpIcons.grid, current == 1,
                useLightInk, badge("library")) { onPick(1) }
            RailTab("收藏", if (current == 2) LpIcons.heartOn else LpIcons.heart, current == 2,
                useLightInk, badge("favorites")) { onPick(2) }
            RailTab("设置", LpIcons.settings, current == 3,
                useLightInk, badge("settings")) { onPick(3) }
        }
        Box(Modifier.width(Dim.hairline).fillMaxHeight().background(dividerColor))
    }
}

@Composable
private fun RailTab(
    label: String,
    icon: androidx.compose.ui.graphics.vector.ImageVector,
    on: Boolean,
    useDark: Boolean,
    badge: String? = null,
    onClick: () -> Unit,
) {
    val c = Lp.colors
    val activeTint = if (useDark) Color.White else c.acc
    val inactiveTint = if (useDark) Color.White.copy(alpha = 0.56f) else c.fg3
    val pillBg = if (useDark) Color.White.copy(alpha = 0.14f) else c.accDim
    val z = animateFloatAsState(if (on) 1f else 0f, LpSpring.bouncy(), label = "railTabOn")
    val shape = RoundedCornerShape(14.dp)
    Box(
        Modifier
            .fillMaxWidth()
            .height(58.dp)
            .clip(shape)
            .background(if (on) pillBg else Color.Transparent)
            .pressable(onClick),
        contentAlignment = Alignment.Center,
    ) {
        Column(
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.Center,
        ) {
            Box(contentAlignment = Alignment.Center) {
                Icon(
                    icon, label,
                    Modifier.size(21.dp).graphicsLayer { val s = 1f + z.value * .06f; scaleX = s; scaleY = s },
                    tint = if (on) activeTint else inactiveTint,
                )
                if (badge != null) Text(
                    badge, color = Color.White, fontSize = 9.5.sp,
                    modifier = Modifier.align(Alignment.TopEnd).offset(x = 12.dp, y = (-7).dp)
                        .clip(RoundedCornerShape(R.pill)).background(c.bad)
                        .padding(horizontal = 5.dp, vertical = 1.dp),
                )
            }
            Spacer(Modifier.height(3.dp))
            Text(
                label,
                color = if (on) activeTint else inactiveTint,
                fontSize = 10.5.sp,
                fontWeight = if (on) FontWeight.SemiBold else FontWeight.Normal,
                maxLines = 1,
            )
        }
    }
}

/**
 * 一个 Tab。选中态是**一颗柔光胶囊从图标底下长出来** + 图标轻弹。
 * ★ 弹簧用 bouncy:全站只有两处配得上它,Tab 切换是其中一处 —— 它是手指刚碰过的地方。
 */
@Composable
private fun Tab(
    label: String,
    icon: androidx.compose.ui.graphics.vector.ImageVector,
    on: Boolean,
    useDark: Boolean,
    m: Modifier,
    badge: String? = null,
    onClick: () -> Unit,
) {
    val c = Lp.colors
    val activeTint = if (useDark) Color.White else c.acc
    val inactiveTint = if (useDark) Color.White.copy(alpha = 0.56f) else c.fg3
    val pillBg = if (useDark) Color.White.copy(alpha = 0.15f) else c.accDim
    val z = animateFloatAsState(if (on) 1f else 0f, LpSpring.bouncy(), label = "tabOn")
    Column(
        m.fillMaxSize().pressable(onClick),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center,
    ) {
        Box(contentAlignment = Alignment.Center) {
            Box(
                Modifier.graphicsLayer { val v = z.value; scaleX = v; alpha = v }
                    .size(42.dp, 24.dp).clip(RoundedCornerShape(R.pill)).background(pillBg)
            )
            Icon(
                icon, label,
                Modifier.size(19.dp).graphicsLayer { val s = 1f + z.value * .06f; scaleX = s; scaleY = s },
                tint = if (on) activeTint else inactiveTint,
            )
            if (badge != null) Text(
                badge, color = Color.White, fontSize = 9.5.sp,
                modifier = Modifier.align(Alignment.TopEnd).offset(x = 13.dp, y = (-7).dp)
                    .clip(RoundedCornerShape(R.pill)).background(c.bad)
                    .padding(horizontal = 5.dp, vertical = 1.dp),
            )
        }
        Spacer(Modifier.height(1.dp))
        Text(
            label,
            color = if (on) activeTint else inactiveTint,
            fontSize = 10.sp,
            fontWeight = if (on) FontWeight.SemiBold else FontWeight.Normal,
            maxLines = 1,
        )
    }
}

/** 插件挂在这个入口上的角标(D158);没有就是 null。 */
private fun badge(target: String) = xyz.linplayer.app.plugin.PluginNav.badges[target]

/** 让页面能拿到底栏高度做自己的留白(网格 / 自绘列表)。 */
@Composable
fun tabClearance(): Dp = LocalTabClearance.current
