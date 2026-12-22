package xyz.linplayer.app.ui.player

import android.os.Build
import android.view.Surface
import android.view.SurfaceHolder
import android.view.SurfaceView
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.viewinterop.AndroidView
import xyz.linplayer.app.core.CorePort

private fun applySurfaceFrameRate(surface: Surface?, fps: Float, enabled: Boolean) {
    if (surface == null || !surface.isValid) return
    val useFps = enabled && fps > 1f
    runCatching {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            if (useFps) {
                surface.setFrameRate(
                    fps,
                    Surface.FRAME_RATE_COMPATIBILITY_FIXED_SOURCE,
                    Surface.CHANGE_FRAME_RATE_ONLY_IF_SEAMLESS,
                )
            } else {
                surface.setFrameRate(
                    0f,
                    Surface.FRAME_RATE_COMPATIBILITY_DEFAULT,
                    Surface.CHANGE_FRAME_RATE_ONLY_IF_SEAMLESS,
                )
            }
        } else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            if (useFps) {
                surface.setFrameRate(fps, Surface.FRAME_RATE_COMPATIBILITY_FIXED_SOURCE)
            } else {
                surface.setFrameRate(0f, Surface.FRAME_RATE_COMPATIBILITY_DEFAULT)
            }
        }
    }
}

/**
 * 视频层(SPEC §7.2 通道 A)。
 *
 * **`SurfaceView` 不是 `TextureView`** —— SurfaceView 是独立合成层,
 * 系统天然把 View 树画在它上面:零 overdraw、零拷贝,Compose 内容画在其上是免费的。
 *
 * ☠ **解绑必须同步阻塞。** `surfaceDestroyed` 返回后 Surface 立即失效,
 * mpv 还在往里画就是 use-after-free。所以这里**直接**调
 * `core.setSurface(null, 0, 0)`(或 FXFG 开启时 `FxfgController.detachSync(core)`),
 * **不许**扔到协程或别的线程去做。
 */
