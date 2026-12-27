// Lucian UX/UI Prompt #007 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#007
// Lucian UX/UI Prompt #013 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#013
// Lucian UX/UI Prompt #017 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#017
// Lucian UX/UI Prompt #018 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#018
// Lucian UX/UI Prompt #019 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#019
// Lucian UX/UI Prompt #022 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#022
// Lucian UX/UI Prompt #039 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#039
// Lucian UX/UI Prompt #043 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#043
// Lucian UX/UI Prompt #415 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#415
// Lucian UX/UI Prompt #416 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#416
// Lucian UX/UI Prompt #435 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#435
// Lucian UX/UI Prompt #438 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#438
// Lucian UX/UI Prompt #459 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#459
package xyz.linplayer.app.ui.components

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.slideInVertically
import androidx.compose.animation.slideOutVertically
import androidx.compose.animation.togetherWith
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.requiredSize
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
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
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Fill
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.sin
import xyz.linplayer.app.ui.theme.LocalMotionScale
import xyz.linplayer.app.ui.theme.Lp
import xyz.linplayer.app.ui.theme.LpEasing
import xyz.linplayer.app.ui.theme.LpIcons
import xyz.linplayer.app.ui.theme.LpR as R
import xyz.linplayer.app.ui.theme.Sp

// ---------------------------------------------------------------- #013 Stretchy switch

/**
 * 移植自 Lucian UX/UI Prompt #013 (Stretchy switch)：
 * 拨动或按下时圆钮先橡皮筋横向拉伸（1.38× 宽，170ms），再以 `--ux-spring` 弹性归位。
 * 手机端与 TV 端共享此组件；遵守系统 `LocalMotionScale`。
 */
@Composable
fun LucianStretchySwitch(
    checked: Boolean,
    onCheckedChange: ((Boolean) -> Unit)? = null,
    modifier: Modifier = Modifier,
    trackWidth: Dp = 46.dp,
    trackHeight: Dp = 26.dp,
    checkedTrackColor: Color = Lp.colors.acc,
    uncheckedTrackColor: Color = Lp.colors.s3,
    thumbColor: Color = Color.White,
) {
    val motion = LocalMotionScale.current
    val pad = 3.dp
    val baseKnob = trackHeight - pad * 2
    val stretchKnob = baseKnob * 1.38f

    val src = remember { MutableInteractionSource() }
    val pressed by src.collectIsPressedAsState()
    var stretching by remember { mutableStateOf(false) }
    var initialized by remember { mutableStateOf(false) }

    LaunchedEffect(checked) {
        if (!initialized) {
            initialized = true
            return@LaunchedEffect
        }
        if (motion > 0f) {
            stretching = true
            delay((165f * motion).toLong().coerceAtLeast(16L))
            stretching = false
        }
    }

    val isStretched = (stretching || pressed) && motion > 0f
    val knobW by animateDpAsState(
        targetValue = if (isStretched) stretchKnob else baseKnob,
        animationSpec = tween(
            durationMillis = ((if (isStretched) 160 else 280) * motion).toInt().coerceAtLeast(0),
            easing = LpEasing.uxEase,
        ),
        label = "swW",
    )
    val targetX = if (checked) (trackWidth - pad - knobW) else pad
    val knobX by animateDpAsState(
        targetValue = targetX,
        animationSpec = tween(
            durationMillis = (420 * motion).toInt().coerceAtLeast(0),
            easing = LpEasing.uxSpring,
        ),
        label = "swX",
    )
    val trackColor by animateColorAsState(
        targetValue = if (checked) checkedTrackColor else uncheckedTrackColor,
        animationSpec = tween(
            durationMillis = (260 * motion).toInt().coerceAtLeast(0),
            easing = LpEasing.uxEase,
        ),
        label = "swTrack",
    )

    val clickMod = if (onCheckedChange != null) {
        Modifier.clickable(interactionSource = src, indication = null) { onCheckedChange(!checked) }
    } else Modifier

    Box(
        modifier
            .size(trackWidth, trackHeight)
            .clip(CircleShape)
            .background(trackColor)
            .border(0.6.dp, if (checked) Color.White.copy(alpha = 0.16f) else Color.White.copy(alpha = 0.08f), CircleShape)
            .then(clickMod),
    ) {
        Box(
            Modifier
                .offset(x = knobX, y = pad)
                .size(knobW, baseKnob)
                .shadow(2.dp, CircleShape, ambientColor = Color.Black.copy(alpha = 0.25f))
                .clip(CircleShape)
                .background(thumbColor),
        )
    }
}

