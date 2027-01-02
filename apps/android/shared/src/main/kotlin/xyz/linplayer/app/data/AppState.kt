package xyz.linplayer.app.data

import android.net.Uri
import androidx.compose.runtime.Immutable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import xyz.linplayer.app.core.CoreException
import xyz.linplayer.app.core.CorePort

/**
 * 全局状态:会话 / 能力集 / 图片地址 / 失效广播。
 *
 * ★ **UI 侧不再自己做缓存层**:核心层已经发 `data.invalidate` 事件了(SPEC §5.8),
 *   再养一份缓存等于把失效时机在 UI 抄一遍,抄错还不报错。
 *   这里只把事件转成一条 Flow,页面订阅了就重取。
 */
class AppState(
    val core: CorePort,
    scope: CoroutineScope,
    processScope: CoroutineScope = CoroutineScope(
        kotlinx.coroutines.SupervisorJob() + kotlinx.coroutines.Dispatchers.IO
    ),
) {

    /**
     * 收尾用的作用域。**寿命跟进程,不跟 composition。**
     *
     * ☠ 退出播放页时的「上报最终进度」如果挂在 `rememberCoroutineScope()` 上,
     * 那个 scope 正在被取消 —— `launch` 出去的活**一件都不会跑**,
     * 而且不报错。表现就是「看一半退出,续播进度不落地」,
     * 和 PlaySessionId 那条老故障长得一模一样,但根因完全不同。
     * 实测:假 Emby 只收到 `POST /Sessions/Playing`,收不到 `/Sessions/Playing/Stopped`。
     */
    val bg: CoroutineScope = processScope

    private val swrJob = kotlinx.coroutines.SupervisorJob()

    /** 页面级后台 SWR 刷新作用域：在 Dispatchers.Default 上跑对比与解析，Activity 销毁时随 close() 取消避免泄露。 */
    val swrScope: CoroutineScope = CoroutineScope(swrJob + kotlinx.coroutines.Dispatchers.Default)

    fun close() {
        swrJob.cancel()
    }

    private val _session = MutableStateFlow<Session?>(null)
    val session: StateFlow<Session?> = _session.asStateFlow()

    private val _caps = MutableStateFlow(Capabilities.EMPTY)
    val caps: StateFlow<Capabilities> = _caps.asStateFlow()

    /** 当前服务器是插件数据源时是它(首页 / 搜索 / 收藏据此换成数据源那一套),否则 null。 */
    private val _activeSource = MutableStateFlow<Account?>(null)
    val activeSource: StateFlow<Account?> = _activeSource.asStateFlow()

    /** 当前服务器是内置文件浏览源（如夸克网盘 / 本机文件夹）时是它，否则 null。 */
    private val _activeFileBrowse = MutableStateFlow<Account?>(null)
    val activeFileBrowse: StateFlow<Account?> = _activeFileBrowse.asStateFlow()

    private val _hasAnyAccount = MutableStateFlow(false)
    val hasAnyAccount: StateFlow<Boolean> = _hasAnyAccount.asStateFlow()

    /** 启动时序走到第 5 步了没有。null = 还没判完(画骨架,不画闸口也不画首页)。 */
    private val _loggedIn = MutableStateFlow<Boolean?>(null)
    val loggedIn: StateFlow<Boolean?> = _loggedIn.asStateFlow()

    /** 缓存失效广播。`scope` 是 `data.invalidate` 的 scope 字段。 */
    private val _invalidate = MutableSharedFlow<String>(extraBufferCapacity = 32)
    val invalidate: SharedFlow<String> = _invalidate

    /** 单调递增的库/账号失效版本号：离屏页面返回时也能稳定感知期间发生的状态变更，不再漏掉 replay=0 广播。 */
    private val _libraryVersion = MutableStateFlow(0L)
    val libraryVersion: StateFlow<Long> = _libraryVersion.asStateFlow()

    private val _accountsVersion = MutableStateFlow(0L)
    val accountsVersion: StateFlow<Long> = _accountsVersion.asStateFlow()

    /** 媒体库拼贴封面手动刷新代数：下拉刷新首页/媒体库时递增，穿透 30 天本地图片缓存。 */
    private val _viewCoverEpoch = MutableStateFlow(0L)
    val viewCoverEpoch: StateFlow<Long> = _viewCoverEpoch.asStateFlow()

    /** 本地图片通道就绪版本号：冷启动时 localserve.ready 晚于首帧到达也能自动触发视图重组出图。 */
    private val _localReady = MutableStateFlow(if (core.localBaseUrl.isNotEmpty()) 1 else 0)
    val localReady: StateFlow<Int> = _localReady.asStateFlow()
    private var localReadySnap by mutableIntStateOf(if (core.localBaseUrl.isNotEmpty()) 1 else 0)

    private fun localBaseUrlNow(): String {
        @Suppress("UNUSED_EXPRESSION") localReadySnap
        return core.localBaseUrl
    }

    /** 最近一次播放进度/退播同步事件：供详情页从播放器返回时 0ms 精准同步当前集、进度与已看状态。 */
    private val _lastPlayback = MutableStateFlow<PlaybackSyncEvent?>(null)
    val lastPlayback: StateFlow<PlaybackSyncEvent?> = _lastPlayback.asStateFlow()

    fun bumpViewCoverEpoch() {
        _viewCoverEpoch.value += 1L
    }

    /** 主动触发局部缓存失效（例如退出播放页、收藏/标已看、改服务器后通知离屏页返回即刷新）。 */
    fun notifyInvalidate(scope: String = "library") {
        when (scope) {
            "library" -> _libraryVersion.value += 1L
            "accounts" -> {
                PageCache.remove("home.accounts")
                _accountsVersion.value += 1L
            }
            "all" -> {
                PageCache.clear()
                _libraryVersion.value += 1L
                _accountsVersion.value += 1L
            }
            else -> _libraryVersion.value += 1L
        }
        _invalidate.tryEmit(scope)
    }

    private val _toasts = MutableSharedFlow<Toast>(extraBufferCapacity = 8)
    val toasts: SharedFlow<Toast> = _toasts

    init {
        scope.launch {
            core.events.collect { ev ->
                when (ev.name) {
                    "localserve.ready" -> {
                        _localReady.value += 1
                        localReadySnap += 1
                    }
                    "data.invalidate" -> notifyInvalidate((ev.data as? JsonObject).str("scope") ?: "all")
                    "account.status" -> notifyInvalidate("accounts")
                }
            }
        }
    }

    private var capsLoaded = false

    /**
     * 启动时序第 4~5 步(SPEC §8.0)。
     *
     * ☠ **第 5 步必须同时看 `emby.currentSession` 和账号表。**
     * 只判 Emby 会话的话有一类用户永远进不了门 —— 这是有过的真实故障。
     * ★ 先更新 `_session` / `_activeSource`,最后再递增版本号,避免收集器读到旧会话。
     */
    suspend fun boot() {
        if (!capsLoaded) {
            runCatching { core.callJson("system.capabilities") }
                .onSuccess {
                    _caps.value = Capabilities.from(it)
                    capsLoaded = true
                }
        }
        val (s, accountsRes) = coroutineScope {
            val sDef = async { runCatching { Session.from(core.callJson("emby.currentSession")) }.getOrNull() }
            val aDef = async { runCatching { core.callJson("account.listAccounts") } }
            sDef.await() to aDef.await()
        }
        val accounts = accountsRes.getOrNull()?.let { Account.list(it) }
        val prevSession = _session.value
        val prevSourceId = _activeSource.value?.id
        val prevFileBrowseId = _activeFileBrowse.value?.id
        val nextSource = accounts?.firstOrNull { it.isActive && it.plugin != null } ?: if (accounts == null) _activeSource.value else null
        val nextFileBrowse = accounts?.firstOrNull {
            it.isActive && it.plugin == null &&
                it.kind.orEmpty().lowercase().let { k -> k.isNotEmpty() && k != "emby" && k != "uhd" }
        } ?: if (accounts == null) _activeFileBrowse.value else null
        val changed = prevSession?.accountServer != s?.accountServer ||
            prevSession?.userId != s?.userId ||
            prevSession?.server != s?.server ||
            prevSourceId != nextSource?.id ||
            prevFileBrowseId != nextFileBrowse?.id

        _session.value = s
        if (accounts != null) {
            _activeSource.value = nextSource
            _activeFileBrowse.value = nextFileBrowse
            _hasAnyAccount.value = accounts.isNotEmpty()
        }
        _loggedIn.value = s != null || (accounts?.isNotEmpty() ?: _hasAnyAccount.value)

        // ☠ 换账号 / 退登必须清页面留存；同账号切内外网线路（accountServer 相同）不清空元数据缓存！
        if (changed) {
            PageCache.clear()
            _libraryVersion.value += 1L
        }
        PageCache.remove("home.accounts")
        _accountsVersion.value += 1L
    }

    suspend fun refreshSession() = boot()

    /** 统一切换活跃服务器并刷新会话，返回 Result 供调用方安全回滚 UI 高亮。 */
    suspend fun switchServer(serverId: String): Result<Unit> = runCatching {
        core.callJson(
            "account.setActiveServer",
            JsonObject(mapOf("server_id" to JsonPrimitive(serverId))),
        )
        boot()
    }

    /**
     * 发一条命令,**自动把会话四件套并进参数**。
     *
     * ☠ 迁移期的命令层要调用方显式传 `server / token / user_id / device_id`
     * (`core/emby/commands.go` 的 `sessionFrom`,`core/player/` 里有 8 处也要)。
     * 让每个页面各自记得传 = 漏掉的那一页就是「缺少 server 或 user_id」,
     * 而它长得像后端故障。所以收成这一个口子:**页面一律走 `app.call`,
     * 不许直接用 `app.core.callJson`。**
     * 不需要这四个值的命令会把它们当未知键忽略,零代价。
     */
    suspend fun call(
        command: String,
        args: JsonObject? = null,
        onPartial: ((JsonElement) -> Unit)? = null,
    ): JsonElement {
        val s = _session.value
        val merged = if (s == null) args else JsonObject(
            mapOf(
                "server" to JsonPrimitive(s.server),
                "token" to JsonPrimitive(s.token),
                "user_id" to JsonPrimitive(s.userId),
                "device_id" to JsonPrimitive(deviceId()),
                "source_kind" to JsonPrimitive(s.sourceKind),
            ) + (args ?: JsonObject(emptyMap()))   // 调用方显式给的压过默认的
        )
        return core.callJson(command, merged, onPartial)
    }

    fun toast(text: String, kind: ToastKind = ToastKind.Info) {
        _toasts.tryEmit(Toast(text, kind))
    }

    /**
     * 错误 → UI 行为(UI_MOBILE.md §6.3)。
     *
     * ★ `E_UNSUPPORTED` **静默降级,一个字都不显示**;
     *   `E_NETWORK` **不弹 toast**(网络抖动时会刷屏),交给调用方画行内错误态。
     */
    fun report(e: Throwable) {
        val ce = e as? CoreException ?: run { toast(e.message ?: "出错了", ToastKind.Error); return }
        when (ce.code) {
            "E_UNSUPPORTED", "E_SHUTDOWN", "E_NETWORK" -> Unit
            else -> toast(ce.advice, ToastKind.Error)
        }
    }

    /**
     * 一张图的本地地址(SPEC §6 数据通道)。
     *
     * ★ **UI 传期望宽度,核心层决定实际取多大** —— 有的服务端完全忽略 maxWidth。
     * ★ 尺寸走 `h=` 不写进 `src`:写进去等于每种尺寸一个缓存键。
     */
    /** 数据源条目的图(海报地址是插件给的完整 URL,核心层已登记白名单,原样回源)。 */
    fun proxiedImage(url: String?, height: Int = 330): String? {
        val base = localBaseUrlNow()
        if (url.isNullOrEmpty() || base.isEmpty()) return null
        return "$base/img?src=${Uri.encode(url)}&h=${ladder(height)}"
    }

    val isUhd: Boolean get() = _session.value?.isUhd == true

    fun imageUrl(
        itemId: String?,
        kind: String = "Primary",
        height: Int = 330,
        tag: String? = null,
        refreshEpoch: Long = 0L,
    ): String? {
        if (itemId.isNullOrEmpty()) return null
        if (itemId.startsWith("http://") || itemId.startsWith("https://") || itemId.startsWith("lp-actor://")) return proxiedImage(itemId, height)
        val sess = _session.value ?: return null
        if (sess.isUhd) return null
        val base = localBaseUrlNow()
        if (base.isEmpty()) return null
        // 极影视等兼容服对 Backdrop/0 返回 404，标准 Emby/Jellyfin 均支持不带 /0 的 Backdrop
        val seg = kind
        val tagPart = tag?.trim()?.takeIf { it.isNotEmpty() }?.let { "&tag=${Uri.encode(it)}" }.orEmpty()
        val upstream = "${sess.server.trimEnd('/')}/Items/$itemId/Images/$seg?quality=90$tagPart"
        val refreshPart = if (refreshEpoch > 0L) "&refresh=1&v=$refreshEpoch" else ""
        return "$base/img?src=${Uri.encode(upstream)}&h=${ladder(height)}$refreshPart"
    }

    /** 指定服务器地址构造条目图片 URL（用于跨服聚合与跨服搜索，避免非当前服条目 404）。 */
    fun imageUrlForServer(
        serverBaseUrl: String?,
        itemId: String?,
        kind: String = "Primary",
        height: Int = 330,
        tag: String? = null,
        refreshEpoch: Long = 0L,
    ): String? {
        if (itemId.isNullOrEmpty()) return null
        if (itemId.startsWith("http://") || itemId.startsWith("https://") || itemId.startsWith("lp-actor://")) return proxiedImage(itemId, height)
        val srv = serverBaseUrl?.trim()?.trimEnd('/')
        if (srv.isNullOrEmpty() || (!srv.startsWith("http://") && !srv.startsWith("https://"))) {
            return imageUrl(itemId, kind, height, tag = tag, refreshEpoch = refreshEpoch)
        }
        val base = localBaseUrlNow()
        if (base.isEmpty()) return null
        val tagPart = tag?.trim()?.takeIf { it.isNotEmpty() }?.let { "&tag=${Uri.encode(it)}" }.orEmpty()
        val upstream = "$srv/Items/$itemId/Images/$kind?quality=90$tagPart"
        val refreshPart = if (refreshEpoch > 0L) "&refresh=1&v=$refreshEpoch" else ""
        return "$base/img?src=${Uri.encode(upstream)}&h=${ladder(height)}$refreshPart"
    }

    /** 条目图片地址：UHD 优先走核心层回填的 poster_url / backdrop_url，Emby 自动回落 /Items/{id}/Images/...。 */
    fun itemImageUrl(item: Item, kind: String = "Primary", height: Int = 330): String? {
        val direct = when (kind) {
            "Backdrop" -> item.backdropUrl ?: item.posterUrl
            else -> item.posterUrl ?: item.backdropUrl
        }
        if (!direct.isNullOrEmpty()) return proxiedImage(direct, height)
        return imageUrl(item.id, kind, height)
    }

    /** 媒体库封面地址：支持 UHD 合集直连海报、Emby primary_tag 自动感知更新及手动刷新穿透。 */
    fun viewImageUrl(view: View, height: Int = 220, refreshEpoch: Long = 0L): String? {
        if (!view.posterUrl.isNullOrEmpty()) return proxiedImage(view.posterUrl, height)
        return imageUrl(view.id, "Primary", height, tag = view.primaryTag, refreshEpoch = refreshEpoch)
    }

    /** 详情页 JSON 对象图片地址：支持 UHD 直连 backdrop_url / poster_url。 */
    fun detailImageUrl(d: JsonObject?, fallbackId: String?, kind: String = "Primary", height: Int = 330): String? {
        val direct = when (kind) {
            "Backdrop" -> d.str("backdrop_url")?.takeIf { it.isNotBlank() } ?: d.str("poster_url")?.takeIf { it.isNotBlank() }
            else -> d.str("poster_url")?.takeIf { it.isNotBlank() } ?: d.str("backdrop_url")?.takeIf { it.isNotBlank() }
        }
        if (!direct.isNullOrEmpty()) return proxiedImage(direct, height)
        return imageUrl(fallbackId, kind, height)
    }

    /**
     * 设备 id。**必须持久** —— 每次换一个会把服务器的设备列表刷满,续播会话也对不上。
     * 用 ANDROID_ID 派生,不用 Build.SERIAL(API 26+ 拿不到)。
     */
    private var deviceIdCache: String? = null
    fun deviceId(): String = deviceIdCache ?: "linplayer-android".also { deviceIdCache = it }

    fun setDeviceId(raw: String) { deviceIdCache = "linplayer-" + raw.take(16) }

    /** 在播放页且没暂停时才进 PiP(U1.25)。不在播放页按 Home 进 PiP 是纯噪音。 */
    @Volatile var wantsPip: Boolean = false
    /** 当前视频宽高比（供画中画窗口按真实比例贴合）。 */
    @Volatile var pipAspectRatio: Float = 0f
    /** 当前是否处于画中画小窗模式（用于在 PiP 内隐藏全部控制栏/浮层）。 */
    val inPip = MutableStateFlow(false)

    /** 当前账号的缓存命名空间（`account_server|userId`），同一账号切内外网/多线路共享同一份持久化缓存。 */
    fun cacheScope(): String {
        val s = _session.value ?: return ""
        return "${s.accountServer.trimEnd('/')}|${s.userId}"
    }

    /** 同步读取内存层元数据缓存（零 IO、零首帧骨架闪烁）。 */
    fun peekCached(subKey: String, freshMs: Long = Long.MAX_VALUE): JsonElement? {
        val sc = cacheScope()
        if (sc.isEmpty()) return null
        return MetaCache.peekMem("$sc|$subKey", freshMs)?.value
    }

    /**
     * 退出播放或切集后 0ms 原地乐观更新单集与整季分集进度，发出粘性 [lastPlayback] 事件，
     * 并将首页续播标记为待静默刷新；绝不删除已缓存的整季几百集数据。
     */
    fun updatePlaybackProgressLocal(
        itemId: String,
        seasonId: String?,
        posSecs: Double,
        durSecs: Double,
        forcePlayed: Boolean = false,
        seriesId: String? = null,
    ): String? {
        val sc = cacheScope()
        if (sc.isEmpty()) return seasonId
        val resolvedSeason = MetaCache.patchPlaybackProgress(sc, itemId, seasonId, posSecs, durSecs, forcePlayed)
        MetaCache.markStale("$sc|home:resume")
        MetaCache.markStale("$sc|home:nextup")
        val played = forcePlayed || (durSecs > 0.0 && posSecs >= durSecs * 0.90)
        val effectivePos = if (played) 0.0 else posSecs.coerceAtLeast(0.0)
        val resolvedSeries = seriesId?.takeIf { it.isNotBlank() }
            ?: MetaCache.peekMem("$sc|detail_v1:$itemId", Long.MAX_VALUE)?.value?.obj()?.str("series_id")
        val nextSeq = (_lastPlayback.value?.seq ?: 0L) + 1L
        _lastPlayback.value = PlaybackSyncEvent(
            seq = nextSeq,
            itemId = itemId,
            seasonId = resolvedSeason,
            seriesId = resolvedSeries,
            posSecs = effectivePos,
            durSecs = durSecs,
            played = played,
        )
        return resolvedSeason
    }

    /** 将各媒体库首屏列表与筛选缓存标旧，确保下次进入时保留秒显并后台拉取最新内容。 */
    fun markLibraryPagesStale() {
        val sc = cacheScope()
        if (sc.isNotEmpty()) {
            MetaCache.markPrefixStale("$sc|lib_p0:")
            MetaCache.markPrefixStale("$sc|lib_filters:")
        }
    }

    /** 媒体库可见性变更后立即失效首页与媒体库总览缓存并标旧库内列表，通知离屏页刷新。 */
    fun invalidateHomeViews() {
        val sc = cacheScope()
        if (sc.isNotEmpty()) {
            MetaCache.invalidate("$sc|home:views")
            MetaCache.invalidate("$sc|hub:views:all")
            MetaCache.markPrefixStale("$sc|lib_p0:")
            MetaCache.markPrefixStale("$sc|lib_filters:")
        }
        notifyInvalidate("library")
    }

    /** 仅标记为陈旧（保留本地缓存秒显，后台静默刷新），不再删掉本地已缓存数据。 */
    fun invalidateItemMeta(itemId: String, seasonId: String? = null) {
        val sc = cacheScope()
        if (sc.isEmpty()) return
        MetaCache.markStale("$sc|detail_v1:$itemId")
        MetaCache.markStale("$sc|home:resume")
        MetaCache.markStale("$sc|home:nextup")
        if (!seasonId.isNullOrBlank()) {
            MetaCache.markStale("$sc|season_eps_v1:$seasonId")
        }
    }

    /** 高度归档:每种尺寸一个缓存键,不归档就是几十个键各存一份。 */
    private fun ladder(h: Int) = when {
        h <= 120 -> 120
        h <= 220 -> 220
        h <= 330 -> 330
        h <= 480 -> 480
        h <= 720 -> 720
        else -> 1080
    }
}

