package xyz.linplayer.app.ui.player

import android.content.Context
import android.graphics.PixelFormat
import android.hardware.HardwareBuffer
import android.media.ImageReader
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.os.Looper
import android.util.Log
import android.view.Surface
import androidx.compose.runtime.mutableStateOf
import xyz.linplayer.app.core.CorePort
import java.util.concurrent.Executors
import kotlin.math.max
import kotlin.math.roundToInt
import kotlin.math.roundToLong

/**
 * 安卓实验性 Frayxel (FXFG) Vulkan Compute 离屏插帧控制器。
 *
 * 管线: mpv (vo=gpu-next) → ImageReader (RGBA_8888, AHardwareBuffer) → liblp-fxfg-host.so
 * (独立 CommandPool 宿主，调用 libfxfg-android.so 导出的 fxGetRealtimeApiVulkan) → SurfaceView Swapchain。
 * 无需重编 libmpv；在 API < 29、非 arm64 或初始化失败时自动回落 mpv 直出 SurfaceView。
 */
object FxfgController {
    private const val TAG = "LinPlayer-FXFG"
    private const val OK = 0
    const val AUTO_MULT = -1
    private const val MAX_CAPTURE_LONG = 1920
    private const val MAX_CAPTURE_SHORT = 1080

    val active = mutableStateOf(false)
    val starting = mutableStateOf(false)
    val resolvedMult = mutableStateOf(0)
    val lastError = mutableStateOf<String?>(null)
    val generatedCount = mutableStateOf(0L)
    val postedFps = mutableStateOf(0.0)
    val inputFps = mutableStateOf(0.0)
    val flowMs = mutableStateOf(0.0)
    val fusionMs = mutableStateOf(0.0)

    private var lastStatAtNs = 0L
    private var lastPostedCount = 0L
    private var lastUniqueCount = 0L

    private val nativeLock = Any()
    private val captureLock = Any()
    private val mainHandler = Handler(Looper.getMainLooper())
    private val worker = Executors.newSingleThreadExecutor { r ->
        Thread(r, "lp-fxfg-ctl").apply { isDaemon = true }
    }

    @Volatile private var token = 0
    @Volatile private var captureSessionId = 0
    @Volatile private var captureReader: ImageReader? = null
    @Volatile private var captureThread: HandlerThread? = null
    @Volatile private var currentKey: String = ""
    @Volatile private var isActiveFlag = false
    @Volatile private var nativeInitialized = false

    private inline fun onMain(crossinline block: () -> Unit) {
        if (Looper.myLooper() == Looper.getMainLooper()) block()
        else mainHandler.post { block() }
    }

    // 最新可见 Surface 与尺寸，供异步 init 完成提交前校验（防止转屏途中提交过期 ImageReader）
    @Volatile private var latestSurface: Surface? = null
    @Volatile private var latestDisplayW = 0
    @Volatile private var latestDisplayH = 0

    // 在 nativeLock 保护下缓存上次下发的输出参数，避免重复 setOutputSurface/setter 触发 Swapchain 重建
    private var lastOutputSurfaceHash = 0
    private var lastOutputW = 0
    private var lastOutputH = 0
    private var lastPeriodNs = -1L
    private var lastBypass: Boolean? = null

    // 当前有效直通状态（手动原画直通 || 暂停/拖动/非 1× 自动直通）
    @Volatile private var desiredBypass = false

    val isSupported: Boolean by lazy {
        Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q &&
            Build.SUPPORTED_ABIS.any { it == "arm64-v8a" } &&
            FxfgNativeHost.isLoaded
    }

    fun version(): String = if (isSupported) {
        runCatching { FxfgNativeHost.nativeVersion() }.getOrDefault("unknown")
    } else {
        "unsupported"
    }

    fun updateDisplayTarget(surface: Surface?, width: Int, height: Int) {
        latestSurface = surface
        latestDisplayW = width
        latestDisplayH = height
    }

    fun setBypass(bypass: Boolean) {
        desiredBypass = bypass
        if (!isSupported || !isActiveFlag) return
        worker.execute {
            if (!isActiveFlag) return@execute
            synchronized(nativeLock) {
                if (!nativeInitialized || lastBypass == desiredBypass) return@execute
                val target = desiredBypass
                lastBypass = target
                runCatching { FxfgNativeHost.setBypass(target) }
            }
        }
    }

