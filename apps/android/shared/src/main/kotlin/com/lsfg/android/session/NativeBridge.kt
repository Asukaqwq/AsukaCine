package com.lsfg.android.session

import android.hardware.HardwareBuffer
import android.view.Surface

/**
 * 与预编译 `libfxfg-android.so` 导出的 JNI 符号逐字匹配的桥接对象。
 * 包名与类名 `com.lsfg.android.session.NativeBridge` 不可更改。
 */
object NativeBridge {
    val isLoaded: Boolean = runCatching {
        System.loadLibrary("fxfg-android")
        nativeVersion()
    }.isSuccess

    external fun nativeVersion(): String
    external fun initCrashReporter(crashPath: String?, logPath: String?)
    external fun extractShaders(a: String?, b: String?, c: String?): Int
    external fun probeShaders(dir: String?): Int
    external fun initContext(
        cacheDir: String?,
        width: Int,
        height: Int,
        multiplier: Int,
        halfFlow: Boolean,
        performance: Boolean,
        wideMotion: Boolean,
        gpuTiming: Boolean,
    ): Int

    external fun isNpuAvailable(): Boolean
    external fun isFramegenFp16Supported(dir: String?): Boolean
    external fun getNpuSummary(): String
    external fun getSwapchainDiag(): String
    external fun setOutputSurface(surface: Surface?, width: Int, height: Int)
    external fun pushFrame(hardwareBuffer: HardwareBuffer, timestampNs: Long)
    external fun getGeneratedFrameCount(): Long
    external fun getPostedFrameCount(): Long
    external fun getUniqueCaptureCount(): Long
    external fun getAverageQueueMs(): Double
    external fun getAverageLatencyMs(): Double
    external fun getGpuFlowMs(): Double
    external fun getGpuFusionMs(): Double
    external fun setBypass(bypass: Boolean)
    external fun setAntiArtifacts(enabled: Boolean)
    external fun setVsyncPeriodNs(periodNs: Long)
    external fun destroyContext()
}
