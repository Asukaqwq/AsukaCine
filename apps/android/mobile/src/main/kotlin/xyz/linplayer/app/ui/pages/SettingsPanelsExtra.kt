package xyz.linplayer.app.ui.pages

import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import xyz.linplayer.app.data.LocalApp
import xyz.linplayer.app.data.ToastKind
import xyz.linplayer.app.data.arr
import xyz.linplayer.app.data.bool
import xyz.linplayer.app.data.dbl
import xyz.linplayer.app.data.long
import xyz.linplayer.app.data.obj
import xyz.linplayer.app.data.str
import xyz.linplayer.app.ui.components.BtnKind
import xyz.linplayer.app.ui.components.Dim2
import xyz.linplayer.app.ui.components.Hairline
import xyz.linplayer.app.ui.components.LpButton
import xyz.linplayer.app.ui.components.LpCell
import xyz.linplayer.app.ui.components.LpDialog
import xyz.linplayer.app.ui.components.LpField
import xyz.linplayer.app.ui.components.OptRow
import xyz.linplayer.app.ui.components.Panel
import xyz.linplayer.app.ui.components.SegRow
import xyz.linplayer.app.ui.components.StepperRow
import xyz.linplayer.app.ui.components.ToneChip
import xyz.linplayer.app.ui.player.DanmakuStyle
import xyz.linplayer.app.ui.player.SubStyle
import xyz.linplayer.app.ui.theme.Sp

private val SUB_LANG_OPTS = listOf(
    "自动（不限）" to "",
    "中文 (zh / chi)" to "zh",
    "简体中文 (chs)" to "chs",
    "繁体中文 (cht)" to "cht",
    "英文 (en)" to "en",
    "日文 (ja)" to "ja",
    "韩文 (ko)" to "ko",
)

private val AUDIO_LANG_OPTS = listOf(
    "自动（不限）" to "",
    "中文 / 国语 (zh)" to "zh",
    "粤语 (yue)" to "yue",
    "日文 (ja)" to "ja",
    "英文 (en)" to "en",
    "韩文 (ko)" to "ko",
)

private val PROXY_TYPES = listOf(
    "不使用" to "none",
    "HTTP" to "http",
    "HTTPS" to "https",
    "SOCKS5" to "socks5",
    "SOCKS4" to "socks4",
)

private val AI_PROVIDERS = listOf(
    "DeepSeek" to "deepseek",
    "OpenAI" to "openai",
    "硅基流动" to "siliconflow",
    "Ollama" to "ollama",
    "自定义" to "custom",
)

private val AI_BILINGUAL_MODES = listOf(
    "双语" to "bilingual",
    "仅译文" to "target_only",
)

private fun langLabel(opts: List<Pair<String, String>>, code: String): String =
    opts.firstOrNull { it.second == code }?.first ?: code.ifBlank { "自动（不限）" }

/**
 * 字幕与音轨：默认选轨语言、字幕样式（与核心层共用 `SubStyle`）、智能选轨正则及 AI 字幕翻译配置。
 */
