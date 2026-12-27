package xyz.linplayer.app.ui.theme

import android.os.Build
import android.provider.Settings
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.ProvidableCompositionLocal
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

/**
 * 设计 token(UI_MOBILE.md §1)。**刻度是枚举不是区间** ——
 * 要用第五种圆角,先改 UI_MOBILE.md §1.3 那张表,别就地写新值。
 */
@Immutable
data class LpColors(
    val bg: Color, val s1: Color, val s2: Color, val s3: Color,
    val line: Color, val line2: Color,
    val fg: Color, val fg2: Color, val fg3: Color,
    val acc: Color, val accDim: Color, val accFg: Color,
    val ok: Color, val warn: Color, val bad: Color,
    val scrim: Color,
    /** 叠在画面上的玻璃底。**写死色号必须带 alpha** —— 不透明的一律进上面那些 token */
    val chip: Color,
    val isDark: Boolean,
)

/*
 * 调色板照 docs 的手机端草稿(Draft 04「去边界」)。
 *
 * ★ **s1/s2/s3 和 line 全是半透明白**,不是不透明色号。
 *   草稿的核心手法是「分层替代描边」—— 卡片靠一层更亮的膜浮起来,
 *   不靠一圈 1px 边框框住。写成不透明色号的话,叠在取色底上就成了一块死灰补丁。
 */
/* 主题 token 是 `var`:插件主题在**第一次组合之前**改它一次(重启生效,D69),
   之后再没人写 —— 做成状态反而要求全站跟着重组,而那一次重组什么也换不了。 */
// Infuse Cinema Dark：纯正中性影院炭黑 + 浮起中性深灰圆角卡片 + Infuse 标志性暖琥珀橙（对齐 Windows 端 tokens.slint）
internal var DarkColors = LpColors(
    bg = Color(0xFF0E0E10),
    s1 = Color(0xFF1A1A1E), s2 = Color(0xFF232328), s3 = Color(0xFF2D2D33),
    line = Color(0x16FFFFFF), line2 = Color(0x28FFFFFF),
    fg = Color(0xFFF5F5F7), fg2 = Color(0xFFA6A6AE), fg3 = Color(0xFF72727A),
    acc = Color(0xFFF58220), accDim = Color(0x28F58220), accFg = Color(0xFFFFFFFF),
    ok = Color(0xFF30D158), warn = Color(0xFFFF9F0A), bad = Color(0xFFFF453A),
    scrim = Color(0xB80E0E10), chip = Color(0xBD1A1A1E), isDark = true,
)

// Infuse Clean Light：Apple 宣纸暖银灰底 + 纯白浮起圆角卡片 + 暖琥珀橙强调色
internal var LightColors = LpColors(
    bg = Color(0xFFF5F5F7),
    s1 = Color(0xFFFFFFFF), s2 = Color(0xFFEBEBEF), s3 = Color(0xFFDCDCE2),
    line = Color(0x141C1C1E), line2 = Color(0x241C1C1E),
    fg = Color(0xFF1C1C1E), fg2 = Color(0xFF5C5C62), fg3 = Color(0xFF8E8E93),
    acc = Color(0xFFE87312), accDim = Color(0x20E87312), accFg = Color(0xFFFFFFFF),
    ok = Color(0xFF248A3D), warn = Color(0xFFFF9500), bad = Color(0xFFD70015),
    scrim = Color(0xB8F5F5F7), chip = Color(0xE8FFFFFF), isDark = false,
)

/** 间距刻度。**允许的值只有这些** */
object Sp {
    val x0 = 0.dp
    var x2 = 2.dp; var x4 = 4.dp; var x6 = 6.dp; var x8 = 8.dp
    var x10 = 10.dp; var x12 = 12.dp; var x16 = 16.dp; var x20 = 20.dp
    var x26 = 26.dp; var x34 = 34.dp; var x48 = 48.dp

