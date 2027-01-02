package xyz.linplayer.app.ui.pages

import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithCache
import androidx.compose.ui.graphics.BlendMode
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.CompositingStrategy
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import coil3.compose.AsyncImagePainter
import coil3.compose.rememberAsyncImagePainter
import androidx.navigation.NavBackStackEntry
import androidx.navigation.NavController
import androidx.navigation.toRoute
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonObject
import xyz.linplayer.app.data.Block
import xyz.linplayer.app.data.Item
import xyz.linplayer.app.data.LocalApp
import xyz.linplayer.app.data.arr
import xyz.linplayer.app.data.block
import xyz.linplayer.app.data.bool
import xyz.linplayer.app.data.cachedBlock
import xyz.linplayer.app.data.dbl
import xyz.linplayer.app.data.fetchSeasonEpisodesCached
import xyz.linplayer.app.data.long
import xyz.linplayer.app.data.namedList
import xyz.linplayer.app.data.obj
import xyz.linplayer.app.data.str
import xyz.linplayer.app.data.strList
import xyz.linplayer.app.ui.Route
import xyz.linplayer.app.ui.components.LongShotTarget
import xyz.linplayer.app.ui.components.DataStrip
import xyz.linplayer.app.ui.components.Dim3
import xyz.linplayer.app.ui.components.GlassIcon
import xyz.linplayer.app.ui.components.IconAction
import xyz.linplayer.app.ui.components.Kicker
import xyz.linplayer.app.ui.components.Layer
import xyz.linplayer.app.ui.components.LpButton
import xyz.linplayer.app.ui.components.LpDialog
import xyz.linplayer.app.ui.components.LpImmersive
import xyz.linplayer.app.ui.components.LpRow
import xyz.linplayer.app.ui.components.LucianHeartBurstButton
import xyz.linplayer.app.ui.components.LucianStretchingPager
import xyz.linplayer.app.ui.components.NetImage
import xyz.linplayer.app.ui.components.OptRow
import xyz.linplayer.app.ui.components.PrimaryAction
import xyz.linplayer.app.ui.components.RatingBadgesRow
import xyz.linplayer.app.ui.components.SectionTitle
import xyz.linplayer.app.ui.components.ToneChip
import xyz.linplayer.app.ui.components.rememberExternalRatings
import xyz.linplayer.app.ui.plugin.Anchored
import xyz.linplayer.app.ui.plugin.LocalAnchors
import xyz.linplayer.app.ui.plugin.PluginAnchors
import xyz.linplayer.app.ui.plugin.detailProps
import xyz.linplayer.app.ui.plugin.rememberAnchorScope
import xyz.linplayer.app.ui.components.dissolve
import xyz.linplayer.app.ui.components.pressable
import xyz.linplayer.app.ui.components.toneScene
import xyz.linplayer.app.ui.theme.Dim
import xyz.linplayer.app.ui.theme.LocalMotionScale
import xyz.linplayer.app.ui.theme.LpEasing
import xyz.linplayer.app.ui.theme.LpIcons
import xyz.linplayer.app.ui.theme.Lp
import xyz.linplayer.app.ui.theme.LpR as R
import xyz.linplayer.app.ui.theme.Sp
import xyz.linplayer.app.ui.theme.T
import xyz.linplayer.app.ui.theme.lpTween
import xyz.linplayer.app.ui.theme.rememberLogoIsMonochromeLight
import xyz.linplayer.app.ui.theme.rememberToneState

/* ───────────────────────────── 数据 ───────────────────────────── */

/** 一条流。字段名照 `core/emby/mediainfo.go` 的 `StreamInfo`。 */


/** 一位演职人员。 */
internal data class Person(val id: String, val name: String, val imageUrl: String? = null)

/** 拆分演职员：头像墙仅保留 Actor（兼容无 type_ 字段的兼容服），导演单独提取为可点击文本署名。 */
internal fun parseCastAndDirectors(
    arr: List<kotlinx.serialization.json.JsonElement>,
): Pair<List<Person>, List<Person>> {
    val actors = ArrayList<Person>()
    val directors = ArrayList<Person>()
    val seenActor = HashSet<String>()
    val seenDir = HashSet<String>()
    for (el in arr) {
        val p = el.obj() ?: continue
        val id = p.str("id") ?: continue
        val name = p.str("name").orEmpty().trim()
        if (name.isEmpty()) continue
        val type = p.str("type_").orEmpty().trim()
        when {
            type.equals("Director", ignoreCase = true) -> {
                if (seenDir.add(id)) directors.add(Person(id, name, null))
            }
            type.isEmpty() || type.equals("Actor", ignoreCase = true) -> {
                val img = p.str("image_url")?.takeIf { s -> s.isNotBlank() }
                if (seenActor.add(id)) actors.add(Person(id, name, img))
            }
        }
    }
    return actors to directors
}

/**
 * 唯一的「会播哪个版本」算法。
 * ☠ **不许自己回落 `versions[0]`** —— 核心层没标 preferred 就是「让核心层自己决定」,
 * UI 传 null 而不是替它选一个。这条有真实故障:正则真选对了版本,
 * 但详情页写死回落,用户看到的是「功能没生效」。
 */


/**
 * 这一版画面的宽高比。拿不到就 0。
 *
 * 用处是**在进播放页之前**就把横竖屏定下来(见 `Route.Player.ar`)。
 * 0 不是「方形」,是「不知道」—— strm / 网盘源常常没有这份数据,那时不许瞎猜一个方向,
 * 交给播放页自己去问。
 */
internal fun arOf(v: Version?): Float {
    val s = v?.of("Video")?.firstOrNull() ?: return 0f
    val w = s.width ?: return 0f
    val h = s.height ?: return 0f
    return if (w > 0 && h > 0) w.toFloat() / h else 0f
}

/* ───────────────────────────── 页面 ───────────────────────────── */

/**
 * 详情页族(U1.5)。版式照草稿 03(剧 / 影)与 04(集)。
 *
 * ☠ **封面不许有边界**【用户定 2026-09-06】:背景图下沿用 [dissolve] 把自己的 alpha 推到 0,
 *   露出来的是**从这张封面取的色**([rememberTone] + [toneScene])。
 *   盖一层「透明→背景色」的渐变是错的 —— 那会留下一块比周围略深的矩形。
 * ☠ **没有分享按钮**【用户定】—— 我们本来就分享不了。
 */