@Composable
internal fun SubAudioPanel() {
    val app = LocalApp.current
    val scope = rememberCoroutineScope()
    var prefs by remember { mutableStateOf<JsonObject?>(null) }
    var ai by remember { mutableStateOf<JsonObject?>(null) }
    var pickLangKey by remember { mutableStateOf<String?>(null) }
    var editingRegex by remember { mutableStateOf(false) }
    var editingAi by remember { mutableStateOf(false) }
    var testingAi by remember { mutableStateOf(false) }

    LaunchedEffect(Unit) {
        launch { prefs = runCatching { app.call("prefs.getPrefs") }.getOrNull().obj() }
        launch { if (!SubStyle.loaded.value) SubStyle.load(app) }
        launch { ai = runCatching { app.call("prefs.getAiTranslate") }.getOrNull().obj() }
    }

    fun savePref(key: String, v: JsonPrimitive?) {
        val before = prefs
        val next = JsonObject((prefs ?: JsonObject(emptyMap())).toMutableMap().apply {
            put(key, v ?: JsonNull)
        })
        prefs = next
        scope.launch {
            runCatching {
                app.call("prefs.setPrefs", JsonObject(mapOf(key to (v ?: JsonPrimitive("")))))
            }.onSuccess { r -> r.obj()?.let { prefs = it } }
                .onFailure { prefs = before; app.report(it) }
        }
    }

    val subOn = prefs?.let { if (it.containsKey("sub_enabled")) it.bool("sub_enabled") else true } ?: true
    val subLang = prefs.str("sub_lang").orEmpty()
    val audioLang = prefs.str("audio_lang").orEmpty()
    val verRe = prefs.str("version_regex").orEmpty()
    val subRe = prefs.str("sub_regex").orEmpty()
    val audRe = prefs.str("audio_regex").orEmpty()

    Column {
        GroupLabel("默认选轨")
        Panel(Modifier.padding(horizontal = Sp.x16)) {
            LpCell(
                "默认开启字幕",
                sub = "关闭后起播默认不挂载字幕轨（可随时在播放页打开）",
                switch = subOn,
                onSwitch = { savePref("sub_enabled", JsonPrimitive(it)) },
            )
            Hairline()
            LpCell(
                "默认字幕语言",
                value = langLabel(SUB_LANG_OPTS, subLang),
                onClick = { pickLangKey = "sub_lang" },
            )
            Hairline()
            LpCell(
                "默认音轨语言",
                value = langLabel(AUDIO_LANG_OPTS, audioLang),
                onClick = { pickLangKey = "audio_lang" },
            )
        }

        GroupLabel("字幕样式")
        Panel(Modifier.padding(horizontal = Sp.x16)) {
            StepperRow(
                "字幕字号",
                SubStyle.scale.doubleValue,
                0.2,
                4.0,
                0.1,
                { v -> scope.launch { SubStyle.set(app, "scale", v) } },
                sub = "对 mpv、libass 特效字幕与文本字幕全部生效",
                fmt = { "%.1f×".format(it) },
            )
            Hairline()
            StepperRow(
                "字幕位置",
                SubStyle.position.intValue.toDouble(),
                0.0,
                150.0,
                5.0,
                { v -> scope.launch { SubStyle.set(app, "position", v.toInt()) } },
                sub = "0 为顶部、100 为底边，>100 压入底部黑边",
                fmt = { it.toInt().toString() },
            )
            Hairline()
            StepperRow(
                "字幕描边",
                SubStyle.border.doubleValue,
                0.0,
                10.0,
                0.5,
                { v -> scope.launch { SubStyle.set(app, "border_size", v) } },
                sub = "仅对 SRT/VTT 文本字幕生效，ASS 特效字幕保持原样式",
                fmt = { "%.1f".format(it) },
            )
            Hairline()
            LpCell(
                "粗体字幕",
                sub = "仅对文本字幕生效",
                switch = SubStyle.bold.value,
                onSwitch = { v -> scope.launch { SubStyle.set(app, "bold", v) } },
            )
            Hairline()
            LpCell(
                "字号随画面缩放",
                sub = "关闭后按片源分辨率固定字号（mpv 内核生效）",
                switch = SubStyle.scaleByWindow.value,
                onSwitch = { v -> scope.launch { SubStyle.set(app, "scale_by_window", v) } },
            )
        }

        GroupLabel("智能选轨正则")
        Panel(Modifier.padding(horizontal = Sp.x16)) {
            val configured = listOf(verRe, subRe, audRe).count { it.isNotBlank() }
            LpCell(
                "版本 / 字幕 / 音轨匹配规则",
                value = if (configured > 0) "已配 $configured 项" else "未配置",
                sub = "用正则表达式自动挑多版本（如 4K|HEVC）、简繁字幕或特定音轨",
                onClick = { editingRegex = true },
            )
        }

        GroupLabel("AI 字幕翻译")
        Panel(Modifier.padding(horizontal = Sp.x16)) {
            val prov = ai.str("provider").orEmpty().ifBlank { "deepseek" }
            val model = ai.str("model").orEmpty()
            val hasKey = ai.bool("has_api_key")
            LpCell(
                "翻译服务配置",
                value = AI_PROVIDERS.firstOrNull { it.second == prov }?.first ?: prov,
                sub = buildString {
                    append(if (model.isNotBlank()) "模型：$model" else "未填模型")
                    append(" · ")
                    append(if (hasKey) "已配置密钥" else "未填 API Key")
                },
                onClick = { editingAi = true },
            )
            Hairline()
            LpCell(
                "测试翻译连通性",
                value = if (testingAi) "测试中…" else "测试",
                arrow = false,
                onClick = {
                    if (testingAi) return@LpCell
                    testingAi = true
                    scope.launch {
                        runCatching { app.call("prefs.testAiTranslate") }
                            .onSuccess { r ->
                                val o = r.obj()
                                val reply = o.str("reply").orEmpty()
                                val ms = o.long("latency_ms")
                                val msg = buildString {
                                    append("连接正常")
                                    if (ms != null && ms > 0) append("（${ms}ms）")
                                    if (reply.isNotBlank()) append("：$reply")
                                }
                                app.toast(msg, ToastKind.Ok)
                            }
                            .onFailure { app.report(it) }
                        testingAi = false
                    }
                },
            )
        }
        Spacer(Modifier.height(Sp.x20))
    }

    pickLangKey?.let { key ->
        val isSub = key == "sub_lang"
        val opts = if (isSub) SUB_LANG_OPTS else AUDIO_LANG_OPTS
        val cur = if (isSub) subLang else audioLang
        var custom by remember(key, cur) {
            mutableStateOf(if (opts.any { it.second == cur }) "" else cur)
        }
        LpDialog({ pickLangKey = null }, if (isSub) "默认字幕语言" else "默认音轨语言") {
            Column {
                opts.forEach { (label, code) ->
                    OptRow(label, selected = cur == code, onClick = {
                        savePref(key, JsonPrimitive(code))
                        pickLangKey = null
                    })
                }
                Spacer(Modifier.height(Sp.x8))
                LpField(custom, { custom = it }, "自定义语言码（如 zh-CN / jpn / eng）")
                Spacer(Modifier.height(Sp.x10))
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) {
                    LpButton("使用自定义", {
                        savePref(key, JsonPrimitive(custom.trim()))
                        pickLangKey = null
                    }, enabled = custom.isNotBlank())
                }
            }
        }
    }

    if (editingRegex) {
        var vText by remember(verRe) { mutableStateOf(verRe) }
        var sText by remember(subRe) { mutableStateOf(subRe) }
        var aText by remember(audRe) { mutableStateOf(audRe) }
        var err by remember { mutableStateOf<String?>(null) }
        LpDialog({ editingRegex = false }, "智能选轨正则") {
            Column(verticalArrangement = Arrangement.spacedBy(Sp.x10)) {
                Dim2("留空表示不启用；保存前由核心层正则引擎校验。")
                LpField(vText, { vText = it; err = null }, "例：4K|2160p|HEVC", label = "优先版本正则")
                LpField(sText, { sText = it; err = null }, "例：简|CHS|中英", label = "优先字幕正则")
                LpField(aText, { aText = it; err = null }, "例：国语|粤语|日", label = "优先音轨正则")
                if (err != null) Dim2(err!!)
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) {
                    LpButton("取消", { editingRegex = false }, kind = BtnKind.Ghost)
                    Spacer(Modifier.width(Sp.x8))
                    LpButton("保存", {
                        scope.launch {
                            runCatching {
                                app.call(
                                    "player.setTrackRegexes",
                                    args(
                                        "version_regex" to vText.trim(),
                                        "sub_regex" to sText.trim(),
                                        "audio_regex" to aText.trim(),
                                    ),
                                )
                            }.onSuccess { r ->
                                r.obj()?.let { prefs = it }
                                editingRegex = false
                                app.toast("选轨正则已保存", ToastKind.Ok)
                            }.onFailure { e ->
                                err = e.message ?: "正则校验失败"
                            }
                        }
                    })
                }
            }
        }
    }

    if (editingAi) {
        val curAi = ai
        var provider by remember(curAi) { mutableStateOf(curAi.str("provider").orEmpty().ifBlank { "deepseek" }) }
        var baseUrl by remember(curAi) { mutableStateOf(curAi.str("base_url").orEmpty()) }
        var apiKey by remember(curAi) { mutableStateOf("") }
        var model by remember(curAi) { mutableStateOf(curAi.str("model").orEmpty()) }
        var targetLang by remember(curAi) { mutableStateOf(curAi.str("target_lang").orEmpty().ifBlank { "简体中文" }) }
        var bilingual by remember(curAi) { mutableStateOf(curAi.str("bilingual_mode").orEmpty().ifBlank { "bilingual" }) }
        var concurrency by remember(curAi) { mutableStateOf((curAi.long("concurrency") ?: 4L).coerceIn(1L, 6L).toDouble()) }
        val presets = remember(curAi) { curAi?.get("presets").arr().mapNotNull { it.obj() } }

        LpDialog({ editingAi = false }, "AI 字幕翻译配置") {
            Column(verticalArrangement = Arrangement.spacedBy(Sp.x10)) {
                Dim2("服务商")
                Row(
                    Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()),
                    horizontalArrangement = Arrangement.spacedBy(Sp.x8),
                ) {
                    AI_PROVIDERS.forEach { (label, code) ->
                        ToneChip(label, on = provider == code) {
                            provider = code
                            presets.firstOrNull { it.str("id") == code }?.let { preset ->
                                preset.str("default_base_url")?.takeIf { it.isNotBlank() }?.let { baseUrl = it }
                                preset.str("default_model")?.takeIf { it.isNotBlank() }?.let { model = it }
                            }
                        }
                    }
                }
                LpField(baseUrl, { baseUrl = it }, "https://api.deepseek.com", label = "接口地址 (Base URL)")
                LpField(
                    apiKey,
                    { apiKey = it },
                    if (curAi.bool("has_api_key")) "留空保持现有密钥（${curAi.str("api_key_masked").orEmpty()}）" else "输入 API Key",
                    label = "API Key",
                    password = true,
                )
                LpField(model, { model = it }, "deepseek-chat / gpt-4o-mini", label = "模型名称")
                LpField(targetLang, { targetLang = it }, "简体中文", label = "目标语言")
                SegRow(
                    "输出模式",
                    AI_BILINGUAL_MODES.map { it.first },
                    AI_BILINGUAL_MODES.firstOrNull { it.second == bilingual }?.first ?: "双语",
                    { l -> bilingual = AI_BILINGUAL_MODES.firstOrNull { it.first == l }?.second ?: "bilingual" },
                )
                StepperRow(
                    "并发数",
                    concurrency,
                    1.0,
                    6.0,
                    1.0,
                    { concurrency = it },
                    sub = "核心层支持 1~6 路并发翻译",
                    fmt = { it.toInt().toString() },
                )
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) {
                    LpButton("取消", { editingAi = false }, kind = BtnKind.Ghost)
                    Spacer(Modifier.width(Sp.x8))
                    LpButton("保存", {
                        scope.launch {
                            val payload = buildMap<String, Any> {
                                put("provider", provider)
                                put("base_url", baseUrl.trim())
                                if (apiKey.isNotBlank()) put("api_key", apiKey.trim())
                                put("model", model.trim())
                                put("target_lang", targetLang.trim().ifBlank { "简体中文" })
                                put("bilingual_mode", bilingual)
                                put("concurrency", concurrency.toInt())
                            }
                            runCatching { app.call("prefs.setAiTranslate", args(*payload.entries.map { it.key to it.value }.toTypedArray())) }
                                .onSuccess { r ->
                                    r.obj()?.let { ai = it }
                                    editingAi = false
                                    app.toast("AI 翻译配置已保存", ToastKind.Ok)
                                }
                                .onFailure { app.report(it) }
                        }
                    })
                }
            }
        }
    }
}