    /** 主题密度(`layout.density`)。整把尺一起缩放,启动时调一次。 */
    fun scale(k: Float) {
        x2 *= k; x4 *= k; x6 *= k; x8 *= k; x10 *= k; x12 *= k
        x16 *= k; x20 *= k; x26 *= k; x34 *= k; x48 *= k
    }
}

/** 圆角刻度。10=小件 · 14=卡片 · 18=弹窗面板 · 999=胶囊 */
object LpR {
    val none = 0.dp; var sm = 10.dp; var md = 14.dp; val lg = 18.dp; var pill = 999.dp
}

/** 固定尺寸。超过 48 的偏移不许写字面数字,抽成这里的具名常量 */
object Dim {
    val topBar = 54.dp
    val tabBar = 60.dp
    val tap = 48.dp
    val hairline = 0.6.dp
    val coverLib = 212.dp    // 媒体库库头
    val coverDetail = 260.dp // 剧/影详情页背景图

    /** 底栏总高:四个 Tab + 手势条。内容从底栏上方留白。 */
    val tabClearance = 82.dp
}

@Composable
fun heroHeight(): Dp {
    val h = LocalConfiguration.current.screenHeightDp
    return (h * 0.50f).dp.coerceIn(330.dp, 500.dp)
}

val LocalLpColors = staticCompositionLocalOf { DarkColors }

/**
 * 动效倍率。跟随系统的「移除动画」设置(UI_MOBILE.md §2.4)。
 * 每个动画都要乘它 —— 散着判会漏,所以挂在 CompositionLocal 上。
 */
val LocalMotionScale: ProvidableCompositionLocal<Float> = compositionLocalOf { 1f }

private fun lpTypography(f: FontFamily?) = Typography(
    displayLarge = TextStyle(fontSize = 28.sp, fontWeight = FontWeight.Bold, fontFamily = f),
    titleLarge = TextStyle(fontSize = 20.sp, fontWeight = FontWeight.Bold, fontFamily = f),
    titleMedium = TextStyle(fontSize = 16.sp, fontWeight = FontWeight.SemiBold, fontFamily = f),
    bodyLarge = TextStyle(fontSize = 14.sp, lineHeight = 21.sp, fontFamily = f),
    bodyMedium = TextStyle(fontSize = 13.sp, fontFamily = f),
    labelLarge = TextStyle(fontSize = 12.sp, fontFamily = f),
    labelSmall = TextStyle(fontSize = 11.sp, fontFamily = f),
)

/**
 * 用户导入的界面字体。
 *
 * ☠ **文件不在就当没设过,不许抛。** 路径存在偏好里,而文件可能被清数据、换机恢复
 *   之后就没了 —— 那时整个应用不该起不来,只是回到默认字体。
 * ★ 用 `Typeface.createFromFile` 而不是 Compose 的 `Font(File)`:后者要 API 26,
 *   本应用 minSdk 是 24。
 */
@Composable
private fun userFontFamily(): FontFamily? {
    val path = xyz.linplayer.app.data.UiPrefs.uiFont.value
    return remember(path) {
        if (path.isBlank()) null
        else runCatching {
            val f = java.io.File(path)
            if (f.isFile) FontFamily(android.graphics.Typeface.createFromFile(f)) else null
        }.getOrNull()
    }
}

/**
 * 主题三态:跟随系统 / 强制深色 / 强制浅色。
 *
 * ★ **不用 Material You 动态取色。** 它会把整个界面染成用户壁纸的颜色,
 * 而本产品的底色是「影院沉浸」的一部分。这是主动放弃 M3 的默认能力(UI_MOBILE.md §1.1)。
 */
