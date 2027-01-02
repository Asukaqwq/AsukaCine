package xyz.linplayer.app.ui.player

import android.net.TrafficStats
import androidx.annotation.OptIn
import androidx.media3.common.C
import androidx.media3.common.TrackSelectionOverride
import androidx.media3.common.util.UnstableApi
import androidx.media3.exoplayer.ExoPlayer
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import xyz.linplayer.app.data.AppState
import xyz.linplayer.app.data.ToastKind
import xyz.linplayer.app.data.arr
import xyz.linplayer.app.data.bool
import xyz.linplayer.app.data.cachedBlock
import xyz.linplayer.app.data.long
import xyz.linplayer.app.data.obj
import xyz.linplayer.app.data.str
import xyz.linplayer.app.data.strList
import xyz.linplayer.app.ui.pages.args
import xyz.linplayer.shared.BuildConfig
import java.net.HttpURLConnection
import java.net.URL

private const val LIBASS_FONTS_DIR = "/system/fonts"
const val EXO_TRACK_OFF = "lp:off"

suspend fun sampleNetSpeed(onText: (String) -> Unit) {
    var last = TrafficStats.getTotalRxBytes()
    var lastAt = System.nanoTime()
    if (last == TrafficStats.UNSUPPORTED.toLong()) return
    var first = true
    while (true) {
        delay(if (first) 400 else 1000)
        first = false
        val now = TrafficStats.getTotalRxBytes()
        val at = System.nanoTime()
        if (now == TrafficStats.UNSUPPORTED.toLong()) return
        onText(fmtSpeed(now - last, at - lastAt))
        last = now
        lastAt = at
    }
}

fun fmtSpeed(bytes: Long, nanos: Long): String {
    if (nanos <= 0L || bytes < 0L) return ""
    val bps = bytes * 1_000_000_000.0 / nanos
    return when {
        bps >= 1024 * 1024 -> "%.1f MB/s".format(bps / 1024 / 1024)
        bps >= 1024 -> "%.0f KB/s".format(bps / 1024)
        else -> "0 KB/s"
    }
}

suspend fun failureDiag(app: AppState): String {
    val d = runCatching { app.call("player.opts") }.getOrNull().obj()
        ?: return "播放器没给出原因(诊断也没读到)。"
    val vo = d.str("current-vo").orEmpty().ifBlank { d.str("vo").orEmpty() }
    val w = d.str("dwidth")?.toIntOrNull() ?: 0
    val h = d.str("dheight")?.toIntOrNull() ?: 0
    val head = when {
        vo.isBlank() -> "视频输出没能建起来(vo 是空的)"
        w <= 0 || h <= 0 -> "视频输出建起来了,但一帧都没解出来"
        else -> "画面有 " + w + "×" + h + ",但没能上屏"
    }
    val tail = listOfNotNull(
        vo.takeIf { it.isNotBlank() }?.let { "vo=" + it },
        d.str("hwdec-current")?.takeIf { it.isNotBlank() }?.let { "解码=" + it },
        d.str("video-codec")?.takeIf { it.isNotBlank() },
        d.str("last_error")?.takeIf { it.isNotBlank() },
    ).joinToString(" · ")
    return if (tail.isEmpty()) head else head + "\n" + tail
}

/**
 * 将外部字幕字节（UTF-8 / UTF-16 / GB18030 / Big5 / Shift_JIS / EUC-KR / Windows-1252）
 * 规范化为无 BOM 的 UTF-8 字节，避免安卓端 libass 缺少 iconv 时把 GBK ASS 渲染成 Latin-1 乱码。
 */