@Composable
fun DetailPage(nav: NavController, entry: NavBackStackEntry) {
    var switching by remember { mutableStateOf(false) }
    val route = entry.toRoute<Route.Detail>()
    val app = LocalApp.current
    val c = Lp.colors
    val scope = rememberCoroutineScope()
    val list = rememberLazyListState()
    // 截长屏认的就是这个滚动容器(设置里开了才画按钮,见 LongShot)
    LongShotTarget(list)


    // 首帧同步尝试命中内存元数据缓存，实现进入详情页零骨架闪烁秒开
    val preDetailObj = remember(route.itemId) { app.peekCached("detail_v1:${route.itemId}")?.obj() }
    val preVersions = remember(route.itemId) {
        app.peekCached("media:${route.itemId}")?.let { Version.list(it) }.orEmpty()
    }
    val preSimilar = remember(route.itemId) {
        app.peekCached("similar:${route.itemId}")?.let { Item.list(it) }.orEmpty()
    }
    val preSeriesId = preDetailObj.str("series_id") ?: route.itemId.takeIf { route.type == "Series" }
    val preSeasons = remember(preSeriesId) {
        preSeriesId?.let { app.peekCached("seasons:$it")?.let { el -> Item.list(el) } }.orEmpty()
    }
    val preSeasonId = preDetailObj.str("season_id") ?: route.itemId
    val preCurSeason = remember(preSeasons, preSeasonId) {
        preSeasons.firstOrNull { it.id == preSeasonId } ?: preSeasons.firstOrNull()
    }
    val preEpisodes = remember(preCurSeason?.id) {
        // 长番（>50 集）首帧仅同步解析前 20 集避免主线程掉帧，其余由下方 LaunchedEffect 在 Default 线程补全
        preCurSeason?.id?.let { sid ->
            val raw = app.peekCached("season_eps_v1:$sid")
            if (raw is kotlinx.serialization.json.JsonArray && raw.size > 50) {
                Item.list(kotlinx.serialization.json.JsonArray(raw.take(20)))
            } else {
                raw?.let { Item.list(it) }
            }
        }.orEmpty()
    }

    var detail by remember(route.itemId) {
        mutableStateOf<Block<JsonObject>>(preDetailObj?.let { Block.Ok(it) } ?: Block.Loading)
    }
    var versions by remember(route.itemId) { mutableStateOf(preVersions) }
    /** ☠ 「未选」是 `null` 不是 `0` —— 传了 id 核心层就走「手动指定」分支,版本正则整个被跳过。 */
    var pickedVersion by remember(route.itemId) { mutableStateOf<String?>(null) }
    var seasons by remember(route.itemId) { mutableStateOf(preSeasons) }
    var curSeason by remember(route.itemId) { mutableStateOf(preCurSeason) }
    var episodes by remember(route.itemId) { mutableStateOf(preEpisodes) }
    // 原地切换分集状态：点击分集卡直接在当前详情页切换，不再压栈打开新详情页；rememberSaveable 跨离屏保持
    var selectedEpId by rememberSaveable(route.itemId) {
        mutableStateOf<String?>(if (route.type == "Episode") route.itemId else null)
    }
    var epDetail by remember(route.itemId) {
        val initEp = if (selectedEpId == null || selectedEpId == route.itemId) null
        else app.peekCached("detail_v1:$selectedEpId")?.obj()
        mutableStateOf(initEp)
    }
    var epVersions by remember(route.itemId) { mutableStateOf<List<Version>>(emptyList()) }
    var similar by remember(route.itemId) { mutableStateOf(preSimilar) }
    val prePeoplePair = remember(route.itemId) {
        parseCastAndDirectors(preDetailObj?.get("people").arr())
    }
    var people by remember(route.itemId) { mutableStateOf(prePeoplePair.first) }
    var directors by remember(route.itemId) { mutableStateOf(prePeoplePair.second) }
    var favorite by remember(route.itemId) { mutableStateOf(preDetailObj.bool("is_favorite")) }
    var played by remember(route.itemId) { mutableStateOf(preDetailObj.bool("played")) }
    var audioLang by remember { mutableStateOf<String?>(null) }
    var subLang by remember { mutableStateOf<String?>(null) }
    var sheet by remember { mutableStateOf<String?>(null) }
    var serverId by remember { mutableStateOf<String?>(null) }
    /** 「哪台服务器的哪条线路」。取不到线路表时只有服务器名 —— 也比「服务器线路」四个字强。 */
    var lineLabel by remember { mutableStateOf<String?>(null) }
    var reloadTick by remember(route.itemId) { mutableStateOf(0) }
    var seenLibVer by rememberSaveable(route.itemId) { mutableStateOf(app.libraryVersion.value) }
    var seenPbSeq by rememberSaveable(route.itemId) { mutableStateOf(app.lastPlayback.value?.seq ?: 0L) }
    val curLibVer by app.libraryVersion.collectAsState()
    val lastPb by app.lastPlayback.collectAsState()

    // 订阅粘性 libraryVersion（已覆盖所有 library/all 失效广播，避免与 invalidate 重复触发）
    LaunchedEffect(curLibVer) {
        if (curLibVer != seenLibVer) {
            seenLibVer = curLibVer
            reloadTick++
        }
    }

    // 详情 / 季 / 整季分集 / 媒体源 / 相似推荐全部走本地磁盘持久化 MetaCache + SWR：
    // 再次进入、切内外网线路或退播返回均 0ms 秒显本地缓存（不删整季缓存、不强行穿透重拉），后台静默刷新变动。
    LaunchedEffect(route.itemId, reloadTick) {
        val knownSeriesId = route.itemId.takeIf { route.type == "Series" } ?: preSeriesId
        var episodesStartedForSeries: String? = null

        fun loadSeasonsAndEpisodes(sid: String, wantSeasonHint: String?) {
            if (episodesStartedForSeries == sid) return
            episodesStartedForSeries = sid
            launch {
                val wantSeason = curSeason?.id ?: wantSeasonHint ?: route.itemId
                seasons = Item.list(
                    app.cachedBlock(
                        "seasons:$sid", 3_600_000L,
                        "emby.seriesSeasons", args("series_id" to sid), forceRefresh = false,
                    ) { fresh -> seasons = Item.list(fresh) }.valueOrNull
                )
                // 刷新时优先保留用户当前已选的季，避免播完第 2 季返回后被弹回第 1 季
                val s = seasons.firstOrNull { it.id == wantSeason } ?: seasons.firstOrNull()
                curSeason = s
                if (s != null) {
                    episodes = app.fetchSeasonEpisodesCached(s.id, freshMs = 1_800_000L, forceRefresh = false) { partial ->
                        if (curSeason?.id == s.id) episodes = partial
                    }
                }
            }
        }

        // 若已知道 seriesId（如从首页/媒体库进剧集，或内存有预热），与 itemDetail 完全并发启动，省掉一整个 RTT
        if (knownSeriesId != null && (route.type == "Series" || route.type == "Season" || route.type == "Episode")) {
            loadSeasonsAndEpisodes(knownSeriesId, preDetailObj.str("season_id"))
        }

        launch {
            val d = app.cachedBlock(
                "detail_v1:${route.itemId}",
                300_000L,
                "emby.itemDetail",
                args("item_id" to route.itemId),
                forceRefresh = false,
                onFresh = { fresh ->
                    val fo = fresh.obj()
                    if (fo != null) {
                        detail = Block.Ok(fo)
                        favorite = fo.bool("is_favorite")
                        played = fo.bool("played")
                        val (castList, dirList) = parseCastAndDirectors(fo["people"].arr())
                        people = castList
                        directors = dirList
                    }
                },
            )
            detail = when (d) {
                is Block.Ok -> Block.Ok(d.value.obj() ?: JsonObject(emptyMap()))
                is Block.Fail -> d
                else -> Block.Loading
            }
            val o = d.valueOrNull.obj()
            favorite = o.bool("is_favorite")
            played = o.bool("played")
            val (castList, dirList) = parseCastAndDirectors(o?.get("people").arr())
            people = castList
            directors = dirList

            val seriesId = o.str("series_id") ?: route.itemId.takeIf { route.type == "Series" }
            if (seriesId != null &&
                (route.type == "Series" || route.type == "Season" || route.type == "Episode")) {
                loadSeasonsAndEpisodes(seriesId, o.str("season_id"))
            }
        }
        launch {
            versions = Version.list(
                app.cachedBlock(
                    "media:${route.itemId}", 1_800_000L,
                    "emby.itemMedia", args("item_id" to route.itemId), forceRefresh = false,
                ) { fresh -> versions = Version.list(fresh) }.valueOrNull
            )
        }
        launch {
            similar = Item.list(
                app.cachedBlock(
                    "similar:${route.itemId}", 3_600_000L,
                    "emby.similarItems", args("item_id" to route.itemId), forceRefresh = false,
                ) { fresh -> similar = Item.list(fresh) }.valueOrNull
            )
        }
        launch {
            val p = runCatching { app.call("prefs.getPrefs") }.getOrNull().obj()
            audioLang = p.str("audio_lang"); subLang = p.str("sub_lang")
        }
        /* 线路那一行要跳线路页,而线路页认的是**账号 id**,不是当前生效的线路地址。
           拿 session.server 去传是错的 —— 换过线路之后那个值已经是中转地址了。 */
        launch {
            val raw = app.block("account.listAccounts").valueOrNull
            val active = xyz.linplayer.app.data.Account.list(raw).firstOrNull { it.isActive }
            serverId = active?.id
            /* ★★ 线路那一行要写**具体是哪台的哪条**【用户定 2026-09-06】。
               原来恒写死「服务器线路」—— 那句话对多线路用户等于没说:
               他想知道的正是「我现在连的是哪一条」。
               线路名和当前线路都只在**账号表**里(`lines[] / active_line`);
               `account.probeLines` 只发 index/ms/url,照它取值会恒「线路 N」。 */
            val accObj = raw.arr().firstOrNull { it.obj().str("server") == active?.id }.obj()
            val idx = accObj.long("active_line")?.toInt() ?: 0
            val lines = accObj?.get("lines").arr()
            val lineName = lines.getOrNull(idx).obj()?.str("name")?.takeIf { it.isNotBlank() }
                ?: if (lines.isEmpty()) "主线路" else "线路 ${idx + 1}"
            lineLabel = active?.name?.let { "$it · $lineName" } ?: lineName
        }
    }

    // 离页取消预热:留着不取消 = 用户翻十个详情就有十条流在偷偷拉
    androidx.compose.runtime.DisposableEffect(route.itemId) {
        // 同 PlayerPage:收尾要走 app.bg,composition 的 scope 这时已经在取消了
        onDispose { app.bg.launch { runCatching { app.call("prefs.preloadCancel") } } }
    }

    val d = detail.valueOrNull
    val title = d.str("name") ?: ""
    val isEpisode = route.type == "Episode"
    val isSeries = route.type == "Series" || route.type == "Season"
    val isEpisodic = isSeries || isEpisode
    /* ☠ **合集原来一个字都画不出来。** 详情那条链只对 Series/Season 拉子项,
       而合集本身没有简介、没有年份、没有演职员 —— 整页只剩一个标题
       (用户 2026-09-08:「合集无法正确显示,显示不出来任何的东西」)。
       它也不该有播放按钮:合集不是一部片,点了核心层只会报错。 */
    val isBoxSet = route.type == "BoxSet"
    var boxMovies by remember(route.itemId) { mutableStateOf<List<Item>>(emptyList()) }
    var boxSeries by remember(route.itemId) { mutableStateOf<List<Item>>(emptyList()) }
    var boxOthers by remember(route.itemId) { mutableStateOf<List<Item>>(emptyList()) }
    var boxLoading by remember(route.itemId) { mutableStateOf(isBoxSet) }
    LaunchedEffect(route.itemId, isBoxSet) {
        if (!isBoxSet) return@LaunchedEffect
        val r = app.block("emby.collectionItems", args("item_id" to route.itemId)).valueOrNull.obj()
        boxMovies = Item.list(r?.get("movies"))
        boxSeries = Item.list(r?.get("series"))
        boxOthers = Item.list(r?.get("others"))
        boxLoading = false
    }

    // 当前原地选中的分集：优先取用户点选的 selectedEpId，其次自动定位正在看/下一未看集
    val defaultEp = remember(episodes) {
        episodes.firstOrNull { it.progress > 0f && !it.played }
            ?: episodes.firstOrNull { !it.played }
            ?: episodes.firstOrNull()
    }
    val activeEp = remember(episodes, selectedEpId, defaultEp, isEpisodic) {
        if (!isEpisodic) null
        else selectedEpId?.let { id -> episodes.firstOrNull { it.id == id } } ?: defaultEp
    }
    val activeEpId = if (isEpisodic) (selectedEpId ?: activeEp?.id) else null
    val switchingToOtherEp = isEpisodic && activeEpId != null && activeEpId != route.itemId

    // 退出播放器返回详情页时，0ms 原地同步刚播完/连播切集后的当前集、断点进度与已看状态
    LaunchedEffect(lastPb?.seq, episodes.isNotEmpty(), curSeason?.id) {
        val ev = lastPb ?: return@LaunchedEffect
        if (ev.seq == seenPbSeq) return@LaunchedEffect
        val curSeriesId = d.str("series_id") ?: preSeriesId ?: route.itemId.takeIf { route.type == "Series" }
        val belongsHere = ev.itemId == route.itemId ||
            (isEpisodic && (
                (ev.seriesId != null && curSeriesId != null && ev.seriesId == curSeriesId) ||
                (ev.seasonId != null && curSeason?.id != null && ev.seasonId == curSeason?.id) ||
                episodes.any { it.id == ev.itemId }
            ))
        if (!belongsHere) {
            // 若页面主体尚未加载完且无法判断归属，等待详情/分集到位后再消费，避免误丢事件
            if (detail is Block.Loading || (isEpisodic && episodes.isEmpty())) return@LaunchedEffect
            seenPbSeq = ev.seq
            return@LaunchedEffect
        }
        seenPbSeq = ev.seq

        // 1) 原地更新当前内存里的分集列表进度与已看状态（0ms 生效）
        if (isEpisodic && episodes.isNotEmpty()) {
            episodes = episodes.map { ep ->
                if (ep.id == ev.itemId) {
                    ep.copy(
                        resumeSecs = ev.posSecs,
                        runtimeSecs = if (ep.runtimeSecs > 0.0) ep.runtimeSecs else ev.durSecs,
                        played = if (ev.played) true else ep.played,
                    )
                } else ep
            }
        }

        // 2) 若在播放器内切集/连播到了当前剧的另一集，自动把详情页焦点同步到最新观看的那一集
        if (isEpisodic && ev.itemId != activeEpId && episodes.any { it.id == ev.itemId }) {
            selectedEpId = ev.itemId
            epDetail = app.peekCached("detail_v1:${ev.itemId}")?.obj()
            played = ev.played
        } else {
            // 仍在当前集或电影：原地同步详情对象里的 resume_secs / played
            fun patchLocalObj(o: JsonObject): JsonObject {
                val m = o.toMutableMap()
                m["resume_secs"] = kotlinx.serialization.json.JsonPrimitive(ev.posSecs)
                if (ev.durSecs > 0.0 && !m.containsKey("runtime_secs")) {
                    m["runtime_secs"] = kotlinx.serialization.json.JsonPrimitive(ev.durSecs)
                }
                if (ev.played) m["played"] = kotlinx.serialization.json.JsonPrimitive(true)
                return JsonObject(m)
            }
            if (ev.itemId == route.itemId) {
                detail.valueOrNull?.let { detail = Block.Ok(patchLocalObj(it)) }
            }
            if (ev.itemId == activeEpId && switchingToOtherEp) {
                epDetail?.let { epDetail = patchLocalObj(it) }
            }
            if (ev.itemId == (activeEpId ?: route.itemId) && ev.played) {
                played = true
            }
        }
        reloadTick++
    }

    // 原地切到另一集时，按本地持久化 MetaCache 异步刷新该集的详细简介与媒体源（不重刷剧集背景/海报/评分）
    LaunchedEffect(activeEpId, reloadTick) {
        val epId = activeEpId ?: return@LaunchedEffect
        if (epId == route.itemId) {
            epDetail = null
            epVersions = emptyList()
            return@LaunchedEffect
        }
        app.peekCached("detail_v1:$epId")?.obj()?.let { cached ->
            if ((selectedEpId ?: activeEp?.id) == epId) {
                epDetail = cached
                played = cached.bool("played")
            }
        }
        launch {
            val r = app.cachedBlock(
                "detail_v1:$epId",
                300_000L,
                "emby.itemDetail",
                args("item_id" to epId),
                forceRefresh = false,
                onFresh = { fresh ->
                    val fo = fresh.obj()
                    if (fo != null && (selectedEpId ?: activeEp?.id) == epId) {
                        epDetail = fo
                        played = fo.bool("played")
                    }
                },
            )
            val o = r.valueOrNull.obj()
            if ((selectedEpId ?: activeEp?.id) == epId) {
                epDetail = o
                if (o != null) played = o.bool("played")
            }
        }
        launch {
            val r = app.cachedBlock(
                "media:$epId",
                1_800_000L,
                "emby.itemMedia",
                args("item_id" to epId),
                forceRefresh = false,
                onFresh = { fresh ->
                    if ((selectedEpId ?: activeEp?.id) == epId) {
                        epVersions = Version.list(fresh)
                    }
                },
            )
            if ((selectedEpId ?: activeEp?.id) == epId) {
                epVersions = Version.list(r.valueOrNull)
            }
        }
    }

    // 延迟启动片头预热：必须等详情与分集列表均上屏且用户停留 1.2s 后再预热，绝不在 5G 下与元数据/集数抢带宽
    val preloadTargetId = if (isEpisodic) activeEpId else route.itemId
    val preloadReady = detail is Block.Ok && (!isEpisodic || episodes.isNotEmpty())
    LaunchedEffect(preloadTargetId, preloadReady) {
        if (!preloadReady || preloadTargetId.isNullOrBlank()) return@LaunchedEffect
        kotlinx.coroutines.delay(1200L)
        runCatching { app.call("prefs.preloadCancel") }
        runCatching { app.call("prefs.preloadItem", args("item_id" to preloadTargetId)) }
    }

    val activeDetail = if (switchingToOtherEp) epDetail else d
    val activeVersions = if (switchingToOtherEp) epVersions else versions
    /* ☠☠ **展示用的版本和「发给核心层的版本 id」是两回事,以前混成了一个。**
       `defaultVersion` 只认核心层标的 `preferred`,标不出来时返回 null —— 那是对的,
       因为**不许替核心层挑一个 id 发过去**(版本正则会被整个跳过)。
       但上一版把这个 null 直接当成了「没有版本可展示」,后果全落在集详情页上:
         · 音轨 / 字幕两行 `ver?.of(...)` 恒空 → onClick 恒 null → **点不动**
         · 「媒体信息」整块 `if (ver != null)` 不成立 → **整块不画**
       用户报的「音轨字幕选不了、缺媒体信息模块」是同一个 null。
       所以这里分成两个值:**展示**可以回落到第一条,**发命令**仍然只认 preferred。 */
    val ver = activeVersions.firstOrNull { it.id == pickedVersion }
        ?: defaultVersion(activeVersions) ?: activeVersions.firstOrNull()
    val actionItemId = if (isEpisodic) (activeEpId ?: route.itemId) else route.itemId
    val favoriteTargetId = if (isEpisode) actionItemId else route.itemId
    if (switching) EmbySwitchSource(nav, actionItemId) { switching = false }
    // 切换选中分集或退播后分集已看状态变化时同步已看图标
    LaunchedEffect(activeEpId, activeEp?.played) {
        if (isEpisodic && activeEp != null) {
            played = activeEp.played
        }
    }
    LaunchedEffect(epDetail, isEpisode) {
        if (isEpisode && switchingToOtherEp && epDetail != null) {
            favorite = epDetail.bool("is_favorite")
        }
    }
    val displayPlayed = played
    var confirmBlock by remember { mutableStateOf(false) }

    // 取色直接来自详情页展示的 Backdrop 横图，让整页底色与主视觉自然统一（VidHub 封面主色沉浸质感）
    val visualId = if (isEpisode) d.str("series_id")?.takeIf { it.isNotBlank() } ?: route.itemId else route.itemId
    val tmdbIdStr = d.long("tmdb_id")?.toString() ?: d.str("tmdb_id")
    val imdbIdStr = d.str("imdb_id")
    val extRatings = rememberExternalRatings(app, route.type, tmdbIdStr, imdbIdStr)

    val playTitle = if (isEpisodic && activeEp != null) {
        val epName = activeDetail.str("name")?.takeIf { it.isNotBlank() } ?: activeEp.name
        val seriesTitle = d.str("series_name")?.takeIf { it.isNotBlank() } ?: title
        if (epName.isNotBlank() && epName != seriesTitle) "$seriesTitle · $epName" else seriesTitle
    } else {
        title
    }
    val toPlayer: (String, String?) -> Unit = { target, engine ->
        nav.navigate(Route.Player(
            target, playTitle, pickedVersion ?: ver?.takeIf { it.preferred }?.id, engine,
            ar = if (target == actionItemId) arOf(ver) else 0f))
    }

    // 统一跟随全站深浅主题 + 封面/剧照动态主色强沉浸浸润（支持 UHD 直连与无剧照自动回退主海报取色；仅在 drawBehind 绘制阶段读取，零整页重组）
    val appIsDark = c.isDark
    val baseBg = c.bg
    val hasDetailBackdrop = d?.bool("has_backdrop") != false
    val toneKind = if (hasDetailBackdrop) "Backdrop" else "Primary"
    val toneUrl = app.detailImageUrl(d, visualId, toneKind, 180)
        ?: app.imageUrl(visualId, toneKind, 180)
    val toneFallbackUrl = if (toneKind == "Backdrop") {
        app.detailImageUrl(d, visualId, "Primary", 180) ?: app.imageUrl(visualId, "Primary", 180)
    } else null
    val toneState = rememberToneState(
        url = toneUrl,
        fallback = if (appIsDark) Color(0xFF1A1A1E) else Color(0xFFE5E6EB),
        fallbackUrl = toneFallbackUrl,
    )
    val topIconTint = if (appIsDark) Color.White else c.fg

    LpImmersive(topScrim = false, bar = {
        // VidHub 轻盈顶栏：左侧返回，右侧换源与更多（收藏/已看/下载/音轨集中放在主播放按钮下方操作行）
        DetailTopIcon(LpIcons.back, "返回", topIconTint) { nav.popBackStack() }
        Spacer(Modifier.weight(1f))
        if (!isBoxSet) {
            DetailTopIcon(LpIcons.search, "换源", topIconTint) { switching = true }
        }
        DetailTopIcon(LpIcons.more, "更多", topIconTint) { sheet = "more" }
    }) { pad ->
        val f = detail
        if (f is Block.Fail && !f.isSilent) {
            xyz.linplayer.app.ui.components.ErrorState(
                f.message,
                onRetry = { reloadTick++ },
                m = Modifier.fillMaxSize().padding(top = pad.calculateTopPadding()),
            )
            return@LpImmersive
        }

        val anchors = rememberAnchorScope(PluginAnchors.Detail, detailProps(d))
        androidx.compose.runtime.CompositionLocalProvider(
            LocalAnchors provides if (d == null) xyz.linplayer.app.ui.plugin.AnchorScope() else anchors
        ) {
        Box(
            Modifier.fillMaxSize().drawBehind {
                val tone = toneState.value
                val topToneBg = androidx.compose.ui.graphics.lerp(baseBg, tone, if (appIsDark) 0.64f else 0.34f)
                val midToneBg = androidx.compose.ui.graphics.lerp(baseBg, tone, if (appIsDark) 0.38f else 0.17f)
                val botToneBg = androidx.compose.ui.graphics.lerp(baseBg, tone, if (appIsDark) 0.16f else 0.05f)
                drawRect(
                    Brush.verticalGradient(
                        0.00f to topToneBg,
                        0.44f to midToneBg,
                        1.00f to botToneBg,
                    )
                )
                drawRect(
                    Brush.radialGradient(
                        colors = listOf(
                            tone.copy(alpha = if (appIsDark) 0.24f else 0.13f),
                            Color.Transparent,
                        ),
                        center = androidx.compose.ui.geometry.Offset(size.width * 0.5f, size.height * 0.16f),
                        radius = size.maxDimension * 0.68f,
                    )
                )
            }
        ) {
            val wide = xyz.linplayer.app.ui.components.isTabletLandscape()
            val actionsBlock: @Composable () -> Unit = {
                Anchored(
                    PluginAnchors.DETAIL_ACTIONS,
                    if (wide) Modifier else Modifier.padding(horizontal = Sp.x16),
                ) {
                    if (isBoxSet) return@Anchored
                    val resume = activeDetail.dbl("resume_secs") ?: activeEp?.resumeSecs ?: 0.0
                    val runtime = activeDetail.dbl("runtime_secs") ?: activeEp?.runtimeSecs ?: d.dbl("runtime_secs") ?: 0.0
                    val playProgress = if (resume > 0.0 && runtime > resume) {
                        (resume / runtime).toFloat().coerceIn(0f, 1f)
                    } else 0f
                    val playTarget = actionItemId
                    val epCode = activeEp?.let { "S${it.seasonNo ?: 1}E${it.episodeNo ?: 1}" }
                    val epTitle = activeDetail.str("name")?.takeIf { it.isNotBlank() } ?: activeEp?.name
                    val primaryTitle = when {
                        resume > 0 && runtime > resume && epCode != null -> "继续播放 $epCode"
                        resume > 0 && runtime > resume -> "继续播放"
                        epCode != null -> "播放 $epCode"
                        else -> "立即播放"
                    }
                    val primarySub = when {
                        resume > 0 && runtime > resume -> "上次播放到: ${fmtTime(resume)}"
                        isEpisodic && !epTitle.isNullOrBlank() -> epTitle
                        else -> null
                    }
                    val playReady = !isSeries || activeEp != null || detail !is Block.Loading
                    val actionTint = if (c.isDark) Color.White.copy(alpha = 0.90f) else c.fg.copy(alpha = 0.85f)
                    val actionIcons: @Composable () -> Unit = {
                        // Lucian UX/UI Prompt #022 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#022
                        LucianHeartBurstButton(
                            liked = favorite,
                            tint = actionTint,
                            likedColor = Color(0xFFFF4D6D),
                            onClick = {
                                scope.launch {
                                    val want = !favorite
                                    favorite = want
                                    runCatching {
                                        app.call("emby.setFavorite", args("item_id" to favoriteTargetId, "fav" to want))
                                    }.onSuccess {
                                        app.invalidateItemMeta(favoriteTargetId, curSeason?.id)
                                        app.notifyInvalidate("library")
                                    }.onFailure { favorite = !want; app.report(it) }
                                }
                            },
                        )
                        DetailActionIcon(
                            icon = LpIcons.check,
                            desc = if (displayPlayed) "标未看" else "标已看",
                            tint = if (displayPlayed) Color(0xFF30D158) else actionTint,
                        ) {
                            scope.launch {
                                val want = !displayPlayed
                                played = want
                                if (switchingToOtherEp && epDetail != null) {
                                    epDetail = JsonObject(epDetail!! + ("played" to kotlinx.serialization.json.JsonPrimitive(want)))
                                }
                                if (isEpisodic && activeEpId != null) {
                                    episodes = episodes.map { e ->
                                        if (e.id == activeEpId) e.copy(played = want) else e
                                    }
                                }
                                runCatching {
                                    app.call("emby.setPlayed", args("item_id" to actionItemId, "played" to want))
                                }.onSuccess {
                                    app.invalidateItemMeta(actionItemId, curSeason?.id)
                                    app.notifyInvalidate("library")
                                }.onFailure {
                                    played = !want
                                    if (switchingToOtherEp && epDetail != null) {
                                        epDetail = JsonObject(epDetail!! + ("played" to kotlinx.serialization.json.JsonPrimitive(!want)))
                                    }
                                    if (isEpisodic && activeEpId != null) {
                                        episodes = episodes.map { e ->
                                            if (e.id == activeEpId) e.copy(played = !want) else e
                                        }
                                    }
                                    app.report(it)
                                }
                            }
                        }
                        if (ver != null && activeVersions.size > 1) {
                            DetailActionIcon(LpIcons.version, "版本", actionTint) {
                                sheet = "version"
                            }
                        }
                        if (ver != null && ver.of("Audio").mapNotNull { it.lang?.takeIf { s -> s.isNotBlank() } }.distinct().size > 1) {
                            DetailActionIcon(LpIcons.audio, "音轨", actionTint) {
                                sheet = "audio"
                            }
                        }
                        if (ver != null && ver.of("Subtitle").isNotEmpty()) {
                            DetailActionIcon(LpIcons.sub, "字幕", actionTint) {
                                sheet = "sub"
                            }
                        }
                        DetailActionIcon(LpIcons.download, "下载", actionTint) {
                            scope.launch {
                                runCatching {
                                    app.call("download.enqueue", args("item_id" to actionItemId))
                                }.onSuccess {
                                    app.toast("已加入下载队列", xyz.linplayer.app.data.ToastKind.Ok)
                                }.onFailure { app.report(it) }
                            }
                        }
                    }
                    if (wide) {
                        Row(
                            Modifier.fillMaxWidth().padding(top = 14.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(16.dp),
                        ) {
                            VidHubPlayButton(
                                title = if (playReady) primaryTitle else "正在加载分集…",
                                subtitle = if (playReady) primarySub else null,
                                progress = if (playReady) playProgress else 0f,
                                m = Modifier.width(268.dp),
                                onLongClick = { if (playReady) toPlayer(playTarget, xyz.linplayer.app.data.UiPrefs.otherEngine()) },
                                onClick = { if (playReady) toPlayer(playTarget, null) },
                            )
                            Row(
                                horizontalArrangement = Arrangement.spacedBy(10.dp),
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                actionIcons()
                            }
                        }
                    } else {
                        Column(
                            Modifier.fillMaxWidth().padding(top = Sp.x10),
                            horizontalAlignment = Alignment.CenterHorizontally,
                        ) {
                            VidHubPlayButton(
                                title = if (playReady) primaryTitle else "正在加载分集…",
                                subtitle = if (playReady) primarySub else null,
                                progress = if (playReady) playProgress else 0f,
                                m = Modifier.fillMaxWidth().padding(horizontal = 24.dp),
                                onLongClick = { if (playReady) toPlayer(playTarget, xyz.linplayer.app.data.UiPrefs.otherEngine()) },
                                onClick = { if (playReady) toPlayer(playTarget, null) },
                            )

                            Spacer(Modifier.height(12.dp))

                            Row(
                                Modifier.fillMaxWidth(),
                                horizontalArrangement = Arrangement.spacedBy(26.dp, Alignment.CenterHorizontally),
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                actionIcons()
                            }
                        }
                    }
                }
            }

            val overviewBlock: @Composable () -> Unit = {
                Anchored(
                    PluginAnchors.DETAIL_OVERVIEW,
                    if (wide) Modifier else Modifier.padding(horizontal = Sp.x16),
                ) {
                    val ov = activeDetail.str("overview")?.takeIf { it.isNotBlank() }
                        ?: activeEp?.overview?.takeIf { it.isNotBlank() }
                        ?: d.str("overview")?.takeIf { it.isNotBlank() }
                    val rating = d.dbl("rating")?.takeIf { it > 0 }
                    val seriesName = d.str("series_name")?.takeIf { it.isNotBlank() } ?: d.str("name")?.takeIf { it.isNotBlank() }
                    val leadTitle = when {
                        isEpisodic && activeEp != null -> listOfNotNull(
                            seriesName,
                            (activeDetail.long("season_no") ?: activeEp.seasonNo)?.let { "第${it}季" },
                            (activeDetail.long("episode_no") ?: activeEp.episodeNo)?.let { "第${it}集" },
                        ).joinToString("·").takeIf { it.isNotBlank() }
                        isEpisode -> listOfNotNull(
                            d.str("series_name")?.takeIf { it.isNotBlank() },
                            d.long("season_no")?.let { "第${it}季" },
                            d.long("episode_no")?.let { "第${it}集" },
                        ).joinToString("·").takeIf { it.isNotBlank() }
                        else -> d.str("name")?.takeIf { it.isNotBlank() }
                    }
                    if (ov != null || directors.isNotEmpty() || extRatings.isNotEmpty() || rating != null) {
                        VidHubOverview(
                            text = ov,
                            leadTitle = leadTitle,
                            directors = directors,
                            onPickDirector = { p -> nav.navigate(Route.Facet("person", p.id, p.name)) },
                            extRatings = extRatings,
                            fallbackRating = rating,
                        )
                    }
                }
            }

            LazyColumn(Modifier.fillMaxSize(), list, contentPadding = pad) {
                item("hero") {
                    Anchored(PluginAnchors.DETAIL_HEADER) {
                        VidHubDetailHead(
                            app = app,
                            id = route.itemId,
                            d = d,
                            ep = activeEp,
                            epDetail = activeDetail,
                            ver = ver,
                            seasonCount = seasons.size,
                            isEpisode = isEpisode,
                            list = list,
                            onSeries = {
                                d.str("series_id")?.let { sid ->
                                    nav.navigate(Route.Detail(sid, "Series"))
                                }
                            },
                            wideExtras = if (wide) {
                                {
                                    Anchored(PluginAnchors.DETAIL_TITLE) {}
                                    actionsBlock()
                                    overviewBlock()
                                }
                            } else null,
                        )
                    }
                }

                if (!wide) {
                    item("anchor-title") { Anchored(PluginAnchors.DETAIL_TITLE, Modifier.padding(horizontal = Sp.x16)) {} }
                    item("actions") { actionsBlock() }
                    item("overview") { overviewBlock() }
                }

                item("episodes") { Anchored(PluginAnchors.DETAIL_EPISODES, Modifier.padding(horizontal = Sp.x16)) {
                    if (seasons.isEmpty() && episodes.isEmpty()) return@Anchored
                    VidHubEpisodeSection(
                        app = app,
                        seasons = seasons,
                        curSeason = curSeason,
                        episodes = episodes,
                        currentId = activeEpId ?: route.itemId,
                        onSelectSeason = { s2 ->
                            curSeason = s2
                            episodes = emptyList()
                            selectedEpId = null
                            epDetail = null
                            epVersions = emptyList()
                            pickedVersion = null
                            scope.launch {
                                episodes = app.fetchSeasonEpisodesCached(s2.id) { partial ->
                                    if (curSeason?.id == s2.id) episodes = partial
                                }
                            }
                        },
                        onOpen = { ep ->
                            if (ep.id == activeEpId) {
                                // 再次点击当前已选中的这一集直接开始播放
                                toPlayer(ep.id, null)
                            } else {
                                // 在当前详情页原地切换分集，不再新建/压栈第二个详情页
                                selectedEpId = ep.id
                                pickedVersion = null
                                epDetail = null
                                epVersions = emptyList()
                                played = ep.played
                            }
                        },
                    )
                } }

                if (isBoxSet) {
                    if (boxLoading) item("boxbusy") { SectionTitle("正在取合集内容…") }
                    else if (boxMovies.isEmpty() && boxSeries.isEmpty() && boxOthers.isEmpty()) {
                        item("boxempty") { SectionTitle("这个合集里没有内容") }
                    }
                    listOf("影片" to boxMovies, "剧集" to boxSeries, "其它" to boxOthers)
                        .forEach { (label, list2) ->
                            if (list2.isEmpty()) return@forEach
                            item("box-$label") {
                                LpRow(
                                    "$label · ${list2.size}", list2,
                                    { app.imageUrl(it.id, "Primary", 330) },
                                    { it2 -> nav.navigate(
                                        Route.Detail(it2.id, it2.type.ifEmpty { "Movie" })) },
                                )
                            }
                        }
                }

                item("people") { Anchored(PluginAnchors.DETAIL_CAST, Modifier.padding(horizontal = Sp.x16)) {
                    if (people.isNotEmpty()) People(app, people) { p ->
                        nav.navigate(Route.Facet("person", p.id, p.name))
                    }
                } }

                item("tags") {
                    val jumps = d.strList("genres").take(4).map { Triple("genre", it, it) } +
                        d.strList("tags").take(6).map { Triple("tag", it, it) } +
                        d.namedList("studios").take(3).map { Triple("studio", it.second, it.first) }
                    val plain = listOfNotNull(d.str("official_rating"), d.str("status"))
                    if (jumps.isNotEmpty() || plain.isNotEmpty()) Row(
                        Modifier.fillMaxWidth().horizontalScroll(rememberScrollState())
                            .padding(start = Sp.x16, end = Sp.x16, top = Sp.x16),
                        horizontalArrangement = Arrangement.spacedBy(Sp.x6),
                    ) {
                        jumps.forEach { (kind, value, label) ->
                            Tag(label) { nav.navigate(Route.Facet(kind, value, label)) }
                        }
                        plain.forEach { Tag(it) }
                    }
                }

                // 音视频字幕信息：VidHub 风格横向卡片（含剧集原地切换分集后实时刷新）
                if (!isBoxSet && ver != null) item("media") {
                    SectionTitle("音视频字幕信息")
                    MediaCards(
                        ver,
                        activeDetail.dbl("runtime_secs") ?: activeEp?.runtimeSecs ?: d.dbl("runtime_secs") ?: 0.0,
                        activeDetail.str("path") ?: d.str("path"),
                    )
                }

                /* 季 / 集**两条横滑栏**(照 PC 端)【用户定 2026-09-06】。
                   ★ 换季那一栏一动,下面的集数栏当场跟着换 —— 两栏是一条链,不是两个列表。
                   ★ 点一集进的是**这一集的详情页**,不是直接起播:起播是详情页里那颗大按钮。
                     上一版是一条竖着的长列表,把整页撑得看不到下面的相似推荐。 */
                item("similar") { Anchored(PluginAnchors.DETAIL_SIMILAR, Modifier.padding(horizontal = Sp.x16)) {
                    if (similar.isEmpty()) return@Anchored
                    LpRow("相似推荐", similar, { app.imageUrl(it.id, "Primary", 330) },
                        { nav.navigate(Route.Detail(it.id, it.type)) },
                        menu = { cardActions(app, scope, it) })
                } }

                item("tail") { Anchored(PluginAnchors.DETAIL_FOOTER, Modifier.padding(horizontal = Sp.x16)) { Spacer(Modifier.height(Sp.x26)) } }
            }
        }
        }
    }

    /* ── 选择弹窗。**全站没有 bottom sheet**,一律居中弹窗 ── */
    when (sheet) {
        "version" -> LpDialog({ sheet = null }, "选择版本") {
            Column(Modifier.heightIn(max = 420.dp).verticalScroll(rememberScrollState())) {
                activeVersions.forEach { v ->
                    OptRow(
                        v.name, { pickedVersion = v.id; sheet = null },
                        sub = listOfNotNull(v.container?.uppercase(), fmtSize(v.sizeBytes),
                            fmtRate(v.bitrate)).joinToString(" · ").takeIf { it.isNotEmpty() },
                        selected = v.id == ver?.id,
                        badge = if (v.preferred) "正则选中" else null,
                    )
                }
            }
        }
        "audio" -> LangDialog(
            "首选音轨语言", ver?.of("Audio").orEmpty(), audioLang,
            onPick = { lang ->
                audioLang = lang; sheet = null
                // ☠ **两项必须一起发**:核心层的 setPrefs 是无条件覆盖,
                //   只发 audio_lang 会把 sub_lang 清成 null
                scope.launch { savePrefs(app, lang, subLang) }
            },
            onDismiss = { sheet = null },
        )
        "sub" -> SubDialog(
            ver?.of("Subtitle").orEmpty(), subLang,
            onPick = { lang ->
                subLang = lang; sheet = null
                scope.launch { savePrefs(app, audioLang, lang) }
            },
            onDismiss = { sheet = null },
        )
        "more" -> LpDialog({ sheet = null }, title) {
            Column {
                serverId?.let { sid ->
                    OptRow(
                        "切换线路",
                        { sheet = null; nav.navigate(Route.Lines(sid, title)) },
                        sub = lineLabel,
                    )
                }
                OptRow("屏蔽这个条目", {
                    sheet = null
                    confirmBlock = true
                })
                Spacer(Modifier.height(Sp.x8))
                LpButton("关闭", { sheet = null }, Modifier.fillMaxWidth(),
                    xyz.linplayer.app.ui.components.BtnKind.Secondary)
            }
        }
    }
    if (confirmBlock) {
        LpDialog({ confirmBlock = false }, "屏蔽「$title」？") {
            xyz.linplayer.app.ui.components.Body("屏蔽后将从首页和媒体库中隐藏，可在设置 → 屏蔽条目中恢复。")
            Spacer(Modifier.height(Sp.x16))
            Row(horizontalArrangement = Arrangement.spacedBy(Sp.x10)) {
                LpButton("取消", { confirmBlock = false }, Modifier.weight(1f),
                    xyz.linplayer.app.ui.components.BtnKind.Secondary)
                LpButton("屏蔽", {
                    confirmBlock = false
                    scope.launch {
                        runCatching {
                            app.call("emby.setBlocked",
                                args("id" to route.itemId, "name" to title, "blocked" to true))
                        }.onSuccess {
                            app.invalidateItemMeta(route.itemId, curSeason?.id)
                            app.notifyInvalidate("library")
                            app.toast("已屏蔽「$title」", xyz.linplayer.app.data.ToastKind.Ok)
                            nav.popBackStack()
                        }.onFailure { app.report(it) }
                    }
                }, Modifier.weight(1f), xyz.linplayer.app.ui.components.BtnKind.Danger)
            }
        }
    }
}

private suspend fun savePrefs(app: xyz.linplayer.app.data.AppState, audio: String?, sub: String?) {
    runCatching {
        app.call("prefs.setPrefs", JsonObject(buildMap {
            put("audio_lang", kotlinx.serialization.json.JsonPrimitive(audio ?: ""))
            put("sub_lang", kotlinx.serialization.json.JsonPrimitive(sub ?: ""))
            put("sub_enabled", kotlinx.serialization.json.JsonPrimitive(sub != ""))
        }))
    }.onFailure { app.report(it) }
}

/* ───────────────────────────── VidHub 风格头部与主按钮 ───────────────────────────── */

@Composable
private fun VidHubDetailHead(
    app: xyz.linplayer.app.data.AppState,
    id: String,
    d: JsonObject?,
    ep: Item?,
    epDetail: JsonObject?,
    ver: Version?,
    seasonCount: Int,
    isEpisode: Boolean,
    list: androidx.compose.foundation.lazy.LazyListState,
    onSeries: () -> Unit,
    wideExtras: (@Composable ColumnScope.() -> Unit)? = null,
) {
    val cfg = androidx.compose.ui.platform.LocalConfiguration.current
    val wide = xyz.linplayer.app.ui.components.isTabletLandscape()
    val seriesId = d.str("series_id")?.takeIf { it.isNotBlank() }
    val visualId = if (isEpisode && seriesId != null) seriesId else id
    val hasBackdrop = d?.bool("has_backdrop") != false
    val bgKind = if (hasBackdrop) "Backdrop" else "Primary"
    val reqW = if (wide) 1600 else 1280
    val bgUrl = app.detailImageUrl(d, visualId, bgKind, reqW)
        ?: app.detailImageUrl(d, visualId, "Primary", reqW)
        ?: app.imageUrl(visualId, bgKind, reqW)
    val logoUrl = app.imageUrl(visualId, "Logo", 360)
    val mainTitle = if (isEpisode) (d.str("series_name") ?: d.str("name") ?: "") else (d.str("name") ?: "")

    val datePart = d.str("premiere_date")?.takeIf { it.isNotBlank() } ?: d.long("year")?.toString()
    val metaLine1 = listOfNotNull(
        datePart,
        d.strList("genres").take(4).joinToString(",").takeIf { it.isNotEmpty() },
    ).joinToString(" | ")

    val videoStream = ver?.of("Video")?.firstOrNull()
    val resCodec = listOfNotNull(
        videoStream?.height?.let { "${it}P" },
        videoStream?.codec?.takeIf { it.isNotBlank() }?.uppercase(),
    ).joinToString(" ").takeIf { it.isNotEmpty() }
    val activeRuntime = epDetail.dbl("runtime_secs") ?: ep?.runtimeSecs ?: d.dbl("runtime_secs")
    val runtimeMin = activeRuntime?.takeIf { it > 0 }?.let { "${(it / 60).toInt()}分钟" }
    val metaLine2 = listOfNotNull(
        seasonCount.takeIf { it > 0 }?.let { "共${it}季" },
        runtimeMin,
        fmtSize(ver?.sizeBytes),
        resCodec,
    ).joinToString(" · ")

    val stageMinH = (cfg.screenHeightDp * 0.56f).dp.coerceIn(410.dp, 510.dp)
    val wideBackdropW = minOf(cfg.screenWidthDp.dp * 0.76f, stageMinH * 1.82f)
    val phoneBgH = (cfg.screenWidthDp * 0.72f).dp.coerceIn(260.dp, 330.dp)
    val artTopPad = (phoneBgH * 0.64f).coerceIn(170.dp, 220.dp)

    val c = Lp.colors
    val headFg = if (c.isDark) Color.White else c.fg
    val headSub = if (c.isDark) Color.White.copy(alpha = 0.72f) else c.fg2
    val isDark = c.isDark

    Box(
        if (wide) Modifier.fillMaxWidth().heightIn(min = stageMinH)
        else Modifier.fillMaxWidth()
    ) {
        if (wide) {
            // 平板横屏：Infuse 右置自然 16:9 高清剧照舞台，左缘与底缘双向 DstIn 羽化融进封面主色画布，彻底杜绝超宽扁条放大裁切
            Box(Modifier.matchParentSize().clipToBounds()) {
                Box(
                    Modifier.align(Alignment.TopEnd)
                        .width(wideBackdropW)
                        .fillMaxHeight()
                        .graphicsLayer { compositingStrategy = CompositingStrategy.Offscreen }
                        .drawWithCache {
                            val hMask = Brush.horizontalGradient(
                                0.00f to Color.Transparent,
                                0.14f to Color.Black.copy(alpha = 0.24f),
                                0.34f to Color.Black.copy(alpha = 0.82f),
                                0.52f to Color.Black,
                                1.00f to Color.Black,
                            )
                            val vMask = if (isDark) {
                                Brush.verticalGradient(
                                    0.00f to Color.Black.copy(alpha = 0.82f),
                                    0.16f to Color.Black,
                                    0.64f to Color.Black,
                                    0.86f to Color.Black.copy(alpha = 0.28f),
                                    0.97f to Color.Transparent,
                                    1.00f to Color.Transparent,
                                )
                            } else {
                                Brush.verticalGradient(
                                    0.00f to Color.Black.copy(alpha = 0.68f),
                                    0.16f to Color.Black,
                                    0.62f to Color.Black.copy(alpha = 0.94f),
                                    0.84f to Color.Black.copy(alpha = 0.26f),
                                    0.97f to Color.Transparent,
                                    1.00f to Color.Transparent,
                                )
                            }
                            onDrawWithContent {
                                drawContent()
                                drawRect(brush = hMask, blendMode = BlendMode.DstIn)
                                drawRect(brush = vMask, blendMode = BlendMode.DstIn)
                            }
                        },
                ) {
                    NetImage(
                        bgUrl, null,
                        Modifier.fillMaxSize().graphicsLayer {
                            val off = if (list.firstVisibleItemIndex == 0)
                                list.firstVisibleItemScrollOffset.toFloat() else size.height
                            translationY = off * 0.24f
                        },
                        corner = 0.dp,
                        scale = ContentScale.Crop,
                        alignment = Alignment.TopCenter,
                    )
                }
            }
        } else {
            // 手机竖屏：顶部自然宽画幅剧照（TopCenter 对齐 + 底部羽化），完整展现 16:9 画面主体人物
            Box(
                Modifier.align(Alignment.TopCenter)
                    .fillMaxWidth()
                    .height(phoneBgH)
                    .clipToBounds()
                    .graphicsLayer { compositingStrategy = CompositingStrategy.Offscreen }
                    .drawWithCache {
                        val vMask = if (isDark) {
                            Brush.verticalGradient(
                                0.00f to Color.Black.copy(alpha = 0.72f),
                                0.18f to Color.Black,
                                0.56f to Color.Black,
                                0.80f to Color.Black.copy(alpha = 0.30f),
                                0.97f to Color.Transparent,
                                1.00f to Color.Transparent,
                            )
                        } else {
                            Brush.verticalGradient(
                                0.00f to Color.Black.copy(alpha = 0.50f),
                                0.16f to Color.Black.copy(alpha = 0.92f),
                                0.54f to Color.Black.copy(alpha = 0.92f),
                                0.78f to Color.Black.copy(alpha = 0.28f),
                                0.97f to Color.Transparent,
                                1.00f to Color.Transparent,
                            )
                        }
                        onDrawWithContent {
                            drawContent()
                            drawRect(brush = vMask, blendMode = BlendMode.DstIn)
                        }
                    },
            ) {
                NetImage(
                    bgUrl, null,
                    Modifier.fillMaxSize().graphicsLayer {
                        val off = if (list.firstVisibleItemIndex == 0)
                            list.firstVisibleItemScrollOffset.toFloat() else size.height
                        translationY = off * 0.28f
                    },
                    corner = 0.dp,
                    scale = ContentScale.Crop,
                    alignment = Alignment.TopCenter,
                )
            }
        }

        Column(
            if (wide) {
                Modifier.align(Alignment.BottomStart)
                    .fillMaxWidth()
                    .padding(top = 74.dp, start = 28.dp, end = 28.dp, bottom = 14.dp)
            } else {
                Modifier.fillMaxWidth()
                    .padding(top = artTopPad, start = Sp.x20, end = Sp.x20, bottom = Sp.x8)
            },
            horizontalAlignment = if (wide) Alignment.Start else Alignment.CenterHorizontally,
        ) {
            Column(
                modifier = if (wide) Modifier.widthIn(max = 540.dp) else Modifier.fillMaxWidth(),
                horizontalAlignment = if (wide) Alignment.Start else Alignment.CenterHorizontally,
            ) {
                DetailArtTitle(
                    logoUrl,
                    mainTitle,
                    align = if (wide) Alignment.Start else Alignment.CenterHorizontally,
                    maxW = if (wide) 340f else 275f,
                    maxH = if (wide) 90f else 82f,
                )

                if (isEpisode || ep != null) {
                    Spacer(Modifier.height(6.dp))
                    val epLabel = listOfNotNull(
                        (epDetail.long("season_no") ?: ep?.seasonNo ?: d.long("season_no"))?.let { "S$it" },
                        (epDetail.long("episode_no") ?: ep?.episodeNo ?: d.long("episode_no"))?.let { "E$it" },
                    ).joinToString("·")
                    val epName = epDetail.str("name")?.takeIf { it.isNotBlank() }
                        ?: ep?.name?.takeIf { it.isNotBlank() }
                        ?: if (isEpisode) d.str("name").orEmpty() else ""
                    val text = listOf(epLabel, epName).filter { it.isNotBlank() }.joinToString(" · ")
                    if (text.isNotBlank()) {
                        Text(
                            text,
                            if (isEpisode && seriesId != null) Modifier.clickable(onClick = onSeries) else Modifier,
                            color = headFg.copy(alpha = 0.94f),
                            fontSize = 13.sp,
                            fontWeight = FontWeight.SemiBold,
                            textAlign = if (wide) TextAlign.Start else TextAlign.Center,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                        )
                    }
                }

                if (metaLine1.isNotEmpty()) {
                    Spacer(Modifier.height(8.dp))
                    Text(
                        metaLine1,
                        color = headFg.copy(alpha = 0.94f),
                        fontSize = 13.sp,
                        fontWeight = FontWeight.Medium,
                        textAlign = if (wide) TextAlign.Start else TextAlign.Center,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                if (metaLine2.isNotEmpty()) {
                    Spacer(Modifier.height(4.dp))
                    Text(
                        metaLine2,
                        color = headSub,
                        fontSize = 11.5.sp,
                        textAlign = if (wide) TextAlign.Start else TextAlign.Center,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }

            if (wide && wideExtras != null) {
                wideExtras()
            }
        }
    }
}

@Composable
private fun DetailArtTitle(
    logoUrl: String?,
    fallback: String,
    align: Alignment.Horizontal = Alignment.CenterHorizontally,
    maxW: Float = 275f,
    maxH: Float = 84f,
) {
    val c = Lp.colors
    val ctx = androidx.compose.ui.platform.LocalContext.current
    val density = androidx.compose.ui.platform.LocalDensity.current
    val monoLight = rememberLogoIsMonochromeLight(if (!c.isDark) logoUrl else null)
    val logoReq = remember(logoUrl, maxW, maxH, density) {
        if (logoUrl.isNullOrEmpty()) null
        else with(density) {
            coil3.request.ImageRequest.Builder(ctx)
                .data(logoUrl)
                .size(maxW.dp.roundToPx().coerceAtLeast(1), maxH.dp.roundToPx().coerceAtLeast(1))
                .build()
        }
    }
    val painter = rememberAsyncImagePainter(model = logoReq, filterQuality = FilterQuality.High)
    val st by painter.state.collectAsState()
    val sz = painter.intrinsicSize
    if (st is AsyncImagePainter.State.Success) {
        val (w, h) = artLogoSize(sz.width, sz.height, maxW, maxH)
        androidx.compose.foundation.Image(
            painter, fallback, Modifier.size(w.dp, h.dp), contentScale = ContentScale.Fit,
            colorFilter = if (!c.isDark && monoLight) androidx.compose.ui.graphics.ColorFilter.tint(c.fg) else null,
        )
    } else {
        Text(
            fallback,
            color = if (c.isDark) Color.White else c.fg,
            fontSize = 26.sp,
            fontWeight = FontWeight.Bold,
            lineHeight = 32.sp,
            textAlign = if (align == Alignment.Start) TextAlign.Start else TextAlign.Center,
            maxLines = 2,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

/** 详情页顶栏平直哑光轻雾圆钮（无塑料反光渐变，与全站按钮风格统一）。 */
@Composable
private fun DetailTopIcon(
    icon: androidx.compose.ui.graphics.vector.ImageVector,
    desc: String,
    tint: Color,
    onClick: () -> Unit,
) {
    val c = Lp.colors
    val shape = RoundedCornerShape(19.dp)
    val bg = if (c.isDark) Color.White.copy(alpha = 0.14f) else Color.White.copy(alpha = 0.84f)
    val borderColor = if (c.isDark) Color.White.copy(alpha = 0.18f) else Color(0x141C1C1E)
    Box(
        Modifier.size(38.dp)
            .clip(shape)
            .background(bg)
            .border(Dim.hairline, borderColor, shape)
            .pressable(onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        Icon(icon, desc, Modifier.size(20.dp), tint = tint)
    }
}

/** 主播放按钮下方轻盈操作图标（收藏 / 已看 / 音轨 / 字幕 / 版本 / 下载）。 */
@Composable
private fun DetailActionIcon(
    icon: androidx.compose.ui.graphics.vector.ImageVector,
    desc: String,
    tint: Color,
    onClick: () -> Unit,
) {
    Box(
        Modifier.size(40.dp)
            .clip(RoundedCornerShape(20.dp))
            .pressable(onClick = onClick),
        contentAlignment = Alignment.Center,
    ) {
        Icon(icon, desc, Modifier.size(20.dp), tint = tint)
    }
}

/**
 * Infuse 同系平直哑光双阶玻璃主播放胶囊（零反光弧、零厚重投影、零黑块，与全站按钮 100% 同材质）：
 * - 深色模式：无进度为柔亮哑光磨砂白玻璃；有进度为轻雾玻璃底槽 + 左→右提亮磨砂白玻璃进度，全胶囊统一纯白前景
 * - 浅色模式：无进度为清透哑光柔白玻璃；有进度为浅雾玻璃底槽 + 左→右纯净哑光纯白进度，全胶囊统一深炭字 + 暖橙图标
 */
@Composable
private fun VidHubPlayButton(
    title: String,
    subtitle: String?,
    progress: Float = 0f,
    m: Modifier = Modifier,
    onLongClick: (() -> Unit)? = null,
    onClick: () -> Unit,
) {
    val c = Lp.colors
    val isDark = c.isDark
    val motion = LocalMotionScale.current
    val animProg = animateFloatAsState(
        targetValue = progress.coerceIn(0f, 1f),
        animationSpec = tween((380 * motion).toInt().coerceAtLeast(0), easing = LpEasing.uxEase),
        label = "detailPlayProg",
    )
    val showProg = progress > 0.01f
    val shape = RoundedCornerShape(24.dp)

    val baseBg = if (isDark) {
        if (showProg) Color.White.copy(alpha = 0.13f) else Color.White.copy(alpha = 0.22f)
    } else {
        if (showProg) Color(0x141C1C1E) else Color(0xE8FFFFFF)
    }
    val fillColor = if (isDark) Color.White.copy(alpha = 0.22f) else Color(0xF2FFFFFF)
    val rimColor = if (isDark) {
        Color.White.copy(alpha = if (showProg) 0.16f else 0.22f)
    } else {
        Color(0x161C1C1E)
    }

    val fg = if (isDark) Color.White else Color(0xFF1C1C1E)
    val sub = if (isDark) Color.White.copy(alpha = 0.78f) else Color(0xFF5C5C62)
    val iconTint = if (isDark) Color.White else c.acc

    Box(
        m.height(48.dp)
            .clip(shape)
            .background(baseBg)
            .drawBehind {
                val p = animProg.value
                if (p > 0.01f) {
                    val fillW = size.width * p
                    drawRect(
                        color = fillColor,
                        size = androidx.compose.ui.geometry.Size(fillW, size.height),
                    )
                    if (!isDark) {
                        drawRect(
                            color = Color(0x141C1C1E),
                            topLeft = androidx.compose.ui.geometry.Offset((fillW - 1.dp.toPx()).coerceAtLeast(0f), 0f),
                            size = androidx.compose.ui.geometry.Size(1.dp.toPx(), size.height),
                        )
                    }
                }
            }
            .border(0.75.dp, rimColor, shape)
            .pressable(onClick, onLongClick),
        contentAlignment = Alignment.Center,
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.Center,
            modifier = Modifier.padding(horizontal = Sp.x16),
        ) {
            Icon(LpIcons.play, null, Modifier.size(18.dp), tint = iconTint)
            Spacer(Modifier.width(9.dp))
            Column(horizontalAlignment = Alignment.CenterHorizontally) {
                Text(
                    title,
                    color = fg,
                    fontSize = 14.5.sp,
                    fontWeight = FontWeight.Bold,
                    maxLines = 1,
                )
                if (!subtitle.isNullOrBlank()) {
                    Text(
                        subtitle,
                        color = sub,
                        fontSize = 11.sp,
                        fontWeight = FontWeight.Medium,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
        }
    }
}

@Composable
private fun VidHubOverview(
    text: String?,
    leadTitle: String?,
    directors: List<Person>,
    onPickDirector: (Person) -> Unit,
    extRatings: List<xyz.linplayer.app.data.ExternalRating>,
    fallbackRating: Double?,
) {
    val c = Lp.colors
    val wide = xyz.linplayer.app.ui.components.isTabletLandscape()
    var expand by remember { mutableStateOf(false) }
    val displayText = remember(text, leadTitle) {
        val body = text?.trim().orEmpty()
        if (body.isEmpty()) ""
        else if (!leadTitle.isNullOrBlank() && !body.startsWith("「")) "「$leadTitle」 $body"
        else body
    }
    Column(
        if (wide) {
            Modifier.padding(top = Sp.x12)
                .widthIn(max = 560.dp)
                .fillMaxWidth()
        } else {
            Modifier.fillMaxWidth().padding(start = Sp.x20, end = Sp.x20, top = Sp.x12)
        }
    ) {
        if (displayText.isNotEmpty()) {
            Text(
                displayText,
                Modifier.fillMaxWidth().pressable(onClick = { expand = !expand }),
                color = if (c.isDark) Color.White.copy(alpha = 0.86f) else c.fg2,
                fontSize = if (wide) 13.5.sp else 13.sp,
                lineHeight = if (wide) 20.5.sp else 19.5.sp,
                maxLines = if (expand) Int.MAX_VALUE else 3,
                overflow = TextOverflow.Ellipsis,
            )
        }
        if (directors.isNotEmpty()) {
            if (displayText.isNotEmpty()) Spacer(Modifier.height(8.dp))
            Row(
                Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = if (wide) Arrangement.Start else Arrangement.Center,
            ) {
                Text(
                    "导演",
                    color = if (c.isDark) Color.White.copy(alpha = 0.56f) else c.fg3,
                    fontSize = 12.sp,
                    fontWeight = FontWeight.SemiBold,
                    maxLines = 1,
                )
                Spacer(Modifier.width(6.dp))
                val chipBg = if (c.isDark) Color.White.copy(alpha = 0.10f) else Color(0x0F1C1C1E)
                val chipFg = if (c.isDark) Color.White.copy(alpha = 0.90f) else c.fg
                directors.take(4).forEachIndexed { idx, dir ->
                    if (idx > 0) {
                        Text(
                            "·",
                            Modifier.padding(horizontal = 4.dp),
                            color = if (c.isDark) Color.White.copy(alpha = 0.42f) else c.fg3,
                            fontSize = 12.sp,
                        )
                    }
                    Text(
                        dir.name,
                        Modifier.clip(RoundedCornerShape(6.dp))
                            .background(chipBg)
                            .pressable(onClick = { onPickDirector(dir) })
                            .padding(horizontal = 7.dp, vertical = 2.5.dp),
                        color = chipFg,
                        fontSize = 12.sp,
                        fontWeight = FontWeight.Medium,
                        maxLines = 1,
                    )
                }
            }
        }
        if (extRatings.isNotEmpty() || (fallbackRating != null && fallbackRating > 0.0)) {
            Spacer(Modifier.height(11.dp))
            RatingBadgesRow(
                ratings = extRatings,
                fallbackRating = fallbackRating,
                modifier = Modifier.fillMaxWidth(),
                textColor = if (c.isDark) Color.White.copy(alpha = 0.90f) else c.fg.copy(alpha = 0.88f),
                horizontalAlignment = if (wide) Alignment.Start else Alignment.CenterHorizontally,
            )
        }
    }
}

/** VidHub 风格选集区块：季切换 + 横向分集卡 + 每 25 集分段快捷跳转胶囊（1-25 / 26-50 / …）。 */
@Composable
private fun VidHubEpisodeSection(
    app: xyz.linplayer.app.data.AppState,
    seasons: List<Item>,
    curSeason: Item?,
    episodes: List<Item>,
    currentId: String,
    onSelectSeason: (Item) -> Unit,
    onOpen: (Item) -> Unit,
) {
    val c = Lp.colors
    val scope = rememberCoroutineScope()
    val epListState = rememberLazyListState()
    var pickSeason by remember { mutableStateOf(false) }
    val chunkSize = 25
    val chunkCount = if (episodes.isEmpty()) 0 else (episodes.size + chunkSize - 1) / chunkSize
    val activeChunk by remember(episodes) {
        derivedStateOf {
            if (episodes.isEmpty()) 0
            else (epListState.firstVisibleItemIndex / chunkSize).coerceIn(0, (chunkCount - 1).coerceAtLeast(0))
        }
    }

    // 仅在首次加载或切换季时自动定位到当前集；用户原地点击眼前可见的分集卡时不突兀强制滚屏
    var lastScrolledSeason by remember { mutableStateOf<String?>(null) }
    LaunchedEffect(curSeason?.id, episodes.size) {
        if (episodes.isEmpty()) return@LaunchedEffect
        val seasonKey = curSeason?.id ?: "__default__"
        if (lastScrolledSeason == seasonKey) return@LaunchedEffect
        val idx = episodes.indexOfFirst { it.id == currentId }
        if (idx >= 0) {
            lastScrolledSeason = seasonKey
            if (idx > 0) epListState.scrollToItem(idx)
        }
    }

    Column(Modifier.fillMaxWidth().padding(top = Sp.x20)) {
        Row(
            Modifier.fillMaxWidth().padding(horizontal = Sp.x16, vertical = Sp.x6),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween,
        ) {
            Row(
                Modifier.clip(RoundedCornerShape(R.pill))
                    .let { if (seasons.size > 1) it.pressable(onClick = { pickSeason = true }) else it }
                    .padding(vertical = 2.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    curSeason?.name ?: "选集",
                    color = c.fg,
                    fontSize = 17.sp,
                    fontWeight = FontWeight.Bold,
                )
                if (seasons.size > 1) {
                    Spacer(Modifier.width(4.dp))
                    Icon(LpIcons.chevD, "切换季", Modifier.size(16.dp), tint = c.fg2)
                }
            }
            if (episodes.isNotEmpty()) {
                Dim3("共 ${episodes.size} 集 · 已看 ${episodes.count { it.played }}")
            }
        }

        if (episodes.isNotEmpty()) {
            Spacer(Modifier.height(Sp.x8))
            val h = with(androidx.compose.ui.platform.LocalDensity.current) {
                EpCardW * 9 / 16 + Sp.x6 + 18.sp.toDp() + 32.sp.toDp() + Sp.x8
            }
            LazyRow(
                state = epListState,
                modifier = Modifier.fillMaxWidth().height(h),
                contentPadding = PaddingValues(horizontal = Sp.x16),
                horizontalArrangement = Arrangement.spacedBy(Sp.x12),
            ) {
                itemsIndexed(episodes, key = { _, e -> e.id }, contentType = { _, _ -> "ep" }) { i, ep ->
                    EpCard(app, ep, i, ep.id == currentId) { onOpen(ep) }
                }
            }
        } else {
            Spacer(Modifier.height(Sp.x8))
            Row(
                Modifier.fillMaxWidth().padding(horizontal = Sp.x16),
                horizontalArrangement = Arrangement.spacedBy(Sp.x12),
            ) {
                repeat(2) {
                    xyz.linplayer.app.ui.components.Skeleton(
                        Modifier.width(EpCardW).aspectRatio(16f / 9f),
                        12.dp,
                    )
                }
            }
        }

        if (chunkCount > 1) {
            // Lucian UX/UI Prompt #043 · MIT License (c) 2026 Seokwoooo · https://lucianlabs.dev/uxui-prompt/#043
            val chunkLabels = remember(episodes.size, chunkCount) {
                List(chunkCount) { ci ->
                    val startNo = ci * chunkSize + 1
                    val endNo = minOf((ci + 1) * chunkSize, episodes.size)
                    "$startNo-$endNo"
                }
            }
            Spacer(Modifier.height(Sp.x10))
            LucianStretchingPager(
                labels = chunkLabels,
                selectedIndex = activeChunk,
                onSelect = { ci -> scope.launch { epListState.animateScrollToItem(ci * chunkSize) } },
                modifier = Modifier.padding(horizontal = Sp.x16),
            )
        }
    }

    if (pickSeason) {
        LpDialog({ pickSeason = false }, "选择季") {
            Column(Modifier.heightIn(max = 360.dp).verticalScroll(rememberScrollState())) {
                seasons.forEach { s2 ->
                    OptRow(
                        s2.name,
                        { pickSeason = false; onSelectSeason(s2) },
                        selected = s2.id == curSeason?.id,
                    )
                }
            }
        }
    }
}

/* ───────────────────────────── 区块 ───────────────────────────── */

@Composable
private fun Tag(text: String, onClick: (() -> Unit)? = null) {
    val c = Lp.colors
    // 能点的和不能点的**长得不一样**:一排里有的能点有的不能点,
    // 外观一致的话用户只能靠试
    Text(
        text,
        Modifier.clip(RoundedCornerShape(R.pill))
            .background(if (onClick != null) c.acc.copy(alpha = .18f) else c.s1)
            .let { if (onClick != null) it.clickable(onClick = onClick) else it }
            .padding(horizontal = Sp.x10, vertical = 3.dp),
        color = if (onClick != null) c.acc else c.fg.copy(alpha = .86f),
        fontSize = 11.sp, maxLines = 1,
    )
}

@Composable
private fun People(app: xyz.linplayer.app.data.AppState, people: List<Person>, onPick: (Person) -> Unit) {
    val c = Lp.colors
    SectionTitle("演员")
    LazyRow(
        Modifier.fillMaxWidth(),
        contentPadding = PaddingValues(horizontal = Sp.x16),
        horizontalArrangement = Arrangement.spacedBy(Sp.x12),
    ) {
        items(people.take(20), key = { it.id }, contentType = { "person" }) { p ->
            Column(
                Modifier.width(74.dp)
                    .clip(RoundedCornerShape(12.dp))
                    .pressable(onClick = { onPick(p) }),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                val avatarUrl = p.imageUrl?.let { app.proxiedImage(it, 180) } ?: app.imageUrl(p.id, "Primary", 180)
                NetImage(avatarUrl, p.name, Modifier.size(74.dp, 92.dp), 12.dp)
                Spacer(Modifier.height(6.dp))
                Text(p.name, color = c.fg, fontSize = 11.5.sp, fontWeight = FontWeight.Medium, maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                    textAlign = TextAlign.Center)
            }
        }
    }
}

/**
 * VidHub 风格横向「音视频字幕信息」卡片 + 底部文件摘要卡片。
 */
@Composable
private fun MediaCards(v: Version, runtimeSecs: Double = 0.0, path: String? = null) {
    val c = Lp.colors
    val video = v.of("Video").firstOrNull()
    val audio = v.of("Audio")
    val subs = v.of("Subtitle")

    data class SpecCard(
        val icon: androidx.compose.ui.graphics.vector.ImageVector,
        val title: String,
        val rows: List<Pair<String, String>>,
    )

    val cards = buildList {
        if (video != null) {
            val resTitle = listOfNotNull(
                video.height?.let { "${it}P" },
                video.codec.takeIf { it.isNotBlank() }?.uppercase(),
            ).joinToString(" ")
            add(
                SpecCard(
                    LpIcons.version,
                    "视频",
                    listOfNotNull(
                        resTitle.takeIf { it.isNotEmpty() }?.let { "标题" to it },
                        video.codec.takeIf { it.isNotBlank() }?.let { "编码" to it },
                        video.profile?.takeIf { it.isNotBlank() }?.let { "配置文件" to it },
                        video.width?.let { w -> video.height?.let { h -> "分辨率" to "${w}x${h}" } },
                        video.fps?.takeIf { it > 0 }?.let { "帧率" to "%.2f fps".format(it) },
                        video.range?.takeIf { it.isNotBlank() }?.let { "动态范围" to it },
                        fmtRate(video.bitrate)?.let { "码率" to it },
                    ),
                )
            )
        }
        audio.forEachIndexed { i, a ->
            add(
                SpecCard(
                    LpIcons.audio,
                    if (audio.size > 1) "音频 ${i + 1}" else "音频",
                    listOfNotNull(
                        a.label.takeIf { it.isNotBlank() }?.let { "标题" to it },
                        a.codec.takeIf { it.isNotBlank() }?.let { "编码" to it },
                        a.layout?.takeIf { it.isNotBlank() }?.let { "声道布局" to it },
                        a.channels?.let { "声道数" to "$it 声道" },
                        langCn(a.lang)?.let { "语言" to it },
                        fmtRate(a.bitrate)?.let { "码率" to it },
                        if (a.isDefault) "默认" to "是" else null,
                    ),
                )
            )
        }
        if (subs.isNotEmpty()) {
            add(
                SpecCard(
                    LpIcons.sub,
                    "字幕 (${subs.size})",
                    subs.take(7).map { s ->
                        (langCn(s.lang) ?: s.codec.uppercase()) to
                            listOfNotNull(
                                s.codec.takeIf { it.isNotBlank() }?.uppercase(),
                                if (s.isExternal) "外挂" else "内封",
                            ).joinToString(" · ")
                    },
                )
            )
        }
    }

    if (cards.isNotEmpty()) {
        Row(
            Modifier.fillMaxWidth()
                .horizontalScroll(rememberScrollState())
                .padding(horizontal = Sp.x16),
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            cards.forEach { card ->
                Column(
                    Modifier.width(248.dp)
                        .heightIn(min = 168.dp)
                        .clip(RoundedCornerShape(16.dp))
                        .background(c.s1.copy(alpha = if (c.isDark) 0.56f else 0.78f))
                        .border(0.5.dp, c.line, RoundedCornerShape(16.dp))
                        .padding(horizontal = 16.dp, vertical = 14.dp),
                ) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Icon(card.icon, null, Modifier.size(18.dp), tint = c.fg)
                        Spacer(Modifier.width(8.dp))
                        Text(card.title, color = c.fg, fontSize = 15.sp, fontWeight = FontWeight.SemiBold)
                    }
                    Spacer(Modifier.height(10.dp))
                    card.rows.forEach { (k, val2) ->
                        Row(
                            Modifier.fillMaxWidth().padding(vertical = 2.5.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Text("$k：", color = c.fg2, fontSize = 12.5.sp)
                            Text(
                                val2,
                                color = c.fg,
                                fontSize = 12.5.sp,
                                maxLines = 1,
                                overflow = TextOverflow.Ellipsis,
                            )
                        }
                    }
                }
            }
        }
    }

    // 底部文件信息与路径卡（VidHub 风格）
    val summary = listOfNotNull(
        runtimeSecs.takeIf { it > 0 }?.let { "${(it / 60).toInt()} 分钟" },
        fmtSize(v.sizeBytes),
        video?.let { listOfNotNull(it.height?.let { h -> "${h}P" }, it.codec.uppercase().takeIf { s -> s.isNotBlank() }).joinToString(" ") },
        v.container?.uppercase(),
    ).joinToString(" · ")
    if (!path.isNullOrBlank() || summary.isNotEmpty()) {
        Spacer(Modifier.height(12.dp))
        Column(
            Modifier.fillMaxWidth()
                .padding(horizontal = Sp.x16)
                .clip(RoundedCornerShape(16.dp))
                .background(c.s1.copy(alpha = if (c.isDark) 0.56f else 0.78f))
                .border(0.5.dp, c.line, RoundedCornerShape(16.dp))
                .padding(horizontal = 16.dp, vertical = 14.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            if (!path.isNullOrBlank()) {
                Text(
                    path,
                    color = c.fg.copy(alpha = 0.88f),
                    fontSize = 12.sp,
                    lineHeight = 18.sp,
                    textAlign = TextAlign.Center,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
                if (summary.isNotEmpty()) Spacer(Modifier.height(6.dp))
            }
            if (summary.isNotEmpty()) {
                Text(summary, color = c.fg2, fontSize = 12.sp, textAlign = TextAlign.Center)
            }
        }
    }
}

/**
 * 集数栏:**一条横滑的卡带**(草稿 03 的 `.eplist` 横过来)。
 *
 * ★ 高度按 sp 现算,不写死 dp —— 系统字号放大时写死的 dp 会把集名裁掉半行
 *   (和首页那两条轨道同一个坑,见 `Cards.kt` 的 `rowHeight`)。
 * ★ **正在看的那一集用状态表达,不用文字**:一圈琥珀描边 + 集号变琥珀。
 * ★ 逐张错开 22ms 上浮进场,只跑一次。
 */
private val EpCardW = 196.dp

@Composable
private fun EpCard(
    app: xyz.linplayer.app.data.AppState,
    ep: Item,
    index: Int,
    current: Boolean,
    onOpen: () -> Unit,
) {
    val c = Lp.colors
    val epNo = ep.episodeNo ?: (index + 1).toLong()
    Column(
        Modifier.width(EpCardW).pressable(onClick = onOpen),
    ) {
        Box(
            Modifier.fillMaxWidth().aspectRatio(16f / 9f)
                .clip(RoundedCornerShape(12.dp))
                .then(
                    if (current) Modifier.border(
                        2.dp,
                        if (c.isDark) Color.White.copy(alpha = 0.92f) else c.acc,
                        RoundedCornerShape(12.dp),
                    )
                    else Modifier.border(0.5.dp, c.line, RoundedCornerShape(12.dp))
                ),
        ) {
            NetImage(app.itemImageUrl(ep, "Primary", 330), null, Modifier.fillMaxSize(), 12.dp)
            val durLabel = if (ep.progress > 0f && ep.runtimeSecs > 0)
                "剩 ${fmtDur(ep.runtimeSecs - ep.resumeSecs)}"
            else fmtDur(ep.runtimeSecs)
            if (durLabel.isNotBlank()) Box(
                Modifier.align(Alignment.BottomEnd)
                    .padding(end = 6.dp, bottom = if (ep.progress > 0f) 7.dp else 6.dp)
                    .clip(RoundedCornerShape(6.dp))
                    .background(Color.Black.copy(alpha = 0.68f))
                    .padding(horizontal = 6.dp, vertical = 2.dp),
            ) {
                Text(durLabel, color = Color.White, fontSize = 10.sp, fontWeight = FontWeight.Medium, maxLines = 1)
            }
            if (ep.progress > 0f) Box(
                Modifier.align(Alignment.BottomStart).fillMaxWidth().height(3.dp)
                    .background(Color.Black.copy(alpha = 0.45f)),
            ) { Box(Modifier.fillMaxWidth(ep.progress).height(3.dp).background(c.acc)) }
            if (ep.played) Box(
                Modifier.align(Alignment.TopEnd).padding(Sp.x6).size(18.dp)
                    .clip(RoundedCornerShape(R.pill)).background(c.ok),
                contentAlignment = Alignment.Center,
            ) { Icon(LpIcons.check, "已看完", Modifier.size(11.dp), tint = Color(0xFF062418)) }
        }
        Spacer(Modifier.height(Sp.x6))
        Text(
            "$epNo. ${ep.name}",
            color = if (current) c.acc else c.fg,
            fontSize = 13.sp,
            fontWeight = if (current) FontWeight.SemiBold else FontWeight.Medium,
            lineHeight = 18.sp,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis,
        )
        val sub = ep.overview?.takeIf { it.isNotBlank() }
            ?: if (ep.progress > 0f && ep.runtimeSecs > 0) "还剩 ${fmtDur(ep.runtimeSecs - ep.resumeSecs)}" else fmtDur(ep.runtimeSecs)
        if (sub.isNotBlank()) {
            Spacer(Modifier.height(2.dp))
            Text(
                sub,
                color = c.fg3,
                fontSize = 11.5.sp,
                lineHeight = 15.5.sp,
                maxLines = 2,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}

/** 语言选择弹窗(现在只剩音轨在用 —— 字幕走 [SubDialog] 的轨道列表)。 */
@Composable
private fun LangDialog(
    title: String,
    streams: List<Stream>,
    current: String?,
    onPick: (String) -> Unit,
    onDismiss: () -> Unit,
) {
    val langs = streams.mapNotNull { it.lang }.distinct()
    LpDialog(onDismiss, title) {
        Column(Modifier.heightIn(max = 400.dp).verticalScroll(rememberScrollState())) {
            if (langs.isEmpty()) Dim3("这个版本里没有可选的轨。", Modifier.padding(Sp.x12), maxLines = 3)
            langs.forEach { l ->
                OptRow(
                    langCn(l) ?: l, { onPick(l) },
                    sub = streams.firstOrNull { it.lang == l }?.label,
                    selected = l == current,
                )
            }
            Spacer(Modifier.height(Sp.x8))
            LpButton("关闭", onDismiss, Modifier.fillMaxWidth(),
                xyz.linplayer.app.ui.components.BtnKind.Secondary)
        }
    }
}

/**
 * 字幕轨列表【用户定 2026-09-07】。
 *
 * ☠ **一条轨一行,不是一种语言一行。** 上一版按语言折叠 —— 而一部片常常挂着
 *   「简中 / 繁中 / 简日双语 / 特效」四条中文轨,折起来之后它们在界面上是同一行,
 *   用户根本看不出自己选中的是哪一条。第一行是轨道名(`title`,压制组写的那个),
 *   第二行小字是「语言标识 / 字幕格式」【用户定 2026-09-07】。
 * ☠ **落库的仍然是语言。** `prefs.setPrefs` 只认 `sub_lang`,核心层没有「记住某一条轨」
 *   这回事 —— 同语言的两条轨在这里选谁,起播时由播放器按同一条规则挑。
 *   播放中要精确换某一条,走播放页的字幕面板(那里是真的按轨切)。
 */
@Composable
private fun SubDialog(
    streams: List<Stream>,
    current: String?,
    onPick: (String) -> Unit,
    onDismiss: () -> Unit,
) {
    LpDialog(onDismiss, "字幕轨") {
        Column(Modifier.heightIn(max = 420.dp).verticalScroll(rememberScrollState())) {
            if (streams.isEmpty())
                Dim3("这个版本里没有字幕轨。", Modifier.padding(Sp.x12), maxLines = 3)
            streams.forEach { st ->
                OptRow(
                    st.label.ifBlank { langCn(st.lang) ?: "字幕轨 ${st.index}" },
                    { onPick(st.lang.orEmpty()) },
                    sub = st.langAndCodec + if (st.isExternal) " · 外挂" else "",
                    // 只有语言能落库,所以选中态也只能按语言判 —— 同语言的几条会一起亮
                    selected = !current.isNullOrEmpty() && st.lang == current,
                )
            }
            OptRow("不显示字幕", { onPick("") }, selected = current == "")
            Spacer(Modifier.height(Sp.x8))
            LpButton("关闭", onDismiss, Modifier.fillMaxWidth(),
                xyz.linplayer.app.ui.components.BtnKind.Secondary)
        }
    }
}

/* ───────────────────────────── 小工具 ───────────────────────────── */

/** 播放选项里那一行显示什么。**显示的必须是真会播的那一条**,不是列表第一条。 */
private fun trackLabel(streams: List<Stream>?, prefer: String?, subOff: Boolean = false): String {
    if (subOff) return "关闭"
    val ss = streams.orEmpty()
    if (ss.isEmpty()) return "无"
    val hit = prefer?.takeIf { it.isNotEmpty() }?.let { p -> ss.firstOrNull { it.lang == p } }
    val use = hit ?: ss.firstOrNull { it.isDefault } ?: ss.first()
    return use.label.ifBlank { langCn(use.lang) ?: use.codec.uppercase() }
}