@Composable
fun VideoSurface(
    core: CorePort,
    m: Modifier = Modifier,
    targetFps: Float = 0f,
    matchFrameRate: Boolean = false,
    fxfgMult: Int = 0,
    fxfgHalfFlow: Boolean = true,
    fxfgPerf: Boolean = true,
    fxfgWide: Boolean = false,
    fxfgBypass: Boolean = false,
    displayHz: Float = 0f,
    srcFps: Double = 0.0,
    leaving: Boolean = false,
    onFxfgError: ((String) -> Unit)? = null,
) {
    val ctx = LocalContext.current
    val activeSurface = remember { mutableStateOf<Surface?>(null) }
    val activeSize = remember { mutableStateOf(0 to 0) }
    val wasFxfg = remember { mutableStateOf(false) }

    val resolvedFxfgMult = if (leaving) 0 else FxfgController.resolveMultiplier(fxfgMult, srcFps, displayHz)
    val fpsState = remember { mutableStateOf(targetFps) }
    val matchState = remember { mutableStateOf(matchFrameRate) }
    val leavingState = remember { mutableStateOf(leaving) }
    val fxfgMultState = remember { mutableStateOf(resolvedFxfgMult) }
    val fxfgHalfState = remember { mutableStateOf(fxfgHalfFlow) }
    val fxfgPerfState = remember { mutableStateOf(fxfgPerf) }
    val fxfgWideState = remember { mutableStateOf(fxfgWide) }
    val fxfgBypassState = remember { mutableStateOf(fxfgBypass) }
    val hzState = remember { mutableStateOf(displayHz) }
    val errCbState = remember { mutableStateOf(onFxfgError) }

    fpsState.value = targetFps
    matchState.value = matchFrameRate
    leavingState.value = leaving
    fxfgMultState.value = resolvedFxfgMult
    fxfgHalfState.value = fxfgHalfFlow
    fxfgPerfState.value = fxfgPerf
    fxfgWideState.value = fxfgWide
    fxfgBypassState.value = fxfgBypass
    hzState.value = displayHz
    errCbState.value = onFxfgError

    LaunchedEffect(activeSurface.value, targetFps, matchFrameRate, leaving) {
        if (leaving) applySurfaceFrameRate(activeSurface.value, 0f, false)
        else applySurfaceFrameRate(activeSurface.value, targetFps, matchFrameRate)
    }

    LaunchedEffect(leaving) {
        if (leaving) FxfgController.cancelPending()
    }

    LaunchedEffect(
        activeSurface.value,
        activeSize.value,
        resolvedFxfgMult,
        fxfgHalfFlow,
        fxfgPerf,
        fxfgWide,
        fxfgBypass,
        displayHz,
        leaving,
    ) {
        if (leaving) return@LaunchedEffect
        val s = activeSurface.value ?: return@LaunchedEffect
        val (w, ht) = activeSize.value
        if (w <= 0 || ht <= 0 || !s.isValid) return@LaunchedEffect
        if (resolvedFxfgMult > 0 && FxfgController.isSupported) {
            wasFxfg.value = true
            // 确保 mpv 已绑着可见 Surface 后再让 FXFG 热切到离屏 ImageReader
            if (!FxfgController.active.value && !FxfgController.starting.value) {
                core.setSurface(s, w, ht)
            }
            FxfgController.attachOrUpdate(
                context = ctx,
                core = core,
                displaySurface = s,
                displayW = w,
                displayH = ht,
                multiplier = resolvedFxfgMult,
                halfFlow = fxfgHalfFlow,
                performance = fxfgPerf,
                wideMotion = fxfgWide,
                bypass = fxfgBypass,
                displayHz = displayHz,
                onFallbackDirect = { msg ->
                    wasFxfg.value = false
                    errCbState.value?.invoke(msg)
                },
            )
        } else if (wasFxfg.value) {
            wasFxfg.value = false
            FxfgController.stopAndAttachDirect(core, s, w, ht)
        }
    }

    AndroidView(
        modifier = m,
        factory = { viewCtx ->
            SurfaceView(viewCtx).apply {
                // 截屏要从这块面上 PixelCopy 读回当前帧(见 [Shot])
                Shot.bind(this)
                holder.addCallback(object : SurfaceHolder.Callback {
                    override fun surfaceCreated(h: SurfaceHolder) {
                        // 这里不绑:尺寸要等 surfaceChanged 才有。
                        // 拿 0×0 去绑,mpv 会按 0 尺寸初始化 vo 然后再也不改
                    }

                    override fun surfaceChanged(h: SurfaceHolder, f: Int, w: Int, ht: Int) {
                        activeSurface.value = h.surface
                        activeSize.value = w to ht
                        if (leavingState.value) {
                            applySurfaceFrameRate(h.surface, 0f, false)
                            return
                        }
                        applySurfaceFrameRate(h.surface, fpsState.value, matchState.value)
                        if (fxfgMultState.value > 0 && FxfgController.isSupported) {
                            wasFxfg.value = true
                            core.setSurface(h.surface, w, ht)
                            FxfgController.attachOrUpdate(
                                context = ctx,
                                core = core,
                                displaySurface = h.surface,
                                displayW = w,
                                displayH = ht,
                                multiplier = fxfgMultState.value,
                                halfFlow = fxfgHalfState.value,
                                performance = fxfgPerfState.value,
                                wideMotion = fxfgWideState.value,
                                bypass = fxfgBypassState.value,
                                displayHz = hzState.value,
                                onFallbackDirect = { msg ->
                                    wasFxfg.value = false
                                    errCbState.value?.invoke(msg)
                                },
                            )
                        } else {
                            core.setSurface(h.surface, w, ht)
                        }
                    }

                    override fun surfaceDestroyed(h: SurfaceHolder) {
                        activeSurface.value = null
                        activeSize.value = 0 to 0
                        applySurfaceFrameRate(h.surface, 0f, false)
                        if (wasFxfg.value || FxfgController.active.value || FxfgController.starting.value) {
                            wasFxfg.value = false
                            FxfgController.detachSync(core)
                        } else {
                            core.setSurface(null, 0, 0)   // ★ 同步阻塞,别挪走
                        }
                    }
                })
            }
        },
    )
    // Activity 被杀时兜一次:surfaceDestroyed 在正常路径上一定会来,
    // 但「先 lp_set_surface(0) 再销毁」这条顺序不能只指望正常路径(U1.22 判据)
    DisposableEffect(Unit) {
        onDispose {
            val s = activeSurface.value
            activeSurface.value = null
            applySurfaceFrameRate(s, 0f, false)
            Shot.bind(null)
            if (wasFxfg.value || FxfgController.active.value || FxfgController.starting.value) {
                wasFxfg.value = false
                FxfgController.detachSync(core)
            } else {
                core.setSurface(null, 0, 0)
            }
        }
    }
}
