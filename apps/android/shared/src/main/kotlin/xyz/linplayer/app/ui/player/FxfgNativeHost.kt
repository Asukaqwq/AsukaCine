package xyz.linplayer.app.ui.player

import android.hardware.HardwareBuffer
import android.view.Surface

/**
 * 修复版 FXFG Vulkan 宿主库 `liblp-fxfg-host.so` 的 JNI 桥接。
 *
 * 运行时预加载官方 Frayxel Android Vulkan SDK (`libfrayxel_vk.so` v0.9.1)，
 * 由宿主库 dlopen 并调用其导出的 `fxGetRealtimeApiVulkan(FXRT_ABI_V2, ...)`。
 */
object FxfgNativeHost {
    val isLoaded: Boolean = runCatching {
        runCatching { System.loadLibrary("frayxel_vk") }
            .onFailure { System.loadLibrary("fxfg-android") }
        System.loadLibrary("lp-fxfg-host")
        nativeVersion()
    }.isSuccess

    external fun nativeVersion(): String
    external fun initContext(
        width: Int,
        height: Int,
        multiplier: Int,
        halfFlow: Boolean,
        performance: Boolean,
        wideMotion: Boolean,
        gpuTiming: Boolean,
    ): Int
    external fun getSwapchainDiag(): String
    external fun setOutputSurface(surface: Surface?, width: Int, height: Int)
    external fun pushFrame(hardwareBuffer: HardwareBuffer, timestampNs: Long)
    external fun getGeneratedFrameCount(): Long
    external fun getPostedFrameCount(): Long
    external fun getUniqueCaptureCount(): Long
    external fun getGpuFlowMs(): Double
    external fun getGpuFusionMs(): Double
    external fun setBypass(bypass: Boolean)
    external fun setVsyncPeriodNs(periodNs: Long)
    external fun destroyContext()
}
