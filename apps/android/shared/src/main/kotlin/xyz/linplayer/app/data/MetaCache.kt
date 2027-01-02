package xyz.linplayer.app.data

import android.util.LruCache
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import java.io.File
import java.security.MessageDigest
import java.util.concurrent.ConcurrentHashMap

/**
 * 安卓端持久化元数据缓存（L1 内存 LRU + L2 本地磁盘 JSON + 后台静默更新 SWR）。
 *
 * 与 Windows 端 `metacache.rs` 同架构：
 * - 打开首页、详情页、选集列表时 0ms 直接从本地磁盘秒显，杀后台重开也秒出；
 * - 新鲜期内完全不向极空间/Emby 发重复请求，减少唤醒 NAS 硬盘；
 * - 过期时先渲染本地缓存，再在后台去重静默刷新最新进度与已看状态；
 * - 所有缓存仅存于 App 私有 `cacheDir/meta-cache/`，绝不触碰 NAS 文件。
 */
object MetaCache {
    private val json = Json { ignoreUnknownKeys = true }

    data class Hit(val value: JsonElement, val isFresh: Boolean)

    private data class MemEntry(val value: JsonElement, val savedAtMs: Long)

    @Volatile
    private var cacheDir: File? = null

    @OptIn(kotlinx.coroutines.ExperimentalCoroutinesApi::class)
    private val ioScope = CoroutineScope(SupervisorJob() + Dispatchers.IO.limitedParallelism(1))

    private val mem = LruCache<String, MemEntry>(128)
    private val inflight = ConcurrentHashMap<String, Boolean>()
    // 键级与前缀级陈旧时间戳：L2 磁盘文件按 SHA-256 命名不存原始 key，通过记录失效时刻让命中旧盘缓时自动走 SWR 刷新
    private val staleKeys = ConcurrentHashMap<String, Long>()
    private val stalePrefixes = ConcurrentHashMap<String, Long>()

    private fun isStaleByPrefix(key: String, savedAtMs: Long): Boolean {
        val keyTs = staleKeys[key]
        if (keyTs != null && savedAtMs <= keyTs) return true
        for ((prefix, ts) in stalePrefixes) {
            if (key.startsWith(prefix) && savedAtMs <= ts) return true
        }
        return false
    }

    fun init(persistentDir: File, legacyCacheDir: File? = null) {
        val dir = File(persistentDir, "meta-cache")
        runCatching { dir.mkdirs() }
        cacheDir = dir
        // 仅清理残留 .tmp 文件并一次性迁移旧 cacheDir 数据；不按天数自动删除已落盘缓存（仅用户手动清理时清除）
        ioScope.launch {
            runCatching {
                dir.listFiles()?.forEach { f ->
                    if (f.isFile && f.name.endsWith(".tmp")) f.delete()
                }
                val oldDir = legacyCacheDir?.let { File(it, "meta-cache") }
                if (oldDir != null && oldDir.isDirectory && oldDir.absolutePath != dir.absolutePath) {
                    oldDir.listFiles()?.forEach { f ->
                        if (f.isFile && f.name.endsWith(".json")) {
                            val dst = File(dir, f.name)
                            if (!dst.exists()) {
                                if (!f.renameTo(dst)) {
                                    runCatching { f.copyTo(dst, overwrite = false); f.delete() }
                                }
                            } else {
                                f.delete()
                            }
                        } else if (f.isFile && f.name.endsWith(".tmp")) {
                            f.delete()
                        }
                    }
                }
            }
        }
    }

    private fun hashKey(key: String): String {
        val digest = MessageDigest.getInstance("SHA-256").digest(key.toByteArray(Charsets.UTF_8))
        val sb = StringBuilder(digest.size * 2)
        for (b in digest) {
            sb.append(Character.forDigit((b.toInt() ushr 4) and 0xF, 16))
            sb.append(Character.forDigit(b.toInt() and 0xF, 16))
        }
        return sb.toString()
    }

    private fun fileFor(key: String): File? {
        val dir = cacheDir ?: return null
        return File(dir, "${hashKey(key)}.json")
    }

    /** 同步读取内存层（零 IO），适合组合首帧判断是否已有缓存。 */
    fun peekMem(key: String, freshMs: Long): Hit? {
        val entry = mem.get(key) ?: return null
        val age = System.currentTimeMillis() - entry.savedAtMs
        val fresh = !isStaleByPrefix(key, entry.savedAtMs) && age in 0..freshMs
        return Hit(entry.value, fresh)
    }

