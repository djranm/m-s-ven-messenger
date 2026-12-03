package org.msven.msv

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import io.flutter.plugin.common.MethodChannel
import java.util.concurrent.ConcurrentHashMap

/**
 * Shared coordinator between UnifiedPush broadcast receivers and Flutter's org.msven.msv/push channel.
 */
object UnifiedPushBridge {
    private var channel: MethodChannel? = null
    private val tokenToApp = ConcurrentHashMap<String, String>()

    fun attachChannel(ch: MethodChannel) {
        channel = ch
    }

    fun onDistributorRegister(appPkg: String, token: String) {
        tokenToApp[token] = appPkg
        channel?.invokeMethod("upRegisterApp", mapOf("appId" to appPkg, "token" to token))
    }

    fun onDistributorUnregister(token: String) {
        tokenToApp.remove(token)
        channel?.invokeMethod("upUnregisterApp", mapOf("token" to token))
    }

    fun sendNewEndpoint(context: Context, token: String, endpoint: String) {
        val appPkg = tokenToApp[token] ?: return
        val i = Intent("org.unifiedpush.android.connector.NEW_ENDPOINT").apply {
            setPackage(appPkg)
            putExtra("token", token)
            putExtra("endpoint", endpoint)
        }
        context.sendBroadcast(i)
    }

    fun forwardMessageToApp(context: Context, token: String, payload: ByteArray) {
        val appPkg = tokenToApp[token] ?: return
        val i = Intent("org.unifiedpush.android.connector.MESSAGE").apply {
            setPackage(appPkg)
            putExtra("token", token)
            putExtra("bytesMessage", payload)
        }
        context.sendBroadcast(i)
    }

    fun onExternalEndpoint(endpoint: String) {
        channel?.invokeMethod("externalEndpoint", mapOf("endpoint" to endpoint))
    }

    fun onExternalWake() {
        channel?.invokeMethod("externalWake", null)
    }
}

/**
 * Built-in UnifiedPush distributor receiver (F219): lets other Android apps choose msv
 * as their push distributor over the single msv socket.
 */
class UnifiedPushDistributorReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val token = intent.getStringExtra("token") ?: return
        when (intent.action) {
            "org.unifiedpush.android.distributor.REGISTER" -> {
                val app = intent.getStringExtra("application") ?: return
                UnifiedPushBridge.onDistributorRegister(app, token)
            }
            "org.unifiedpush.android.distributor.UNREGISTER" -> {
                UnifiedPushBridge.onDistributorUnregister(token)
            }
        }
    }
}

/**
 * External UnifiedPush connector receiver (F219, F227): receives endpoint updates and
 * wakes from an external distributor (e.g. ntfy) when the user opts into external push.
 */
class ExternalUnifiedPushReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        when (intent.action) {
            "org.unifiedpush.android.connector.NEW_ENDPOINT" -> {
                val endpoint = intent.getStringExtra("endpoint") ?: return
                UnifiedPushBridge.onExternalEndpoint(endpoint)
            }
            "org.unifiedpush.android.connector.MESSAGE" -> {
                UnifiedPushBridge.onExternalWake()
            }
        }
    }
}
