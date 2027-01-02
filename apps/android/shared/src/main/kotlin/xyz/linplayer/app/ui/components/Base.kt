// Lucian UX/UI Prompt #001 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#001
// Lucian UX/UI Prompt #018 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#018
// Lucian UX/UI Prompt #025 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#025
// Lucian UX/UI Prompt #038 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#038
// Lucian UX/UI Prompt #090 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#090
// Lucian UX/UI Prompt #437 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#437
// Lucian UX/UI Prompt #438 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#438
// Lucian UX/UI Prompt #440 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#440
// Lucian UX/UI Prompt #475 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#475
package xyz.linplayer.app.ui.components

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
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
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.sizeIn
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.BasicAlertDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.LocalContentColor
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Slider
import androidx.compose.material3.SliderDefaults
import androidx.compose.material3.Text
import androidx.compose.material3.TextFieldDefaults
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.MonotonicFrameClock
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.drawscope.withTransform
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import xyz.linplayer.app.ui.theme.Dim
import xyz.linplayer.app.ui.theme.LpEasing
import xyz.linplayer.app.ui.theme.LpIcons
import xyz.linplayer.app.ui.theme.Lp
import xyz.linplayer.app.ui.theme.LpR as R
import xyz.linplayer.app.ui.theme.Sp
import xyz.linplayer.app.ui.theme.T
import xyz.linplayer.app.ui.theme.lpTween

/*
 * 共用组件词汇(UI_MOBILE.md §4.2)。**页面只能用它拼,不许各页自造一套**
 * —— 散着写必然长出两套间距,这条在 PC 端和 TV 端都栽过。
 */

// ---------------------------------------------------------------- 按下反馈

/**
 * 按下 `scale .97`(UI_MOBILE.md §2.2)。
 *
 * 按下**即刻**缩到位、松手用弹簧回弹:硬切两头的写法在手上像卡了一下,
 * 而两头都做动画会让点击反馈慢半拍(用户 2026-09-07:「按钮不要做成静态的」)。
 * 用 `graphicsLayer` 的 lambda 版:只在 draw 阶段读值,不触发重组(§2.3 第 3 条)。
 */
@Composable
fun Modifier.pressable(onClick: () -> Unit, enabled: Boolean = true): Modifier {
    val src = remember { MutableInteractionSource() }
    val pressed by src.collectIsPressedAsState()
    val scale = animateFloatAsState(
        if (pressed) 0.96f else 1f,
        if (pressed) tween(0) else spring(dampingRatio = 0.42f, stiffness = 520f),
        label = "press",
    )
    return this
        .graphicsLayer { val s = scale.value; scaleX = s; scaleY = s }
        .clickable(interactionSource = src, indication = null, enabled = enabled, onClick = onClick)
}

/**
 * 带长按的 [pressable]。
 *
 * ★ 长按**必须震一下**:长按没有任何反馈的话,用户按到一半就松手了,
 *   以为这台机器不支持 —— 而这正是「长按用另一个内核」那条路唯一的入口。
 */
@Composable
fun Modifier.pressable(
    onClick: () -> Unit,
    onLongClick: (() -> Unit)?,
    enabled: Boolean = true,
): Modifier {
    val src = remember { MutableInteractionSource() }
    val pressed by src.collectIsPressedAsState()
    val haptic = LocalHapticFeedback.current
    val scale = animateFloatAsState(
        if (pressed) 0.96f else 1f,
        if (pressed) tween(0) else spring(dampingRatio = 0.42f, stiffness = 520f),
        label = "press",
    )
    return this
        .graphicsLayer { val s = scale.value; scaleX = s; scaleY = s }
        .combinedClickable(
            interactionSource = src, indication = null, enabled = enabled,
            onLongClick = onLongClick?.let {
                { haptic.performHapticFeedback(HapticFeedbackType.LongPress); it() }
            },
            onClick = onClick,
        )
}

// ---------------------------------------------------------------- 文字

@Composable fun H1(t: String, m: Modifier = Modifier) =
    Text(t, m, color = Lp.colors.fg, fontSize = 20.sp, fontWeight = FontWeight.Bold)

@Composable fun H2(t: String, m: Modifier = Modifier) =
    Text(t, m, color = Lp.colors.fg, fontSize = 16.sp, fontWeight = FontWeight.SemiBold)

@Composable fun Body(t: String, m: Modifier = Modifier, maxLines: Int = Int.MAX_VALUE) =
    Text(t, m, color = Lp.colors.fg, fontSize = 14.sp, lineHeight = 21.sp,
        maxLines = maxLines, overflow = TextOverflow.Ellipsis)

@Composable fun Dim2(t: String, m: Modifier = Modifier, maxLines: Int = Int.MAX_VALUE) =
    Text(t, m, color = Lp.colors.fg2, fontSize = 13.sp, lineHeight = 19.sp,
        maxLines = maxLines, overflow = TextOverflow.Ellipsis)

@Composable fun Dim3(t: String, m: Modifier = Modifier, maxLines: Int = 1) =
    Text(t, m, color = Lp.colors.fg3, fontSize = 12.sp,
        maxLines = maxLines, overflow = TextOverflow.Ellipsis)

// ---------------------------------------------------------------- 图标按钮

/** 图标按钮。**命中区恒 ≥48dp**,视觉大小由 `size` 定(UI_MOBILE.md §1.5)。 */
@Composable
fun LpIconButton(
    icon: ImageVector,
    desc: String?,
    m: Modifier = Modifier,
    size: Int = 22,
    tint: Color? = null,
    /** 辉光。主动作(播放键)才给 —— 满屏都在发光等于没有重点。 */
    glow: Boolean = false,
    onClick: () -> Unit,
) {
    val c = Lp.colors
    Box(
        m.sizeIn(minWidth = Dim.tap, minHeight = Dim.tap)
            .clip(RoundedCornerShape(R.pill))
            .pressable(onClick),
        contentAlignment = Alignment.Center,
    ) {
        if (glow) Halo(c.acc, Modifier.matchParentSize())
        Icon(icon, desc, Modifier.size(size.dp), tint = tint ?: c.fg)
    }
}

