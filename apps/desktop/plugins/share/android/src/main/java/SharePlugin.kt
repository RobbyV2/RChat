package io.github.robbyv2.rchat.share

import android.app.Activity
import android.content.Intent
import android.media.projection.MediaProjectionManager
import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.provider.OpenableColumns
import android.util.Base64
import android.webkit.WebView
import org.json.JSONArray
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import androidx.activity.result.ActivityResult
import androidx.core.content.ContextCompat
import androidx.webkit.ProxyConfig
import androidx.webkit.ProxyController
import androidx.webkit.WebViewFeature
import app.tauri.annotation.ActivityCallback
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Channel
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin

@InvokeArg
class ShareArgs {
  lateinit var text: String
  var title: String? = null
}

@InvokeArg
class ProxyArgs {
  var port: Int = 0
}

@InvokeArg
class ScreenArgs {
  lateinit var frames: Channel
  var height: Int = 720
  var fps: Int = 10
}

// Hands text to the Android share sheet. Android does not say whether the user picked a target,
// so an opened sheet counts as shared.
@TauriPlugin
class SharePlugin(private val activity: Activity) : Plugin(activity) {
  private val lock = Any()
  private val handler = Handler(Looper.getMainLooper())
  private var pending: Intent? = null
  private var web: WebView? = null
  private val expire = Runnable { synchronized(lock) { pending = null } }
  private var screen: ScreenArgs? = null

  override fun load(webView: WebView) {
    web = webView
    accept(activity.intent)
  }

  override fun onNewIntent(intent: Intent) { accept(intent) }

  private fun accept(intent: Intent?) {
    if (intent?.action != Intent.ACTION_SEND && intent?.action != Intent.ACTION_SEND_MULTIPLE) return
    synchronized(lock) {
      pending = Intent(requireNotNull(intent))
      // A recreated activity must not deliver an already consumed share a second time.
      intent.action = null
      intent.replaceExtras(null as android.os.Bundle?)
      intent.clipData = null
      intent.data = null
      handler.removeCallbacks(expire)
      handler.postDelayed(expire, 120_000)
    }
    web?.post { web?.evaluateJavascript("window.dispatchEvent(new Event('rchat-incoming-share'))", null) }
  }

  // These are called by Rust only. The Android override is process-wide.
  // Do not replace Tauri's WebViewClient or feed a proxy credential to an
  // origin authentication challenge, which exposes no reliable 407 marker.
  @Command
  fun proxySupported(invoke: Invoke) {
    invoke.resolve(JSObject().put("supported",
      WebViewFeature.isFeatureSupported(WebViewFeature.PROXY_OVERRIDE)))
  }

  @Command
  fun proxyApply(invoke: Invoke) {
    val port = invoke.parseArgs(ProxyArgs::class.java).port
    if (port !in 0..65535 || !WebViewFeature.isFeatureSupported(WebViewFeature.PROXY_OVERRIDE)) {
      invoke.reject("WebView proxy override unavailable")
      return
    }
    val executor = ContextCompat.getMainExecutor(activity)
    executor.execute {
      try {
        val controller = ProxyController.getInstance()
        val done = Runnable { invoke.resolve() }
        if (port == 0) {
          controller.clearProxyOverride(executor, done)
        } else {
          // Preserve WebView's implicit loopback and link-local bypass.
          val config = ProxyConfig.Builder()
            .addProxyRule("http://127.0.0.1:$port")
            .addBypassRule("localhost")
            .addBypassRule("127.0.0.1")
            .addBypassRule("[::1]")
            .build()
          controller.setProxyOverride(config, executor, done)
        }
      } catch (_: RuntimeException) {
        invoke.reject("Could not update WebView proxy")
      }
    }
  }

  @Command
  fun takeIncoming(invoke: Invoke) {
    val incoming = synchronized(lock) {
      val saved = pending
      pending = null
      saved
    }
    if (incoming == null) {
      invoke.resolve(JSObject().put("text", "").put("files", JSONArray()))
      return
    }
    Thread { readShare(incoming, invoke) }.start()
  }

