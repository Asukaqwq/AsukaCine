package xyz.linplayer.app.data

import android.content.Context
import androidx.compose.runtime.mutableStateOf

/**
 * **纯呈现的、只属于这一台设备的**偏好。
 *
 * 规矩是「一切持久化归核心层」(`SPEC.md` §8.5),这里是一个有边界的例外:
 * 深浅色覆盖既没有核心层命令能存(`prefs.setPrefs` 只认
 * `audio_lang` / `sub_lang` / `sub_enabled`),也**不该**跨设备同步 ——
 * 手机上想强制深色不代表电视上也要。它和「我在哪一页、滚到哪」是同一类东西。
 *
 * ☠ **这里只放这一类。** 任何有核心层消费点的东西都不许进来:
 * 放进来的那一刻,它就变成一个「设了但核心层不知道」的开关 ——
 * 而那正是本仓库最难查的一类 bug。
 */
object UiPrefs {
    private const val FILE = "lp_ui"
    private const val K_THEME = "theme"
    private const val K_ENGINE = "engine"
    private const val K_FONT = "ui_font"
    const val K_SHOT_TIME = "shot_time"
    const val K_SHOT_LOGO = "shot_logo"
    const val K_SHOT_TIME_POS = "shot_time_pos"
    const val K_SHOT_LOGO_POS = "shot_logo_pos"
    private const val K_LONG_SHOT = "long_shot"
    private const val K_HAS_PLUGIN_THEME = "has_plugin_theme"
    private const val K_BG_PLAY = "bg_play"
    private const val K_AUTO_PIP = "auto_pip"
    private const val K_MOBILE_SEEK_STEP = "mobile_seek_step"
    private const val K_MOBILE_HOLD_SPEED = "mobile_hold_speed"
    private const val K_MOBILE_AUTO_NEXT = "mobile_auto_next"
    private const val K_MATCH_FRAME_RATE = "match_frame_rate"
    private const val K_FXFG_MULT = "fxfg_mult"
    private const val K_FXFG_HALF_FLOW = "fxfg_half_flow"
    private const val K_FXFG_PERF = "fxfg_perf"
    private const val K_FXFG_WIDE = "fxfg_wide"
    private const val K_FXFG_BYPASS = "fxfg_bypass"

    /** Android 11+ Surface.setFrameRate 屏幕刷新率自适应（LTPO 降频省电 + 消除 24p/25p 抖动）。 */
    val matchFrameRate = mutableStateOf(true)

    /** 实验性 FXFG Vulkan Compute 插帧倍率（0=关闭，-1=自动匹配屏幕刷新率，2/3/4=固定倍率）。 */
    val fxfgMult = mutableStateOf(0)
    val fxfgHalfFlow = mutableStateOf(true)
    val fxfgPerf = mutableStateOf(true)
    val fxfgWide = mutableStateOf(false)
    val fxfgBypass = mutableStateOf(false)

    /**
     * 熄屏 / 切后台继续播放音频（非画中画小窗）。
     * 开启后按电源键熄屏或退后台不会自动暂停，由 PlaybackService 持有唤醒锁并提供锁屏/通知栏控制。
     */
    val backgroundPlay = mutableStateOf(false)

    /** 播放中按 Home / 切其他应用时是否自动进入画中画小窗。 */
    val autoPip = mutableStateOf(true)

    /** 手机 / 平板双击画面左右快退/快进步长（秒）。 */
    val mobileSeekStep = mutableStateOf(10)

    /** 手机 / 平板长按画面临时倍速。 */
    val mobileHoldSpeed = mutableStateOf(2.0)

    /** 手机 / 平板播完当前集后是否自动连播下一集。 */
    val mobileAutoNext = mutableStateOf(true)

    /**
     * 冷启动插件主题存在性提示缓存：
     * - `null`（首次记录前）或 `true`：在 `setContent` 前同步向核心层拉取主题，确保首帧一致；
     * - `false`：已确认当前为官方主题，冷启动跳过主线程阻塞 IPC，首帧后异步校对。
     */
    @Volatile
    var hasPluginThemeHint: Boolean? = null; private set