/** 呼吸辉光。三秒一轮,靠透明度而不是尺寸 —— 尺寸变化会带着周围的布局一起抖。 */
@Composable
fun Halo(color: Color, m: Modifier = Modifier) {
    val t = rememberInfiniteTransition(label = "halo")
    val a = t.animateFloat(
        0.30f, 0.72f,
        infiniteRepeatable(tween(1500, easing = LpEasing.standard), RepeatMode.Reverse),
        label = "haloA",
    )
    Box(m.graphicsLayer { alpha = a.value }.background(
        Brush.radialGradient(listOf(color.copy(alpha = .55f), Color.Transparent)),
        RoundedCornerShape(R.pill),
    ))
}

// ---------------------------------------------------------------- 按钮

enum class BtnKind { Primary, Secondary, Danger, Ghost }

@Composable
fun LpButton(
    text: String,
    onClick: () -> Unit,
    m: Modifier = Modifier,
    kind: BtnKind = BtnKind.Primary,
    enabled: Boolean = true,
    /** 加载中:**保持原尺寸**(尺寸跳变比转圈更烦人)。 */
    loading: Boolean = false,
    icon: androidx.compose.ui.graphics.vector.ImageVector? = null,
    onLongClick: (() -> Unit)? = null,
) {
    val c = Lp.colors
    val shape = RoundedCornerShape(12.dp)
    val bg = when (kind) {
        BtnKind.Primary -> c.acc
        BtnKind.Secondary -> c.s2
        BtnKind.Danger -> c.bad
        BtnKind.Ghost -> Color.Transparent
    }
    // Lucian UX/UI Prompt #438 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#438
    // 平直现代哑光按钮皮肤（无上亮下暗凸起反光渐变，保持 #438 加载圆弧过渡且尺寸不跳变）
    val skin = when (kind) {
        BtnKind.Ghost -> Modifier.clip(shape)
        BtnKind.Primary -> Modifier
            .clip(shape)
            .background(bg)
        BtnKind.Secondary -> Modifier
            .clip(shape)
            .background(bg)
            .border(Dim.hairline, c.line, shape)
        else -> Modifier
            .clip(shape)
            .background(bg)
    }
    val fg = when (kind) {
        BtnKind.Primary, BtnKind.Danger -> c.accFg
        BtnKind.Ghost -> c.acc
        BtnKind.Secondary -> c.fg
    }
    val on = enabled && !loading
    val contentAlpha by animateFloatAsState(
        targetValue = if (loading) 0f else 1f,
        animationSpec = lpTween(220, LpEasing.uxEase),
        label = "btnContentA",
    )
    val spinAlpha by animateFloatAsState(
        targetValue = if (loading) 1f else 0f,
        animationSpec = lpTween(220, LpEasing.uxEase),
        label = "btnSpinA",
    )
    Box(
        m.heightIn(min = 44.dp)
            .graphicsLayer { alpha = if (enabled) 1f else 0.45f }
            .then(skin)
            .pressable(onClick, onLongClick, on)
            .padding(horizontal = Sp.x20, vertical = Sp.x10),
        contentAlignment = Alignment.Center,
    ) {
        Row(
            modifier = Modifier.graphicsLayer { alpha = contentAlpha },
            horizontalArrangement = Arrangement.spacedBy(Sp.x6),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            if (icon != null) Icon(icon, null, Modifier.size(18.dp), tint = fg)
            if (text.isNotEmpty()) Text(
                text,
                color = fg,
                fontSize = 14.sp,
                fontWeight = FontWeight.SemiBold,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
        if (loading || spinAlpha > 0.01f) {
            LucianButtonSpinner(
                color = fg,
                size = 18.dp,
                modifier = Modifier.graphicsLayer { alpha = spinAlpha },
            )
        }
    }
}

// ---------------------------------------------------------------- 输入框

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun LpField(
    value: String,
    onChange: (String) -> Unit,
    placeholder: String,
    m: Modifier = Modifier,
    password: Boolean = false,
    error: String? = null,
    label: String? = null,
    /** >1 = 多行(屏蔽词那种一行一条的列表)。给参数不另造一个组件:
     *  另造一个的下场是两份配色、两份错误位置,而改的人只会记得改一份。 */
    lines: Int = 1,
    enabled: Boolean = true,
) {
    val c = Lp.colors
    val motion = xyz.linplayer.app.ui.theme.LocalMotionScale.current
    val shakeX = remember { Animatable(0f) }
    androidx.compose.runtime.LaunchedEffect(error) {
        if (error != null && motion > 0f) {
            val d = (68 * motion).toInt().coerceAtLeast(16)
            shakeX.snapTo(0f)
            shakeX.animateTo(-7f, tween(d, easing = LpEasing.uxEase))
            shakeX.animateTo(6f, tween(d, easing = LpEasing.uxEase))
            shakeX.animateTo(-4f, tween(d, easing = LpEasing.uxEase))
            shakeX.animateTo(2f, tween(d, easing = LpEasing.uxEase))
            shakeX.animateTo(0f, tween(d, easing = LpEasing.uxEase))
        }
    }
    Column(m) {
        if (label != null) Dim3(label, Modifier.padding(bottom = Sp.x6))
        OutlinedTextField(
            value = value,
            onValueChange = onChange,
            enabled = enabled,
            placeholder = { Dim3(placeholder) },
            singleLine = lines <= 1,
            minLines = lines,
            isError = error != null,
            shape = RoundedCornerShape(14.dp),
            visualTransformation = if (password)
                androidx.compose.ui.text.input.PasswordVisualTransformation() else
                androidx.compose.ui.text.input.VisualTransformation.None,
            colors = TextFieldDefaults.colors(
                focusedContainerColor = c.s1, unfocusedContainerColor = c.s1,
                errorContainerColor = c.s1,
                focusedTextColor = c.fg, unfocusedTextColor = c.fg,
                focusedIndicatorColor = c.acc, unfocusedIndicatorColor = c.line,
                cursorColor = c.acc,
            ),
            modifier = Modifier
                .fillMaxWidth()
                .graphicsLayer { translationX = shakeX.value.dp.toPx() },
        )
        // #025 行内错误提示平滑展开，不弹 toast 干扰视野
        AnimatedVisibility(
            visible = error != null,
            enter = expandVertically(lpTween(260, LpEasing.uxEase)) + fadeIn(lpTween(200)),
            exit = shrinkVertically(lpTween(200, LpEasing.uxEase)) + fadeOut(lpTween(160)),
        ) {
            if (error != null) Text(
                error,
                color = c.bad,
                fontSize = 11.5.sp,
                fontWeight = FontWeight.Medium,
                modifier = Modifier.padding(top = Sp.x6, start = 4.dp),
            )
        }
    }
}

// ---------------------------------------------------------------- 单元格

/**
 * 设置 / 列表里的一行。
 *
 * ☠☠ **`onClick` 必须是最后一个参数,别再挪。**
 *   它原来排在 `onSwitch` 前面,于是所有这样写的调用点:
 *
 *       LpCell("外观", icon = LpIcons.image) { nav.navigate(...) }
 *
 *   尾随 lambda 按 Kotlin 的规矩绑到**最后一个参数**,也就是 `onSwitch` ——
 *   而一个不声明参数的 lambda 完全可以当成 `(Boolean) -> Unit`(隐式 `it`),
 *   **所以它编译得过**。结果是 `onClick` 恒 null → 这一行根本没挂 `pressable`,
 *   而 `switch` 是 null 又不画开关,`onSwitch` 永远没人调 ——
 *   整张设置列表**一条都点不进去,一个警告都没有**。用户 2026-09-06 报的就是它。
 */
@Composable
fun LpCell(
    label: String,
    m: Modifier = Modifier,
    icon: ImageVector? = null,
    iconBg: Color? = null,
    sub: String? = null,
    value: String? = null,
    switch: Boolean? = null,
    arrow: Boolean = switch == null,
    onSwitch: ((Boolean) -> Unit)? = null,
    onClick: (() -> Unit)? = null,
) {
    val c = Lp.colors
    Row(
        m.fillMaxWidth()
            .heightIn(min = 56.dp)
            .then(if (onClick != null) Modifier.pressable(onClick) else Modifier)
            .padding(horizontal = Sp.x16, vertical = Sp.x12),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (icon != null) {
            if (iconBg != null) {
                Box(
                    Modifier.size(30.dp)
                        .clip(RoundedCornerShape(8.dp))
                        .background(iconBg),
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(icon, null, Modifier.size(17.dp), tint = Color.White)
                }
            } else {
                Icon(icon, null, Modifier.size(21.dp), tint = c.fg2)
            }
            Spacer(Modifier.width(14.dp))
        }
        Column(Modifier.weight(1f)) {
            Text(
                label, color = c.fg, fontSize = 15.sp, fontWeight = FontWeight.Medium,
                maxLines = 2, overflow = TextOverflow.Ellipsis,
            )
            if (sub != null) Text(
                sub, Modifier.padding(top = 3.dp),
                color = c.fg3, fontSize = 12.5.sp, lineHeight = 17.sp,
                maxLines = 2, overflow = TextOverflow.Ellipsis,
            )
        }
        if (value != null) Text(
            value, Modifier.padding(start = Sp.x8).widthIn(max = 160.dp),
            color = c.fg2, fontSize = 13.5.sp, maxLines = 1, overflow = TextOverflow.Ellipsis,
        )
        when {
            switch != null -> LucianStretchySwitch(
                checked = switch,
                onCheckedChange = onSwitch,
                modifier = Modifier.padding(start = Sp.x8),
            )
            arrow -> Icon(LpIcons.chevR, null, Modifier.padding(start = Sp.x6).size(18.dp), tint = c.fg3)
        }
    }
}

// ---------------------------------------------------------------- 就地调节三件套

/** 分段控件:2~4 个互斥选项,**就地生效不开弹窗**（升级为 Lucian #416 果冻拉伸滑块）。 */
@Composable
fun SegRow(
    label: String,
    options: List<String>,
    current: String,
    onPick: (String) -> Unit,
    m: Modifier = Modifier,
    sub: String? = null,
    icon: ImageVector? = null,
) {
    val curIdx = options.indexOf(current).coerceAtLeast(0)
    Column(m.fillMaxWidth().padding(horizontal = Sp.x16, vertical = Sp.x12)) {
        RowHead(label, sub, icon)
        Spacer(Modifier.height(Sp.x10))
        LucianSlidingSegmented(
            options = options,
            selectedIndex = curIdx,
            onSelect = { idx -> options.getOrNull(idx)?.let(onPick) },
        )
    }
}

/** 步进器（移植 Lucian #018 Rolling quantity stepper）：里程表式数值滚动 + 触边界摇头提示。 */
@Composable
fun StepperRow(
    label: String,
    value: Double,
    min: Double,
    max: Double,
    step: Double,
    onChange: (Double) -> Unit,
    m: Modifier = Modifier,
    sub: String? = null,
    fmt: (Double) -> String = { it.toString() },
) {
    Row(
        m.fillMaxWidth().padding(horizontal = Sp.x16, vertical = Sp.x10),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) { RowHead(label, sub, null) }
        Spacer(Modifier.width(Sp.x12))
        LucianOdometerStepper(
            valueText = fmt(value),
            valueKey = value,
            canDecrease = value > min,
            canIncrease = value < max,
            onDecrease = {
                onChange(kotlin.math.round((value - step).coerceIn(min, max) * 10000) / 10000)
            },
            onIncrease = {
                onChange(kotlin.math.round((value + step).coerceIn(min, max) * 10000) / 10000)
            },
        )
    }
}

/** 滑块:连续值。跟手期间只更新本地 float,松手才发命令(§2.3 第 3 条)。 */
@Composable
fun SliderRow(
    label: String,
    value: Float,
    range: ClosedFloatingPointRange<Float>,
    onCommit: (Float) -> Unit,
    m: Modifier = Modifier,
    sub: String? = null,
    fmt: (Float) -> String = { it.toInt().toString() },
) {
    val c = Lp.colors
    var live by remember(value) { mutableFloatStateOf(value) }
    Column(m.fillMaxWidth().padding(horizontal = Sp.x16, vertical = Sp.x10)) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Column(Modifier.weight(1f)) { RowHead(label, sub, null) }
            Dim3(fmt(live))
        }
        Slider(
            value = live, onValueChange = { live = it }, onValueChangeFinished = { onCommit(live) },
            valueRange = range,
            colors = SliderDefaults.colors(thumbColor = c.acc, activeTrackColor = c.acc, inactiveTrackColor = c.s3),
        )
    }
}

