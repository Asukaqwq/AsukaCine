// Lucian UX/UI Prompt #007 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#007
// Lucian UX/UI Prompt #013 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#013
// Lucian UX/UI Prompt #017 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#017
// Lucian UX/UI Prompt #039 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#039
// Lucian UX/UI Prompt #416 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#416
// Lucian UX/UI Prompt #435 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#435
// Lucian UX/UI Prompt #459 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#459
package xyz.linplayer.app.ui.components

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.IntrinsicSize
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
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
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Fill
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.TransformOrigin
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.delay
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

    val animL by animateFloatAsState(
        targetValue = targetL,
        animationSpec = tween(
            durationMillis = ((if (goingRight) 420 else 240) * motion).toInt().coerceAtLeast(0),
            easing = LpEasing.uxTab,
        ),
        label = "segL",
    )
    val animR by animateFloatAsState(
        targetValue = targetR,
        animationSpec = tween(
            durationMillis = ((if (goingRight) 240 else 420) * motion).toInt().coerceAtLeast(0),
            easing = LpEasing.uxTab,
        ),
        label = "segR",
    )

    val outerShape = RoundedCornerShape(12.dp)
    val thumbShape = RoundedCornerShape(9.dp)

    BoxWithConstraints(
        modifier
            .fillMaxWidth()
            .clip(outerShape)
            .background(c.s2)
            .border(0.6.dp, c.line, outerShape)
            .padding(3.dp),
    ) {
        val innerW = maxWidth
        val leftDp = innerW * animL.coerceIn(0f, 1f)
        val widthDp = (innerW * (animR - animL).coerceAtLeast(1f / count)).coerceAtMost(innerW - leftDp)

        Box(
            Modifier
                .offset(x = leftDp)
                .width(widthDp)
                .height(36.dp)
                .clip(thumbShape)
                .background(c.acc),
        )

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