fun decodeSubtitleBytesToUtf8(raw: ByteArray, langHint: String? = null): ByteArray {
    if (raw.isEmpty()) return raw
    if (raw.size >= 3 && raw[0] == 0xEF.toByte() && raw[1] == 0xBB.toByte() && raw[2] == 0xBF.toByte()) {
        val body = raw.copyOfRange(3, raw.size)
        if (strictDecode(body, Charsets.UTF_8) != null) return body
    }
    if (raw.size >= 2 && raw[0] == 0xFF.toByte() && raw[1] == 0xFE.toByte()) {
        return String(raw, 2, raw.size - 2, Charsets.UTF_16LE).toByteArray(Charsets.UTF_8)
    }
    if (raw.size >= 2 && raw[0] == 0xFE.toByte() && raw[1] == 0xFF.toByte()) {
        return String(raw, 2, raw.size - 2, Charsets.UTF_16BE).toByteArray(Charsets.UTF_8)
    }
    if (raw.any { it == 0.toByte() }) {
        val sample = minOf(raw.size, 512) and 1.inv()
        if (sample >= 4 && raw.size % 2 == 0) {
            var evenNul = 0
            var oddNul = 0
            val pairs = sample / 2
            var i = 0
            while (i < sample) {
                if (raw[i] == 0.toByte()) evenNul++
                if (raw[i + 1] == 0.toByte()) oddNul++
                i += 2
            }
            if (oddNul * 5 >= pairs * 2 && evenNul * 10 <= pairs) {
                return String(raw, Charsets.UTF_16LE).toByteArray(Charsets.UTF_8)
            }
            if (evenNul * 5 >= pairs * 2 && oddNul * 10 <= pairs) {
                return String(raw, Charsets.UTF_16BE).toByteArray(Charsets.UTF_8)
            }
        }
        return raw
    }
    if (strictDecode(raw, Charsets.UTF_8) != null) return raw

    val low = langHint?.lowercase().orEmpty()
    val candidates = when {
        "cht" in low || "hant" in low || "big5" in low || "tw" in low || "hk" in low ->
            listOf("Big5", "GB18030", "Shift_JIS", "EUC-KR", "windows-1252")
        "jpn" in low || low == "ja" || "jp" in low ->
            listOf("Shift_JIS", "GB18030", "Big5", "EUC-KR", "windows-1252")
        "kor" in low || low == "ko" || "kr" in low ->
            listOf("EUC-KR", "GB18030", "Big5", "Shift_JIS", "windows-1252")
        else ->
            listOf("GB18030", "Big5", "Shift_JIS", "EUC-KR", "windows-1252")
    }
    for (name in candidates) {
        val cs = runCatching { java.nio.charset.Charset.forName(name) }.getOrNull() ?: continue
        val text = strictDecode(raw, cs) ?: continue
        return text.toByteArray(Charsets.UTF_8)
    }
    val fallback = runCatching { java.nio.charset.Charset.forName("GB18030") }.getOrDefault(Charsets.UTF_8)
    return String(raw, fallback).toByteArray(Charsets.UTF_8)
}

private fun strictDecode(bytes: ByteArray, charset: java.nio.charset.Charset): String? = runCatching {
    charset.newDecoder()
        .onMalformedInput(java.nio.charset.CodingErrorAction.REPORT)
        .onUnmappableCharacter(java.nio.charset.CodingErrorAction.REPORT)
        .decode(java.nio.ByteBuffer.wrap(bytes))
        .toString()
}.getOrNull()

suspend fun loadExternalAss(app: AppState, subs: JsonElement?) = withContext(Dispatchers.IO) {
    if (!Libass.available) return@withContext
    val list = subs.arr().mapNotNull { it.obj() }
    val ordered = list.sortedByDescending { it.bool("is_default") }
    for (o in ordered) {
        val u = o.str("url")?.takeIf { it.isNotBlank() } ?: continue
        val maxBytes = 4 shl 20
        val rawBytes = runCatching {
            val c = URL(u).openConnection() as HttpURLConnection
            try {
                c.connectTimeout = 8000
                c.readTimeout = 15000
                c.setRequestProperty("User-Agent", "LinPlayer/" + BuildConfig.VERSION_NAME)
                if (c.responseCode !in 200..299) return@runCatching null
                c.inputStream.use { st ->
                    val out = java.io.ByteArrayOutputStream()
                    val buf = ByteArray(16384)
                    var total = 0
                    while (true) {
                        val n = st.read(buf)
                        if (n <= 0) break
                        total += n
                        if (total > maxBytes) return@runCatching null
                        out.write(buf, 0, n)
                    }
                    out.toByteArray()
                }
            } finally {
                c.disconnect()
            }
        }.getOrNull() ?: continue
        if (rawBytes.isEmpty()) continue
        val bytes = decodeSubtitleBytesToUtf8(rawBytes, o.str("lang"))
        val head = String(bytes, 0, minOf(bytes.size, 512), Charsets.UTF_8)
        if (!head.contains("[Script Info]") && !head.contains("[V4+ Styles]") &&
            !head.contains("[V4 Styles]")
        ) continue
        if (Libass.activateFile(u, bytes, LIBASS_FONTS_DIR)) return@withContext
    }
}

suspend fun loadEmbeddedFonts(url: String) = withContext(Dispatchers.IO) {
    if (!Libass.available) return@withContext
    val ua = "LinPlayer/" + BuildConfig.VERSION_NAME
    val fonts = runCatching { MkvFonts.extract(MkvFonts.ranged(url, ua)) }.getOrDefault(emptyList())
    if (fonts.isNotEmpty()) Libass.addFonts(fonts)
}

suspend fun toggleDanmaku(app: AppState, itemId: String, on: Boolean) {
    DanmakuStyle.enabled.value = on
    runCatching { app.call("player.setDanmakuEnabled", args("enabled" to on)) }
        .onFailure { app.report(it); return }
    if (on) loadDanmakuFor(app, itemId, loud = true)
    else {
        runCatching { app.call("player.danmakuSet", argsEmptyItems()) }
        DanmakuStyle.layout.value = null
    }
}

