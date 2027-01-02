package xyz.linplayer.app.core

import android.content.Context
import android.util.Log
import java.io.BufferedOutputStream
import java.io.File
import java.io.FileOutputStream
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.concurrent.ArrayBlockingQueue
import java.util.concurrent.TimeUnit
import kotlin.concurrent.thread

/**
 * 落盘日志（异步缓冲写盘）。
 *
 * ☠ 安卓上 `logcat` 用户拿不到,而 release 构建里 `Log.d` 连 logcat 都不进 ——
 * 于是「起播黑屏」「字幕不出来」这类只在真机上现形的问题**一点线索都留不下**。
 *
 * ★ 性能关键：核心层每条 log 事件都在唯一的 `lp-events` 泵线程上分发；若在此同步
 *   open/stat/write/close，日志突发时会直接卡住命令回包与 4Hz `player.status`。
 *   因此改为有界队列 + 单后台写线程 + 常驻缓冲流，仅在未捕获崩溃与 [dump] 时同步刷盘。
 */
object Logs {

    /** 单个文件的上限。到了就轮转成 `.1`,总占用最多两倍。 */
    private const val MAX_BYTES = 512 * 1024
    private const val QUEUE_CAP = 512

    private val fileLock = Any()
    private val queue = ArrayBlockingQueue<Entry>(QUEUE_CAP)

    private data class Entry(val tsMs: Long, val level: String, val tag: String, val msg: String)

    @Volatile private var dir: File? = null
    @Volatile private var initialized = false
    @Volatile private var writerStarted = false
    @Volatile private var appContext: Context? = null

    private var out: BufferedOutputStream? = null
    private var writtenBytes: Long = 0L

    /** 日志目录的绝对路径。还没初始化就是空串。 */
    val dirPath: String get() = dir?.absolutePath ?: ""

    private val cur: File? get() = dir?.let { File(it, "app.log") }
    private val prev: File? get() = dir?.let { File(it, "app.1.log") }

    private fun resolveDirIfNeeded(): File? {
        dir?.let { return it }
        val ctx = appContext ?: return null
        val root = runCatching { ctx.getExternalFilesDir(null) }.getOrNull() ?: ctx.filesDir
        val d = File(root, "logs")
        runCatching { d.mkdirs() }
        dir = d
        return d
    }

    /**
     * 起后台写线程 + 接管未捕获异常，把 `getExternalFilesDir` 与建目录挪到后台 IO 线程以消除冷启动主线程磁盘阻塞。
     *
     * ★ `getExternalFilesDir` 仍会在后台线程第一时间调用，确保 `Android/data/<包名>` 被正常创建。
     */
    fun init(ctx: Context) {
        val appCtx = ctx.applicationContext ?: ctx
        appContext = appCtx
        initialized = true
        startWriterIfNeeded(appCtx.packageName)

        val prevHandler = Thread.getDefaultUncaughtExceptionHandler()
        Thread.setDefaultUncaughtExceptionHandler { t, e ->
            runCatching {
                resolveDirIfNeeded()
                writeImmediate("E", "crash", "线程 ${t.name} 未捕获异常\n" + Log.getStackTraceString(e))
            }
            prevHandler?.uncaughtException(t, e)
        }
    }

    fun d(tag: String, msg: String) { Log.d(tag, msg); enqueue("D", tag, msg) }
    fun w(tag: String, msg: String) { Log.w(tag, msg); enqueue("W", tag, msg) }
    fun e(tag: String, msg: String) { Log.e(tag, msg); enqueue("E", tag, msg) }

    private fun enqueue(level: String, tag: String, msg: String) {
        if (!initialized) return
        val item = Entry(System.currentTimeMillis(), level, tag, msg)
        if (!queue.offer(item)) {
            // 队列满时丢弃最旧条目，绝不阻塞调用线程（尤其是 lp-events 事件泵）
            queue.poll()
            queue.offer(item)
        }
    }