@Immutable
data class PlaybackSyncEvent(
    val seq: Long,
    val itemId: String,
    val seasonId: String?,
    val seriesId: String?,
    val posSecs: Double,
    val durSecs: Double,
    val played: Boolean,
)

@Immutable data class Toast(val text: String, val kind: ToastKind)
enum class ToastKind { Info, Ok, Error }

val LocalApp = staticCompositionLocalOf<AppState> { error("AppState 还没提供") }

/** 一条命令 → `Block`。**E_UNSUPPORTED 会变成 `Fail` 但 `isSilent` 为真**,调用方据此整块不画。 */
suspend fun AppState.block(command: String, args: JsonObject? = null): Block<JsonElement> =
    try {
        Block.Ok(call(command, args))
    } catch (e: CoreException) {
        Block.Fail(e.code, e.advice)
    } catch (e: kotlinx.coroutines.CancellationException) {
        throw e
    } catch (e: Throwable) {
        Block.Fail("E_INTERNAL", e.message ?: "出错了")
    }

/**
 * 带本地持久化磁盘缓存 + SWR 后台静默刷新的命令调用。
 *
 * - 命中缓存且未强制刷新时立即返回本地数据（新鲜期内 0 网络请求）；
 * - 缓存过期时先返回本地缓存让页面秒显，再在后台静默拉取最新数据并在有变化时回调 [onFresh]。
 */
