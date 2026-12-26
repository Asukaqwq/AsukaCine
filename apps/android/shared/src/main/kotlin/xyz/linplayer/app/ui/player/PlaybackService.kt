package xyz.linplayer.app.ui.player

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.graphics.Bitmap
import android.media.AudioAttributes
import android.media.AudioFocusRequest
import android.media.AudioManager
import android.net.wifi.WifiManager
import android.os.Build
import android.os.IBinder
import android.os.PowerManager
import android.os.SystemClock
import android.support.v4.media.MediaMetadataCompat
import android.support.v4.media.session.MediaSessionCompat
import android.support.v4.media.session.PlaybackStateCompat
import androidx.core.app.NotificationCompat
import coil3.SingletonImageLoader
import coil3.request.ImageRequest
import coil3.request.SuccessResult
import coil3.request.allowHardware
import coil3.size.Precision
import coil3.size.Scale
import coil3.toBitmap
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.JsonObject
import xyz.linplayer.app.MainActivity
import xyz.linplayer.app.core.CoreClient
import xyz.linplayer.app.data.bool
import xyz.linplayer.app.data.dbl
import xyz.linplayer.app.data.str

/**
 * 前台服务 + MediaSession + 音频焦点 + 熄屏后台播放控制(U1.21 / U1.22 / U1.23)。
 *
 * ★ **播放器不在 Java 侧** —— mpv 解码在核心层，ExoPlayer 通过 [ControlBridge] 桥接。
 *   统一使用 `MediaSessionCompat` + `MediaStyle` 锁屏/通知栏控制，支持暂停/继续、进度拖动、
 *   上一集/下一集、耳机拔出自动暂停及熄屏期间 CPU + Wi-Fi 唤醒锁。
 *
 * ★ Android 14 起 `foregroundServiceType` 必填(清单里写了 `mediaPlayback`),
 *   且 `startForeground` 必须在 5 秒内调,否则 ANR。所以它在 `onStartCommand` 的第一行。
 */
class PlaybackService : Service() {

    /** 外部内核（如 ExoPlayer）接入媒体通知与线控的轻量桥接接口。 */
    interface ControlBridge {
        fun onPlay()
        fun onPause()
        fun onSeekTo(posSecs: Double)
        fun onStop()
    }

