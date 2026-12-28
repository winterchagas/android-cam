package com.androidcam.app

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Binder
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.PowerManager
import androidx.core.app.NotificationCompat
import androidx.lifecycle.LifecycleService

class StreamService : LifecycleService() {
    inner class LocalBinder : Binder() {
        fun service(): StreamService = this@StreamService
    }

    private val binder = LocalBinder()
    lateinit var streamer: CameraStreamer
        private set
    private var started = false
    private var wakeLock: PowerManager.WakeLock? = null
    private val mainHandler = Handler(Looper.getMainLooper())
    private val refreshNet = object : Runnable {
        override fun run() {
            // Skip periodic interface enumeration while actively streaming to a PC
            if (StreamStore.state.value.clients == 0) {
                StreamStore.refreshNetwork()
            }
            mainHandler.postDelayed(this, 5000)
        }
    }

    override fun onCreate() {
        super.onCreate()
        createChannel()
        streamer = CameraStreamer(this)
    }

    override fun onBind(intent: Intent): IBinder {
        super.onBind(intent)
        return binder
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        super.onStartCommand(intent, flags, startId)
        if (Build.VERSION.SDK_INT >= 34) {
            startForeground(
                NOTIF_ID,
                notification(),
                ServiceInfo.FOREGROUND_SERVICE_TYPE_CAMERA,
            )
        } else {
            startForeground(NOTIF_ID, notification())
        }
        acquireWakeLock()
        if (!started) {
            started = true
            StreamStore.refreshNetwork()
            streamer.startServers()
            streamer.startCamera()
            StreamStore.update { it.copy(streaming = true, error = null) }
            mainHandler.removeCallbacks(refreshNet)
            mainHandler.postDelayed(refreshNet, 5000)
        }
        return START_NOT_STICKY
    }

    fun requestStop() {
        started = false
        mainHandler.removeCallbacks(refreshNet)
        if (::streamer.isInitialized) {
            streamer.detachPreview(waitForRelease = false)
            streamer.shutdown()
        }
        releaseWakeLock()
        StreamStore.update {
            it.copy(streaming = false, clients = 0, frameSize = "—", measuredFps = 0f, bitrateKbps = 0)
        }
        stopForeground(Service.STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    override fun onDestroy() {
        started = false
        mainHandler.removeCallbacks(refreshNet)
        if (::streamer.isInitialized) {
            streamer.shutdown()
        }
        releaseWakeLock()
        StreamStore.update {
            it.copy(streaming = false, clients = 0, frameSize = "—", measuredFps = 0f, bitrateKbps = 0)
        }
        super.onDestroy()
    }

    private fun acquireWakeLock() {
        if (wakeLock?.isHeld == true) return
        val pm = getSystemService(POWER_SERVICE) as PowerManager
        wakeLock = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "androidcam:stream").also {
            it.acquire(8 * 60 * 60 * 1000L)
        }
    }

    private fun releaseWakeLock() {
        try {
            if (wakeLock?.isHeld == true) wakeLock?.release()
        } catch (_: Exception) {
        }
        wakeLock = null
    }

    private fun createChannel() {
        val mgr = getSystemService(NotificationManager::class.java)
        val channel = NotificationChannel(
            CHANNEL_ID,
            getString(R.string.channel_name),
            NotificationManager.IMPORTANCE_LOW,
        )
        channel.description = getString(R.string.channel_desc)
        mgr.createNotificationChannel(channel)
    }

    private fun notification(): Notification {
        val open = PendingIntent.getActivity(
            this,
            0,
            Intent(this, MainActivity::class.java),
            PendingIntent.FLAG_IMMUTABLE,
        )
        return NotificationCompat.Builder(this, CHANNEL_ID)
            .setContentTitle(getString(R.string.notification_title))
            .setContentText(getString(R.string.notification_text))
            .setSmallIcon(R.drawable.ic_notification)
            .setContentIntent(open)
            .setOngoing(true)
            .build()
    }

    companion object {
        const val CHANNEL_ID = "androidcam_stream"
        const val NOTIF_ID = 47
    }
}