@Composable
fun LpTheme(
    darkOverride: Boolean? = null,
    content: @Composable () -> Unit,
) {
    val dark = darkOverride ?: isSystemInDarkTheme()
    val c = if (dark) DarkColors else LightColors
    val ctx = LocalContext.current
    val view = androidx.compose.ui.platform.LocalView.current
    androidx.compose.runtime.LaunchedEffect(dark, c.bg, view) {
        val win = (view.context as? android.app.Activity)?.window
        if (win != null) {
            win.decorView.setBackgroundColor(
                android.graphics.Color.argb(
                    (c.bg.alpha * 255).toInt(),
                    (c.bg.red * 255).toInt(),
                    (c.bg.green * 255).toInt(),
                    (c.bg.blue * 255).toInt(),
                )
            )
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                win.isStatusBarContrastEnforced = false
                win.isNavigationBarContrastEnforced = false
            }
            val ctrl = androidx.core.view.WindowCompat.getInsetsController(win, view)
            ctrl.isAppearanceLightStatusBars = !dark
            ctrl.isAppearanceLightNavigationBars = !dark
        }
    }
    val motion = remember(ctx) { animatorScale(ctx) }

    // M3 的 ColorScheme 仍然要给:M3 组件(Slider / Switch / Chip)读的是它。
    // 我们自己的组件读 LocalLpColors,两套值必须一致,否则同一屏上会出现两种蓝
    val scheme = if (dark) darkColorScheme(
        primary = c.acc, onPrimary = c.accFg, background = c.bg, onBackground = c.fg,
        surface = c.s1, onSurface = c.fg, surfaceVariant = c.s2, onSurfaceVariant = c.fg2,
        outline = c.line2, error = c.bad,
    ) else lightColorScheme(
        primary = c.acc, onPrimary = c.accFg, background = c.bg, onBackground = c.fg,
        surface = c.s1, onSurface = c.fg, surfaceVariant = c.s2, onSurfaceVariant = c.fg2,
        outline = c.line2, error = c.bad,
    )

    /* ☠ **光换 Typography 不够。** 全站大半的 `Text(…, fontSize = 13.sp)` 走的是
       `LocalTextStyle`(M3 不把 Typography 灌进去,它的默认值是 `TextStyle.Default`)——
       只改 Typography 的表现是「标题换了字体,正文一个字都没变」。两处一起给。 */
    val family = userFontFamily()
    val typo = remember(family) { lpTypography(family) }
    CompositionLocalProvider(LocalLpColors provides c, LocalMotionScale provides motion) {
        MaterialTheme(colorScheme = scheme, typography = typo) {
            CompositionLocalProvider(
                LocalTextStyle provides LocalTextStyle.current.copy(fontFamily = family),
                content = content,
            )
        }
    }
}

/** 系统的动画时长倍率。开发者选项里关掉动画时是 0f。 */
private fun animatorScale(ctx: android.content.Context): Float = runCatching {
    Settings.Global.getFloat(ctx.contentResolver, Settings.Global.ANIMATOR_DURATION_SCALE, 1f)
}.getOrDefault(1f)

/** 本项目自己的 token 入口。写 `Lp.colors.acc` 而不是 `MaterialTheme.colorScheme.primary`。 */
object Lp {
    val colors: LpColors
        @Composable get() = LocalLpColors.current
}

/** 强制局部暗色影院配色（用于视频播放器浮层面板，不修改系统状态栏/窗口底色）。 */
@Composable
fun LpDarkOverlay(content: @Composable () -> Unit) {
    val c = DarkColors
    val scheme = darkColorScheme(
        primary = c.acc, onPrimary = c.accFg, background = c.bg, onBackground = c.fg,
        surface = c.s1, onSurface = c.fg, surfaceVariant = c.s2, onSurfaceVariant = c.fg2,
        outline = c.line2, error = c.bad,
    )
    CompositionLocalProvider(LocalLpColors provides c) {
        MaterialTheme(colorScheme = scheme, content = content)
    }
}

@Suppress("unused")
internal val sdkAtLeast31 = Build.VERSION.SDK_INT >= 31