    private lateinit var session: MediaSessionCompat
    private var focusRequest: AudioFocusRequest? = null
    private var legacyFocusListener: AudioManager.OnAudioFocusChangeListener? = null
    private var wakeLock: PowerManager.WakeLock? = null
    private var wifiLock: WifiManager.WifiLock? = null
    private var foregroundStarted: Boolean = false
    private var curTitle: String = "LinPlayer"
    private var curDurationMs: Long = 0L
    private var curPosMs: Long = 0L
    private var curArtBitmap: Bitmap? = null
    private var loadedArtKey: String = ""
    private var artworkJob: Job? = null
    private var lastPaused: Boolean = false
    private var lastMetaTitle: String = ""
    private var lastMetaDurMs: Long = -1L
    private var lastMetaArtBitmap: Bitmap? = null
    private var lastNotiTitle: String? = null
    private var lastNotiPaused: Boolean = false
    private var lastNotiPrev: Boolean = false
    private var lastNotiNext: Boolean = false
    private var lastNotiArtBitmap: Bitmap? = null
    private var lastStateSyncMs: Long = 0L
    private var resumeOnGain: Boolean = false
    private var noisyRegistered: Boolean = false
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main)
    private val core get() = CoreClient.get()

    private val noisyReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
            if (intent?.action != AudioManager.ACTION_AUDIO_BECOMING_NOISY) return
            val b = activeBridge
            if (b != null) b.onPause() else send("player.setPause", "paused" to true)
        }
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        instance = this
        createChannel()

        runCatching {
            val filter = IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                registerReceiver(noisyReceiver, filter, Context.RECEIVER_NOT_EXPORTED)
            } else {
                registerReceiver(noisyReceiver, filter)
            }
            noisyRegistered = true
        }

        session = MediaSessionCompat(this, "LinPlayer").apply {
            setCallback(object : MediaSessionCompat.Callback() {
                override fun onPlay() {
                    activeBridge?.onPlay() ?: send("player.setPause", "paused" to false)
                }
                override fun onPause() {
                    activeBridge?.onPause() ?: send("player.setPause", "paused" to true)
                }
                override fun onSeekTo(pos: Long) {
                    activeBridge?.onSeekTo(pos / 1000.0) ?: send("player.seek", "pos" to pos / 1000.0)
                }
                override fun onSkipToPrevious() {
                    episodePrev?.invoke()
                }
                override fun onSkipToNext() {
                    episodeNext?.invoke()
                }
                override fun onStop() {
                    triggerStop()
                }
            })
            isActive = true
        }

        if (pendingArtKey.isNotEmpty() || pendingArtUrls.isNotEmpty()) {
            loadArtwork(pendingArtKey, pendingArtUrls)
        }

        // mpv 播放状态跟着核心层的 player.status 走；ExoPlayer 由 PlayerPage 经 updateExternalState 同步
        scope.launch {
            core.events.collect { ev ->
                if (ev.name != "player.status" || activeBridge != null) return@collect
                val o = ev.data as? JsonObject
                val paused = o.bool("paused")
                val pos = ((o.dbl("position") ?: 0.0) * 1000).toLong().coerceAtLeast(0L)
                val dur = ((o.dbl("duration") ?: 0.0) * 1000).toLong().coerceAtLeast(0L)
                val title = mpvTitleOverride.ifBlank { o.str("title") ?: curTitle }
                updateSessionAndNoti(title, paused, pos, if (dur > 0L) dur else curDurationMs)
            }
        }
    }

    private fun triggerStop() {
        val bridge = activeBridge
        val stopCb = onStopCallback
        when {
            bridge != null -> bridge.onStop()
            stopCb != null -> stopCb()
            else -> send("player.stopPlayback")
        }
    }

    private fun updateSessionAndNoti(
        title: String,
        paused: Boolean,
        posMs: Long,
        durationMs: Long = curDurationMs,
        forceNotify: Boolean = false,
    ) {
        val resolvedTitle = title.ifBlank { "LinPlayer" }
        val pausedChanged = paused != lastPaused
        val nowMs = SystemClock.elapsedRealtime()
        curTitle = resolvedTitle
        curPosMs = posMs.coerceAtLeast(0L)
        if (durationMs > 0L) curDurationMs = durationMs
        lastPaused = paused

        syncLocksLocked()

        if (resolvedTitle != lastMetaTitle || curDurationMs != lastMetaDurMs || curArtBitmap !== lastMetaArtBitmap) {
            lastMetaTitle = resolvedTitle
            lastMetaDurMs = curDurationMs
            lastMetaArtBitmap = curArtBitmap
            val meta = MediaMetadataCompat.Builder()
                .putString(MediaMetadataCompat.METADATA_KEY_TITLE, resolvedTitle)
                .putString(MediaMetadataCompat.METADATA_KEY_ARTIST, "LinPlayer")
            if (curDurationMs > 0L) {
                meta.putLong(MediaMetadataCompat.METADATA_KEY_DURATION, curDurationMs)
            }
            curArtBitmap?.let { bmp ->
                // 同时写入 ART 与 ALBUM_ART，兼容 AOSP 与 OriginOS/HyperOS/OneUI 等系统媒体卡片
                meta.putBitmap(MediaMetadataCompat.METADATA_KEY_ART, bmp)
                meta.putBitmap(MediaMetadataCompat.METADATA_KEY_ALBUM_ART, bmp)
            }
            session.setMetadata(meta.build())
        }

        // MediaSession 进度每秒最多推一次（系统自动按倍速插值），暂停状态切换或强刷立即推
        if (forceNotify || pausedChanged || nowMs - lastStateSyncMs >= 1000L) {
            lastStateSyncMs = nowMs
            var actions = PlaybackStateCompat.ACTION_PLAY or
                PlaybackStateCompat.ACTION_PAUSE or
                PlaybackStateCompat.ACTION_PLAY_PAUSE or
                PlaybackStateCompat.ACTION_SEEK_TO or
                PlaybackStateCompat.ACTION_STOP
            if (hasPrevEpisode) actions = actions or PlaybackStateCompat.ACTION_SKIP_TO_PREVIOUS
            if (hasNextEpisode) actions = actions or PlaybackStateCompat.ACTION_SKIP_TO_NEXT
            session.setPlaybackState(
                PlaybackStateCompat.Builder()
                    .setActions(actions)
                    .setState(
                        if (paused) PlaybackStateCompat.STATE_PAUSED else PlaybackStateCompat.STATE_PLAYING,
                        curPosMs,
                        if (paused) 0f else 1f,
                    ).build()
            )
        }

        // 仅标题 / 暂停态 / 上下集按钮 / 封面图变化时更新系统通知，直接比较引用避免 4Hz 分配
        if (forceNotify || resolvedTitle != lastNotiTitle || paused != lastNotiPaused ||
            hasPrevEpisode != lastNotiPrev || hasNextEpisode != lastNotiNext ||
            curArtBitmap !== lastNotiArtBitmap
        ) {
            lastNotiTitle = resolvedTitle
            lastNotiPaused = paused
            lastNotiPrev = hasPrevEpisode
            lastNotiNext = hasNextEpisode
            lastNotiArtBitmap = curArtBitmap
            notify(resolvedTitle, paused)
        }
    }

    private fun loadArtwork(key: String, urls: List<String>) {
        if (key == loadedArtKey && (curArtBitmap != null || urls.isEmpty())) return
        artworkJob?.cancel()
        loadedArtKey = key
        if (urls.isEmpty()) {
            if (curArtBitmap != null) {
                curArtBitmap = null
                updateSessionAndNoti(curTitle, lastPaused, curPosMs, curDurationMs, forceNotify = true)
            }
            return
        }
        // 切到新影片/新剧集时先清掉旧封面，避免加载期间仍显示上一部影片的海报
        if (curArtBitmap != null) {
            curArtBitmap = null
            updateSessionAndNoti(curTitle, lastPaused, curPosMs, curDurationMs, forceNotify = true)
        }
        artworkJob = scope.launch {
            val bmp = withContext(Dispatchers.IO) {
                val loader = SingletonImageLoader.get(this@PlaybackService)
                for (url in urls) {
                    val req = ImageRequest.Builder(this@PlaybackService)
                        .data(url)
                        .size(ARTWORK_MAX_PX, ARTWORK_MAX_PX)
                        .precision(Precision.INEXACT)
                        .scale(Scale.FIT)
                        // 必须关掉 HARDWARE Bitmap，否则 MediaSession/通知栏跨 Binder 序列化可能失败
                        .allowHardware(false)
                        .build()
                    val res = runCatching { loader.execute(req) }.getOrNull()
                    if (res is SuccessResult) {
                        val raw = runCatching { res.image.toBitmap() }.getOrNull() ?: continue
                        val maxSide = maxOf(raw.width, raw.height)
                        return@withContext if (maxSide > ARTWORK_MAX_PX) {
                            val ratio = ARTWORK_MAX_PX.toFloat() / maxSide
                            val w = (raw.width * ratio).toInt().coerceAtLeast(1)
                            val h = (raw.height * ratio).toInt().coerceAtLeast(1)
                            Bitmap.createScaledBitmap(raw, w, h, true)
                        } else {
                            raw
                        }
                    }
                }
                null
            }
            if (loadedArtKey != key) return@launch
            curArtBitmap = bmp
            if (bmp != null) {
                updateSessionAndNoti(curTitle, lastPaused, curPosMs, curDurationMs, forceNotify = true)
            }
        }
    }

    private fun syncLocksLocked() {
        // ExoPlayer 已自带 C.WAKE_MODE_NETWORK；仅 mpv 在后台且开启后台播放时持有 CPU/Wi-Fi 锁
        if (!lastPaused && inBackground && backgroundPlayEnabled && activeBridge == null) {
            acquireLocks()
        } else {
            releaseLocks()
        }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        // ★ 5 秒内必须调,否则 ANR。放在第一行,别排在任何 IO 后面
        if (!foregroundStarted) {
            startForeground(NOTI_ID, buildNotification(curTitle, lastPaused))
            foregroundStarted = true
        }
        when (intent?.action) {
            ACTION_TOGGLE -> {
                if (lastPaused) activeBridge?.onPlay() ?: send("player.setPause", "paused" to false)
                else activeBridge?.onPause() ?: send("player.setPause", "paused" to true)
                return START_NOT_STICKY
            }
            ACTION_PREV -> {
                episodePrev?.invoke()
                return START_NOT_STICKY
            }
            ACTION_NEXT -> {
                episodeNext?.invoke()
                return START_NOT_STICKY
            }
            ACTION_STOP -> {
                triggerStop()
                return START_NOT_STICKY
            }
        }
        // ExoPlayer 自身已启用 handleAudioFocus，仅 mpv 路径由本服务申请音频焦点，避免两套焦点打架或切集重复泄漏
        if (activeBridge == null && focusRequest == null && legacyFocusListener == null) {
            requestFocus()
        }
        syncLocksLocked()
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        if (instance === this) instance = null
        artworkJob?.cancel()
        artworkJob = null
        curArtBitmap = null
        lastMetaArtBitmap = null
        lastNotiArtBitmap = null
        if (noisyRegistered) {
            runCatching { unregisterReceiver(noisyReceiver) }
            noisyRegistered = false
        }
        releaseLocks()
        abandonFocus()
        session.isActive = false
        session.release()
        scope.cancel()
        super.onDestroy()
    }

    /**
     * mpv 音频焦点(U1.23)：来电/微信语音短暂打断后自动暂停并在焦点恢复时续播；
     * 永久丢失焦点直接暂停，不改写用户保存的播放音量。
     */
    private fun requestFocus() {
        val am = getSystemService(Context.AUDIO_SERVICE) as AudioManager
        val listener = AudioManager.OnAudioFocusChangeListener { change ->
            when (change) {
                AudioManager.AUDIOFOCUS_LOSS -> {
                    resumeOnGain = false
                    send("player.setPause", "paused" to true)
                }
                AudioManager.AUDIOFOCUS_LOSS_TRANSIENT,
                AudioManager.AUDIOFOCUS_LOSS_TRANSIENT_CAN_DUCK -> {
                    if (!lastPaused) {
                        resumeOnGain = true
                        send("player.setPause", "paused" to true)
                    }
                }
                AudioManager.AUDIOFOCUS_GAIN -> {
                    if (resumeOnGain) {
                        resumeOnGain = false
                        send("player.setPause", "paused" to false)
                    }
                }
            }
        }
        legacyFocusListener = listener
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            val req = AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN)
                .setAudioAttributes(
                    AudioAttributes.Builder()
                        .setUsage(AudioAttributes.USAGE_MEDIA)
                        .setContentType(AudioAttributes.CONTENT_TYPE_MOVIE)
                        .build()
                )
                .setOnAudioFocusChangeListener(listener)
                .build()
            focusRequest = req
            am.requestAudioFocus(req)
        } else {
            @Suppress("DEPRECATION")
            am.requestAudioFocus(listener, AudioManager.STREAM_MUSIC, AudioManager.AUDIOFOCUS_GAIN)
        }
    }

    private fun abandonFocus() {
        val am = getSystemService(Context.AUDIO_SERVICE) as AudioManager
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            focusRequest?.let { am.abandonAudioFocusRequest(it) }
            focusRequest = null
        } else {
            @Suppress("DEPRECATION")
            legacyFocusListener?.let { am.abandonAudioFocus(it) }
        }
        legacyFocusListener = null
    }

    /** 熄屏后台播放期间保住 CPU 与 Wi-Fi 网络流。**屏幕常亮是 Activity 的事**(FLAG_KEEP_SCREEN_ON),不在这。 */
    private fun acquireLocks() {
        if (wakeLock?.isHeld != true) {
            runCatching {
                val pm = getSystemService(Context.POWER_SERVICE) as PowerManager
                wakeLock = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "LinPlayer::playback").apply {
                    setReferenceCounted(false)
                    acquire(4 * 60 * 60 * 1000L)
                }
            }
        }
        if (wifiLock?.isHeld != true) {
            runCatching {
                val wm = applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager
                val mode = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                    WifiManager.WIFI_MODE_FULL_LOW_LATENCY
                } else {
                    @Suppress("DEPRECATION")
                    WifiManager.WIFI_MODE_FULL_HIGH_PERF
                }
                wifiLock = wm?.createWifiLock(mode, "LinPlayer::wifi")?.apply {
                    setReferenceCounted(false)
                    acquire()
                }
            }
        }
    }

    private fun releaseLocks() {
        runCatching { wakeLock?.takeIf { it.isHeld }?.release() }
        wakeLock = null
        runCatching { wifiLock?.takeIf { it.isHeld }?.release() }
        wifiLock = null
    }

    private fun send(cmd: String, vararg pairs: Pair<String, Any>) {
        scope.launch {
            runCatching {
                core.callJson(cmd, JsonObject(pairs.associate { (k, v) ->
                    k to when (v) {
                        is Number -> kotlinx.serialization.json.JsonPrimitive(v)
                        is Boolean -> kotlinx.serialization.json.JsonPrimitive(v)
                        else -> kotlinx.serialization.json.JsonPrimitive(v.toString())
                    }
                }))
            }
        }
    }

    private fun actionIntent(action: String, reqCode: Int): PendingIntent {
        val intent = Intent(this, PlaybackService::class.java).setAction(action)
        return PendingIntent.getService(
            this, reqCode, intent,
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
    }

    private fun notify(title: String, paused: Boolean) =
        runCatching {
            (getSystemService(NOTIFICATION_SERVICE) as NotificationManager)
                .notify(NOTI_ID, buildNotification(title, paused))
        }

    private fun buildNotification(title: String, paused: Boolean): Notification {
        val launchIntent = (packageManager.getLaunchIntentForPackage(packageName)
            ?: Intent(this, MainActivity::class.java)).apply {
            addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP)
        }
        val open = PendingIntent.getActivity(
            this, 0, launchIntent,
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val b = NotificationCompat.Builder(this, CHANNEL)
            .setContentTitle(title.ifBlank { "LinPlayer" })
            .setContentText(if (paused) "已暂停" else "后台播放中")
            .setSmallIcon(if (paused) android.R.drawable.ic_media_pause else android.R.drawable.ic_media_play)
            .setContentIntent(open)
            .setOngoing(!paused)
            .setSilent(true)
            .setVisibility(NotificationCompat.VISIBILITY_PUBLIC)
        curArtBitmap?.let { b.setLargeIcon(it) }

        val compactIndices = mutableListOf<Int>()
        var idx = 0
        if (hasPrevEpisode) {
            b.addAction(android.R.drawable.ic_media_previous, "上一集", actionIntent(ACTION_PREV, 11))
            compactIndices.add(idx++)
        }
        b.addAction(
            if (paused) android.R.drawable.ic_media_play else android.R.drawable.ic_media_pause,
            if (paused) "播放" else "暂停",
            actionIntent(ACTION_TOGGLE, 12),
        )
        compactIndices.add(idx++)
        if (hasNextEpisode) {
            b.addAction(android.R.drawable.ic_media_next, "下一集", actionIntent(ACTION_NEXT, 13))
            compactIndices.add(idx++)
        }
        b.addAction(android.R.drawable.ic_menu_close_clear_cancel, "关闭", actionIntent(ACTION_STOP, 14))
        if (compactIndices.size < 3) {
            compactIndices.add(idx)
        }

        b.setStyle(
            androidx.media.app.NotificationCompat.MediaStyle()
                .setMediaSession(session.sessionToken)
                .setShowActionsInCompactView(*compactIndices.take(3).toIntArray())
        )
        return b.build()
    }

    private fun createChannel() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return
        val ch = NotificationChannel(CHANNEL, "播放控制", NotificationManager.IMPORTANCE_LOW)
        ch.setShowBadge(false)
        (getSystemService(NOTIFICATION_SERVICE) as NotificationManager).createNotificationChannel(ch)
    }

    companion object {
        private const val CHANNEL = "playback"
        private const val NOTI_ID = 1001
        private const val ARTWORK_MAX_PX = 448
        private const val ACTION_PREV = "xyz.linplayer.action.PREV"
        private const val ACTION_TOGGLE = "xyz.linplayer.action.TOGGLE"
        private const val ACTION_NEXT = "xyz.linplayer.action.NEXT"
        private const val ACTION_STOP = "xyz.linplayer.action.STOP"

        @Volatile private var instance: PlaybackService? = null
        @Volatile var activeBridge: ControlBridge? = null
        @Volatile private var inBackground: Boolean = false
        @Volatile private var backgroundPlayEnabled: Boolean = true
        @Volatile private var lastExtTitle: String = ""
        @Volatile private var lastExtPaused: Boolean = false
        @Volatile private var lastExtDurMs: Long = -1L
        @Volatile private var lastExtPosMs: Long = -1L
        @Volatile private var lastExtDispatchMs: Long = 0L
        @Volatile private var mpvTitleOverride: String = ""
        @Volatile private var pendingArtKey: String = ""
        @Volatile private var pendingArtUrls: List<String> = emptyList()
        @Volatile private var hasPrevEpisode: Boolean = false
        @Volatile private var hasNextEpisode: Boolean = false
        @Volatile private var episodePrev: (() -> Unit)? = null
        @Volatile private var episodeNext: (() -> Unit)? = null
        @Volatile private var onStopCallback: (() -> Unit)? = null

        fun setForegroundState(inBg: Boolean, bgPlay: Boolean) {
            if (inBackground == inBg && backgroundPlayEnabled == bgPlay) return
            inBackground = inBg
            backgroundPlayEnabled = bgPlay
            instance?.let { svc ->
                svc.scope.launch { svc.syncLocksLocked() }
            }
        }

        fun updateExternalState(title: String, paused: Boolean, posMs: Long, durationMs: Long = 0L) {
            val nowMs = SystemClock.elapsedRealtime()
            val changed = title != lastExtTitle || paused != lastExtPaused || durationMs != lastExtDurMs
            if (paused && !changed && posMs == lastExtPosMs) return
            if (!changed && nowMs - lastExtDispatchMs < 1000L) return
            lastExtTitle = title
            lastExtPaused = paused
            lastExtDurMs = durationMs
            lastExtPosMs = posMs
            lastExtDispatchMs = nowMs
            instance?.let { svc ->
                svc.scope.launch { svc.updateSessionAndNoti(title, paused, posMs, durationMs) }
            }
        }

        fun updateMpvMeta(title: String, durationMs: Long) {
            mpvTitleOverride = title
            instance?.let { svc ->
                svc.scope.launch {
                    svc.updateSessionAndNoti(
                        title.ifBlank { svc.curTitle },
                        svc.lastPaused,
                        svc.curPosMs,
                        durationMs,
                    )
                }
            }
        }

        fun updateArtwork(key: String, urls: List<String>) {
            val cleaned = urls.filter { it.isNotBlank() }.distinct()
            if (key == pendingArtKey && cleaned == pendingArtUrls) return
            pendingArtKey = key
            pendingArtUrls = cleaned
            instance?.let { svc ->
                svc.scope.launch { svc.loadArtwork(key, cleaned) }
            }
        }

        fun setEpisodeNav(
            hasPrev: Boolean,
            hasNext: Boolean,
            onPrev: (() -> Unit)?,
            onNext: (() -> Unit)?,
            onStop: (() -> Unit)? = null,
        ) {
            hasPrevEpisode = hasPrev
            hasNextEpisode = hasNext
            episodePrev = onPrev
            episodeNext = onNext
            onStopCallback = onStop
            instance?.let { svc ->
                svc.scope.launch {
                    svc.updateSessionAndNoti(svc.curTitle, svc.lastPaused, svc.curPosMs, svc.curDurationMs, forceNotify = true)
                }
            }
        }

        fun start(ctx: Context) {
            val intent = Intent(ctx, PlaybackService::class.java)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
                ctx.startForegroundService(intent)
            } else {
                ctx.startService(intent)
            }
        }

        fun stop(ctx: Context) {
            activeBridge = null
            inBackground = false
            lastExtTitle = ""
            lastExtDurMs = -1L
            lastExtPosMs = -1L
            lastExtDispatchMs = 0L
            mpvTitleOverride = ""
            pendingArtKey = ""
            pendingArtUrls = emptyList()
            hasPrevEpisode = false
            hasNextEpisode = false
            episodePrev = null
            episodeNext = null
            onStopCallback = null
            ctx.stopService(Intent(ctx, PlaybackService::class.java))
        }
    }
}
