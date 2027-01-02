package xyz.linplayer.app

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import xyz.linplayer.app.data.PageCache
import java.util.concurrent.CountDownLatch
import java.util.concurrent.atomic.AtomicReference

class PageCacheConcurrencyTest {
    @Test
    fun concurrentReadWriteRemoveNeverThrows() {
        PageCache.clear()
        val threads = 8
        val iters = 3000
        val latch = CountDownLatch(threads)
        val failure = AtomicReference<Throwable?>(null)
        val workers = List(threads) { tid ->
            Thread {
                try {
                    for (i in 0 until iters) {
                        val k = "k.${i % 48}"
                        PageCache.put(k, "$tid-$i")
                        PageCache.get<String>(k)
                        if (i % 97 == 0) PageCache.removePrefix("k.1")
                        if (i % 311 == 0) PageCache.clear()
                    }
                } catch (t: Throwable) {
                    failure.compareAndSet(null, t)
                } finally {
                    latch.countDown()
                }
            }.apply { start() }
        }
        latch.await()
        workers.forEach { it.join() }
        failure.get()?.let { throw AssertionError("PageCache concurrent failure", it) }

        PageCache.clear()
        PageCache.put("solo", 42)
        assertEquals(42, PageCache.get<Int>("solo"))
        PageCache.remove("solo")
        assertNull(PageCache.get<Int>("solo"))
    }
}
