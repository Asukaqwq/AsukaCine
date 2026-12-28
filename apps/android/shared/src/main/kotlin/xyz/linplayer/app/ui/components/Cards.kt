package xyz.linplayer.app.ui.components

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import coil3.compose.AsyncImagePainter
import coil3.compose.rememberAsyncImagePainter
import coil3.compose.rememberConstraintsSizeResolver
import coil3.request.ImageRequest
import xyz.linplayer.app.data.Item
import xyz.linplayer.app.ui.theme.LpEasing
import xyz.linplayer.app.ui.theme.LpIcons
import xyz.linplayer.app.ui.theme.Lp
import xyz.linplayer.app.ui.theme.LpR as R
import xyz.linplayer.app.ui.theme.Sp
import xyz.linplayer.app.ui.theme.T

/**
 * 网络图。
 *
 * ☠ **必须看 `painter.state`。** 只画 `AsyncImage` 不看 state 的话,骨架要么永不消失
 * 要么永不出现 —— 那正是历史故障「封面隐身」在 Compose 上的等价漏法
 * (旧栈是手抄卡片时漏了「解码完成 → 加就绪标记」这一步)。
 */
@Composable
fun NetImage(
    url: String?,
    desc: String?,
    m: Modifier = Modifier,
    corner: androidx.compose.ui.unit.Dp = R.md,
    scale: ContentScale = ContentScale.Crop,
    alignment: Alignment = Alignment.Center,
) {
    if (url.isNullOrEmpty()) {
        Box(m.clip(RoundedCornerShape(corner)).background(Lp.colors.s3))
        if (xyz.linplayer.shared.BuildConfig.DEBUG) {
            android.util.Log.w("LinPlayer", "图片地址为空(数据通道没就绪?)desc=$desc")
        }
        return
    }
    val ctx = LocalContext.current
    // 使用 Coil 3 原生 ConstraintsSizeResolver 替代 BoxWithConstraints（移除 SubcomposeLayout 开销），
    // 按容器实际物理像素尺寸 1:1 精确解码 + FilterQuality.High 抗锯齿。
    val sizeResolver = rememberConstraintsSizeResolver()
    val req = remember(url, sizeResolver) {
        ImageRequest.Builder(ctx)
            .data(url)
            .size(sizeResolver)
            .precision(coil3.size.Precision.EXACT)
            .build()
    }
    val painter = rememberAsyncImagePainter(model = req, filterQuality = FilterQuality.High)
    val state by painter.state.collectAsState()
    val successState = state as? AsyncImagePainter.State.Success
    val ready = successState != null
    val fromMemCache = successState?.result?.dataSource == coil3.decode.DataSource.MEMORY_CACHE
    val animAlpha = animateFloatAsState(
        if (ready) 1f else 0f,
        if (fromMemCache) androidx.compose.animation.core.snap()
        else androidx.compose.animation.core.tween(T.T5, easing = LpEasing.standard),
        label = "imgIn",
    )
    Box(m.clip(RoundedCornerShape(corner)).then(sizeResolver)) {
        when (state) {
            is AsyncImagePainter.State.Empty, is AsyncImagePainter.State.Loading ->
                Skeleton(Modifier.fillMaxSize(), corner)
            is AsyncImagePainter.State.Error ->
                Box(Modifier.fillMaxSize().background(Lp.colors.s3))
            is AsyncImagePainter.State.Success -> Unit
        }
        if (xyz.linplayer.shared.BuildConfig.DEBUG) {
            val st = state
            if (st is AsyncImagePainter.State.Error) android.util.Log.w(
                "LinPlayer", "图片加载失败 $url", st.result.throwable)
        }
        androidx.compose.foundation.Image(
            painter = painter, contentDescription = desc, contentScale = scale,
            alignment = alignment,
            modifier = Modifier.fillMaxSize().graphicsLayer {
                this.alpha = if (fromMemCache) 1f else animAlpha.value
            },
        )
    }
}

/**
 * 海报卡 / 横版卡(UI_MOBILE.md §4.3)。
 *
 * 一张卡最多同时表达五件事:封面 / 角标 / 观看进度 / 标题 / 副标题。
 * ★ **画质标签(4K/DV)整个去掉**【用户定 2026-07-28】——「没人会为了参数去看一部烂片」。
 */