    /** 读取 L1 内存 → 回落 L2 磁盘 JSON（IO 线程），命中磁盘自动回填 L1。 */
    suspend fun get(key: String, freshMs: Long): Hit? {
        peekMem(key, freshMs)?.let { return it }
        val file = fileFor(key) ?: return null
        val loaded = withContext(Dispatchers.IO) {
            if (!file.isFile) return@withContext null
            runCatching {
                val raw = file.readText(Charsets.UTF_8)
                val obj = json.parseToJsonElement(raw) as? JsonObject ?: return@runCatching null
                val savedAt = (obj["saved_at"] as? JsonPrimitive)?.content?.toLongOrNull() ?: return@runCatching null
                val value = obj["value"] ?: return@runCatching null
                MemEntry(value, savedAt)
            }.getOrNull()
        } ?: return null
        mem.put(key, loaded)
        val age = System.currentTimeMillis() - loaded.savedAtMs
        val fresh = !isStaleByPrefix(key, loaded.savedAtMs) && age in 0..freshMs
        return Hit(loaded.value, fresh)
    }

    /** 立即写入 L1 内存，并原子异步落盘到 L2。 */
    fun put(key: String, value: JsonElement) {
        val now = System.currentTimeMillis()
        mem.put(key, MemEntry(value, now))
        val file = fileFor(key) ?: return
        ioScope.launch {
            runCatching {
                file.parentFile?.mkdirs()
                val wrapper = JsonObject(
                    mapOf(
                        "saved_at" to JsonPrimitive(now),
                        "value" to value,
                    )
                )
                val encoded = wrapper.toString()
                val tmp = File(file.parentFile, "${file.name}.${System.nanoTime()}.tmp")
                tmp.writeText(encoded, Charsets.UTF_8)
                if (!tmp.renameTo(file)) {
                    file.writeText(encoded, Charsets.UTF_8)
                    tmp.delete()
                }
            }
        }
    }

    /**
     * 退出播放时 0ms 原地乐观更新单集进度与已看状态（同时落盘），绝不删整季 291 集缓存。
     * 若未显式传入 [seasonId]，尝试从已缓存的 `detail_v1:$itemId` 中补全，避免分集列表漏更新。
     * 返回实际命中的 seasonId（便于后续后台静默校对）。
     */
    fun patchPlaybackProgress(
        scopeKey: String,
        itemId: String,
        seasonId: String?,
        posSecs: Double,
        durSecs: Double,
        forcePlayed: Boolean = false,
    ): String? {
        if (scopeKey.isEmpty() || itemId.isEmpty()) return seasonId
        val played = forcePlayed || (durSecs > 0.0 && posSecs >= durSecs * 0.90)
        val effectivePos = if (played) 0.0 else posSecs.coerceAtLeast(0.0)

        fun patchItemObj(o: JsonObject): JsonObject {
            val m = o.toMutableMap()
            m["resume_secs"] = JsonPrimitive(effectivePos)
            if (durSecs > 0.0 && !m.containsKey("runtime_secs")) {
                m["runtime_secs"] = JsonPrimitive(durSecs)
            }
            if (played) m["played"] = JsonPrimitive(true)
            return JsonObject(m)
        }

        // 1) 原地更新单集详情缓存（并回写磁盘），同时尽量解析出 season_id 兜底
        val detailKey = "$scopeKey|detail_v1:$itemId"
        var resolvedSeason = seasonId?.takeIf { it.isNotBlank() }
        mem.get(detailKey)?.let { ent ->
            (ent.value as? JsonObject)?.let { o ->
                if (resolvedSeason == null) resolvedSeason = o.str("season_id")?.takeIf { it.isNotBlank() }
                put(detailKey, patchItemObj(o))
            }
        } ?: ioScope.launch {
            val hit = get(detailKey, Long.MAX_VALUE) ?: return@launch
            (hit.value as? JsonObject)?.let { o -> put(detailKey, patchItemObj(o)) }
        }

        // 2) 原地更新整季分集缓存里的那一集（保留其余几百集，0 删缓存）
        if (!resolvedSeason.isNullOrBlank()) {
            val epsKey = "$scopeKey|season_eps_v1:$resolvedSeason"
            fun applyToSeasonArr(arr: JsonArray): JsonArray? {
                var changed = false
                val updated = arr.map { el ->
                    val o = el as? JsonObject
                    if (o != null && o.str("id") == itemId) {
                        changed = true
                        patchItemObj(o)
                    } else el
                }
                return if (changed) JsonArray(updated) else null
            }
            mem.get(epsKey)?.let { ent ->
                (ent.value as? JsonArray)?.let { arr ->
                    applyToSeasonArr(arr)?.let { put(epsKey, it) }
                }
            } ?: ioScope.launch {
                val hit = get(epsKey, Long.MAX_VALUE) ?: return@launch
                (hit.value as? JsonArray)?.let { arr ->
                    applyToSeasonArr(arr)?.let { put(epsKey, it) }
                }
            }
        }
        return resolvedSeason
    }

    /** 仅标记某缓存键为过期（覆盖 L1 内存与 L2 磁盘，保留旧数据秒显，下次进入走后台 SWR 静默刷新）。 */
    fun markStale(key: String) {
        staleKeys[key] = System.currentTimeMillis()
        mem.get(key)?.let { ent ->
            mem.put(key, ent.copy(savedAtMs = 0L))
        }
    }