// ---------------------------------------------------------------- #007 Play–pause morph

private val PlayPolyL = arrayOf(13f to 8f, 22.5f to 13.6f, 22.5f to 26.4f, 13f to 32f)
private val PlayPolyR = arrayOf(22.5f to 13.6f, 32f to 20f, 32f to 20f, 22.5f to 26.4f)
private val PausePolyL = arrayOf(11f to 9f, 17f to 9f, 17f to 31f, 11f to 31f)
private val PausePolyR = arrayOf(23f to 9f, 29f to 9f, 29f to 31f, 23f to 31f)

/**
 * 移植自 Lucian UX/UI Prompt #007 (Play–pause morph)：
 * 严格保留 #007 的 40×40 双多边形顶点插值与 420ms back-out 回弹曲线，
 * 播放三角平滑裂开成暂停双杠，暂停时合拢回播放三角。
 */
@Composable
fun LucianPlayPauseMorph(
    playing: Boolean,
    tint: Color = Color.White,
    modifier: Modifier = Modifier.size(26.dp),
) {
    val motion = LocalMotionScale.current
    val backOut = remember {
        androidx.compose.animation.core.Easing { x ->
            val u = x - 1f
            1f + 2.2f * u * u * u + 1.2f * u * u
        }
    }
    val progress by animateFloatAsState(
        targetValue = if (playing) 1f else 0f,
        animationSpec = tween(
            durationMillis = (420 * motion).toInt().coerceAtLeast(0),
            easing = backOut,
        ),
        label = "playPauseMorph",
    )
    val pathL = remember { Path() }
    val pathR = remember { Path() }

    Canvas(modifier) {
        val sx = size.width / 40f
        val sy = size.height / 40f
        val t = progress
        fun fillPoly(p: Path, from: Array<Pair<Float, Float>>, to: Array<Pair<Float, Float>>) {
            p.reset()
            for (i in from.indices) {
                val x = (from[i].first + (to[i].first - from[i].first) * t) * sx
                val y = (from[i].second + (to[i].second - from[i].second) * t) * sy
                if (i == 0) p.moveTo(x, y) else p.lineTo(x, y)
            }
            p.close()
        }
        fillPoly(pathL, PlayPolyL, PausePolyL)
        fillPoly(pathR, PlayPolyR, PausePolyR)
        val stroke = Stroke(width = (1.8f * sx).coerceAtLeast(1f), join = StrokeJoin.Round)
        drawPath(pathL, color = tint, style = Fill)
        drawPath(pathL, color = tint, style = stroke)
        drawPath(pathR, color = tint, style = Fill)
        drawPath(pathR, color = tint, style = stroke)
    }
}

// ---------------------------------------------------------------- #416 / #039 Sliding pill tabs

/**
 * 移植自 Lucian UX/UI Prompt #416 (Tabs) & #039 (Sliding pill tabs)：
 * 切换分段时，指示胶囊前缘先冲到位（240ms）、尾缘以 `cubic-bezier(0.3, 1.25, 0.45, 1)` 弹性追上（420ms），
 * 形成如水滴果冻般拉长再收拢的真实物理触感。
 */