    /** `system` / `dark` / `light`。 */
    val theme = mutableStateOf("system")

    /**
     * 界面字体文件的绝对路径(用户导入的 .ttf/.otf,已复制进应用私有目录)。空 = 系统默认。
     *
     * ★ 它进这里而不是核心层:字体得在**第一帧之前**就拿得到。走核心层是一次异步调用,
     *   表现是每次冷启动先用默认字体画一屏、再整页换字 —— 那比不给这个功能还难看。
     * ★ 存的是**我们自己复制的那一份**,不是用户选中的原始 Uri:
     *   SAF 的 Uri 重启后可能就没权限了,而字体是每次冷启动都要读的东西。
     */
    val uiFont = mutableStateOf("")

    /**
     * 播放键**短按**用哪个内核:`mpv` / `exo`。长按用另一个。
     *
     * ★ 它进这里是因为**「哪个内核能在这台机器上出画面」是设备属性,不是账号属性**
     *   —— 手机上 mpv 出「有声音没画面」不代表电视上也会。跨设备同步它反而害人。
     * ★ 值只是**发给 `player.play` 的一个参数**,核心层不存它,所以不违反
     *   「一切持久化归核心层」:这里没有第二个真相。
     */
    val engine = mutableStateOf("mpv")

    /**
     * 截屏叠加【用户定 2026-09-07】:要不要压上系统时间 / 条目艺术字,各自摆在哪一角。
     *
     * ★ 它们进这里的理由和主题一样:**核心层没有消费点**。截屏整条路
     *   (PixelCopy → 叠字 → 写相册)都在 Kotlin 这一侧,核心层不知道也不需要知道。
     * ★ 位置用四角的字母码 `tl/tr/bl/br` —— 存中文标签的话改一次文案就把用户的设置弄丢了。
     */
    val shotTime = mutableStateOf(true)
    val shotLogo = mutableStateOf(false)
    val shotTimePos = mutableStateOf("br")
    val shotLogoPos = mutableStateOf("tl")

    /**
     * 可滚动的页面上显示「截长屏」按钮【用户 2026-09-10:「方便截图演示」】。
     *
     * ★ 默认关:它是给演示用的,常驻一颗浮标会挡住内容右下角。
     */
    val longShot = mutableStateOf(false)

    /*
     * TV 播放手感(UI_TV.md §7.13「播放」分类后四项)。核心层没有消费点:
     * 快进步长、长按倍速、自动下一集都是遥控器这一侧的行为;选集栏视图是纯呈现(§7.6「持久化在本机」)。
     */
    val tvSeekStep = mutableStateOf(10)
    val tvHoldSpeed = mutableStateOf(3.0)
    val tvAutoNext = mutableStateOf(true)
    /** `compact` / `detail`。 */
    val tvEpisodeView = mutableStateOf("compact")

    /**
     * 壁纸的模糊度与压暗(0~1,官方设置项,对任何壁纸生效,SPEC 11.5)。
     *
     * ★ 进这里而不是核心层:`prefs.setPrefs` 是白名单式的,没有这两项 ——
     *   往它塞等于一个「设了核心层不知道」的开关。糊多少也是这台设备的事。
     */
    val wallBlur = mutableStateOf(0f)
    val wallDim = mutableStateOf(0f)

    fun setWall(ctx: Context, blur: Float, dim: Float) {
        wallBlur.value = blur.coerceIn(0f, 1f)
        wallDim.value = dim.coerceIn(0f, 1f)
        ctx.getSharedPreferences(FILE, Context.MODE_PRIVATE).edit()
            .putFloat("wall_blur", wallBlur.value).putFloat("wall_dim", wallDim.value).apply()
    }

    fun setTv(ctx: Context, key: String, v: Any) {
        val e = ctx.getSharedPreferences(FILE, Context.MODE_PRIVATE).edit()
        when (key) {
            "tv_seek_step" -> { tvSeekStep.value = v as Int; e.putInt(key, v) }
            "tv_hold_speed" -> { tvHoldSpeed.value = v as Double; e.putFloat(key, v.toFloat()) }
            "tv_auto_next" -> { tvAutoNext.value = v as Boolean; e.putBoolean(key, v) }
            "tv_episode_view" -> { tvEpisodeView.value = v as String; e.putString(key, v) }
        }
        e.apply()
    }

