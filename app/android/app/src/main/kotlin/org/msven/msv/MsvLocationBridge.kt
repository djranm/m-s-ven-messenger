package org.msven.msv

import android.Manifest
import android.annotation.SuppressLint
import android.content.Context
import android.content.pm.PackageManager
import android.location.Location
import android.location.LocationListener
import android.location.LocationManager
import android.location.LocationRequest
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import io.flutter.plugin.common.BinaryMessenger
import io.flutter.plugin.common.MethodChannel

/** Activity-owned permission requests and foreground-only, one-shot fixes. */
internal class MsvLocationBridge(private val activity: MainActivity, messenger: BinaryMessenger) {
    private val channel = MethodChannel(messenger, "org.msven.msv/location")
    private val handler = Handler(Looper.getMainLooper())
    private var point: MsvLocationUpdates? = null
    private var pointResult: MethodChannel.Result? = null
    private var permission: MethodChannel.Result? = null
    private var liveSession: String? = null
    private val pointTimeout = Runnable { finishPoint(error = "timeout") }

    init {
        channel.setMethodCallHandler { call, result ->
            when (call.method) {
                "requestPermission" -> request(result, false)
                "requestNotifications" -> request(result, true)
                "getPoint" -> getPoint(result)
                "cancelPoint" -> {
                    finishPoint(error = "canceled")
                    result.success(null)
                }
                "startLive" -> {
                    val session = call.argument<String>("sessionId")
                    val expiresAt = call.argument<Number>("expiresAt")?.toLong()
                    if (session == null || expiresAt == null) {
                        result.error("invalid-session", null, null)
                    } else {
                        val error = MsvLocationService.start(activity, session, expiresAt) { event, data ->
                            if (liveSession == session) {
                                if (event == "ended") liveSession = null
                                channel.invokeMethod(event, data + ("sessionId" to session))
                            }
                        }
                        if (error == null) {
                            liveSession = session
                            result.success(null)
                        } else {
                            result.error(error, null, null)
                        }
                    }
                }
                "stopLive" -> {
                    val session = call.argument<String>("sessionId")
                    if (session != null && session == liveSession) {
                        liveSession = null
                        MsvLocationService.stop(session)
                    }
                    result.success(null)
                }
                else -> result.notImplemented()
            }
        }
    }

    private fun request(result: MethodChannel.Result, notifications: Boolean) {
        val permissions = if (notifications) arrayOf(Manifest.permission.POST_NOTIFICATIONS)
            else arrayOf(Manifest.permission.ACCESS_FINE_LOCATION, Manifest.permission.ACCESS_COARSE_LOCATION)
        if (permissions.any { granted(activity, it) }) {
            result.success(true)
            return
        }
        if (permission != null) {
            result.error("busy", null, null)
            return
        }
        permission = result
        val code = if (notifications) NOTIFICATION_PERMISSION else LOCATION_PERMISSION
        try {
            ActivityCompat.requestPermissions(activity, permissions, code)
        } catch (_: IllegalStateException) {
            permission = null
            result.error("not-foreground", null, null)
        }
    }

    fun onPermissionResult(requestCode: Int) {
        val allowed = when (requestCode) {
            LOCATION_PERMISSION -> canLocate(activity)
            NOTIFICATION_PERMISSION -> granted(activity, Manifest.permission.POST_NOTIFICATIONS)
            else -> return
        }
        val result = permission
        permission = null
        result?.success(allowed)
    }

    private fun getPoint(result: MethodChannel.Result) {
        if (pointResult != null) {
            result.error("busy", null, null)
            return
        }
        pointResult = result
        point = MsvLocationUpdates(activity) { finishPoint(location = it) }
        val error = point?.start(intervalMs = 1_000L, durationMs = 30_000L)
        if (error != null) finishPoint(error = error)
        else handler.postDelayed(pointTimeout, 30_000L)
    }

    private fun finishPoint(location: Location? = null, error: String? = null) {
        val result = pointResult ?: return
        pointResult = null
        handler.removeCallbacks(pointTimeout)
        point?.stop()
        point = null
        if (location != null) result.success(coordinates(location))
        else result.error(error ?: "unavailable", null, null)
    }

    fun onStop() = finishPoint(error = "canceled")

    fun close() {
        onStop()
        permission?.success(false)
        permission = null
        val session = liveSession
        liveSession = null
        if (session != null) MsvLocationService.stop(session)
        channel.setMethodCallHandler(null)
    }

    private companion object {
        const val LOCATION_PERMISSION = 4102
        const val NOTIFICATION_PERMISSION = 4103
    }
}

internal fun granted(context: Context, permission: String): Boolean =
    ContextCompat.checkSelfPermission(context, permission) == PackageManager.PERMISSION_GRANTED

internal fun canLocate(context: Context): Boolean =
    granted(context, Manifest.permission.ACCESS_COARSE_LOCATION) ||
        granted(context, Manifest.permission.ACCESS_FINE_LOCATION)

internal fun coordinates(location: Location): Map<String, Double> =
    mapOf("latitude" to location.latitude, "longitude" to location.longitude)

/** Android's own providers apply the user's approximate/precise permission. */
internal class MsvLocationUpdates(context: Context, private val onFix: (Location) -> Unit) {
    private val manager = context.getSystemService(LocationManager::class.java)
    private val context = context.applicationContext
    private val listener = LocationListener { fix ->
        val age = SystemClock.elapsedRealtime() - fix.elapsedRealtimeMillis
        if (age in 0L..30_000L && fix.latitude in -90.0..90.0 && fix.longitude in -180.0..180.0) onFix(fix)
    }

    fun availability(): String? = when {
        !canLocate(context) -> "permission-denied"
        manager?.isLocationEnabled != true -> "location-disabled"
        else -> null
    }

    @SuppressLint("MissingPermission") // Checked above; revocation can race the request.
    fun start(intervalMs: Long, durationMs: Long): String? {
        availability()?.let { return it }
        val locations = manager ?: return "unavailable"
        val providers = mutableListOf(LocationManager.FUSED_PROVIDER, LocationManager.NETWORK_PROVIDER)
        if (granted(context, Manifest.permission.ACCESS_FINE_LOCATION)) providers.add(LocationManager.GPS_PROVIDER)
        val request = LocationRequest.Builder(intervalMs)
            .setMinUpdateIntervalMillis(intervalMs)
            .setDurationMillis(durationMs.coerceAtLeast(1L))
            .build()
        var registered = false
        for (provider in providers) {
            try {
                if (!locations.isProviderEnabled(provider)) continue
                locations.requestLocationUpdates(provider, request, context.mainExecutor, listener)
                registered = true
            } catch (_: IllegalArgumentException) {
                // Not all devices have every provider.
            } catch (_: SecurityException) {
                // Try another provider; a coarse grant does not allow GPS.
            }
        }
        return if (registered) null else availability() ?: "unavailable"
    }

    fun stop() {
        manager?.removeUpdates(listener)
    }
}
