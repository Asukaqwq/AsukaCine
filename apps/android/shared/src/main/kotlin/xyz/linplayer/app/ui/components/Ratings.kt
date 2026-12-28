package xyz.linplayer.app.ui.components

import android.util.LruCache
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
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
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.text.PlatformTextStyle
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import xyz.linplayer.app.data.AppState
import xyz.linplayer.app.data.ExternalRating

private val ratingMemCache = LruCache<String, List<ExternalRating>>(128)

/** 清空内存多源评分缓存（修改 MDBList API Key 后调用，重进详情页即可立即拉取）。 */
fun clearExternalRatingsCache() {
    ratingMemCache.evictAll()
}

/**
 * 异步加载某部影视条目的多源专业评分（IMDb / Trakt / 烂番茄 / 爆米花 / TMDB / MAL）。
 *
 * 后端核心层已做 14 天磁盘缓存，这里再加一层轻量内存 LRU，翻页或重进详情零闪烁。
 */
@Composable
fun rememberExternalRatings(
    app: AppState,
    mediaType: String,
    tmdbId: String?,
    imdbId: String?,
): List<ExternalRating> {
    val session by app.session.collectAsState()
    val srv = session?.server.orEmpty()
    val tid = tmdbId?.trim().orEmpty()
    val iid = imdbId?.trim().orEmpty()
    val key = remember(srv, mediaType, tid, iid) {
        if (tid.isEmpty() && iid.isEmpty()) "" else "$srv|$mediaType|$tid|$iid"
    }
    var list by remember(key) {
        mutableStateOf(if (key.isEmpty()) emptyList() else ratingMemCache[key].orEmpty())
    }
    LaunchedEffect(key) {
        if (key.isEmpty()) {
            list = emptyList()
            return@LaunchedEffect
        }
        ratingMemCache[key]?.let { cached ->
            list = cached
            return@LaunchedEffect
        }
        val got = runCatching {
            val payload = JsonObject(buildMap {
                put("media_type", JsonPrimitive(mediaType))
                if (srv.isNotEmpty()) put("server", JsonPrimitive(srv))
                if (tid.isNotEmpty()) put("tmdb_id", JsonPrimitive(tid))
                if (iid.isNotEmpty()) put("imdb_id", JsonPrimitive(iid))
            })
            ExternalRating.list(app.call("emby.ratings", payload))
        }.getOrDefault(emptyList())
        ratingMemCache.put(key, got)
        list = got
    }
    return list
}

private val tightBadgeStyle = TextStyle(platformStyle = PlatformTextStyle(includeFontPadding = false))

/**
 * VidHub 风格多源专业评分行（IMDb · Trakt · 🍅 烂番茄 · 🍿 爆米花）。
 * 精致紧凑比例（13–14dp 徽标 + 11.5sp 数字），不抢主视觉空间。
 */
@Composable
fun RatingBadgesRow(
    ratings: List<ExternalRating>,
    fallbackRating: Double? = null,
    modifier: Modifier = Modifier,
    textColor: Color = Color.White.copy(alpha = 0.90f),
    horizontalAlignment: Alignment.Horizontal = Alignment.CenterHorizontally,
) {
    if (ratings.isEmpty()) {
        if (fallbackRating != null && fallbackRating > 0.0) {
            Row(
                modifier = modifier,
                horizontalArrangement = when (horizontalAlignment) {
                    Alignment.Start -> Arrangement.Start
                    Alignment.End -> Arrangement.End
                    else -> Arrangement.Center
                },
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text("★", color = Color(0xFFF5C518), fontSize = 12.sp, fontWeight = FontWeight.Bold, style = tightBadgeStyle)
                Spacer(Modifier.width(3.dp))
                Text("%.1f".format(fallbackRating), color = textColor, fontSize = 11.5.sp, fontWeight = FontWeight.Medium, style = tightBadgeStyle)
            }
        }
        return
    }
    Row(
        modifier = modifier,
        horizontalArrangement = Arrangement.spacedBy(10.dp, horizontalAlignment),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        ratings.forEach { r ->
            Row(verticalAlignment = Alignment.CenterVertically) {
                RatingSourceIcon(r.source)
                Spacer(Modifier.width(3.5.dp))
                Text(
                    r.text,
                    color = textColor,
                    fontSize = 11.sp,
                    fontWeight = FontWeight.Medium,
                    style = tightBadgeStyle,
                    maxLines = 1,
                )
            }
        }
    }
}