    fun load(ctx: Context) {
        val sp = ctx.getSharedPreferences(FILE, Context.MODE_PRIVATE)
        theme.value = sp.getString(K_THEME, "system") ?: "system"
        engine.value = sp.getString(K_ENGINE, "mpv") ?: "mpv"
        uiFont.value = sp.getString(K_FONT, "") ?: ""
        shotTime.value = sp.getBoolean(K_SHOT_TIME, true)
        shotLogo.value = sp.getBoolean(K_SHOT_LOGO, false)
        shotTimePos.value = sp.getString(K_SHOT_TIME_POS, "br") ?: "br"
        shotLogoPos.value = sp.getString(K_SHOT_LOGO_POS, "tl") ?: "tl"
        longShot.value = sp.getBoolean(K_LONG_SHOT, false)
        tvSeekStep.value = sp.getInt("tv_seek_step", 10)
        tvHoldSpeed.value = sp.getFloat("tv_hold_speed", 3f).toDouble()
        tvAutoNext.value = sp.getBoolean("tv_auto_next", true)
        tvEpisodeView.value = sp.getString("tv_episode_view", "compact") ?: "compact"
        wallBlur.value = sp.getFloat("wall_blur", 0f)
        wallDim.value = sp.getFloat("wall_dim", 0f)
        backgroundPlay.value = sp.getBoolean(K_BG_PLAY, false)
        autoPip.value = sp.getBoolean(K_AUTO_PIP, true)
        mobileSeekStep.value = sp.getInt(K_MOBILE_SEEK_STEP, 10).coerceIn(5, 60)
        mobileHoldSpeed.value = sp.getFloat(K_MOBILE_HOLD_SPEED, 2f).toDouble().coerceIn(1.25, 4.0)
        mobileAutoNext.value = sp.getBoolean(K_MOBILE_AUTO_NEXT, true)
        matchFrameRate.value = sp.getBoolean(K_MATCH_FRAME_RATE, true)
        fxfgMult.value = sp.getInt(K_FXFG_MULT, 0).let { if (it == -1 || it in 2..4) it else 0 }
        fxfgHalfFlow.value = sp.getBoolean(K_FXFG_HALF_FLOW, true)
        fxfgPerf.value = sp.getBoolean(K_FXFG_PERF, true)
        fxfgWide.value = sp.getBoolean(K_FXFG_WIDE, false)
        fxfgBypass.value = sp.getBoolean(K_FXFG_BYPASS, false)
        hasPluginThemeHint = if (sp.contains(K_HAS_PLUGIN_THEME)) sp.getBoolean(K_HAS_PLUGIN_THEME, false) else null
    }

    fun setBackgroundPlay(ctx: Context, v: Boolean) {
        backgroundPlay.value = v
        ctx.getSharedPreferences(FILE, Context.MODE_PRIVATE).edit().putBoolean(K_BG_PLAY, v).apply()
    }

    fun setAutoPip(ctx: Context, v: Boolean) {
        autoPip.value = v
        ctx.getSharedPreferences(FILE, Context.MODE_PRIVATE).edit().putBoolean(K_AUTO_PIP, v).apply()
    }

    fun setMobileSeekStep(ctx: Context, secs: Int) {
        val clamped = secs.coerceIn(5, 60)
        mobileSeekStep.value = clamped
        ctx.getSharedPreferences(FILE, Context.MODE_PRIVATE).edit().putInt(K_MOBILE_SEEK_STEP, clamped).apply()
    }

    fun setMobileHoldSpeed(ctx: Context, speed: Double) {
        val clamped = speed.coerceIn(1.25, 4.0)
        mobileHoldSpeed.value = clamped
        ctx.getSharedPreferences(FILE, Context.MODE_PRIVATE).edit().putFloat(K_MOBILE_HOLD_SPEED, clamped.toFloat()).apply()
    }