@Composable
private fun RowHead(label: String, sub: String?, icon: ImageVector?) {
    Row(verticalAlignment = Alignment.CenterVertically) {
        if (icon != null) {
            Icon(icon, null, Modifier.size(21.dp), tint = Lp.colors.fg2)
            Spacer(Modifier.width(Sp.x12))
        }
        Column {
            Body(label)
            if (sub != null) Dim3(sub, Modifier.padding(top = Sp.x2), maxLines = 3)
        }
    }
}

/** 选项行(弹窗 / 播放器面板共用)。 */
@Composable
fun OptRow(
    label: String,
    onClick: () -> Unit,
    m: Modifier = Modifier,
    sub: String? = null,
    selected: Boolean = false,
    badge: String? = null,
) {
    val c = Lp.colors
    Row(
        m.fillMaxWidth().heightIn(min = Dim.tap)
            .clip(RoundedCornerShape(12.dp))
            .background(if (selected) c.accDim else Color.Transparent)
            .pressable(onClick)
            .padding(horizontal = Sp.x12, vertical = Sp.x10),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(Modifier.weight(1f)) {
            Text(
                label,
                color = if (selected) c.acc else c.fg,
                fontSize = 14.5.sp,
                fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Normal,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
            if (sub != null) Dim3(sub, Modifier.padding(top = Sp.x2))
        }
        if (badge != null) LpTag(badge)
        if (selected) Icon(LpIcons.check, null, Modifier.padding(start = Sp.x8).size(18.dp), tint = c.acc)
    }
}

@Composable
fun LpTag(text: String, m: Modifier = Modifier, danger: Boolean = false) {
    val c = Lp.colors
    Text(
        text, m.clip(RoundedCornerShape(R.sm)).background(if (danger) c.bad.copy(alpha = .18f) else c.accDim)
            .padding(horizontal = Sp.x8, vertical = Sp.x2),
        color = if (danger) c.bad else c.acc, fontSize = 11.sp, maxLines = 1,
    )
}

// ---------------------------------------------------------------- 骨架

/** 全局共享骨架微光时钟：屏幕上有骨架时才跑单条 VSync 协程，全灭即自动停表，零 per-item InfiniteTransition 开销。 */
private object SharedShimmer {
    val phase = mutableFloatStateOf(0f)
    private var refs = 0
    private var job: Job? = null
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)

    fun acquire(motionScale: Float, frameClock: MonotonicFrameClock?) {
        refs++
        if (job == null && motionScale > 0f) {
            job = scope.launch {
                var startNs = 0L
                val durNs = (1_250_000_000f * motionScale).toLong().coerceAtLeast(1L)
                while (isActive) {
                    if (frameClock != null) {
                        frameClock.withFrameNanos { now ->
                            if (startNs == 0L) startNs = now
                            phase.floatValue = ((now - startNs) % durNs).toFloat() / durNs.toFloat()
                        }
                    } else {
                        delay(16L)
                        val now = System.nanoTime()
                        if (startNs == 0L) startNs = now
                        phase.floatValue = ((now - startNs) % durNs).toFloat() / durNs.toFloat()
                    }
                }
            }
        }
    }

    private val observedLifecycles = java.util.WeakHashMap<androidx.lifecycle.Lifecycle, Unit>()
    val lifecycleStarted = mutableStateOf(true)

    fun observeLifecycleOnce(lifecycle: androidx.lifecycle.Lifecycle) {
        if (observedLifecycles.containsKey(lifecycle)) return
        observedLifecycles[lifecycle] = Unit
        lifecycleStarted.value = lifecycle.currentState.isAtLeast(androidx.lifecycle.Lifecycle.State.STARTED)
        lifecycle.addObserver(androidx.lifecycle.LifecycleEventObserver { _, event ->
            when (event) {
                androidx.lifecycle.Lifecycle.Event.ON_START -> lifecycleStarted.value = true
                androidx.lifecycle.Lifecycle.Event.ON_STOP -> lifecycleStarted.value = false
                else -> Unit
            }
        })
    }

    fun release() {
        refs = (refs - 1).coerceAtLeast(0)
        if (refs == 0) {
            job?.cancel()
            job = null
            phase.floatValue = 0f
        }
    }
}