@Composable
private fun RatingSourceIcon(source: String) {
    when (source) {
        "imdb" -> Box(
            Modifier
                .height(12.5.dp)
                .clip(RoundedCornerShape(2.5.dp))
                .background(Color(0xFFF5C518))
                .padding(horizontal = 3.dp),
            contentAlignment = Alignment.Center,
        ) {
            Text(
                "IMDb",
                color = Color(0xFF111111),
                fontSize = 8.sp,
                fontWeight = FontWeight.Black,
                letterSpacing = (-0.3).sp,
                style = tightBadgeStyle,
                maxLines = 1,
            )
        }

        "trakt" -> Canvas(Modifier.size(12.5.dp)) {
            val r = size.minDimension / 2f
            drawCircle(color = Color(0xFF9F42C6), radius = r)
            val p = Path().apply {
                moveTo(size.width * 0.27f, size.height * 0.52f)
                lineTo(size.width * 0.44f, size.height * 0.69f)
                lineTo(size.width * 0.74f, size.height * 0.34f)
            }
            drawPath(
                path = p,
                color = Color.White,
                style = Stroke(width = size.minDimension * 0.14f, cap = StrokeCap.Round, join = StrokeJoin.Round),
            )
        }

        "tomatoes" -> Canvas(Modifier.size(12.5.dp)) {
            val w = size.width
            val h = size.height
            drawOval(
                color = Color(0xFFFA320A),
                topLeft = Offset(w * 0.08f, h * 0.22f),
                size = Size(w * 0.84f, h * 0.72f),
            )
            val stem = Path().apply {
                moveTo(w * 0.50f, h * 0.26f)
                lineTo(w * 0.30f, h * 0.12f)
                moveTo(w * 0.50f, h * 0.26f)
                lineTo(w * 0.50f, h * 0.06f)
                moveTo(w * 0.50f, h * 0.26f)
                lineTo(w * 0.72f, h * 0.13f)
            }
            drawPath(
                path = stem,
                color = Color(0xFF34C759),
                style = Stroke(width = w * 0.12f, cap = StrokeCap.Round),
            )
        }

        "popcorn" -> Canvas(Modifier.size(12.5.dp)) {
            val w = size.width
            val h = size.height
            drawCircle(Color(0xFFFFE082), radius = w * 0.18f, center = Offset(w * 0.32f, h * 0.28f))
            drawCircle(Color(0xFFFFF8E1), radius = w * 0.20f, center = Offset(w * 0.50f, h * 0.21f))
            drawCircle(Color(0xFFFFD54F), radius = w * 0.18f, center = Offset(w * 0.68f, h * 0.28f))
            drawRoundRect(
                color = Color(0xFFFFFFFF),
                topLeft = Offset(w * 0.18f, h * 0.38f),
                size = Size(w * 0.64f, h * 0.56f),
                cornerRadius = CornerRadius(w * 0.10f, w * 0.10f),
            )
            drawRect(color = Color(0xFFE53935), topLeft = Offset(w * 0.24f, h * 0.38f), size = Size(w * 0.14f, h * 0.56f))
            drawRect(color = Color(0xFFE53935), topLeft = Offset(w * 0.48f, h * 0.38f), size = Size(w * 0.14f, h * 0.56f))
            drawRect(color = Color(0xFFE53935), topLeft = Offset(w * 0.72f, h * 0.38f), size = Size(w * 0.10f, h * 0.56f))
        }

        "tmdb" -> Box(
            Modifier
                .height(12.5.dp)
                .clip(RoundedCornerShape(2.5.dp))
                .background(Color(0xFF01B4E4))
                .padding(horizontal = 3.dp),
            contentAlignment = Alignment.Center,
        ) {
            Text("TMDB", color = Color(0xFF032541), fontSize = 7.5.sp, fontWeight = FontWeight.Black, style = tightBadgeStyle, maxLines = 1)
        }

        "mal" -> Box(
            Modifier
                .height(12.5.dp)
                .clip(RoundedCornerShape(2.5.dp))
                .background(Color(0xFF2E51A2))
                .padding(horizontal = 3.dp),
            contentAlignment = Alignment.Center,
        ) {
            Text("MAL", color = Color.White, fontSize = 7.5.sp, fontWeight = FontWeight.Black, style = tightBadgeStyle, maxLines = 1)
        }

        else -> Text("★", color = Color(0xFFF5C518), fontSize = 11.sp, fontWeight = FontWeight.Bold, style = tightBadgeStyle)
    }
}
