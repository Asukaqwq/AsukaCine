package xyz.linplayer.app.data

import androidx.compose.runtime.Composable
import androidx.compose.runtime.MutableState
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember

/**
 * 页面数据的**进程级**留存。
 *
 * ☠ 症状:从首页点进任何一页再返回,首页**整个重拉一遍** —— 骨架闪一次、
 * Hero 从第一张重来、滚动位置也白留了。
 *
 * 根因不是「没做缓存」,是**每一页的数据都放在 `remember { mutableStateOf() }` 里**。
 * `remember` 的寿命是 composition:底栏切 Tab 用了 `saveState`/`restoreState`,
 * 保住的只有 `rememberSaveable`(滚动位置那种),`remember` 里的数据一律丢。
 * 数据一丢,`LaunchedEffect` 就重跑,于是「切一次页面 = 全量重拉」。
 *
 * 六个页面都是这个写法,所以修在这里而不是修首页 —— 只修首页的话,
 * 媒体库、详情、聚合、收藏、下载还是老样子。
 *
 * ★ **不是 TTL 缓存,是「留住上一次的结果」。** 数据新鲜度靠既有的
 *   `app.invalidate` 广播来推翻(收藏/屏蔽/删服务器都会发),
 *   再叠一层时间过期 = 两套失效规则打架,而且没人说得清哪套赢。
 *
 * ★ 键要**带参数**:媒体库 A 和媒体库 B 是两页,共用一个键会串数据。
 */
object PageCache {
    private const val MAX_ENTRIES = 32
    private val lock = Any()
    private val slots = object : LinkedHashMap<String, Any?>(MAX_ENTRIES, 0.75f, true) {
        override fun removeEldestEntry(eldest: MutableMap.MutableEntry<String, Any?>?): Boolean =
            size > MAX_ENTRIES
    }

    @Suppress("UNCHECKED_CAST")
    fun <T> get(key: String): T? = synchronized(lock) { slots[key] as T? }

    fun put(key: String, value: Any?) {
        synchronized(lock) { slots[key] = value }
    }

    fun remove(key: String) {
        synchronized(lock) { slots.remove(key) }
    }

    fun removePrefix(prefix: String) {
        synchronized(lock) { slots.keys.removeAll { it.startsWith(prefix) } }
    }

    /** 退登 / 换账号时整片清掉 —— 留着就是把上一个账号的内容画给下一个人看。 */
    fun clear() {
        synchronized(lock) { slots.clear() }
    }
}

/**
 * 和 `remember { mutableStateOf(init) }` 用法一样,但**值活过页面销毁**。
 *
 * ```
 * var hero by keepState("home.hero") { Block.Loading as Block<List<Item>> }
 * ```
 *
 * 通过委托 setter 在写入时同步落盘内存缓存，不再在组合期内读取 `state.value` 制造副作用或额外订阅。
 */
@Composable
fun <T> keepState(key: String, init: () -> T): MutableState<T> {
    return remember(key) {
        val kept = PageCache.get<T>(key)
        val initial = if (kept != null) kept else init().also { PageCache.put(key, it) }
        val inner = mutableStateOf(initial)
        object : MutableState<T> {
            override var value: T
                get() = inner.value
                set(v) {
                    inner.value = v
                    PageCache.put(key, v)
                }

            override fun component1(): T = value
            override fun component2(): (T) -> Unit = { value = it }
        }
    }
}