@Composable
fun LucianSlidingSegmented(
    options: List<String>,
    selectedIndex: Int,
    onSelect: (Int) -> Unit,
    modifier: Modifier = Modifier,
) {
    val c = Lp.colors
    val motion = LocalMotionScale.current
    val count = options.size.coerceAtLeast(1)
    val safeIdx = selectedIndex.coerceIn(0, count - 1)

    var prevIdx by remember { mutableIntStateOf(safeIdx) }
    val goingRight = safeIdx >= prevIdx
    LaunchedEffect(safeIdx) { prevIdx = safeIdx }

    val targetL = safeIdx.toFloat() / count.toFloat()
    val targetR = (safeIdx + 1).toFloat() / count.toFloat()

    val animL = animateFloatAsState(
        targetValue = targetL,
        animationSpec = tween(
            durationMillis = ((if (goingRight) 420 else 240) * motion).toInt().coerceAtLeast(0),
            easing = LpEasing.uxTab,
        ),
        label = "segL",
    )
    val animR = animateFloatAsState(
        targetValue = targetR,
        animationSpec = tween(
            durationMillis = ((if (goingRight) 240 else 420) * motion).toInt().coerceAtLeast(0),
            easing = LpEasing.uxTab,
        ),
        label = "segR",
    )

    val outerShape = RoundedCornerShape(12.dp)
    val thumbShape = RoundedCornerShape(9.dp)

    Box(
        modifier
            .fillMaxWidth()
            .clip(outerShape)
            .background(c.s2)
            .border(0.6.dp, c.line, outerShape)
            .padding(3.dp)
            .drawBehind {
                val l = animL.value.coerceIn(0f, 1f)
                val minW = 1f / count
                val leftPx = size.width * l
                val pillW = (size.width * (animR.value - l).coerceAtLeast(minW))
                    .coerceAtMost((size.width - leftPx).coerceAtLeast(0f))
                val cr = 9.dp.toPx()
                drawRoundRect(
                    color = c.acc,
                    topLeft = Offset(leftPx, 0f),
                    size = Size(pillW, size.height),
                    cornerRadius = CornerRadius(cr, cr),
                )
            },
    ) {
        Row(Modifier.fillMaxWidth().height(36.dp), verticalAlignment = Alignment.CenterVertically) {
            options.forEachIndexed { idx, label ->
                val on = idx == safeIdx
                val fg by animateColorAsState(
                    targetValue = if (on) c.accFg else c.fg2,
                    animationSpec = tween(durationMillis = (200 * motion).toInt().coerceAtLeast(0), easing = LpEasing.uxEase),
                    label = "segFg",
                )
                Box(
                    Modifier
                        .weight(1f)
                        .fillMaxHeight()
                        .clip(thumbShape)
                        .pressable({ if (!on) onSelect(idx) }),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        label,
                        color = fg,
                        fontSize = 13.sp,
                        fontWeight = if (on) FontWeight.SemiBold else FontWeight.Medium,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
        }
    }
}

// ---------------------------------------------------------------- #459 Dynamic Island Skip Pill

/**
 * 移植自 Lucian UX/UI Prompt #459 (Dynamic Island)：
 * 影院纯黑灵动胶囊 + 1dp 微亮描边 + 暖橙状态徽章 + 按压微缩回弹，用于播放页跳过片头/片尾提示。
 */
@Composable
fun LucianDynamicSkipPill(
    label: String,
    accent: Color = Color(0xFFFF9436),
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    Row(
        modifier
            .shadow(16.dp, CircleShape, ambientColor = Color.Black.copy(alpha = 0.55f), spotColor = Color.Black.copy(alpha = 0.6f))
            .clip(CircleShape)
            .background(Color(0xEB09090C))
            .border(1.dp, accent.copy(alpha = 0.45f), CircleShape)
            .pressable(onClick)
            .padding(start = 10.dp, end = 16.dp, top = 8.dp, bottom = 8.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Box(
            Modifier.size(24.dp).clip(CircleShape).background(accent.copy(alpha = 0.22f)),
            contentAlignment = Alignment.Center,
        ) {
            Icon(LpIcons.forward, null, Modifier.size(14.dp), tint = accent)
        }
        Text(
            label,
            color = Color.White,
            fontSize = 13.5.sp,
            fontWeight = FontWeight.SemiBold,
            maxLines = 1,
        )
    }
}

// ---------------------------------------------------------------- #017 Tilting value bubble

/**
 * 移植自 Lucian UX/UI Prompt #017 (Tilting value bubble slider)：
 * 拖动进度时依据实时方向与速度让时间气泡轻度倾斜（限幅 ±14°），停手 90ms 后以 `--ux-spring` 弹性回正。
 */
@Composable
fun LucianTiltingSeekBubble(
    currentSecs: Double,
    deltaSecs: Double,
    formattedTime: String,
    formattedDelta: String,
    accent: Color = Color(0xFFFF9436),
    modifier: Modifier = Modifier,
) {
    val motion = LocalMotionScale.current
    var prevPos by remember { mutableFloatStateOf(currentSecs.toFloat()) }
    var targetTilt by remember { mutableFloatStateOf(0f) }

    LaunchedEffect(currentSecs) {
        val diff = currentSecs.toFloat() - prevPos
        prevPos = currentSecs.toFloat()
        if (motion > 0f && kotlin.math.abs(diff) > 0.05f) {
            targetTilt = (-diff * 1.8f).coerceIn(-12f, 12f)
            delay(90L)
            targetTilt = 0f
        }
    }

    val tilt by animateFloatAsState(
        targetValue = targetTilt,
        animationSpec = tween(
            durationMillis = (if (targetTilt == 0f) 460 else 110).let { (it * motion).toInt().coerceAtLeast(0) },
            easing = if (targetTilt == 0f) LpEasing.uxSpring else LinearEasing,
        ),
        label = "seekTilt",
    )

    Row(
        modifier
            .graphicsLayer {
                rotationZ = tilt
                transformOrigin = TransformOrigin(0.5f, 1f)
            }
            .shadow(16.dp, RoundedCornerShape(14.dp), ambientColor = Color.Black.copy(alpha = 0.5f))
            .clip(RoundedCornerShape(14.dp))
            .background(Color(0xEB0E0E11))
            .border(1.dp, Color.White.copy(alpha = 0.16f), RoundedCornerShape(14.dp))
            .padding(horizontal = 18.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Text(
            formattedTime,
            color = Color.White,
            fontSize = 18.sp,
            fontWeight = FontWeight.SemiBold,
        )
        Text(
            "${if (deltaSecs >= 0.0) "+" else "−"}$formattedDelta",
            color = accent,
            fontSize = 14.sp,
            fontWeight = FontWeight.SemiBold,
        )
    }
}

// ---------------------------------------------------------------- #435 Toast card with countdown bar

/**
 * 移植自 Lucian UX/UI Prompt #435 (Toast notifications)：
 * 圆角卡片 + 左侧状态圆徽 + 底部 2dp 线性倒计时进度细条，统一应用于手机端与 TV 端反馈。
 */
@Composable
fun LucianToastCard(
    text: String,
    isError: Boolean = false,
    durationMs: Int = 3000,
    surfaceColor: Color = Lp.colors.s2,
    borderColor: Color = Lp.colors.line2,
    textColor: Color = Lp.colors.fg,
    accentColor: Color = Lp.colors.acc,
    errorColor: Color = Lp.colors.bad,
    modifier: Modifier = Modifier,
) {
    val motion = LocalMotionScale.current
    val progress = remember(text, isError) { Animatable(1f) }
    LaunchedEffect(text, isError, durationMs, motion) {
        progress.snapTo(1f)
        if (motion > 0f && durationMs > 0) {
            progress.animateTo(
                targetValue = 0f,
                animationSpec = tween(durationMillis = durationMs, easing = LinearEasing),
            )
        }
    }

    val badgeTone = if (isError) errorColor else accentColor
    val shape = RoundedCornerShape(15.dp)

    Box(
        modifier
            .width(IntrinsicSize.Max)
            .widthIn(min = 128.dp, max = 380.dp)
            .shadow(16.dp, shape, ambientColor = Color.Black.copy(alpha = 0.35f), spotColor = Color.Black.copy(alpha = 0.4f))
            .clip(shape)
            .background(if (isError) Color(0xF0281316) else surfaceColor)
            .border(0.8.dp, if (isError) errorColor.copy(alpha = 0.45f) else borderColor, shape),
    ) {
        Row(
            Modifier.padding(start = 13.dp, end = 17.dp, top = 11.dp, bottom = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            Box(
                Modifier.size(20.dp).clip(CircleShape).background(badgeTone.copy(alpha = 0.2f)),
                contentAlignment = Alignment.Center,
            ) {
                Box(Modifier.size(7.dp).clip(CircleShape).background(badgeTone))
            }
            Text(
                text,
                color = if (isError) Color.White else textColor,
                fontSize = 13.5.sp,
                fontWeight = FontWeight.Medium,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
        }
        // #435 底部 2dp 倒计时细光条
        if (motion > 0f) {
            Box(
                Modifier
                    .align(Alignment.BottomStart)
                    .padding(horizontal = 14.dp)
                    .fillMaxWidth()
                    .height(2.dp)
                    .graphicsLayer {
                        scaleX = progress.value
                        transformOrigin = TransformOrigin(0f, 0.5f)
                    }
                    .clip(CircleShape)
                    .background(badgeTone.copy(alpha = 0.82f)),
            )
        }
    }
}

// ---------------------------------------------------------------- #022 Heart burst like

private val HeartBurstColors = listOf(
    Color(0xFFFF4D6D) to Color(0xFFFFB26B),
    Color(0xFF8B6CFF) to Color(0xFFFF7A93),
    Color(0xFFFFB547) to Color(0xFF22C3A6),
    Color(0xFFFF4D6D) to Color(0xFF8B6CFF),
    Color(0xFF22C3A6) to Color(0xFFFFB547),
    Color(0xFFFF7A93) to Color(0xFF3D8BFF),
    Color(0xFF3D8BFF) to Color(0xFFFF4D6D),
)

/**
 * 移植自 Lucian UX/UI Prompt #022 (Heart burst like)：
 * 收藏瞬间爱心先蓄力下蹲（0.72×）再跃起回弹（1.24× → 0.94× → 1×，700ms），
 * 同时绽放 #FF7A93 脉冲光环与 7 组彩色粒子；遵守系统 `LocalMotionScale`。
 */
@Composable
fun LucianHeartBurstButton(
    liked: Boolean,
    onClick: () -> Unit,
    tint: Color,
    likedColor: Color = Color(0xFFFF4D6D),
    iconSize: Dp = 20.dp,
    modifier: Modifier = Modifier,
) {
    val motion = LocalMotionScale.current
    val burst = remember { Animatable(0f) }
    var prevLiked by remember { mutableStateOf(liked) }
    var bursting by remember { mutableStateOf(false) }

    LaunchedEffect(liked) {
        val turnedOn = liked && !prevLiked
        prevLiked = liked
        if (turnedOn && motion > 0f) {
            bursting = true
            burst.snapTo(0f)
            burst.animateTo(
                1f,
                animationSpec = tween(
                    durationMillis = (700 * motion).toInt().coerceAtLeast(1),
                    easing = LinearEasing,
                ),
            )
            bursting = false
        }
    }

    val t = if (bursting) burst.value else 0f
    val heartScale = when {
        !bursting -> 1f
        t < 0.18f -> 1f - 0.28f * (t / 0.18f)
        t < 0.48f -> 0.72f + 0.52f * ((t - 0.18f) / 0.30f)
        t < 0.70f -> 1.24f - 0.30f * ((t - 0.48f) / 0.22f)
        else -> 0.94f + 0.06f * ((t - 0.70f) / 0.30f)
    }

    Box(
        modifier
            .size(40.dp)
            .pressable(onClick),
        contentAlignment = Alignment.Center,
    ) {
        if (bursting) {
            Canvas(Modifier.requiredSize(56.dp)) {
                val cx = size.width / 2f
                val cy = size.height / 2f
                val maxR = size.minDimension / 2f

                // #022 脉冲扩散环（0.10..0.72）
                if (t in 0.10f..0.72f) {
                    val rp = ((t - 0.10f) / 0.62f).coerceIn(0f, 1f)
                    val radius = maxR * (0.28f + 0.66f * rp)
                    val strokeW = (5.dp.toPx() * (1f - rp)).coerceAtLeast(0.5f)
                    drawCircle(
                        color = Color(0xFFFF7A93).copy(alpha = (1f - rp) * 0.9f),
                        radius = radius,
                        center = Offset(cx, cy),
                        style = Stroke(width = strokeW),
                    )
                }

                // #022 7 组 14 颗彩色粒子放射飞散（0.18..1.00）
                if (t >= 0.18f) {
                    val fp = ((t - 0.18f) / 0.82f).coerceIn(0f, 1f)
                    val ease = 1f - (1f - fp) * (1f - fp)
                    val alpha = (1f - fp).coerceIn(0f, 1f)
                    val d1 = maxR * (0.45f + 0.55f * ease)
                    val d2 = maxR * (0.38f + 0.46f * ease)
                    val r1 = 2.6.dp.toPx() * (1f - 0.78f * fp)
                    val r2 = 1.8.dp.toPx() * (1f - 0.78f * fp)
                    HeartBurstColors.forEachIndexed { idx, (c1, c2) ->
                        val ang = (idx * (360.0 / HeartBurstColors.size) - 90.0) * PI / 180.0
                        val ang2 = ang + 0.22
                        drawCircle(
                            color = c1.copy(alpha = alpha),
                            radius = r1,
                            center = Offset(cx + (cos(ang) * d1).toFloat(), cy + (sin(ang) * d1).toFloat()),
                        )
                        drawCircle(
                            color = c2.copy(alpha = alpha),
                            radius = r2,
                            center = Offset(cx + (cos(ang2) * d2).toFloat(), cy + (sin(ang2) * d2).toFloat()),
                        )
                    }
                }
            }
        }

        Icon(
            if (liked) LpIcons.heartOn else LpIcons.heart,
            contentDescription = if (liked) "取消收藏" else "收藏",
            modifier = Modifier
                .size(iconSize)
                .graphicsLayer { scaleX = heartScale; scaleY = heartScale },
            tint = if (liked) likedColor else tint,
        )
    }
}

// ---------------------------------------------------------------- #018 Rolling quantity stepper

/**
 * 移植自 Lucian UX/UI Prompt #018 (Rolling quantity stepper)：
 * 增减时数值像里程表一样沿方向纵向弹性滚动（550ms `--ux-spring`）；触及上下限时整颗胶囊水平摇头提示（420ms）。
 */
@Composable
fun LucianOdometerStepper(
    valueText: String,
    valueKey: Double,
    canDecrease: Boolean,
    canIncrease: Boolean,
    onDecrease: () -> Unit,
    onIncrease: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val c = Lp.colors
    val motion = LocalMotionScale.current
    val scope = rememberCoroutineScope()
    val shakeX = remember { Animatable(0f) }
    var lastVal by remember { mutableStateOf(valueKey) }
    val goingUp = valueKey >= lastVal
    LaunchedEffect(valueKey) { lastVal = valueKey }

    fun triggerShake() {
        if (motion <= 0f) return
        scope.launch {
            val d = (70 * motion).toInt().coerceAtLeast(16)
            shakeX.snapTo(0f)
            shakeX.animateTo(-6f, tween(d, easing = LpEasing.uxEase))
            shakeX.animateTo(5f, tween(d, easing = LpEasing.uxEase))
            shakeX.animateTo(-3f, tween(d, easing = LpEasing.uxEase))
            shakeX.animateTo(2f, tween(d, easing = LpEasing.uxEase))
            shakeX.animateTo(0f, tween(d, easing = LpEasing.uxEase))
        }
    }

    val shape = RoundedCornerShape(R.pill)
    Row(
        modifier
            .graphicsLayer { translationX = shakeX.value.dp.toPx() }
            .clip(shape)
            .background(c.s2)
            .border(0.6.dp, c.line, shape)
            .padding(3.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Box(
            Modifier
                .size(32.dp)
                .clip(CircleShape)
                .background(c.s1.copy(alpha = if (canDecrease) 0.9f else 0.4f))
                .pressable({ if (canDecrease) onDecrease() else triggerShake() }),
            contentAlignment = Alignment.Center,
        ) {
            Icon(LpIcons.minus, "减少", Modifier.size(16.dp), tint = if (canDecrease) c.fg else c.fg3)
        }

        AnimatedContent(
            targetState = valueText,
            transitionSpec = {
                val dur = (360 * motion).toInt().coerceAtLeast(0)
                val dir = if (goingUp) 1 else -1
                (slideInVertically(tween(dur, easing = LpEasing.uxSpring)) { it * dir } +
                    fadeIn(tween((dur * 0.65f).toInt()))) togetherWith
                    (slideOutVertically(tween(dur, easing = LpEasing.uxEase)) { -it * dir } +
                        fadeOut(tween((dur * 0.55f).toInt())))
            },
            contentAlignment = Alignment.Center,
            modifier = Modifier
                .widthIn(min = 48.dp, max = 78.dp)
                .padding(horizontal = 4.dp),
            label = "odometer",
        ) { txt ->
            Text(
                txt,
                color = c.fg,
                fontSize = 13.5.sp,
                fontWeight = FontWeight.SemiBold,
                textAlign = TextAlign.Center,
                maxLines = 1,
                softWrap = false,
                overflow = TextOverflow.Ellipsis,
            )
        }

        Box(
            Modifier
                .size(32.dp)
                .clip(CircleShape)
                .background(if (canIncrease) c.acc else c.s1.copy(alpha = 0.4f))
                .pressable({ if (canIncrease) onIncrease() else triggerShake() }),
            contentAlignment = Alignment.Center,
        ) {
            Icon(LpIcons.plus, "增加", Modifier.size(16.dp), tint = if (canIncrease) c.accFg else c.fg3)
        }
    }
}

// ---------------------------------------------------------------- #019 Interest chips multi-select

/**
 * 移植自 Lucian UX/UI Prompt #019 (Interest chips multi-select)：
 * 选中时对勾从左侧以 `--ux-spring` 弹性滑出并点亮药丸底色，触控按压即时回弹。
 */
@Composable
fun LucianFilterChip(
    label: String,
    selected: Boolean,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val c = Lp.colors
    val motion = LocalMotionScale.current
    val bg by animateColorAsState(
        targetValue = if (selected) c.acc else c.s2,
        animationSpec = tween((260 * motion).toInt().coerceAtLeast(0), easing = LpEasing.uxEase),
        label = "chipBg",
    )
    val fg by animateColorAsState(
        targetValue = if (selected) c.accFg else c.fg2,
        animationSpec = tween((220 * motion).toInt().coerceAtLeast(0), easing = LpEasing.uxEase),
        label = "chipFg",
    )
    val checkW by animateDpAsState(
        targetValue = if (selected) 18.dp else 0.dp,
        animationSpec = tween((420 * motion).toInt().coerceAtLeast(0), easing = LpEasing.uxSpring),
        label = "chipChkW",
    )
    val checkA by animateFloatAsState(
        targetValue = if (selected) 1f else 0f,
        animationSpec = tween((220 * motion).toInt().coerceAtLeast(0), easing = LpEasing.uxEase),
        label = "chipChkA",
    )
    val shape = RoundedCornerShape(R.pill)
    Row(
        modifier
            .height(34.dp)
            .clip(shape)
            .background(bg)
            .border(0.7.dp, if (selected) Color.White.copy(alpha = 0.22f) else c.line2, shape)
            .pressable(onClick)
            .padding(start = if (selected) 10.dp else 14.dp, end = 14.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        if (checkW > 0.5.dp) {
            Box(
                Modifier
                    .width(checkW)
                    .graphicsLayer { alpha = checkA },
                contentAlignment = Alignment.CenterStart,
            ) {
                Icon(LpIcons.check, null, Modifier.size(14.dp), tint = fg)
            }
        }
        Text(
            label,
            color = fg,
            fontSize = 12.5.sp,
            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
            maxLines = 1,
        )
    }
}

// ---------------------------------------------------------------- #043 Stretching pagination

/**
 * 移植自 Lucian UX/UI Prompt #043 (Stretching pagination)：
 * 选集区间 / 分页切换时，高亮胶囊沿目标方向先拉伸前缘（240ms）再弹性收拢尾缘（420ms `uxTab`）。
 */
@Composable
fun LucianStretchingPager(
    labels: List<String>,
    selectedIndex: Int,
    onSelect: (Int) -> Unit,
    modifier: Modifier = Modifier,
) {
    if (labels.isEmpty()) return
    val c = Lp.colors
    val motion = LocalMotionScale.current
    val safeIdx = selectedIndex.coerceIn(0, labels.lastIndex)
    var prevIdx by remember { mutableIntStateOf(safeIdx) }
    val goingRight = safeIdx >= prevIdx
    LaunchedEffect(safeIdx) { prevIdx = safeIdx }

    val itemW = 72.dp
    val pad = 4.dp
    val trackShape = RoundedCornerShape(R.pill)
    val scroll = rememberScrollState()
    val density = androidx.compose.ui.platform.LocalDensity.current
    LaunchedEffect(safeIdx) {
        val targetPx = with(density) { (itemW * (safeIdx - 1).coerceAtLeast(0)).roundToPx() }
        scroll.animateScrollTo(targetPx.coerceIn(0, scroll.maxValue))
    }

    val targetL = safeIdx.toFloat()
    val targetR = (safeIdx + 1).toFloat()
    val animL = animateFloatAsState(
        targetValue = targetL,
        animationSpec = tween(((if (goingRight) 420 else 240) * motion).toInt().coerceAtLeast(0), easing = LpEasing.uxTab),
        label = "pagerL",
    )
    val animR = animateFloatAsState(
        targetValue = targetR,
        animationSpec = tween(((if (goingRight) 240 else 420) * motion).toInt().coerceAtLeast(0), easing = LpEasing.uxTab),
        label = "pagerR",
    )

    Box(
        modifier
            .clip(trackShape)
            .background(c.s2)
            .border(0.6.dp, c.line, trackShape)
            .horizontalScroll(scroll)
            .padding(pad),
    ) {
        Row(
            Modifier.drawBehind {
                val itemPx = itemW.toPx()
                val l = animL.value.coerceAtLeast(0f)
                val pillW = (animR.value - l).coerceAtLeast(1f) * itemPx
                val cr = size.height / 2f
                drawRoundRect(
                    color = c.acc,
                    topLeft = Offset(l * itemPx, 0f),
                    size = Size(pillW, size.height),
                    cornerRadius = CornerRadius(cr, cr),
                )
            },
            verticalAlignment = Alignment.CenterVertically,
        ) {
            labels.forEachIndexed { idx, txt ->
                val on = idx == safeIdx
                val fg by animateColorAsState(
                    targetValue = if (on) c.accFg else c.fg2,
                    animationSpec = tween((200 * motion).toInt().coerceAtLeast(0), easing = LpEasing.uxEase),
                    label = "pgFg",
                )
                Box(
                    Modifier
                        .width(itemW)
                        .height(30.dp)
                        .clip(trackShape)
                        .pressable({ onSelect(idx) }),
                    contentAlignment = Alignment.Center,
                ) {
                    Text(
                        txt,
                        color = fg,
                        fontSize = 12.5.sp,
                        fontWeight = if (on) FontWeight.SemiBold else FontWeight.Medium,
                        maxLines = 1,
                    )
                }
            }
        }
    }
}

// ---------------------------------------------------------------- #415 Breadcrumb

/**
 * 移植自 Lucian UX/UI Prompt #415 (Breadcrumb)：
 * 磨砂托盘 + 柔光当前页胶囊 + 箭头分隔，新增路径层级时自动滚至末尾。
 */
@Composable
fun LucianBreadcrumbBar(
    crumbs: List<String>,
    onJump: (Int) -> Unit,
    modifier: Modifier = Modifier,
) {
    if (crumbs.isEmpty()) return
    val c = Lp.colors
    val scroll = rememberScrollState()
    LaunchedEffect(crumbs.size) {
        scroll.animateScrollTo(scroll.maxValue)
    }
    val railShape = RoundedCornerShape(14.dp)
    Row(
        modifier
            .clip(railShape)
            .background(c.s1)
            .border(0.7.dp, c.line, railShape)
            .horizontalScroll(scroll)
            .padding(horizontal = 6.dp, vertical = 5.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        crumbs.forEachIndexed { idx, label ->
            val current = idx == crumbs.lastIndex
            if (idx > 0) {
                Icon(
                    LpIcons.chevR,
                    null,
                    Modifier.padding(horizontal = 2.dp).size(13.dp),
                    tint = c.fg3,
                )
            }
            val pillShape = RoundedCornerShape(9.dp)
            Box(
                Modifier
                    .clip(pillShape)
                    .background(if (current) c.accDim else Color.Transparent)
                    .pressable({ if (!current) onJump(idx) })
                    .padding(horizontal = 9.dp, vertical = 5.dp),
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    label,
                    color = if (current) c.acc else c.fg2,
                    fontSize = 12.5.sp,
                    fontWeight = if (current) FontWeight.SemiBold else FontWeight.Medium,
                    maxLines = 1,
                )
            }
        }
    }
}

// ---------------------------------------------------------------- #438 Loading to done button spinner

/**
 * 移植自 Lucian UX/UI Prompt #438 (Loading to done button)：
 * 按钮加载态 750ms 顺滑旋转圆弧，不改变按钮宽度、避免布局跳变。
 */
@Composable
fun LucianButtonSpinner(
    color: Color,
    size: Dp = 18.dp,
    modifier: Modifier = Modifier,
) {
    val motion = LocalMotionScale.current
    val angleState = if (motion > 0f) {
        val tr = rememberInfiniteTransition(label = "u438Spin")
        tr.animateFloat(
            initialValue = 0f,
            targetValue = 360f,
            animationSpec = infiniteRepeatable(
                animation = tween(durationMillis = (750 * motion).toInt().coerceAtLeast(200), easing = LinearEasing),
                repeatMode = RepeatMode.Restart,
            ),
            label = "u438Angle",
        )
    } else null

    Box(
        modifier
            .size(size)
            .drawWithCache {
                val stroke = Stroke(width = 2.4.dp.toPx(), cap = StrokeCap.Round)
                val trackColor = color.copy(alpha = 0.28f)
                onDrawBehind {
                    drawCircle(color = trackColor, style = stroke)
                    drawArc(
                        color = color,
                        startAngle = angleState?.value ?: 45f,
                        sweepAngle = 110f,
                        useCenter = false,
                        style = stroke,
                    )
                }
            },
    )
}