  @Suppress("DEPRECATION")
  private fun readShare(incoming: Intent, invoke: Invoke) {
    val files = JSONArray()
    try {
      val parts = listOfNotNull(incoming.getStringExtra(Intent.EXTRA_SUBJECT),
        incoming.getCharSequenceExtra(Intent.EXTRA_TEXT)?.toString()).distinct()
      require(parts.sumOf { it.length } <= 65_536)
      val text = parts.joinToString("\n")
      val uris = linkedSetOf<Uri>()
      incoming.clipData?.let { clips ->
        require(clips.itemCount <= 8)
        for (i in 0 until clips.itemCount) clips.getItemAt(i).uri?.let { uris.add(it) }
      }
      if (incoming.action == Intent.ACTION_SEND_MULTIPLE) {
        val extras = incoming.getParcelableArrayListExtra<Uri>(Intent.EXTRA_STREAM)
        require((extras?.size ?: 0) <= 8)
        extras?.let { uris.addAll(it) }
      } else incoming.getParcelableExtra<Uri>(Intent.EXTRA_STREAM)?.let { uris.add(it) }
      require(uris.size <= 8)
      var remaining = 8 * 1024 * 1024
      val resolver = activity.contentResolver
      for (uri in uris) {
        require(uri.scheme == "content" && !uri.authority.isNullOrEmpty())
        val authority = uri.authority!!.substringAfterLast('@')
        val provider = activity.packageManager.resolveContentProvider(authority, 0)
        require(provider?.applicationInfo?.uid != activity.applicationInfo.uid)
        val name = resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use {
          if (it.moveToFirst()) it.getString(0) else null
        } ?: "Attachment"
        val output = ByteArrayOutputStream()
        requireNotNull(resolver.openInputStream(uri)).use { input ->
          val buffer = ByteArray(16384)
          while (true) {
            val n = input.read(buffer)
            if (n < 0) break
            remaining -= n
            require(remaining >= 0)
            output.write(buffer, 0, n)
          }
        }
        files.put(JSONObject().put("name", name.take(255)).put("mime", resolver.getType(uri) ?: "")
          .put("data", Base64.encodeToString(output.toByteArray(), Base64.NO_WRAP)))
      }
      invoke.resolve(JSObject().put("text", text).put("files", files))
    } catch (_: Exception) {
      invoke.resolve(JSObject().put("text", "").put("files", JSONArray())
        .put("error", "Could not open this share. Choose up to 8 files totaling 8 MB."))
    }
  }

  // Asks the system to share the screen, then starts the service that mirrors it to the page.
  @Command
  fun startScreen(invoke: Invoke) {
    val args = invoke.parseArgs(ScreenArgs::class.java)
    val manager = activity.getSystemService(MediaProjectionManager::class.java)
    if (manager == null) {
      invoke.reject("Screen sharing isn't available on this device")
      return
    }
    screen = args
    startActivityForResult(invoke, manager.createScreenCaptureIntent(), "screenChosen")
  }

  @ActivityCallback
  fun screenChosen(invoke: Invoke, result: ActivityResult) {
    val args = screen
    screen = null
    val data = result.data
    if (args == null || result.resultCode != Activity.RESULT_OK || data == null) {
      invoke.resolve(JSObject().put("started", false))
      return
    }
    val frames = args.frames
    ScreenService.sink = { message -> frames.send(message) }
    val start = Intent(activity, ScreenService::class.java)
      .putExtra(ScreenService.CODE, result.resultCode)
      .putExtra(ScreenService.DATA, data)
      .putExtra(ScreenService.HEIGHT, args.height)
      .putExtra(ScreenService.FPS, args.fps)
    try {
      ContextCompat.startForegroundService(activity, start)
      invoke.resolve(JSObject().put("started", true))
    } catch (e: Exception) {
      ScreenService.sink = null
      invoke.reject(e.message ?: "Could not share the screen")
    }
  }

  @Command
  fun stopScreen(invoke: Invoke) {
    ScreenService.stop(activity)
    invoke.resolve(JSObject())
  }

  @Command
  fun shareText(invoke: Invoke) {
    val args = invoke.parseArgs(ShareArgs::class.java)
    val send = Intent(Intent.ACTION_SEND).apply {
      type = "text/plain"
      putExtra(Intent.EXTRA_TEXT, args.text)
      args.title?.let { putExtra(Intent.EXTRA_TITLE, it) }
    }
    activity.runOnUiThread {
      try {
        activity.startActivity(Intent.createChooser(send, args.title))
        invoke.resolve(JSObject().put("shared", true))
      } catch (e: Exception) {
        invoke.reject(e.message ?: "Could not share")
      }
    }
  }
}