    private fun startWriterIfNeeded(pkgName: String) {
        if (writerStarted) return
        synchronized(this) {
            if (writerStarted) return
            writerStarted = true
            thread(name = "lp-log-io", isDaemon = true, priority = Thread.MIN_PRIORITY) {
                val resolved = resolveDirIfNeeded()
                if (resolved != null) {
                    enqueue("I", "app", "—— 启动 $pkgName ——  日志目录 ${resolved.absolutePath}")
                }
                val stamp = SimpleDateFormat("MM-dd HH:mm:ss.SSS", Locale.US)
                val batch = ArrayList<Entry>(32)
                while (true) {
                    val first = try {
                        queue.poll(2, TimeUnit.SECONDS)
                    } catch (_: InterruptedException) {
                        continue
                    }
                    if (first == null) {
                        synchronized(fileLock) { runCatching { out?.flush() } }
                        continue
                    }
                    batch.clear()
                    batch.add(first)
                    queue.drainTo(batch, 63)
                    synchronized(fileLock) {
                        for (it in batch) writeLineLocked(stamp, it)
                        runCatching { out?.flush() }
                    }
                }
            }
        }
    }

    private fun writeImmediate(level: String, tag: String, msg: String) {
        val stamp = SimpleDateFormat("MM-dd HH:mm:ss.SSS", Locale.US)
        val pending = ArrayList<Entry>()
        queue.drainTo(pending)
        pending.add(Entry(System.currentTimeMillis(), level, tag, msg))
        synchronized(fileLock) {
            for (it in pending) writeLineLocked(stamp, it)
            runCatching { out?.flush() }
        }
    }

    private fun ensureStreamLocked(f: File): BufferedOutputStream? {
        if (out != null && writtenBytes > MAX_BYTES) {
            runCatching { out?.flush(); out?.close() }
            out = null
            prev?.let { p -> runCatching { p.delete(); f.renameTo(p) } }
            writtenBytes = 0L
        }
        if (out == null) {
            writtenBytes = if (f.exists()) f.length() else 0L
            if (writtenBytes > MAX_BYTES) {
                prev?.let { p -> runCatching { p.delete(); f.renameTo(p) } }
                writtenBytes = 0L
            }
            out = runCatching { BufferedOutputStream(FileOutputStream(f, true), 8192) }.getOrNull()
        }
        return out
    }

    private fun writeLineLocked(stamp: SimpleDateFormat, e: Entry) {
        val f = cur ?: return
        runCatching {
            val stream = ensureStreamLocked(f) ?: return
            val bytes = "${stamp.format(Date(e.tsMs))} ${e.level}/${e.tag}: ${e.msg}\n".toByteArray(Charsets.UTF_8)
            stream.write(bytes)
            writtenBytes += bytes.size
        }
    }

    /**
     * 一份可以直接本地导出的完整日志。
     *
     * 三段拼在一起:轮转掉的上一份、当前这份、以及 `logcat -d`。
     */
    fun dump(): String = buildString {
        append("== 日志目录 ==\n").append(dirPath).append("\n\n")
        val stamp = SimpleDateFormat("MM-dd HH:mm:ss.SSS", Locale.US)
        val pending = ArrayList<Entry>()
        queue.drainTo(pending)
        synchronized(fileLock) {
            for (it in pending) writeLineLocked(stamp, it)
            runCatching { out?.flush() }
            prev?.takeIf { it.exists() }?.let { append("== app.1.log ==\n").append(it.readText()).append('\n') }
            cur?.takeIf { it.exists() }?.let { append("== app.log ==\n").append(it.readText()).append('\n') }
        }
        append("\n== logcat ==\n").append(logcat())
    }

    private fun logcat(): String = runCatching {
        val p = Runtime.getRuntime().exec(arrayOf("logcat", "-d", "-v", "time", "-t", "3000"))
        val out = p.inputStream.bufferedReader().readText()
        p.destroy()
        out
    }.getOrElse { "取不到 logcat: $it" }
}