/**
 * 骨架。**形状必须和真实内容一致**(海报骨架就是 2:3 的块)。
 * 绘制阶段平移单一预建 Brush（0 重组、0 每帧 Brush 分配，多骨架共享同一时钟与单一生命周期监听）。
 */
@Composable
fun Skeleton(m: Modifier = Modifier, corner: androidx.compose.ui.unit.Dp = R.md) {
    val c = Lp.colors
    val motion = xyz.linplayer.app.ui.theme.LocalMotionScale.current
    val composeScope = rememberCoroutineScope()
    val frameClock = remember(composeScope) { composeScope.coroutineContext[MonotonicFrameClock] }
    val lifecycle = androidx.lifecycle.compose.LocalLifecycleOwner.current.lifecycle
    remember(lifecycle) { SharedShimmer.observeLifecycleOnce(lifecycle); true }
    val started = SharedShimmer.lifecycleStarted.value
    DisposableEffect(motion, frameClock, started) {
        if (started) {
            SharedShimmer.acquire(motion, frameClock)
            onDispose { SharedShimmer.release() }
        } else {
            onDispose {}
        }
    }
    Box(
        m.clip(RoundedCornerShape(corner)).drawWithCache {
            val w = size.width.coerceAtLeast(1f)
            val brush = Brush.linearGradient(
                colors = listOf(c.s3, c.s2, c.s3),
                start = Offset(0f, 0f),
                end = Offset(w, 0f),
            )
            onDrawBehind {
                drawRect(c.s3)
                val shift = (SharedShimmer.phase.floatValue * 2f - 1f) * w
                withTransform({ translate(left = shift) }) {
                    drawRect(brush)
                }
            }
        }
    )
}