suspend fun AppState.cachedBlock(
    subKey: String,
    freshMs: Long,
    command: String,
    args: JsonObject? = null,
    forceRefresh: Boolean = false,
    onFresh: ((JsonElement) -> Unit)? = null,
): Block<JsonElement> {
    val sc = cacheScope()
    val fullKey = if (sc.isNotEmpty()) "$sc|$subKey" else ""
    if (!forceRefresh && fullKey.isNotEmpty()) {
        val hit = MetaCache.get(fullKey, freshMs)
        if (hit != null) {
            if (!hit.isFresh) {
                MetaCache.scheduleBgRefresh(swrScope, fullKey) {
                    if (cacheScope() != sc) return@scheduleBgRefresh
                    val fresh = runCatching { call(command, args) }.getOrNull() ?: return@scheduleBgRefresh
                    if (cacheScope() != sc) return@scheduleBgRefresh
                    MetaCache.put(fullKey, fresh)
                    if (fresh != hit.value && onFresh != null) {
                        kotlinx.coroutines.withContext(kotlinx.coroutines.Dispatchers.Main.immediate) {
                            onFresh(fresh)
                        }
                    }
                }
            }
            return Block.Ok(hit.value)
        }
    }
    val res = block(command, args)
    if (res is Block.Ok && fullKey.isNotEmpty()) {
        MetaCache.put(fullKey, res.value)
    }
    return res
}