    fun updateStats() {
        if (!isSupported || !isActiveFlag) return
        runCatching {
            val now = System.nanoTime()
            val gen = FxfgNativeHost.getGeneratedFrameCount()
            val posted = FxfgNativeHost.getPostedFrameCount()
            val unique = FxfgNativeHost.getUniqueCaptureCount()
            var nextPostedFps: Double? = null
            var nextInputFps: Double? = null
            if (lastStatAtNs > 0L && now > lastStatAtNs) {
                val dt = (now - lastStatAtNs) / 1_000_000_000.0
                if (dt >= 0.25) {
                    val dp = (posted - lastPostedCount).coerceAtLeast(0L)
                    val du = (unique - lastUniqueCount).coerceAtLeast(0L)
                    nextPostedFps = dp / dt
                    nextInputFps = du / dt
                    lastStatAtNs = now
                    lastPostedCount = posted
                    lastUniqueCount = unique
                }
            } else {
                lastStatAtNs = now
                lastPostedCount = posted
                lastUniqueCount = unique
            }
            val flow = FxfgNativeHost.getGpuFlowMs()
            val fusion = FxfgNativeHost.getGpuFusionMs()
            onMain {
                if (nextPostedFps != null) postedFps.value = nextPostedFps
                if (nextInputFps != null) inputFps.value = nextInputFps
                generatedCount.value = gen
                flowMs.value = flow
                fusionMs.value = fusion
            }
        }
    }

    /**
     * 解析实际 FXFG 插帧倍率：
     * - 固定 `2..4` 原样返回；
     * - `AUTO_MULT (-1)` 根据当前屏幕刷新率与视频源帧率自动选取不超过刷新率的最高整数倍（2..4）；
     * - 源帧率 >= 48 fps 时返回 0（高帧率片源无需再插帧）。
     */
    fun resolveMultiplier(prefMult: Int, srcFps: Double, displayHz: Float): Int {
        if (prefMult == 0) return 0
        if (srcFps >= 48.0) return 0
        if (prefMult in 2..4) return prefMult
        if (prefMult != AUTO_MULT) return 0
        val hz = if (displayHz > 1f) displayHz.toDouble() else 60.0
        val fps = if (srcFps > 1.0) srcFps else 24.0
        return kotlin.math.floor(hz / fps + 0.05).toInt().coerceIn(2, 4)
    }

    /** 计算不超过 1080p 的捕获尺寸，保持显示窗口宽高比且对齐偶数。 */
    private fun calcCaptureSize(displayW: Int, displayH: Int): Pair<Int, Int> {
        val w = max(displayW, 2)
        val h = max(displayH, 2)
        val landscape = w >= h
        val maxW = if (landscape) MAX_CAPTURE_LONG else MAX_CAPTURE_SHORT
        val maxH = if (landscape) MAX_CAPTURE_SHORT else MAX_CAPTURE_LONG
        val scale = minOf(1.0, maxW.toDouble() / w, maxH.toDouble() / h)
        val cw = ((w * scale).roundToInt() and 1.inv()).coerceAtLeast(2)
        val ch = ((h * scale).roundToInt() and 1.inv()).coerceAtLeast(2)
        return cw to ch
    }