@Composable
fun SkeletonLine(width: androidx.compose.ui.unit.Dp, m: Modifier = Modifier) =
    Skeleton(m.width(width).height(12.dp), R.sm)

// ---------------------------------------------------------------- 空态

/**
 * 空态（移植 Lucian #440 First-run empty state）：轻柔悬浮磨砂徽章 + 现代呼吸排版 + 弹性主按钮。
 */
@Composable
fun EmptyState(
    title: String,
    desc: String? = null,
    icon: ImageVector = LpIcons.inbox,
    actionLabel: String? = null,
    onAction: (() -> Unit)? = null,
    m: Modifier = Modifier,
) {
    val c = Lp.colors
    Column(
        m.fillMaxWidth().padding(Sp.x34),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Box(
            Modifier
                .size(72.dp)
                .clip(RoundedCornerShape(22.dp))
                .background(c.s2)
                .background(Brush.verticalGradient(listOf(c.acc.copy(alpha = 0.14f), Color.Transparent)))
                .border(Dim.hairline, c.line2, RoundedCornerShape(22.dp)),
            contentAlignment = Alignment.Center,
        ) {
            Icon(icon, null, Modifier.size(30.dp), tint = c.acc.copy(alpha = 0.85f))
        }
        Spacer(Modifier.height(Sp.x16))
        Text(title, color = c.fg, fontSize = 16.5.sp, fontWeight = FontWeight.Bold)
        if (desc != null) {
            Spacer(Modifier.height(Sp.x8))
            Text(desc, color = c.fg2, fontSize = 13.sp, lineHeight = 20.sp,
                textAlign = androidx.compose.ui.text.style.TextAlign.Center)
        }
        if (actionLabel != null && onAction != null) {
            Spacer(Modifier.height(Sp.x20))
            LpButton(actionLabel, onAction, kind = BtnKind.Primary)
        }
    }
}

/**
 * 行内错误态（移植 Lucian #090 Error widget）：圆角错误卡片 + 状态胶囊 + 弹性重试按钮。
 */
@Composable
fun ErrorState(message: String, onRetry: (() -> Unit)? = null, m: Modifier = Modifier) {
    val c = Lp.colors
    val shape = RoundedCornerShape(18.dp)
    Column(
        m.fillMaxWidth()
            .padding(horizontal = Sp.x16, vertical = Sp.x12)
            .clip(shape)
            .background(c.s1)
            .border(Dim.hairline, c.bad.copy(alpha = 0.28f), shape)
            .padding(Sp.x20),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Row(
            Modifier
                .clip(RoundedCornerShape(R.pill))
                .background(c.bad.copy(alpha = 0.14f))
                .padding(horizontal = 10.dp, vertical = 4.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp),
        ) {
            Icon(LpIcons.info, null, Modifier.size(14.dp), tint = c.bad)
            Text("加载失败", color = c.bad, fontSize = 12.sp, fontWeight = FontWeight.SemiBold)
        }
        Spacer(Modifier.height(Sp.x10))
        Text(message, color = c.fg2, fontSize = 13.sp, lineHeight = 20.sp,
            textAlign = androidx.compose.ui.text.style.TextAlign.Center)
        if (onRetry != null) {
            Spacer(Modifier.height(Sp.x16))
            LpButton("立即重试", onRetry, kind = BtnKind.Secondary)
        }
    }
}

// ---------------------------------------------------------------- 弹窗

/**
 * 居中弹窗。**全站没有 bottom sheet**(既有决定,UI_MOBILE.md §4.2)。
 *
 * ☠ **遮罩自己画,并且铺满整块屏(含状态栏 / 导航条)**【用户定 2026-09-06】。
 *   靠 `BasicAlertDialog` 自带的那层平台 dim 不行:它只盖 dialog 窗口那块,
 *   而我们整个应用是 edge-to-edge 的 —— 于是弹窗开着的时候,后面那一页的选项
 *   还在从上下两头露出来,用户会去点它们。
 *   做法是 `usePlatformDefaultWidth=false` + `decorFitsSystemWindows=false`
 *   把 dialog 窗撑满,再自己铺一块 scrim。
 * ★ 点遮罩关闭 —— 但**面板本身要拦住点击**,不然点面板空白处也会关掉。
 */
