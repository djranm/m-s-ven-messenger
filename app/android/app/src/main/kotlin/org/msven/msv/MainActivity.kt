package org.msven.msv

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Bundle
import android.provider.OpenableColumns
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import io.flutter.embedding.android.FlutterActivity
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.MethodChannel
import java.io.File

class MainActivity : FlutterActivity() {
    private var shareChannel: MethodChannel? = null
    private var pushChannel: MethodChannel? = null
    private var pendingShare: Map<String, Any?>? = null
    private var pendingPermissionResult: MethodChannel.Result? = null
    private var locationBridge: MsvLocationBridge? = null

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        handleShareIntent(intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        handleShareIntent(intent)
    }

    override fun configureFlutterEngine(flutterEngine: FlutterEngine) {
        super.configureFlutterEngine(flutterEngine)
        val messenger = flutterEngine.dartExecutor.binaryMessenger
        locationBridge = MsvLocationBridge(this, messenger)

        shareChannel = MethodChannel(messenger, "org.msven.msv/share").apply {
            setMethodCallHandler { call, result ->
                when (call.method) {
                    "takePendingShare" -> {
                        result.success(pendingShare)
                        pendingShare = null
                    }
                    else -> result.notImplemented()
                }
            }
        }

        MethodChannel(messenger, "org.msven.msv/permissions").setMethodCallHandler { call, result ->
            if (call.method == "request") {
                val name = call.argument<String>("permission")
                val androidPerm = when (name) {
                    "camera" -> Manifest.permission.CAMERA
                    "microphone" -> Manifest.permission.RECORD_AUDIO
                    "notifications" -> Manifest.permission.POST_NOTIFICATIONS
                    else -> null
                }
                if (androidPerm == null) {
                    result.success(false)
                } else if (ContextCompat.checkSelfPermission(this, androidPerm) == PackageManager.PERMISSION_GRANTED) {
                    result.success(true)
                } else {
                    pendingPermissionResult = result
                    ActivityCompat.requestPermissions(this, arrayOf(androidPerm), 4101)
                }
            } else {
                result.notImplemented()
            }
        }

        MethodChannel(messenger, "org.msven.msv/storage").setMethodCallHandler { call, result ->
            when (call.method) {
                "noBackupDirectory" -> result.success(noBackupFilesDir.absolutePath)
                else -> result.notImplemented()
            }
        }

        pushChannel = MethodChannel(messenger, "org.msven.msv/push").apply {
            setMethodCallHandler { call, result ->
                when (call.method) {
                    "startBuiltInService" -> {
                        MsvPushService.start(applicationContext)
                        result.success(null)
                    }
                    "stopBuiltInService" -> {
                        MsvPushService.stop(applicationContext)
                        result.success(null)
                    }
                    "listDistributors" -> {
                        val intent = Intent("org.unifiedpush.android.distributor.REGISTER")
                        val resolved = packageManager.queryBroadcastReceivers(intent, 0)
                        val pkgs = resolved.map { it.activityInfo.packageName }.distinct()
                        result.success(pkgs)
                    }
                    "registerExternalDistributor" -> {
                        val pkg = call.argument<String>("package") ?: ""
                        val token = call.argument<String>("token") ?: "msv-main"
                        val i = Intent("org.unifiedpush.android.distributor.REGISTER").apply {
                            setPackage(pkg)
                            putExtra("application", packageName)
                            putExtra("token", token)
                        }
                        sendBroadcast(i)
                        result.success(null)
                    }
                    "deliverUpMessage" -> {
                        val token = call.argument<String>("token") ?: ""
                        val payload = call.argument<ByteArray>("payload") ?: ByteArray(0)
                        UnifiedPushBridge.forwardMessageToApp(applicationContext, token, payload)
                        result.success(null)
                    }
                    "announceUpEndpoint" -> {
                        val token = call.argument<String>("token") ?: ""
                        val endpoint = call.argument<String>("endpoint") ?: ""
                        UnifiedPushBridge.sendNewEndpoint(applicationContext, token, endpoint)
                        result.success(null)
                    }
                    else -> result.notImplemented()
                }
            }
        }
        UnifiedPushBridge.attachChannel(pushChannel!!)
    }

    override fun onStop() {
        locationBridge?.onStop()
        super.onStop()
    }

    override fun cleanUpFlutterEngine(flutterEngine: FlutterEngine) {
        locationBridge?.close()
        locationBridge = null
        super.cleanUpFlutterEngine(flutterEngine)
    }

    override fun onRequestPermissionsResult(
        requestCode: Int,
        permissions: Array<out String>,
        grantResults: IntArray
    ) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        locationBridge?.onPermissionResult(requestCode)
        if (requestCode == 4101) {
            val granted = grantResults.isNotEmpty() && grantResults[0] == PackageManager.PERMISSION_GRANTED
            pendingPermissionResult?.success(granted)
            pendingPermissionResult = null
        }
    }

    private fun handleShareIntent(intent: Intent?) {
        val action = intent?.action ?: return
        if (action != Intent.ACTION_SEND && action != Intent.ACTION_SEND_MULTIPLE) return
        val mime = intent.type ?: "*/*"
        val text = intent.getStringExtra(Intent.EXTRA_TEXT)
        val files = mutableListOf<Map<String, String>>()

        fun copyUri(uri: Uri) {
            val name = queryDisplayName(uri) ?: "shared_file"
            val dir = File(cacheDir, "shared_in").apply { mkdirs() }
            val safe = name.replace(Regex("[^A-Za-z0-9._-]"), "_")
            val dest = File(dir, "${System.currentTimeMillis()}_$safe")
            contentResolver.openInputStream(uri)?.use { input ->
                dest.outputStream().use { output -> input.copyTo(output) }
            }
            val resolvedMime = contentResolver.getType(uri) ?: mime
            files.add(mapOf("path" to dest.absolutePath, "name" to name, "mime" to resolvedMime))
        }

        if (action == Intent.ACTION_SEND) {
            @Suppress("DEPRECATION")
            val uri = intent.getParcelableExtra<Uri>(Intent.EXTRA_STREAM)
            if (uri != null) copyUri(uri)
        } else {
            @Suppress("DEPRECATION")
            val uris = intent.getParcelableArrayListExtra<Uri>(Intent.EXTRA_STREAM)
            uris?.forEach { copyUri(it) }
        }

        if (text == null && files.isEmpty()) return
        val payload = mapOf("text" to text, "files" to files)
        if (shareChannel != null) {
            shareChannel?.invokeMethod("onShare", payload)
        } else {
            pendingShare = payload
        }
    }

    private fun queryDisplayName(uri: Uri): String? {
        contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
            if (c.moveToFirst()) return c.getString(0)
        }
        return uri.lastPathSegment
    }
}