    fun setMobileAutoNext(ctx: Context, v: Boolean) {
        mobileAutoNext.value = v
        ctx.getSharedPreferences(FILE, Context.MODE_PRIVATE).edit().putBoolean(K_MOBILE_AUTO_NEXT, v).apply()
    }

    fun setMatchFrameRate(ctx: Context, v: Boolean) {
        matchFrameRate.value = v
        ctx.getSharedPreferences(FILE, Context.MODE_PRIVATE).edit().putBoolean(K_MATCH_FRAME_RATE, v).apply()
    }

    fun setFxfgMult(ctx: Context, mult: Int) {
        val v = if (mult == -1 || mult in 2..4) mult else 0
        fxfgMult.value = v
        ctx.getSharedPreferences(FILE, Context.MODE_PRIVATE).edit().putInt(K_FXFG_MULT, v).apply()
    }

    fun setFxfgHalfFlow(ctx: Context, v: Boolean) {
        fxfgHalfFlow.value = v
        ctx.getSharedPreferences(FILE, Context.MODE_PRIVATE).edit().putBoolean(K_FXFG_HALF_FLOW, v).apply()
    }

    fun setFxfgPerf(ctx: Context, v: Boolean) {
        fxfgPerf.value = v
        ctx.getSharedPreferences(FILE, Context.MODE_PRIVATE).edit().putBoolean(K_FXFG_PERF, v).apply()
    }

    fun setFxfgWide(ctx: Context, v: Boolean) {
        fxfgWide.value = v
        ctx.getSharedPreferences(FILE, Context.MODE_PRIVATE).edit().putBoolean(K_FXFG_WIDE, v).apply()
    }

    fun setFxfgBypass(ctx: Context, v: Boolean) {
        fxfgBypass.value = v
        ctx.getSharedPreferences(FILE, Context.MODE_PRIVATE).edit().putBoolean(K_FXFG_BYPASS, v).apply()
    }

    fun setHasPluginThemeHint(ctx: Context, active: Boolean) {
        hasPluginThemeHint = active
        ctx.getSharedPreferences(FILE, Context.MODE_PRIVATE).edit()
            .putBoolean(K_HAS_PLUGIN_THEME, active).apply()
    }

    fun setShotFlag(ctx: Context, key: String, v: Boolean) {
        (if (key == K_SHOT_TIME) shotTime else shotLogo).value = v
        ctx.getSharedPreferences(FILE, Context.MODE_PRIVATE).edit().putBoolean(key, v).apply()
    }

    fun setLongShot(ctx: Context, v: Boolean) {
        longShot.value = v
        ctx.getSharedPreferences(FILE, Context.MODE_PRIVATE).edit().putBoolean(K_LONG_SHOT, v).apply()
    }

    fun setShotPos(ctx: Context, key: String, v: String) {
        (if (key == K_SHOT_TIME_POS) shotTimePos else shotLogoPos).value = v
        ctx.getSharedPreferences(FILE, Context.MODE_PRIVATE).edit().putString(key, v).apply()
    }

    fun setTheme(ctx: Context, v: String) {
        theme.value = v
        ctx.getSharedPreferences(FILE, Context.MODE_PRIVATE).edit().putString(K_THEME, v).apply()
    }

    /**
     * 长按播放键用的内核 —— 短按那个的**另一个**。
     *
     * ★ 只有两个内核,所以「调换位置」就是把短按那个换掉,不需要第二个开关 ——
     *   两个各自能选的话会出现「短按长按都是 mpv」,那时长按等于坏了。
     */
    fun otherEngine(of: String = engine.value): String = if (of == "exo") "mpv" else "exo"

    fun setFont(ctx: Context, path: String) {
        uiFont.value = path
        ctx.getSharedPreferences(FILE, Context.MODE_PRIVATE).edit().putString(K_FONT, path).apply()
    }

    fun setEngine(ctx: Context, v: String) {
        engine.value = v
        ctx.getSharedPreferences(FILE, Context.MODE_PRIVATE).edit().putString(K_ENGINE, v).apply()
    }
}