/**
 * 弹窗宽度:**跟着屏幕按比例走**【用户 2026-09-10】。
 *
 * 原来是「最宽 420dp,否则铺满」—— 手机上等于满幅(几个选项占一整屏),
 * 平板上 420dp 只占半屏多一点,小得像个错位的提示框。同一个数字在两种屏上
 * 给出两种毛病,因为它根本不是按比例来的。
 *
 * 上下限不是审美是可用性:窄于 280dp 输入框放不下一行地址,宽于 600dp
 * 一行文字要横扫整个平板,眼睛得来回找行首。
 */
fun dialogWidth(screenWidthDp: Int): Int =
    (screenWidthDp * 0.82f).toInt().coerceIn(280, 600).coerceAtMost(screenWidthDp)

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun LpDialog(onDismiss: () -> Unit, title: String? = null, content: @Composable () -> Unit) {
    val c = Lp.colors
    val cardShape = RoundedCornerShape(22.dp)
    BasicAlertDialog(
        onDismissRequest = onDismiss,
        properties = androidx.compose.ui.window.DialogProperties(
            usePlatformDefaultWidth = false, decorFitsSystemWindows = false),
    ) {
        // #475 弹性绽放进场（scale 0.92→1 + 位移 14dp→0 + 遮罩平滑渐显；动画值延迟至 drawBehind/graphicsLayer 读取）
        var shown by remember { mutableStateOf(false) }
        androidx.compose.runtime.LaunchedEffect(Unit) { shown = true }
        val cardScale = animateFloatAsState(
            if (shown) 1f else 0.92f, lpTween(400, LpEasing.uxSpring), label = "dlgS",
        )
        val cardAlpha = animateFloatAsState(
            if (shown) 1f else 0f, lpTween(180, LpEasing.uxEase), label = "dlgA",
        )
        val cardY = animateFloatAsState(
            if (shown) 0f else 14f, lpTween(400, LpEasing.uxSpring), label = "dlgY",
        )
        val scrimMaxAlpha = if (c.isDark) 0.62f else 0.42f
        Box(
            Modifier.fillMaxSize()
                // 统一使用柔和暗色压幕（深浅色都不再发白糊屏），焦点自然落在纯色卡片上
                .drawBehind { drawRect(Color.Black.copy(alpha = scrimMaxAlpha * cardAlpha.value)) }
                .clickable(interactionSource = remember { MutableInteractionSource() },
                    indication = null, onClick = onDismiss)
                .imePadding()
                .padding(Sp.x20),
            contentAlignment = Alignment.Center,
        ) {
            Column(
                Modifier
                    .graphicsLayer {
                        val s = cardScale.value
                        scaleX = s; scaleY = s
                        alpha = cardAlpha.value
                        translationY = cardY.value.dp.toPx()
                    }
                    .width(dialogWidth(
                        androidx.compose.ui.platform.LocalConfiguration.current.screenWidthDp).dp)
                    .heightIn(max = (androidx.compose.ui.platform.LocalConfiguration.current.screenHeightDp * 0.84f).dp)
                    // ★ 吞掉点击:不吞的话点面板里的空白也会走到上面那层的 onDismiss
                    .clickable(interactionSource = remember { MutableInteractionSource() },
                        indication = null, onClick = {})
                    .shadow(22.dp, cardShape, ambientColor = Color.Black.copy(alpha = 0.28f), spotColor = Color.Black.copy(alpha = 0.30f))
                    .clip(cardShape)
                    .background(c.s1)
                    .border(Dim.hairline, c.line2, cardShape)
                    .verticalScroll(rememberScrollState())
                    .padding(Sp.x20),
            ) {
                if (title != null) {
                    Text(
                        title,
                        color = c.fg,
                        fontSize = 17.5.sp,
                        fontWeight = FontWeight.Bold,
                    )
                    Spacer(Modifier.height(14.dp))
                }
                content()
            }
        }
    }
}

// ---------------------------------------------------------------- 浮出菜单

/**
 * 浮出菜单（移植 Lucian #038 Right-click context menu）：
 * 从锚点角落以 400ms `--ux-spring` 弹性绽放，保留优雅圆角阴影与高对比边框。
 */
@Composable
fun LpMenu(
    open: Boolean,
    onDismiss: () -> Unit,
    alignment: Alignment = Alignment.TopStart,
    offset: androidx.compose.ui.unit.IntOffset = androidx.compose.ui.unit.IntOffset.Zero,
    content: @Composable androidx.compose.foundation.layout.ColumnScope.() -> Unit,
) {
    if (!open) return
    androidx.compose.ui.window.Popup(
        alignment, offset, onDismiss,
        androidx.compose.ui.window.PopupProperties(focusable = true),
    ) {
        var shown by remember { mutableStateOf(false) }
        androidx.compose.runtime.LaunchedEffect(Unit) { shown = true }
        val sc by androidx.compose.animation.core.animateFloatAsState(
            if (shown) 1f else .85f, lpTween(400, LpEasing.uxSpring), label = "menuZ")
        val op by androidx.compose.animation.core.animateFloatAsState(
            if (shown) 1f else 0f, lpTween(150, LpEasing.uxEase), label = "menuA")
        val origin = androidx.compose.ui.graphics.TransformOrigin(
            if (alignment == Alignment.TopEnd || alignment == Alignment.BottomEnd) 1f else 0f,
            if (alignment == Alignment.BottomStart || alignment == Alignment.BottomEnd) 1f else 0f,
        )
        val menuShape = RoundedCornerShape(16.dp)
        val c = Lp.colors
        Column(
            Modifier
                .graphicsLayer { scaleX = sc; scaleY = sc; alpha = op; transformOrigin = origin }
                .widthIn(min = 164.dp, max = 268.dp)
                .heightIn(max = 420.dp)
                .shadow(18.dp, menuShape, ambientColor = Color.Black.copy(alpha = 0.26f), spotColor = Color.Black.copy(alpha = 0.28f))
                .clip(menuShape)
                .background(c.s1)
                .border(Dim.hairline, c.line2, menuShape)
                .verticalScroll(androidx.compose.foundation.rememberScrollState())
                .padding(horizontal = 6.dp, vertical = 6.dp),
            content = content,
        )
    }
}

