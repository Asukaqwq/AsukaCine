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
import com.lsfg.android.session.NativeBridge
import xyz.linplayer.app.core.CorePort
import java.io.File
import java.util.concurrent.Executors
import kotlin.math.max
import kotlin.math.roundToInt
import kotlin.math.roundToLong

/**
 * 安卓实验性 Frayxel (FXFG) Vulkan Compute 离屏插帧控制器。
 *
 * 管线: mpv (vo=gpu) → ImageReader (RGBA_8888, AHardwareBuffer) → libfxfg-android.so → SurfaceView Swapchain。
 * 无需重编 libmpv；在 API < 28、非 arm64 或初始化失败时自动回落 mpv 直出 SurfaceView。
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
    private val mainHandler = Handler(Looper.getMainLooper())
    private val worker = Executors.newSingleThreadExecutor { r ->
        Thread(r, "lp-fxfg-ctl").apply { isDaemon = true }
    }

    @Volatile private var token = 0
    @Volatile private var captureReader: ImageReader? = null
    @Volatile private var captureThread: HandlerThread? = null
    @Volatile private var currentKey: String = ""

    val isSupported: Boolean by lazy {
        Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q &&
            Build.SUPPORTED_ABIS.any { it == "arm64-v8a" } &&
            NativeBridge.isLoaded
    }

    fun version(): String = if (isSupported) {
        runCatching { NativeBridge.nativeVersion() }.getOrDefault("unknown")
    } else {
        "unsupported"
    }

    fun setBypass(bypass: Boolean) {
        if (!isSupported || !active.value) return
        runCatching { NativeBridge.setBypass(bypass) }
    }

    fun updateStats() {
        if (!isSupported || !active.value) return
        runCatching {
            val now = System.nanoTime()
            val gen = NativeBridge.getGeneratedFrameCount()
            val posted = NativeBridge.getPostedFrameCount()
            val unique = NativeBridge.getUniqueCaptureCount()
            if (lastStatAtNs > 0L && now > lastStatAtNs) {
                val dt = (now - lastStatAtNs) / 1_000_000_000.0
                if (dt >= 0.25) {
                    val dp = (posted - lastPostedCount).coerceAtLeast(0L)
                    val du = (unique - lastUniqueCount).coerceAtLeast(0L)
                    postedFps.value = dp / dt
                    inputFps.value = du / dt
                    lastStatAtNs = now
                    lastPostedCount = posted
                    lastUniqueCount = unique
                }
            } else {
                lastStatAtNs = now
                lastPostedCount = posted
                lastUniqueCount = unique
            }
            generatedCount.value = gen
            flowMs.value = NativeBridge.getGpuFlowMs()
            fusionMs.value = NativeBridge.getGpuFusionMs()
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
        if (!isSupported || multiplier !in 2..6 || displayW <= 0 || displayH <= 0 || !displaySurface.isValid) {
            stopAndAttachDirect(core, displaySurface, displayW, displayH)
            return
        }
        val (cw, ch) = calcCaptureSize(displayW, displayH)
        val key = "$cw|$ch|$multiplier|$halfFlow|$performance|$wideMotion|${displaySurface.hashCode()}"
        val periodNs = if (displayHz > 1f) (1_000_000_000.0 / displayHz).roundToLong() else 0L
        if (active.value && key == currentKey) {
            resolvedMult.value = multiplier
            synchronized(nativeLock) {
                runCatching {
                    NativeBridge.setOutputSurface(displaySurface, displayW, displayH)
                    NativeBridge.setVsyncPeriodNs(periodNs)
                    NativeBridge.setBypass(bypass)
                }
            }
            return
        }

        // 先让 mpv 保持在可见 Surface 上，等离屏捕获与 Vulkan 就绪后再热切，避免短暂黑屏或丢旋转
        val myToken = ++token
        starting.value = true
        lastError.value = null
        currentKey = key
        val appCtx = context.applicationContext
        worker.execute {
            if (myToken != token) return@execute
            // 清理上一轮 FXFG（串行锁保证不会并发 destroy/init）
            synchronized(nativeLock) {
                cleanupCaptureLocked()
                runCatching { NativeBridge.setOutputSurface(null, 0, 0) }
                runCatching { NativeBridge.destroyContext() }
            }
            if (myToken != token) return@execute

            val failAndFallback: (String) -> Unit = { msg ->
                active.value = false
                starting.value = false
                lastError.value = msg
                currentKey = ""
                if (displaySurface.isValid) core.switchSurface(displaySurface, displayW, displayH)
                mainHandler.post { onFallbackDirect(msg) }
            }
            val thread = HandlerThread("lp-fxfg-capture").apply { start() }
            val reader = try {
                if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) {
                    throw IllegalStateException("ImageReader HardwareBuffer 需要 Android 10+ (API 29)")
                }
                ImageReader.newInstance(
                    cw,
                    ch,
                    PixelFormat.RGBA_8888,
                    5,
                    HardwareBuffer.USAGE_GPU_SAMPLED_IMAGE or
                        HardwareBuffer.USAGE_GPU_COLOR_OUTPUT or
                        HardwareBuffer.USAGE_CPU_READ_OFTEN,
                ).also { r ->
                    r.setOnImageAvailableListener(
                        { source ->
                            val image = runCatching { source.acquireLatestImage() }.getOrNull() ?: return@setOnImageAvailableListener
                            try {
                                val buf = image.hardwareBuffer
                                if (buf != null) {
                                    val ts = if (image.timestamp > 0L) image.timestamp else System.nanoTime()
                                    NativeBridge.pushFrame(buf, ts)
                                }
                            } catch (_: Throwable) {
                            } finally {
                                image.close()
                            }
                        },
                        Handler(thread.looper),
                    )
                }
            } catch (t: Throwable) {
                thread.quitSafely()
                val msg = "FXFG 捕获创建失败: ${t.message}"
                Log.w(TAG, msg)
                failAndFallback(msg)
                return@execute
            }

            if (myToken != token) {
                runCatching { reader.close() }
                thread.quitSafely()
                return@execute
            }

            val cacheDir = File(appCtx.filesDir, "fxfg_spv").apply { mkdirs() }
            val rc = synchronized(nativeLock) {
                captureReader = reader
                captureThread = thread
                runCatching {
                    NativeBridge.initContext(
                        cacheDir.absolutePath,
                        cw,
                        ch,
                        multiplier,
                        halfFlow,
                        performance,
                        wideMotion,
                        true,
                    )
                }.getOrDefault(-41)
            }

            if (myToken != token) {
                synchronized(nativeLock) {
                    cleanupCaptureLocked()
                    runCatching { NativeBridge.setOutputSurface(null, 0, 0) }
                    runCatching { NativeBridge.destroyContext() }
                }
                return@execute
            }

            if (rc != OK) {
                val msg = "FXFG Vulkan 初始化失败 (code=$rc)"
                Log.w(TAG, msg)
                synchronized(nativeLock) {
                    cleanupCaptureLocked()
                    runCatching { NativeBridge.setOutputSurface(null, 0, 0) }
                    runCatching { NativeBridge.destroyContext() }
                }
                failAndFallback(msg)
                return@execute
            }

            // 热切 mpv 至离屏 ImageReader.surface，再把可见 SurfaceView 交给 FXFG Vulkan Swapchain
            val swRc = core.switchSurface(reader.surface, cw, ch)
            if (swRc != 0 || myToken != token) {
                synchronized(nativeLock) {
                    cleanupCaptureLocked()
                    runCatching { NativeBridge.setOutputSurface(null, 0, 0) }
                    runCatching { NativeBridge.destroyContext() }
                }
                if (myToken == token) {
                    failAndFallback("FXFG 切换离屏 Surface 失败 (rc=$swRc)")
                } else {
                    active.value = false
                    starting.value = false
                    currentKey = ""
                }
                return@execute
            }

            synchronized(nativeLock) {
                runCatching {
                    NativeBridge.setOutputSurface(displaySurface, displayW, displayH)
                    NativeBridge.setVsyncPeriodNs(periodNs)
                    NativeBridge.setBypass(bypass)
                }
            }
            active.value = true
            starting.value = false
            resolvedMult.value = multiplier
            lastError.value = null
            lastStatAtNs = 0L
            postedFps.value = 0.0
            inputFps.value = 0.0
            Log.i(TAG, "FXFG active: ${cw}x$ch -> ${displayW}x$displayH ${multiplier}x (half=$halfFlow perf=$performance wide=$wideMotion)")
        }
    }

    /** 停掉 FXFG 并把 mpv 热切回可见 SurfaceView。 */
    fun stopAndAttachDirect(core: CorePort, displaySurface: Surface?, displayW: Int, displayH: Int) {
        token++
        currentKey = ""
        active.value = false
        starting.value = false
        resolvedMult.value = 0
        if (displaySurface != null && displaySurface.isValid && displayW > 0 && displayH > 0) {
            core.switchSurface(displaySurface, displayW, displayH)
        }
        synchronized(nativeLock) {
            if (isSupported) {
                runCatching { NativeBridge.setOutputSurface(null, 0, 0) }
                runCatching { NativeBridge.destroyContext() }
            }
            cleanupCaptureLocked()
        }
    }

    /** surfaceDestroyed / onDispose 同步阻塞销毁，确保返回前 mpv 与 Vulkan 均不再触碰已销毁 Surface。 */
    fun detachSync(core: CorePort) {
        token++
        currentKey = ""
        active.value = false
        starting.value = false
        resolvedMult.value = 0
        core.setSurface(null, 0, 0)
        synchronized(nativeLock) {
            if (isSupported) {
                runCatching { NativeBridge.setOutputSurface(null, 0, 0) }
                runCatching { NativeBridge.destroyContext() }
            }
            cleanupCaptureLocked()
        }
    }

    private fun cleanupCaptureLocked() {
        val r = captureReader
        captureReader = null
        val t = captureThread
        captureThread = null
        runCatching { r?.setOnImageAvailableListener(null, null) }
        runCatching { r?.close() }
        runCatching { t?.quitSafely() }
    }
}