@Composable
fun MediaCard(
    item: Item,
    imageUrl: String?,
    onOpen: () -> Unit,
    m: Modifier = Modifier,
    thumb: Boolean = false,
    /** 长按菜单项。**null = 这一处不给长按菜单**(跨服结果就是这样,理由见 §7.5)。 */
    menu: List<CardAction>? = null,
    /** 惰性长按菜单提供器：仅在真正长按弹出时构造动作列表，避免列表滚动期为每张卡分配动作列表与闭包。 */
    menuProvider: (() -> List<CardAction>)? = null,
    showCaption: Boolean = true,
    /** 长按交给调用方(插件的 `onLongPress`)。[menu]/[menuProvider] 在时以菜单为准:同一块区域只能有一个长按。 */
    onLongPress: (() -> Unit)? = null,
) {
    val c = Lp.colors
    val haptic = LocalHapticFeedback.current
    var menuOpen by remember { mutableStateOf(false) }
    val hasMenu = menuProvider != null || menu != null
    val width = if (thumb) ThumbW else PosterW

    // 整卡读成一条:TalkBack 逐个念「图片」「标题」「年份」是噪音
    Column(m.width(width).semantics(mergeDescendants = true) { }) {
        Box {
            Box(
                Modifier.fillMaxWidth().aspectRatio(if (thumb) 16f / 9f else 2f / 3f)
                    .combinedClickable(
                        onClick = onOpen,
                        onLongClick = when {
                            hasMenu -> {
                                { haptic.performHapticFeedback(HapticFeedbackType.LongPress); menuOpen = true }
                            }
                            onLongPress != null -> {
                                { haptic.performHapticFeedback(HapticFeedbackType.LongPress); onLongPress() }
                            }
                            else -> null
                        },
                    )
            ) {
                NetImage(imageUrl, item.name, Modifier.fillMaxSize())

                // 右上角仅留剧集未看集数或已看对勾；评分统一落至底部右下角，避免遮挡海报顶部画面
                Badge(item, Modifier.align(Alignment.TopEnd).padding(Sp.x6))

                // 继续观看 16:9 剧照卡：居中半透明播放钮 + 左下角码率胶囊 + 右下角精确时间 + 细白进度条
                if (thumb && item.progress > 0f) {
                    Box(
                        Modifier.fillMaxSize().background(
                            androidx.compose.ui.graphics.Brush.verticalGradient(
                                0.35f to Color.Transparent,
                                1.00f to Color.Black.copy(alpha = 0.74f),
                            )
                        )
                    )
                    Box(
                        Modifier.align(Alignment.Center)
                            .size(38.dp)
                            .clip(RoundedCornerShape(19.dp))
                            .background(Color.Black.copy(alpha = 0.44f))
                            .border(1.5.dp, Color.White.copy(alpha = 0.88f), RoundedCornerShape(19.dp)),
                        contentAlignment = Alignment.Center,
                    ) {
                        Icon(LpIcons.play, null, Modifier.size(19.dp), tint = Color.White)
                    }
                    item.bitrateLabel?.let { br ->
                        Box(
                            Modifier.align(Alignment.BottomStart)
                                .padding(start = 8.dp, bottom = 13.dp)
                                .height(16.dp)
                                .clip(RoundedCornerShape(R.pill))
                                .background(Color(0xB8101218))
                                .padding(horizontal = 5.5.dp),
                            contentAlignment = Alignment.Center,
                        ) {
                            Text(
                                br,
                                color = Color.White,
                                style = PosterPillTextStyle,
                                fontWeight = FontWeight.SemiBold,
                                maxLines = 1,
                            )
                        }
                    }
                    if (item.runtimeSecs > 0.0) {
                        Text(
                            "${fmtClock(item.resumeSecs)} / ${fmtClock(item.runtimeSecs)}",
                            Modifier.align(Alignment.BottomEnd)
                                .padding(end = 8.dp, bottom = 13.dp),
                            color = Color.White.copy(alpha = 0.92f),
                            fontSize = 10.sp,
                            lineHeight = 12.sp,
                            fontWeight = FontWeight.Medium,
                            maxLines = 1,
                        )
                    }
                    Box(
                        Modifier.align(Alignment.BottomStart)
                            .fillMaxWidth()
                            .padding(horizontal = 8.dp, vertical = 7.dp)
                            .height(3.dp)
                            .clip(RoundedCornerShape(R.pill))
                            .background(Color.White.copy(alpha = 0.28f))
                    ) {
                        Box(
                            Modifier.fillMaxWidth(item.progress)
                                .fillMaxSize()
                                .clip(RoundedCornerShape(R.pill))
                                .background(Color.White)
                        )
                    }
                } else {
                    // 底部扁平细长对称双胶囊：显式限定 16dp 高度与紧凑 lineHeight，避免继承 M3 24sp 行高变臃肿
                    val br = item.bitrateLabel
                    val ratingText = item.rating?.takeIf { it > 0.0 }?.let { String.format("%.1f", it) }
                    if (br != null || ratingText != null) {
                        Row(
                            Modifier.align(Alignment.BottomCenter)
                                .fillMaxWidth()
                                .padding(
                                    start = 5.dp,
                                    end = 5.dp,
                                    bottom = if (item.progress > 0f) 11.dp else 5.dp,
                                ),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(4.dp),
                        ) {
                            Box(Modifier.weight(1f), contentAlignment = Alignment.CenterStart) {
                                if (br != null) {
                                    Box(
                                        Modifier.height(16.dp)
                                            .clip(RoundedCornerShape(R.pill))
                                            .background(Color(0xB8101218))
                                            .padding(horizontal = 5.dp),
                                        contentAlignment = Alignment.Center,
                                    ) {
                                        Text(
                                            br,
                                            color = Color.White,
                                            style = PosterPillTextStyle,
                                            fontWeight = FontWeight.SemiBold,
                                            maxLines = 1,
                                            softWrap = false,
                                            overflow = TextOverflow.Ellipsis,
                                        )
                                    }
                                }
                            }
                            if (ratingText != null) {
                                Row(
                                    Modifier.height(16.dp)
                                        .clip(RoundedCornerShape(R.pill))
                                        .background(Color(0xB8101218))
                                        .padding(horizontal = 5.dp),
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(2.dp),
                                ) {
                                    Icon(
                                        LpIcons.starOn,
                                        null,
                                        Modifier.size(9.dp),
                                        tint = Color(0xFFF7C02B),
                                    )
                                    Text(
                                        ratingText,
                                        color = Color.White,
                                        style = PosterPillTextStyle,
                                        fontWeight = FontWeight.Bold,
                                        maxLines = 1,
                                        softWrap = false,
                                    )
                                }
                            }
                        }
                    }
                    if (item.progress > 0f) {
                        Box(
                            Modifier.align(Alignment.BottomStart)
                                .fillMaxWidth()
                                .padding(horizontal = Sp.x6, vertical = Sp.x6)
                                .height(3.5.dp)
                                .clip(RoundedCornerShape(R.pill))
                                .background(Color.Black.copy(alpha = 0.45f))
                        ) {
                            Box(
                                Modifier.fillMaxWidth(item.progress)
                                    .fillMaxSize()
                                    .clip(RoundedCornerShape(R.pill))
                                    .background(c.acc)
                            )
                        }
                    }
                }
            }
            if (hasMenu && menuOpen) {
                val actions = menuProvider?.invoke() ?: menu.orEmpty()
                CardMenu(true, { menuOpen = false }, actions)
            }
        }
        if (showCaption) {
            Spacer(Modifier.height(Sp.x6))
            // 一行 + 省略号:片名长短差别极大,不收会把行高撑成两三行,整条轨道高度乱跳
            Text(item.cardTitle, color = c.fg, fontSize = 13.sp, lineHeight = CapTitleLh,
                maxLines = 1, overflow = TextOverflow.Ellipsis, fontWeight = FontWeight.Medium)
            item.cardSub?.let {
                Text(it, color = c.fg3, fontSize = 11.sp, lineHeight = CapSubLh, maxLines = 1,
                    modifier = Modifier.padding(top = 1.dp))
            }
        }
    }
}