    /** 仅标记某前缀下的缓存为过期（覆盖 L1 内存与 L2 磁盘，保留秒显并触发后台 SWR 刷新）。 */
    fun markPrefixStale(prefix: String) {
        stalePrefixes[prefix] = System.currentTimeMillis()
    }

    /** 失效单个缓存键（内存 + 磁盘）。 */
    fun invalidate(key: String) {
        mem.remove(key)
        val file = fileFor(key) ?: return
        ioScope.launch {
            runCatching { if (file.exists()) file.delete() }
        }
    }

    /** 仅释放 L1 内存缓存（保留 L2 磁盘 JSON），供系统 onTrimMemory 回调降内存占用。 */
    fun trimMemory() {
        mem.evictAll()
    }

    /** 清空全部元数据磁盘与内存缓存（退登 / 手动清缓存）。 */
    fun clearAll() {
        mem.evictAll()
        staleKeys.clear()
        stalePrefixes.clear()
        val dir = cacheDir ?: return
        ioScope.launch {
            runCatching { dir.listFiles()?.forEach { it.delete() } }
        }
    }

    /** 去重调度一次后台静默刷新，防止短时间反复触发同一键。 */
    fun scheduleBgRefresh(
        scope: CoroutineScope,
        key: String,
        delayMs: Long = 350L,
        block: suspend () -> Unit,
    ) {
        if (inflight.putIfAbsent(key, true) != null) return
        scope.launch {
            try {
                if (delayMs > 0L) delay(delayMs)
                block()
            } finally {
                inflight.remove(key)
            }
        }
    }
}

/**
 * 共享的整季分集持久化缓存加载器（详情页与播放页共用同一份本地 JSON 缓存）。
 *
 * - 命中缓存时 0ms 直接返回全季分集（支持长番 2000 集），新鲜期 10 分钟内 0 网络请求；
 * - 过期时先秒显本地缓存，同时后台静默刷新最新观看进度并在变化时通过 [onPage] 回传；
 * - 未命中时按每页 100 集流式拉取并通过 [onPage] 逐页上屏，拉满后合并落盘。
 */
suspend fun AppState.fetchSeasonEpisodesCached(
    seasonId: String,
    freshMs: Long = 600_000L,
    forceRefresh: Boolean = false,
    onPage: (List<Item>) -> Unit = {},
): List<Item> {
    val sc = cacheScope()
    val fullKey = if (sc.isNotEmpty()) "$sc|season_eps_v1:$seasonId" else ""

    suspend fun fetchRemote(stream: Boolean): Pair<List<Item>, List<JsonElement>> {
        val allItems = mutableListOf<Item>()
        val rawEls = mutableListOf<JsonElement>()
        var start = 0
        val pageSize = 100
        while (allItems.size < 2000) {
            val raw = runCatching {
                call(
                    "emby.seasonEpisodes",
                    JsonObject(
                        mapOf(
                            "parent_id" to JsonPrimitive(seasonId),
                            "start_index" to JsonPrimitive(start),
                            "limit" to JsonPrimitive(pageSize),
                        )
                    ),
                )
            }.getOrNull() ?: break
            val page = Page.from(raw)
            val pageRawArr = when (raw) {
                is JsonArray -> raw
                is JsonObject -> raw["items"] as? JsonArray
                else -> null
            }
            if (page.items.isEmpty()) break
            allItems.addAll(page.items)
            if (pageRawArr != null) rawEls.addAll(pageRawArr)
            if (stream) onPage(allItems.toList())
            start += page.items.size
            val total = page.total ?: 0L
            if ((total > 0L && allItems.size >= total) || page.items.size < pageSize) break
        }
        return allItems to rawEls
    }

    if (!forceRefresh && fullKey.isNotEmpty()) {
        val hit = MetaCache.get(fullKey, freshMs)
        if (hit != null) {
            val cachedList = if (hit.value is JsonArray && hit.value.size > 50) {
                withContext(Dispatchers.Default) { Item.list(hit.value) }
            } else {
                Item.list(hit.value)
            }
            if (cachedList.isNotEmpty()) {
                if (!hit.isFresh) {
                    MetaCache.scheduleBgRefresh(swrScope, fullKey, delayMs = 450L) {
                        if (cacheScope() != sc) return@scheduleBgRefresh
                        val (freshItems, freshRaw) = fetchRemote(stream = false)
                        if (cacheScope() != sc) return@scheduleBgRefresh
                        if (freshItems.isNotEmpty()) {
                            val freshArr = JsonArray(freshRaw)
                            MetaCache.put(fullKey, freshArr)
                            if (freshArr != hit.value) {
                                withContext(Dispatchers.Main.immediate) {
                                    onPage(freshItems)
                                }
                            }
                        }
                    }
                }
                return cachedList
            }
        }
    }

    val (fetched, rawEls) = fetchRemote(stream = true)
    if (fetched.isNotEmpty() && fullKey.isNotEmpty() && rawEls.isNotEmpty()) {
        MetaCache.put(fullKey, JsonArray(rawEls))
    }
    return fetched
}