/**
 * 弹幕默认开关与 9 项排版样式（嵌在弹幕设置页顶部，和播放页内弹幕样式共用同一份核心配置）。
 */
@Composable
internal fun DanmakuStyleSection() {
    val app = LocalApp.current
    val scope = rememberCoroutineScope()
    LaunchedEffect(Unit) {
        if (!DanmakuStyle.loaded.value) DanmakuStyle.load(app)
    }

    val areaLabel = when {
        DanmakuStyle.area.doubleValue <= 0.3 -> "四分之一"
        DanmakuStyle.area.doubleValue <= 0.6 -> "半屏"
        else -> "全屏"
    }

    GroupLabel("默认显示与样式")
    Panel(Modifier.padding(horizontal = Sp.x16)) {
        LpCell(
            "默认开启弹幕",
            sub = "起播时自动匹配并显示弹幕",
            switch = DanmakuStyle.enabled.value,
            onSwitch = { v ->
                DanmakuStyle.enabled.value = v
                scope.launch {
                    runCatching { app.call("prefs.setPrefs", args("danmaku_enabled" to v)) }
                        .onFailure { DanmakuStyle.enabled.value = !v; app.report(it) }
                }
            },
        )
        Hairline()
        SegRow(
            "显示区域",
            listOf("四分之一", "半屏", "全屏"),
            areaLabel,
            { l ->
                val v = when (l) {
                    "四分之一" -> 0.25
                    "半屏" -> 0.5
                    else -> 1.0
                }
                scope.launch { DanmakuStyle.set(app, "area", v) }
            },
        )
        Hairline()
        StepperRow(
            "弹幕字号",
            DanmakuStyle.scale.doubleValue,
            0.5,
            2.5,
            0.1,
            { v -> scope.launch { DanmakuStyle.set(app, "scale", v) } },
            fmt = { "%.1f×".format(it) },
        )
        Hairline()
        StepperRow(
            "不透明度",
            DanmakuStyle.opacity.doubleValue,
            0.1,
            1.0,
            0.1,
            { v -> scope.launch { DanmakuStyle.set(app, "opacity", v) } },
            fmt = { "${(it * 100).toInt()}%" },
        )
        Hairline()
        StepperRow(
            "滚动速度",
            DanmakuStyle.speed.doubleValue,
            0.5,
            2.5,
            0.1,
            { v -> scope.launch { DanmakuStyle.set(app, "speed", v) } },
            fmt = { "%.1f×".format(it) },
        )
        Hairline()
        StepperRow(
            "顶部最大行数",
            DanmakuStyle.topLines.intValue.toDouble(),
            0.0,
            20.0,
            1.0,
            { v -> scope.launch { DanmakuStyle.set(app, "top_lines", v.toInt()) } },
            sub = "设为 0 隐藏顶部固定弹幕",
            fmt = { it.toInt().toString() },
        )
        Hairline()
        StepperRow(
            "底部最大行数",
            DanmakuStyle.bottomLines.intValue.toDouble(),
            0.0,
            20.0,
            1.0,
            { v -> scope.launch { DanmakuStyle.set(app, "bottom_lines", v.toInt()) } },
            sub = "设为 0 隐藏底部固定弹幕",
            fmt = { it.toInt().toString() },
        )
        Hairline()
        LpCell(
            "合并重复弹幕",
            switch = DanmakuStyle.merge.value,
            onSwitch = { v -> scope.launch { DanmakuStyle.set(app, "merge", v) } },
        )
        Hairline()
        LpCell(
            "粗体弹幕",
            switch = DanmakuStyle.bold.value,
            onSwitch = { v -> scope.launch { DanmakuStyle.set(app, "bold", v) } },
        )
        Hairline()
        LpCell(
            "进度条高能热力图",
            switch = DanmakuStyle.heatmap.value,
            onSwitch = { v -> scope.launch { DanmakuStyle.set(app, "heatmap", v) } },
        )
    }
}