@Composable
private fun Badge(item: Item, m: Modifier) {
    val c = Lp.colors
    when {
        item.isSeries && item.unplayed > 0 -> Box(
            m.clip(RoundedCornerShape(R.pill)).background(Color(0xFF2C7BE5)).padding(horizontal = 6.dp, vertical = 1.dp),
        ) { Text(item.unplayed.toString(), color = Color.White, fontSize = 10.sp) }

        item.played -> Box(
            m.size(18.dp).clip(RoundedCornerShape(R.pill)).background(c.ok),
            contentAlignment = Alignment.Center,
        ) { Icon(LpIcons.check, "已看完", Modifier.size(11.dp), tint = Color(0xFF062418)) }
    }
}

/** 长按菜单一项。**这份定义是全站唯一的** —— 各页自己拼一套会长出不一致。 */
data class CardAction(val label: String, val danger: Boolean = false, val onClick: () -> Unit)

@Composable
private fun CardMenu(open: Boolean, onDismiss: () -> Unit, actions: List<CardAction>) {
    LpMenu(open, onDismiss) {
        actions.forEach { a ->
            LpMenuItem(a.label, { onDismiss(); a.onClick() }, danger = a.danger)
        }
    }
}


/*
 * 卡片文字区的高度。
 *
 * ☠ **必须按 sp 算出来,不能写死 dp。** 轨道高度是常量(LazyRow 嵌在 LazyColumn 里
 *   不给定高会每次测量重排整列),而卡下面两行字是 sp —— 系统字号调到 1.2 倍以上时,
 *   写死的 dp 就把副标题裁掉半行:「继续观看」里的 SxEy、库里的年份只剩上半截。
 *   这不是审美问题,是**两把不同的尺**被硬凑在一起。
 */