/** 菜单里的一行（#038 选中项柔和圆角底板 + 勾号）。 */
@Composable
fun LpMenuItem(
    label: String,
    onClick: () -> Unit,
    sub: String? = null,
    selected: Boolean = false,
    danger: Boolean = false,
    leading: (@Composable () -> Unit)? = null,
) {
    val c = Lp.colors
    val rowShape = RoundedCornerShape(10.dp)
    Row(
        Modifier.fillMaxWidth().heightIn(min = 40.dp)
            .clip(rowShape)
            .background(if (selected) c.accDim else Color.Transparent)
            .pressable(onClick)
            .padding(horizontal = Sp.x10, vertical = Sp.x4),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (leading != null) {
            leading()
            Spacer(Modifier.width(Sp.x8))
        }
        Column(Modifier.weight(1f)) {
            Text(
                label, color = when { danger -> c.bad; selected -> c.acc; else -> c.fg },
                fontSize = 14.sp,
                fontWeight = if (selected || danger) FontWeight.SemiBold else FontWeight.Normal,
                maxLines = 1, overflow = TextOverflow.Ellipsis,
            )
            if (sub != null) Dim3(sub, Modifier.padding(top = 1.dp))
        }
        if (selected) Icon(LpIcons.check, null,
            Modifier.padding(start = Sp.x8).size(17.dp), tint = c.acc)
    }
}

/** 悬浮操作菜单相对锚点的定位方式（仿 Hills 无暗幕轻量悬浮浮层）。 */
enum class MenuAnchor {
    /** 挂在顶部图标按钮正下方、右对齐 */
    DropdownEnd,
    /** 贴合卡片左侧偏下悬浮（双列左卡） */
    CardStart,
    /** 贴合卡片右侧偏下悬浮（双列右卡） */
    CardEnd,
    /** 居中悬浮在被点按卡片上方/正中（自动避让状态栏与底部导航栏） */
    CardCenter,
}

private class SmartMenuPositionProvider(
    private val anchor: MenuAnchor,
    private val marginPx: Int,
    private val topSafePx: Int,
    private val bottomSafePx: Int,
    private val overlapYPx: Int,
    private val overlapXPx: Int,
) : androidx.compose.ui.window.PopupPositionProvider {
    override fun calculatePosition(
        anchorBounds: androidx.compose.ui.unit.IntRect,
        windowSize: androidx.compose.ui.unit.IntSize,
        layoutDirection: androidx.compose.ui.unit.LayoutDirection,
        popupContentSize: androidx.compose.ui.unit.IntSize,
    ): androidx.compose.ui.unit.IntOffset {
        val maxX = (windowSize.width - popupContentSize.width - marginPx).coerceAtLeast(marginPx)
        val rawX = when (anchor) {
            MenuAnchor.DropdownEnd -> anchorBounds.right - popupContentSize.width
            MenuAnchor.CardStart -> anchorBounds.left + overlapXPx
            MenuAnchor.CardEnd -> anchorBounds.right - popupContentSize.width - overlapXPx
            MenuAnchor.CardCenter -> anchorBounds.left + (anchorBounds.width - popupContentSize.width) / 2
        }
        val x = rawX.coerceIn(marginPx, maxX)

        val maxY = (windowSize.height - popupContentSize.height - bottomSafePx).coerceAtLeast(topSafePx)
        val rawY = when (anchor) {
            MenuAnchor.DropdownEnd -> anchorBounds.bottom + overlapYPx / 4
            MenuAnchor.CardStart, MenuAnchor.CardEnd -> anchorBounds.top + overlapYPx
            MenuAnchor.CardCenter -> {
                val below = anchorBounds.top + anchorBounds.height / 3
                if (below + popupContentSize.height <= windowSize.height - bottomSafePx) {
                    below
                } else {
                    anchorBounds.bottom - popupContentSize.height
                }
            }
        }
        val y = rawY.coerceIn(topSafePx, maxY)
        return androidx.compose.ui.unit.IntOffset(x, y)
    }
}

/**
 * Hills 风格无暗幕轻悬浮操作菜单（锚定到具体卡片或按钮，不压黑全屏、不另起整页/大弹窗）。
 * 保留 Lucian #038 弹性绽放动效与磨砂通透表面，点菜单外或返回键即刻收起。
 */
