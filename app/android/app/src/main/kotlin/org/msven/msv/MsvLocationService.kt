package org.msven.msv

import android.Manifest
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.location.Location
import android.os.Handler
import android.os.Looper
import android.os.SystemClock

/** A location-only foreground service. It never persists a session or restarts one. */
class MsvLocationService : Service() {
    private val handler = Handler(Looper.getMainLooper())
    private var run: Run? = null
    private var updates: MsvLocationUpdates? = null
    private var lastFix: Long? = null
    private val check = Runnable { checkRun() }

    override fun onBind(intent: Intent?) = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == STOP) {
            if (run?.sessionId == intent.getStringExtra(SESSION)) finish("stopped")
            else if (run == null && current == null) stopSelf(startId)
            return START_NOT_STICKY
        }
        val requested = current
        try {
            // Even a start canceled in flight must satisfy startForegroundService's deadline.
            startForeground(
                NOTIFICATION_ID,
                notification(requested),
                ServiceInfo.FOREGROUND_SERVICE_TYPE_LOCATION,
            )
        } catch (_: RuntimeException) {
            if (current === requested) current = null
            requested?.emit("ended", mapOf("reason" to "unavailable"))
            stopSelf(startId)
            return START_NOT_STICKY
        }
        if (requested == null) {
            stopSelf(startId)
            return START_NOT_STICKY
        }
        if (requested === run) return START_NOT_STICKY
        instance = this
        updates?.stop()
        run = requested
        lastFix = null
        val source = MsvLocationUpdates(this, ::deliverFix)
        updates = source
        val error = status(requested) ?: source.start(UPDATE_INTERVAL, requested.remaining())
        if (error != null) finish(error) else checkRun()
        return START_NOT_STICKY
    }

    private fun deliverFix(location: Location) {
        val active = run ?: return
        val error = status(active) ?: updates?.availability()
        if (error != null) {
            finish(error)
            return
        }
        val now = SystemClock.elapsedRealtime()
        if (lastFix?.let { now - it < UPDATE_INTERVAL } == true) return
        lastFix = now
        active.emit("fix", coordinates(location))
    }

    private fun checkRun() {
        val active = run ?: return
        val error = status(active) ?: updates?.availability()
        if (error != null) {
            finish(error)
            return
        }
        handler.removeCallbacks(check)
        handler.postDelayed(check, active.remaining().coerceIn(1L, 5_000L))
    }

    private fun status(active: Run): String? = when {
        current !== active -> "stopped"
        active.remaining() <= 0 -> "expired"
        !canShowNotification(this) -> "notifications-denied"
        lastFix == null && SystemClock.elapsedRealtime() - active.started >= 45_000L -> "timeout"
        else -> null
    }

    private fun finish(reason: String) {
        release(reason)
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    private fun release(reason: String) {
        if (instance === this) instance = null
        handler.removeCallbacks(check)
        updates?.stop()
        updates = null
        val active = run ?: return
        run = null
        if (current === active) current = null
        active.emit("ended", mapOf("reason" to reason))
    }

    override fun onDestroy() {
        release("stopped")
        super.onDestroy()
    }

    private fun notification(active: Run?): Notification {
        val open = PendingIntent.getActivity(
            this, 0, Intent(this, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val builder = Notification.Builder(this, CHANNEL_ID)
            .setSmallIcon(R.mipmap.ic_launcher)
            .setContentTitle("Live location is on")
            .setContentText("m-s-ven is sharing your location")
            .setContentIntent(open)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setVisibility(Notification.VISIBILITY_PRIVATE)
            .setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE)
        if (active != null) {
            val stop = PendingIntent.getService(
                this, NOTIFICATION_ID,
                Intent(this, MsvLocationService::class.java).setAction(STOP).putExtra(SESSION, active.sessionId),
                PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_CANCEL_CURRENT,
            )
            builder.addAction(Notification.Action.Builder(null, "Stop sharing", stop).build())
        }
        return builder.build()
    }

    private class Run(
        val sessionId: String,
        val expiresAt: Long,
        val started: Long,
        val deadline: Long,
        val emit: (String, Map<String, Any>) -> Unit,
    ) {
        fun remaining(): Long = minOf(deadline - SystemClock.elapsedRealtime(), expiresAt - System.currentTimeMillis())
    }

    internal companion object {
        private const val SESSION = "sessionId"
        private const val STOP = "org.msven.msv.STOP_LIVE_LOCATION"
        private const val CHANNEL_ID = "msv_live_location"
        private const val NOTIFICATION_ID = 4102
        private const val UPDATE_INTERVAL = 15_000L
        // The Activity bridge, lifecycle callbacks, and location listeners all run on the main thread.
        private var instance: MsvLocationService? = null
        private var current: Run? = null

        fun start(
            context: Context,
            sessionId: String,
            expiresAt: Long,
            emit: (String, Map<String, Any>) -> Unit,
        ): String? {
            if (current != null) return "busy"
            val error = MsvLocationUpdates(context) {}.availability()
            if (error != null) return error
            val duration = expiresAt - System.currentTimeMillis()
            if (duration !in 1L..3_600_000L) return "invalid-session"
            val notifications = context.getSystemService(NotificationManager::class.java) ?: return "unavailable"
            notifications.createNotificationChannel(
                NotificationChannel(CHANNEL_ID, "Live location", NotificationManager.IMPORTANCE_LOW).apply {
                    description = "Shows when m-s-ven is sharing your live location"
                    setShowBadge(false)
                },
            )
            if (!canShowNotification(context)) return "notifications-denied"
            val started = SystemClock.elapsedRealtime()
            current = Run(sessionId, expiresAt, started, started + duration, emit)
            return try {
                context.startForegroundService(Intent(context, MsvLocationService::class.java))
                null
            } catch (_: RuntimeException) {
                current = null
                "not-foreground"
            }
        }

        fun stop(sessionId: String) {
            if (current?.sessionId != sessionId) return
            val service = instance
            if (service?.run?.sessionId == sessionId) service.finish("stopped")
            else current = null // The start command has not reached the service yet.
        }

        private fun canShowNotification(context: Context): Boolean {
            val manager = context.getSystemService(NotificationManager::class.java) ?: return false
            val channel = manager.getNotificationChannel(CHANNEL_ID) ?: return false
            return granted(context, Manifest.permission.POST_NOTIFICATIONS) &&
                manager.areNotificationsEnabled() && channel.importance != NotificationManager.IMPORTANCE_NONE
        }
    }
}