private val CapTitleLh = 17.sp
private val CapSubLh = 14.sp

@Composable
private fun captionHeight(): Dp = with(LocalDensity.current) {
    Sp.x6 + CapTitleLh.toDp() + 1.dp + CapSubLh.toDp() + 2.dp
}

/** 一条轨道该多高 = 封面 + 文字区。**两处轨道(真卡 / 骨架)共用它**,否则骨架和真卡不等高。 */
@Composable
fun rowHeight(thumb: Boolean): Dp =
    (if (thumb) ThumbW * 9 / 16 else PosterW * 3 / 2) + captionHeight()

private val PosterW = 104.dp
private val ThumbW = 228.dp

/**
 * 横滑轨道。
 *
 * ☠ **高度必须是常量。** `LazyRow` 嵌在 `LazyColumn` 里而不给固定高度,
 * 会在每次测量时重新布局整列 —— 那是「首页滑不动」在 Compose 上的等价形态。
 */
@Composable
fun LpRow(
    title: String,
    items: List<Item>,
    imageUrl: (Item) -> String?,
    onOpen: (Item) -> Unit,
    m: Modifier = Modifier,
    thumb: Boolean = false,
    menu: ((Item) -> List<CardAction>)? = null,
    onMore: (() -> Unit)? = null,
    state: LazyListState = rememberLazyListState(),
) {
    Column(m.fillMaxWidth()) {
        RowHeader(title, onMore)
        LazyRow(
            Modifier.fillMaxWidth().height(rowHeight(thumb)),
            state = state,
            contentPadding = PaddingValues(horizontal = Sp.x16),
            horizontalArrangement = Arrangement.spacedBy(Sp.x10),
        ) {
            // key + contentType:不给的话滚动时 item 复用会让 Coil 重复发请求
            items(items, key = { it.id }, contentType = { if (thumb) "thumb" else "poster" }) {
                MediaCard(
                    it, imageUrl(it), { onOpen(it) }, thumb = thumb,
                    menuProvider = menu?.let { fn -> { fn(it) } },
                )
            }
        }
    }
}

/** 骨架轨道:4 张空卡。**形状和真卡一致**。 */
@Composable
fun LpRowSkeleton(title: String? = null, thumb: Boolean = false, m: Modifier = Modifier) {
    Column(m.fillMaxWidth()) {
        if (title != null) RowHeader(title, null) else Box(Modifier.padding(Sp.x16)) {
            SkeletonLine(104.dp)
        }
        Row(
            Modifier.fillMaxWidth().height(rowHeight(thumb))
                .padding(horizontal = Sp.x16),
            horizontalArrangement = Arrangement.spacedBy(Sp.x10),
        ) {
            repeat(4) {
                Column(Modifier.width(if (thumb) ThumbW else PosterW)) {
                    Skeleton(Modifier.fillMaxWidth().aspectRatio(if (thumb) 16f / 9f else 2f / 3f))
                    Spacer(Modifier.height(Sp.x8))
                    SkeletonLine(78.dp)
                }
            }
        }
    }
}

/** 轨道标题。**和详情页的章节标题同一个手法**(左边一条琥珀竖条)—— 一页的手法整站要跟上。 */
@Composable
private fun RowHeader(title: String, onMore: (() -> Unit)?) {
    SectionTitle(title, trailing = if (onMore == null) null else ({
        Row(
            Modifier.pressable(onMore).padding(horizontal = Sp.x8, vertical = Sp.x6),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Dim3("更多")
            Icon(LpIcons.chevR, null, Modifier.size(15.dp), tint = Lp.colors.fg3)
        }
    }))
}

private val PosterPillTextStyle = androidx.compose.ui.text.TextStyle(
    fontSize = 9.sp,
    lineHeight = 10.sp,
    platformStyle = androidx.compose.ui.text.PlatformTextStyle(includeFontPadding = false),
)

private fun fmtClock(secs: Double): String {
    val total = secs.toLong().coerceAtLeast(0L)
    val h = total / 3600L
    val m = (total % 3600L) / 60L
    val s = total % 60L
    return if (h > 0L) "%d:%02d:%02d".format(h, m, s) else "%02d:%02d".format(m, s)
}