    fun attachOrUpdate(
        context: Context,
        core: CorePort,
        displaySurface: Surface,
        displayW: Int,
        displayH: Int,
        multiplier: Int,
        halfFlow: Boolean,
        performance: Boolean,
        wideMotion: Boolean,
        bypass: Boolean,
        displayHz: Float,
        onFallbackDirect: (String) -> Unit,
    ) {
        updateDisplayTarget(displaySurface, displayW, displayH)
        desiredBypass = bypass
        if (!isSupported || multiplier !in 2..6 || displayW <= 0 || displayH <= 0 || !displaySurface.isValid) {
            stopAndAttachDirect(core, displaySurface, displayW, displayH)
            return
        }
        val (cw, ch) = calcCaptureSize(displayW, displayH)
        val surfaceHash = System.identityHashCode(displaySurface)
        val key = "$cw|$ch|$multiplier|$halfFlow|$performance|$wideMotion|$surfaceHash"
        val periodNs = if (displayHz > 1f) (1_000_000_000.0 / displayHz).roundToLong() else 0L

        // 同时对 active 与 starting 去重，避免旋转/重组期间重复取消正在初始化的 Vulkan 上下文
        if ((isActiveFlag || starting.value) && key == currentKey) {
            if (isActiveFlag) {
                onMain { resolvedMult.value = multiplier }
                worker.execute {
                    synchronized(nativeLock) {
                        if (nativeInitialized) {
                            applyOutputParamsLocked(displaySurface, surfaceHash, displayW, displayH, periodNs, desiredBypass)
                        }
                    }
                }
            }
            return
        }

        // 先让 mpv 保持在可见 Surface 上，等离屏捕获与 Vulkan 就绪后再热切，避免短暂黑屏或丢旋转
        val myToken = ++token
        onMain {
            starting.value = true
            lastError.value = null
        }
        currentKey = key
        val appCtx = context.applicationContext
        worker.execute {
            if (myToken != token) return@execute
            // 仅停掉上一轮捕获回调并销毁 Vulkan，暂保留旧 ImageReader 直到 mpv 切到新 Surface，避免切换瞬间写已关闭 Surface
            var oldReader: ImageReader? = null
            var oldThread: HandlerThread? = null
            synchronized(nativeLock) {
                if (myToken != token) return@execute
                oldReader = captureReader
                oldThread = captureThread
                captureReader = null
                captureThread = null
                stopCaptureListenerLocked(oldReader)
                destroyNativeLocked()
            }
            if (myToken != token) {
                closeReaderAndThread(oldReader, oldThread)
                return@execute
            }

            val failAndFallback: (String) -> Unit = { msg ->
                var notify = false
                synchronized(nativeLock) {
                    if (myToken != token) {
                        closeReaderAndThread(oldReader, oldThread)
                    } else {
                        isActiveFlag = false
                        currentKey = ""
                        if (displaySurface.isValid && latestSurface === displaySurface) {
                            core.switchSurface(displaySurface, displayW, displayH)
                        }
                        closeReaderAndThread(oldReader, oldThread)
                        notify = true
                    }
                }
                if (notify) {
                    onMain {
                        active.value = false
                        starting.value = false
                        lastError.value = msg
                        onFallbackDirect(msg)
                    }
                }
            }

            val thread = HandlerThread("lp-fxfg-capture").apply { start() }
            val myCaptureSid = captureSessionId + 1
            captureSessionId = myCaptureSid
            val reader = try {
                if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) {
                    throw IllegalStateException("ImageReader HardwareBuffer 需要 Android 10+ (API 29)")
                }
                ImageReader.newInstance(
                    cw,
                    ch,
                    PixelFormat.RGBA_8888,
                    5,
                    // 移除 USAGE_CPU_READ_OFTEN 以保留 Adreno UBWC 显存压缩；重复帧检测改在 GPU 侧 16×9 缩略完成
                    HardwareBuffer.USAGE_GPU_SAMPLED_IMAGE or
                        HardwareBuffer.USAGE_GPU_COLOR_OUTPUT,
                ).also { r ->
                    r.setOnImageAvailableListener(
                        { source ->
                            if (myCaptureSid != captureSessionId) return@setOnImageAvailableListener
                            synchronized(captureLock) {
                                if (myCaptureSid != captureSessionId) return@setOnImageAvailableListener
                                val image = runCatching { source.acquireLatestImage() }.getOrNull() ?: return@setOnImageAvailableListener
                                try {
                                    val buf = image.hardwareBuffer
                                    if (buf != null) {
                                        try {
                                            val ts = if (image.timestamp > 0L) image.timestamp else System.nanoTime()
                                            FxfgNativeHost.pushFrame(buf, ts)
                                        } finally {
                                            runCatching { buf.close() }
                                        }
                                    }
                                } catch (_: Throwable) {
                                } finally {
                                    image.close()
                                }
                            }
                        },
                        Handler(thread.looper),
                    )
                }
            } catch (t: Throwable) {
                closeReaderAndThread(null, thread)
                val msg = "FXFG 捕获创建失败: ${t.message}"
                Log.w(TAG, msg)
                failAndFallback(msg)
                return@execute
            }

            if (myToken != token) {
                synchronized(nativeLock) { stopCaptureListenerLocked(reader) }
                closeReaderAndThread(reader, thread)
                closeReaderAndThread(oldReader, oldThread)
                return@execute
            }

            // 耗时的 Vulkan 管线编译放在 nativeLock 之外执行（worker 单线程已保证不会并发 initContext），
            // 防止退场/转屏时主线程 detachSync/stopAndAttachDirect 阻塞 ANR。
            synchronized(nativeLock) {
                if (myToken != token) {
                    stopCaptureListenerLocked(reader)
                    closeReaderAndThread(reader, thread)
                    closeReaderAndThread(oldReader, oldThread)
                    return@execute
                }
                captureReader = reader
                captureThread = thread
            }
            val rc = runCatching {
                FxfgNativeHost.initContext(
                    cw,
                    ch,
                    multiplier,
                    halfFlow,
                    performance,
                    wideMotion,
                    true,
                )
            }.getOrDefault(-41)
            if (rc == OK) {
                synchronized(nativeLock) {
                    nativeInitialized = true
                }
            }

            if (rc != OK) {
                val msg = "FXFG Vulkan 初始化失败 (code=$rc)"
                Log.w(TAG, msg)
                synchronized(nativeLock) {
                    stopCaptureListenerLocked(reader)
                    destroyNativeLocked()
                    if (captureReader === reader) {
                        captureReader = null
                        captureThread = null
                    }
                    closeReaderAndThread(reader, thread)
                }
                failAndFallback(msg)
                return@execute
            }

            // 提交前二次校验 Surface 身份与预期捕获尺寸，若 init 期间发生转屏则丢弃过期结果
            val (curCw, curCh) = calcCaptureSize(latestDisplayW, latestDisplayH)
            val staleTarget = latestSurface !== displaySurface ||
                !displaySurface.isValid ||
                curCw != cw ||
                curCh != ch
            if (staleTarget) {
                Log.i(TAG, "FXFG 目标已变更，丢弃过期初始化 ${cw}x$ch -> ${curCw}x$curCh")
                var resetUi = false
                synchronized(nativeLock) {
                    stopCaptureListenerLocked(reader)
                    destroyNativeLocked()
                    if (captureReader === reader) {
                        captureReader = null
                        captureThread = null
                    }
                    if (myToken == token) {
                        isActiveFlag = false
                        currentKey = ""
                        resetUi = true
                    }
                }
                if (resetUi) {
                    onMain {
                        active.value = false
                        starting.value = false
                    }
                }
                closeReaderAndThread(reader, thread)
                closeReaderAndThread(oldReader, oldThread)
                return@execute
            }

            // 锁内热切 mpv 至离屏 ImageReader.surface，避免与 detachSync 并发交错；切完再关旧 reader
            var swRc = -1
            var cancelled = false
            synchronized(nativeLock) {
                if (myToken != token) {
                    cancelled = true
                    stopCaptureListenerLocked(reader)
                    destroyNativeLocked()
                    if (captureReader === reader) {
                        captureReader = null
                        captureThread = null
                    }
                } else {
                    swRc = core.switchSurface(reader.surface, cw, ch)
                    if (swRc != 0) {
                        stopCaptureListenerLocked(reader)
                        destroyNativeLocked()
                        if (captureReader === reader) {
                            captureReader = null
                            captureThread = null
                        }
                    } else {
                        applyOutputParamsLocked(
                            displaySurface,
                            surfaceHash,
                            displayW,
                            displayH,
                            periodNs,
                            desiredBypass,
                        )
                        isActiveFlag = true
                        lastStatAtNs = 0L
                    }
                }
            }
            if (!cancelled && swRc == 0) {
                onMain {
                    if (myToken == token) {
                        active.value = true
                        starting.value = false
                        resolvedMult.value = multiplier
                        lastError.value = null
                        postedFps.value = 0.0
                        inputFps.value = 0.0
                    }
                }
            }
            closeReaderAndThread(oldReader, oldThread)

            if (cancelled) {
                closeReaderAndThread(reader, thread)
                return@execute
            }
            if (swRc != 0) {
                closeReaderAndThread(reader, thread)
                failAndFallback("FXFG 切换离屏 Surface 失败 (rc=$swRc)")
                return@execute
            }
            Log.i(TAG, "FXFG active: ${cw}x$ch -> ${displayW}x$displayH ${multiplier}x (half=$halfFlow perf=$performance wide=$wideMotion bypass=$desiredBypass)")
        }
    }

    /** 退场期间取消尚未完成的异步启动，防止旋转过程中重复初始化 FXFG。 */
    fun cancelPending() {
        token++
        captureSessionId++
        currentKey = ""
        onMain { starting.value = false }
    }

    /** 停掉 FXFG 并把 mpv 热切回可见 SurfaceView。 */
    fun stopAndAttachDirect(core: CorePort, displaySurface: Surface?, displayW: Int, displayH: Int) {
        token++
        captureSessionId++
        currentKey = ""
        isActiveFlag = false
        onMain {
            active.value = false
            starting.value = false
            resolvedMult.value = 0
        }
        synchronized(nativeLock) {
            stopCaptureListenerLocked(captureReader)
            // 仅在 Vulkan 已接管输出 Surface 时才同步销毁；若仍在后台 initContext，由 worker 感知 token 失效自行回收，避免主线程 ANR
            if (nativeInitialized) {
                destroyNativeLocked()
            }
            if (displaySurface != null && displaySurface.isValid && displayW > 0 && displayH > 0) {
                core.switchSurface(displaySurface, displayW, displayH)
            } else {
                core.setSurface(null, 0, 0)
            }
            val r = captureReader
            val t = captureThread
            captureReader = null
            captureThread = null
            closeReaderAndThread(r, t)
        }
    }

    /** surfaceDestroyed / onDispose 同步阻塞销毁，确保返回前 mpv、捕获线程与 Vulkan 均已彻底停机。 */
    fun detachSync(core: CorePort) {
        token++
        captureSessionId++
        currentKey = ""
        isActiveFlag = false
        onMain {
            active.value = false
            starting.value = false
            resolvedMult.value = 0
        }
        synchronized(nativeLock) {
            stopCaptureListenerLocked(captureReader)
            core.setSurface(null, 0, 0)
            if (nativeInitialized) {
                destroyNativeLocked()
            }
            val r = captureReader
            val t = captureThread
            captureReader = null
            captureThread = null
            closeReaderAndThread(r, t)
        }
    }

    private fun applyOutputParamsLocked(
        displaySurface: Surface,
        surfaceHash: Int,
        displayW: Int,
        displayH: Int,
        periodNs: Long,
        bypass: Boolean,
    ) {
        runCatching {
            if (surfaceHash != lastOutputSurfaceHash || displayW != lastOutputW || displayH != lastOutputH) {
                FxfgNativeHost.setOutputSurface(displaySurface, displayW, displayH)
                lastOutputSurfaceHash = surfaceHash
                lastOutputW = displayW
                lastOutputH = displayH
            }
            if (periodNs != lastPeriodNs) {
                FxfgNativeHost.setVsyncPeriodNs(periodNs)
                lastPeriodNs = periodNs
            }
            if (lastBypass != bypass) {
                FxfgNativeHost.setBypass(bypass)
                lastBypass = bypass
            }
        }
    }

    /** 先使会话失效并摘掉监听，再抢占一次 captureLock 以等待在途 pushFrame 返回。 */
    private fun stopCaptureListenerLocked(reader: ImageReader?) {
        captureSessionId++
        runCatching { reader?.setOnImageAvailableListener(null, null) }
        synchronized(captureLock) { }
    }

    /** 严格按顺序销毁：先 destroyContext() 停并 join 渲染线程，再释放输出 Surface 与缓存状态。 */
    private fun destroyNativeLocked() {
        nativeInitialized = false
        lastOutputSurfaceHash = 0
        lastOutputW = 0
        lastOutputH = 0
        lastPeriodNs = -1L
        lastBypass = null
        if (!isSupported) return
        runCatching { FxfgNativeHost.destroyContext() }
        runCatching { FxfgNativeHost.setOutputSurface(null, 0, 0) }
    }

    private fun closeReaderAndThread(reader: ImageReader?, thread: HandlerThread?) {
        runCatching { reader?.setOnImageAvailableListener(null, null) }
        runCatching { reader?.close() }
        runCatching { thread?.quitSafely() }
    }
}
