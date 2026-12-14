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
import android.media.AudioAttributes
import android.media.AudioFocusRequest
import android.media.AudioManager
import android.os.Build
import android.os.IBinder
import android.os.PowerManager
import android.support.v4.media.session.MediaSessionCompat
import android.support.v4.media.session.PlaybackStateCompat
import androidx.core.app.NotificationCompat
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonObject
import xyz.linplayer.app.MainActivity
import xyz.linplayer.app.core.CoreClient
import xyz.linplayer.app.data.bool
import xyz.linplayer.app.data.dbl
import xyz.linplayer.app.data.str

/**
 * 前台服务 + MediaSession + 音频焦点(U1.21 / U1.22 / U1.23)。
 *
 * ★ **播放器不在 Java 侧** —— 解码渲染全在核心层的 libmpv 里。所以:
 *   · 不用 `media3-exoplayer`,也不实现 `androidx.media3.common.Player`;
 *   · 用平台的 `MediaSessionCompat` + `MediaStyle` 通知,控制指令一律转成
 *     `player.*` 命令发给核心层。
 *   接一个 `SimpleBasePlayer` 适配器只是为了让 media3 的通知帮我们画一遍,
 *   代价是要把 mpv 的状态映射成 Player 的 20 多个方法 —— 那是一层纯翻译的债。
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
    private var lastPaused: Boolean = false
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
                override fun onStop() {
                    activeBridge?.onStop() ?: send("player.stopPlayback")
                }
            })
            isActive = true
        }

        // mpv 播放状态跟着核心层的 player.status 走；ExoPlayer 由 PlayerPage 经 updateExternalState 同步
        scope.launch {
            core.events.collect { ev ->
                if (ev.name != "player.status" || activeBridge != null) return@collect
                val o = ev.data as? JsonObject
                val paused = o.bool("paused")
                val pos = ((o.dbl("position") ?: 0.0) * 1000).toLong()
                updateSessionAndNoti(o.str("title") ?: "LinPlayer", paused, pos)
            }
        }
    }

    private fun updateSessionAndNoti(title: String, paused: Boolean, posMs: Long) {
        lastPaused = paused
        session.setPlaybackState(
            PlaybackStateCompat.Builder()
                .setActions(
                    PlaybackStateCompat.ACTION_PLAY or PlaybackStateCompat.ACTION_PAUSE or
                        PlaybackStateCompat.ACTION_SEEK_TO or PlaybackStateCompat.ACTION_STOP
                )
                .setState(
                    if (paused) PlaybackStateCompat.STATE_PAUSED else PlaybackStateCompat.STATE_PLAYING,
                    posMs, if (paused) 0f else 1f,
                ).build()
        )
        notify(title, paused)
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        // ★ 5 秒内必须调,否则 ANR。放在第一行,别排在任何 IO 后面
        startForeground(NOTI_ID, buildNotification("LinPlayer", false))
        // ExoPlayer 自身已启用 handleAudioFocus，仅 mpv 路径由本服务申请音频焦点，避免两套焦点打架或切集重复泄漏
        if (activeBridge == null && focusRequest == null && legacyFocusListener == null) {
            requestFocus()
        }
        if (wakeLock?.isHeld != true) {
            acquireWake()
        }
        return START_NOT_STICKY
    }

    override fun onDestroy() {
        if (instance === this) instance = null
        if (noisyRegistered) {
            runCatching { unregisterReceiver(noisyReceiver) }
            noisyRegistered = false
        }
        releaseWake()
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

    /** 后台播放期间保住 CPU。**屏幕常亮是 Activity 的事**(FLAG_KEEP_SCREEN_ON),不在这。 */
    private fun acquireWake() {
        val pm = getSystemService(Context.POWER_SERVICE) as PowerManager
        wakeLock = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "LinPlayer::playback").apply {
            setReferenceCounted(false)
            acquire(4 * 60 * 60 * 1000L)
        }
    }

    private fun releaseWake() {
        wakeLock?.takeIf { it.isHeld }?.release()
        wakeLock = null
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

    private fun notify(title: String, paused: Boolean) =
        (getSystemService(NOTIFICATION_SERVICE) as NotificationManager)
            .notify(NOTI_ID, buildNotification(title, paused))

    private fun buildNotification(title: String, paused: Boolean): Notification {
        val open = PendingIntent.getActivity(
            this, 0, Intent(this, MainActivity::class.java),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        return NotificationCompat.Builder(this, CHANNEL)
            .setContentTitle(title)
            .setContentText(if (paused) "已暂停" else "正在播放")
            .setSmallIcon(android.R.drawable.ic_media_play)
            .setContentIntent(open)
            .setOngoing(!paused)
            .setStyle(androidx.media.app.NotificationCompat.MediaStyle()
                .setMediaSession(session.sessionToken))
            .build()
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
        @Volatile private var instance: PlaybackService? = null
        @Volatile var activeBridge: ControlBridge? = null

        fun updateExternalState(title: String, paused: Boolean, posMs: Long) {
            instance?.let { svc ->
                svc.scope.launch { svc.updateSessionAndNoti(title, paused, posMs) }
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
            ctx.stopService(Intent(ctx, PlaybackService::class.java))
        }
    }
}