suspend fun startDanmakuFor(app: AppState, itemId: String) {
    DanmakuStyle.layout.value = null
    runCatching { app.call("player.danmakuSet", argsEmptyItems()) }
    DanmakuStyle.load(app)
    if (DanmakuStyle.enabled.value) loadDanmakuFor(app, itemId, loud = false)
}

suspend fun loadDanmakuFor(app: AppState, itemId: String, loud: Boolean = false) {
    val d = runCatching {
        app.cachedBlock("detail_v1:$itemId", 300_000L, "emby.itemDetail", args("item_id" to itemId)).valueOrNull
    }.getOrNull().obj() ?: return
    val title = d.str("series_name") ?: d.str("name") ?: return
    val input = buildMap<String, JsonElement> {
        put("title", JsonPrimitive(title))
        d.long("episode_no")?.let { put("episode_no", JsonPrimitive(it)) }
        d.long("season_no")?.let { put("season_no", JsonPrimitive(it)) }
        put("genres", JsonArray(d.strList("genres").map { JsonPrimitive(it) }))
        d.long("bgm_id")?.let { put("bgm_id", JsonPrimitive(it)) }
    }
    val res = runCatching {
        app.call("danmaku.autoLoad", JsonObject(mapOf("input" to JsonObject(input))))
    }
    res.onFailure { e ->
        if (loud) {
            val msg = (e as? xyz.linplayer.app.core.CoreException)?.advice ?: e.message ?: "弹幕加载失败"
            app.toast(msg)
        }
        return
    }
    val items = res.getOrNull()
    if (items == null || items is JsonNull) {
        if (loud) app.toast("这一集没匹配到弹幕,可以手动搜一下")
        return
    }
    // 万条级弹幕 JSON 序列化与灌库移出主线程，避免起播或开弹幕时主线程卡顿
    runCatching {
        withContext(Dispatchers.Default) {
            app.call("player.danmakuSet", JsonObject(mapOf("items" to items)))
        }
    }.onFailure { app.report(it); return }
    DanmakuStyle.reloadLayout(app)
    if (loud) app.toast("挂上 " + (items as? JsonArray)?.size + " 条弹幕", ToastKind.Ok)
}

fun argsEmptyItems() = JsonObject(mapOf("items" to JsonArray(emptyList())))

@OptIn(UnstableApi::class)
fun exoTracks(exo: ExoPlayer, kind: String): List<Triple<String, String?, String>> {
    val want = if (kind == "audio") C.TRACK_TYPE_AUDIO else C.TRACK_TYPE_TEXT
    val out = ArrayList<Triple<String, String?, String>>()
    if (want == C.TRACK_TYPE_TEXT) out.add(Triple(EXO_TRACK_OFF, null, "关闭字幕"))
    exo.currentTracks.groups.forEachIndexed { gi, g ->
        if (g.type != want) return@forEachIndexed
        for (ti in 0 until g.length) {
            val f = g.getTrackFormat(ti)
            val name = listOfNotNull(
                f.label,
                f.language,
                if (Libass.isAss(f)) "特效" else null,
            ).joinToString(" · ").ifBlank { "轨道 ${gi + 1}-${ti + 1}" }
            out.add(Triple("$gi:$ti", f.language, name))
        }
    }
    return out
}

@OptIn(UnstableApi::class)
fun exoCurrent(exo: ExoPlayer, kind: String): String? {
    val want = if (kind == "audio") C.TRACK_TYPE_AUDIO else C.TRACK_TYPE_TEXT
    exo.currentTracks.groups.forEachIndexed { gi, g ->
        if (g.type != want) return@forEachIndexed
        for (ti in 0 until g.length) if (g.isTrackSelected(ti)) return "$gi:$ti"
    }
    return if (want == C.TRACK_TYPE_TEXT) EXO_TRACK_OFF else null
}

@OptIn(UnstableApi::class)
fun exoPick(exo: ExoPlayer, kind: String, id: String) {
    val text = C.TRACK_TYPE_TEXT
    if (id == EXO_TRACK_OFF) {
        Libass.deactivate()
        exo.trackSelectionParameters = exo.trackSelectionParameters.buildUpon()
            .clearOverridesOfType(text)
            .setTrackTypeDisabled(text, true)
            .build()
        return
    }
    val gi = id.substringBefore(':').toIntOrNull() ?: return
    val ti = id.substringAfter(':').toIntOrNull() ?: return
    val g = exo.currentTracks.groups.getOrNull(gi) ?: return
    if (ti !in 0 until g.length) return
    val type = g.type
    exo.trackSelectionParameters = exo.trackSelectionParameters.buildUpon()
        .setTrackTypeDisabled(type, false)
        .setOverrideForType(TrackSelectionOverride(g.mediaTrackGroup, ti))
        .build()
    if (type == text && !Libass.isAss(g.getTrackFormat(ti))) Libass.deactivate()
}