/**
 * 网络代理设置（`prefs.getProxy` / `prefs.setProxy`，保存后内核立刻作废旧连接池生效）。
 */
@Composable
internal fun NetworkProxyPanel() {
    val app = LocalApp.current
    val scope = rememberCoroutineScope()
    var type by remember { mutableStateOf("none") }
    var host by remember { mutableStateOf("") }
    var port by remember { mutableStateOf("") }
    var user by remember { mutableStateOf("") }
    var pass by remember { mutableStateOf("") }
    var proxyMedia by remember { mutableStateOf(false) }
    var loaded by remember { mutableStateOf(false) }
    var saving by remember { mutableStateOf(false) }

    LaunchedEffect(Unit) {
        val o = runCatching { app.call("prefs.getProxy") }.getOrNull().obj()
        if (o != null) {
            type = o.str("type")?.ifBlank { "none" } ?: "none"
            host = o.str("host").orEmpty()
            port = o.long("port")?.takeIf { it > 0 }?.toString().orEmpty()
            user = o.str("username").orEmpty()
            pass = o.str("password").orEmpty()
            proxyMedia = o.bool("proxy_media")
        }
        loaded = true
    }

    fun saveProxy(targetType: String = type) {
        saving = true
        val portNum = port.trim().toIntOrNull() ?: 0
        val cfg = JsonObject(
            mapOf(
                "type" to JsonPrimitive(targetType),
                "host" to JsonPrimitive(host.trim()),
                "port" to JsonPrimitive(portNum),
                "username" to JsonPrimitive(user.trim()),
                "password" to JsonPrimitive(pass),
                "proxy_media" to JsonPrimitive(proxyMedia),
            )
        )
        scope.launch {
            runCatching { app.call("prefs.setProxy", JsonObject(mapOf("config" to cfg))) }
                .onSuccess {
                    type = targetType
                    app.toast(if (targetType == "none") "已关闭代理" else "代理配置已生效", ToastKind.Ok)
                }
                .onFailure { app.report(it) }
            saving = false
        }
    }

    Column {
        Panel(Modifier.padding(Sp.x16)) {
            Column(Modifier.padding(Sp.x16), verticalArrangement = Arrangement.spacedBy(Sp.x10)) {
                Dim2("代理类型（保存后立刻对 Emby 接口、封面与外网查询生效）")
                Row(
                    Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()),
                    horizontalArrangement = Arrangement.spacedBy(Sp.x8),
                ) {
                    PROXY_TYPES.forEach { (label, code) ->
                        ToneChip(label, on = type == code) {
                            type = code
                            if (code == "none" && loaded) saveProxy("none")
                        }
                    }
                }
            }
            if (type != "none") {
                Hairline()
                Column(Modifier.padding(Sp.x16), verticalArrangement = Arrangement.spacedBy(Sp.x10)) {
                    LpField(host, { host = it }, "127.0.0.1 或代理主机名", label = "服务器地址")
                    LpField(port, { port = it.filter { ch -> ch.isDigit() } }, "7890", label = "端口")
                    LpField(user, { user = it }, "可选", label = "用户名")
                    LpField(pass, { pass = it }, "可选", label = "密码", password = true)
                }
                Hairline()
                LpCell(
                    "播放视频流也走代理",
                    sub = "局域网 / 直连 NAS 建议关闭，以免流量绕行降速",
                    switch = proxyMedia,
                    onSwitch = { proxyMedia = it },
                )
                Hairline()
                Row(
                    Modifier.fillMaxWidth().padding(Sp.x16),
                    horizontalArrangement = Arrangement.End,
                ) {
                    LpButton("保存并立即生效", { saveProxy(type) }, loading = saving)
                }
            }
        }
        Spacer(Modifier.height(Sp.x20))
    }
}