@Composable
fun LpFloatingMenu(
    open: Boolean,
    onDismiss: () -> Unit,
    anchor: MenuAnchor = MenuAnchor.CardCenter,
    content: @Composable androidx.compose.foundation.layout.ColumnScope.() -> Unit,
) {
    if (!open) return
    val density = androidx.compose.ui.platform.LocalDensity.current
    val screenH = androidx.compose.ui.platform.LocalConfiguration.current.screenHeightDp
    val topInset = androidx.compose.foundation.layout.WindowInsets.statusBars
        .asPaddingValues().calculateTopPadding()
    val bottomInset = androidx.compose.foundation.layout.WindowInsets.navigationBars
        .asPaddingValues().calculateBottomPadding()
    val provider = remember(anchor, topInset, bottomInset, density) {
        with(density) {
            SmartMenuPositionProvider(
                anchor = anchor,
                marginPx = 14.dp.roundToPx(),
                topSafePx = (topInset + 10.dp).roundToPx(),
                bottomSafePx = (bottomInset + 16.dp).roundToPx(),
                overlapYPx = 40.dp.roundToPx(),
                overlapXPx = 26.dp.roundToPx(),
            )
        }
    }
    androidx.compose.ui.window.Popup(
        popupPositionProvider = provider,
        onDismissRequest = onDismiss,
        properties = androidx.compose.ui.window.PopupProperties(focusable = true),
    ) {
        var shown by remember { mutableStateOf(false) }
        androidx.compose.runtime.LaunchedEffect(Unit) { shown = true }
        val sc by animateFloatAsState(
            if (shown) 1f else 0.88f, lpTween(360, LpEasing.uxSpring), label = "fmenuS",
        )
        val op by animateFloatAsState(
            if (shown) 1f else 0f, lpTween(140, LpEasing.uxEase), label = "fmenuA",
        )
        val origin = when (anchor) {
            MenuAnchor.DropdownEnd, MenuAnchor.CardEnd -> androidx.compose.ui.graphics.TransformOrigin(0.92f, 0.08f)
            MenuAnchor.CardStart -> androidx.compose.ui.graphics.TransformOrigin(0.12f, 0.08f)
            MenuAnchor.CardCenter -> androidx.compose.ui.graphics.TransformOrigin(0.5f, 0.25f)
        }
        val c = Lp.colors
        val menuShape = RoundedCornerShape(18.dp)
        val surfaceBg = if (c.isDark) Color(0xF223252C) else Color(0xF5F7F8FA)
        val rimBorder = if (c.isDark) Color.White.copy(alpha = 0.12f) else Color.Black.copy(alpha = 0.08f)
        val shadowAlpha = if (c.isDark) 0.44f else 0.17f
        Column(
            Modifier
                .graphicsLayer { scaleX = sc; scaleY = sc; alpha = op; transformOrigin = origin }
                .widthIn(min = 204.dp, max = 252.dp)
                .heightIn(max = (screenH * 0.72f).dp)
                .shadow(20.dp, menuShape, ambientColor = Color.Black.copy(alpha = shadowAlpha), spotColor = Color.Black.copy(alpha = shadowAlpha))
                .clip(menuShape)
                .background(surfaceBg)
                .border(Dim.hairline, rimBorder, menuShape)
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 6.dp, vertical = 8.dp),
            content = content,
        )
    }
}

/** 悬浮操作菜单单行项（图标 + 标签 + 可选右侧状态值/选中勾）。 */
@Composable
fun LpFloatingMenuItem(
    icon: ImageVector,
    label: String,
    value: String? = null,
    selected: Boolean = false,
    danger: Boolean = false,
    onClick: () -> Unit,
) {
    val c = Lp.colors
    val tint = when {
        danger -> c.bad
        selected -> c.acc
        else -> c.fg
    }
    val rowShape = RoundedCornerShape(11.dp)
    Row(
        Modifier.fillMaxWidth()
            .heightIn(min = 42.dp)
            .clip(rowShape)
            .background(if (selected) c.accDim else Color.Transparent)
            .pressable(onClick)
            .padding(horizontal = 12.dp, vertical = 9.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(icon, null, Modifier.size(18.dp), tint = tint)
        Spacer(Modifier.width(13.dp))
        Text(
            label,
            Modifier.weight(1f),
            color = tint,
            fontSize = 14.5.sp,
            fontWeight = if (selected || danger) FontWeight.SemiBold else FontWeight.Medium,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        if (!value.isNullOrEmpty()) {
            Spacer(Modifier.width(8.dp))
            Text(value, color = c.fg3, fontSize = 12.sp, maxLines = 1)
        } else if (selected) {
            Spacer(Modifier.width(8.dp))
            Icon(LpIcons.check, null, Modifier.size(16.dp), tint = c.acc)
        }
    }
}

/** 悬浮操作菜单内的分组细分割线。 */
@Composable
fun LpFloatingMenuDivider() {
    Box(
        Modifier.fillMaxWidth()
            .padding(horizontal = 12.dp, vertical = 4.dp)
            .height(Dim.hairline)
            .background(Lp.colors.line),
    )
}

// ---------------------------------------------------------------- 分隔与容器

@Composable
fun Hairline(m: Modifier = Modifier, indent: androidx.compose.ui.unit.Dp = 0.dp) =
    Box(
        m.fillMaxWidth()
            .padding(start = indent)
            .height(Dim.hairline)
            .background(Lp.colors.line)
    )

/**
 * VidHub / iOS 风格圆角分组卡片面板（深浅双色自适应）。
 */
@Composable
fun Panel(m: Modifier = Modifier, solid: Float = 1f, content: @Composable () -> Unit) {
    val c = Lp.colors
    val shape = RoundedCornerShape(16.dp)
    val bg = if (solid >= 1f) c.s1 else c.s1.copy(alpha = solid.coerceIn(0.6f, 1f))
    Column(
        m.fillMaxWidth()
            .clip(shape)
            .background(bg)
            .border(Dim.hairline, c.line, shape),
    ) { content() }
}

/** 三态渲染的收口:一个区块自己管自己的 Loading / Ok / Fail。 */
@Composable
fun <T> BlockBox(
    block: xyz.linplayer.app.data.Block<T>,
    onRetry: (() -> Unit)? = null,
    skeleton: @Composable () -> Unit = { Skeleton(Modifier.fillMaxWidth().height(120.dp)) },
    ok: @Composable (T) -> Unit,
) {
    when (block) {
        is xyz.linplayer.app.data.Block.Loading -> skeleton()
        is xyz.linplayer.app.data.Block.Ok -> ok(block.value)
        is xyz.linplayer.app.data.Block.Fail ->
            // E_UNSUPPORTED 静默降级:整块不画,一个字都不显示(UI_MOBILE.md §6.3)
            if (!block.isSilent) ErrorState(block.message, onRetry)
    }
}

@Composable
fun FullScreenBox(content: @Composable () -> Unit) {
    CompositionLocalProvider(LocalContentColor provides Lp.colors.fg) {
        Box(Modifier.fillMaxSize().background(Lp.colors.bg)) { content() }
    }
}

internal val ListPad = PaddingValues(horizontal = Sp.x16, vertical = Sp.x12)
internal const val SkelDur = T.T6