/**
 * 跨服同步、首页栏目定制与全局杂项（均由 Go Core 与 Android 真实消费）。
 */
@Composable
internal fun CrossServerPanel() {
    val app = LocalApp.current
    val scope = rememberCoroutineScope()
    var wb by remember { mutableStateOf<JsonObject?>(null) }
    var home by remember { mutableStateOf<JsonObject?>(null) }
    var prefs by remember { mutableStateOf<JsonObject?>(null) }

    LaunchedEffect(Unit) {
        launch { wb = runCatching { app.call("prefs.getWritebackSettings") }.getOrNull().obj() }
        launch { home = runCatching { app.call("prefs.getHomeSettings") }.getOrNull().obj() }
        launch { prefs = runCatching { app.call("prefs.getPrefs") }.getOrNull().obj() }
    }

    val wbOn = wb.bool("enabled")
    val wbRange = wb.str("range") ?: "all"
    val wbProg = wb?.let { if (it.containsKey("include_progress")) it.bool("include_progress") else true } ?: true

    fun saveWb(enabled: Boolean = wbOn, range: String = wbRange, incProg: Boolean = wbProg) {
        val old = wb
        wb = JsonObject(
            mapOf(
                "enabled" to JsonPrimitive(enabled),
                "range" to JsonPrimitive(range),
                "include_progress" to JsonPrimitive(incProg),
            )
        )
        scope.launch {
            runCatching {
                app.call(
                    "prefs.setWritebackSettings",
                    JsonObject(
                        mapOf(
                            "settings" to JsonObject(
                                mapOf(
                                    "enabled" to JsonPrimitive(enabled),
                                    "range" to JsonPrimitive(range),
                                    "include_progress" to JsonPrimitive(incProg),
                                )
                            )
                        )
                    ),
                )
            }.onFailure { wb = old; app.report(it) }
        }
    }

    val rangeLabels = listOf("全部服务器" to "all", "仅初次" to "first", "仅最新" to "latest")
    val homeServers = home?.get("servers").arr().mapNotNull { it.obj() }
    val calNotify = prefs?.let { if (it.containsKey("calendar_notify")) it.bool("calendar_notify") else true } ?: true
    val devMode = prefs.bool("dev_mode")

    fun saveGeneralPref(key: String, v: Boolean) {
        val old = prefs
        prefs = JsonObject((prefs ?: JsonObject(emptyMap())).toMutableMap().apply { put(key, JsonPrimitive(v)) })
        scope.launch {
            runCatching { app.call("prefs.setPrefs", args(key to v)) }
                .onSuccess { r -> r.obj()?.let { prefs = it } }
                .onFailure { prefs = old; app.report(it) }
        }
    }

    Column {
        GroupLabel("跨服观影状态回传")
        Panel(Modifier.padding(horizontal = Sp.x16)) {
            LpCell(
                "开启跨服回传",
                sub = "同一部片存在多个服务器时，同步已看状态给其他服",
                switch = wbOn,
                onSwitch = { saveWb(enabled = it) },
            )
            if (wbOn) {
                Hairline()
                SegRow(
                    "回传范围",
                    rangeLabels.map { it.first },
                    rangeLabels.firstOrNull { it.second == wbRange }?.first ?: "全部服务器",
                    { l -> saveWb(range = rangeLabels.firstOrNull { it.first == l }?.second ?: "all") },
                )
                Hairline()
                LpCell(
                    "同时同步播放进度",
                    sub = "关闭后只回传已看完标记，不覆盖其他服的断点进度",
                    switch = wbProg,
                    onSwitch = { saveWb(incProg = it) },
                )
            }
        }

        if (homeServers.isNotEmpty()) {
            GroupLabel("首页「合集」栏目（按服务器）")
            Panel(Modifier.padding(horizontal = Sp.x16)) {
                homeServers.forEachIndexed { idx, srvObj ->
                    if (idx > 0) Hairline()
                    val srv = srvObj.str("server").orEmpty()
                    val name = srvObj.str("name").orEmpty().ifBlank { srv }
                    val enabled = srvObj.bool("enabled")
                    LpCell(
                        name,
                        sub = if (srvObj.bool("active")) "当前活跃服务器" else srv,
                        switch = enabled,
                        onSwitch = { on ->
                            scope.launch {
                                runCatching {
                                    app.call(
                                        "prefs.setHomeSettings",
                                        JsonObject(
                                            mapOf(
                                                "settings" to JsonObject(
                                                    mapOf(
                                                        "server" to JsonPrimitive(srv),
                                                        "collections_enabled" to JsonPrimitive(on),
                                                    )
                                                )
                                            )
                                        ),
                                    )
                                }.onSuccess {
                                    home = runCatching { app.call("prefs.getHomeSettings") }.getOrNull().obj()
                                }.onFailure { app.report(it) }
                            }
                        },
                    )
                }
            }
        }

        GroupLabel("通知与高级")
        Panel(Modifier.padding(horizontal = Sp.x16)) {
            LpCell(
                "追剧日历开播提醒",
                sub = "订阅剧集有新集开播时推送本地通知",
                switch = calNotify,
                onSwitch = { saveGeneralPref("calendar_notify", it) },
            )
            Hairline()
            LpCell(
                "开发者模式",
                sub = "开启扩展调试能力与详细诊断输出",
                switch = devMode,
                onSwitch = { saveGeneralPref("dev_mode", it) },
            )
        }
        Spacer(Modifier.height(Sp.x20))
    }
}
