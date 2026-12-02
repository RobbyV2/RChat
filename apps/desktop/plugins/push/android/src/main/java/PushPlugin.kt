package io.github.robbyv2.rchat.push

import android.app.Activity
import android.content.Intent
import android.webkit.WebView
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import java.lang.ref.WeakReference

@InvokeArg
class DeviceArgs {
  lateinit var device: String
}

@InvokeArg
class DisplayArgs {
  lateinit var device: String
  var enabled: Boolean = false
  var previews: Boolean = false
  var sound: Boolean = true
}

@InvokeArg
class ReadArgs {
  lateinit var device: String
  var scopes: Map<String, Long> = emptyMap()
}

@TauriPlugin
class PushPlugin(private val activity: Activity) : Plugin(activity) {
  private val driver = FirebasePush(activity.applicationContext)

  companion object {
    private var browser = WeakReference<WebView>(null)

    internal fun renewed() {
      browser.get()?.let { v ->
        v.post {
          v.evaluateJavascript("window.dispatchEvent(new Event('rchat-native-push-renew'))", null)
        }
      }
    }
  }

  override fun load(webView: WebView) {
    browser = WeakReference(webView)
    MobileNotices.accept(activity, activity.intent)
  }

  override fun onNewIntent(intent: Intent) {
    MobileNotices.accept(activity, intent)
    browser.get()?.let { v ->
      v.post {
        v.evaluateJavascript("window.dispatchEvent(new Event('rchat-native-push-open'))", null)
      }
    }
  }

  @Command
  fun application(invoke: Invoke) {
    invoke.resolve(JSObject().put("provider", "fcm").put("application", driver.application()))
  }

  @Command
  fun token(invoke: Invoke) {
    val device = invoke.parseArgs(DeviceArgs::class.java).device
    if (!MobileNotices.enroll(device)) {
      invoke.reject("Invalid notification device.")
      return
    }
    driver.token { token ->
      if (token == null) {
        MobileNotices.finish(activity, device, driver::forget)
        invoke.reject("The mobile notification service did not issue a device token.")
      } else invoke.resolve(JSObject().put("token", token))
    }
  }

  @Command
  fun display(invoke: Invoke) {
    val value = invoke.parseArgs(DisplayArgs::class.java)
    MobileNotices.display(activity, value.device, value.enabled, value.previews, value.sound)
    MobileNotices.finish(activity, value.device, driver::forget)
    invoke.resolve()
  }

  @Command
  fun takeOpen(invoke: Invoke) {
    val open = MobileNotices.take(activity)
    invoke.resolve(
      JSObject().put("device", open?.optString("device")).put("path", open?.optString("path"))
    )
  }

  @Command
  fun read(invoke: Invoke) {
    val marks = invoke.parseArgs(ReadArgs::class.java)
    MobileNotices.read(activity, marks.device, marks.scopes)
    invoke.resolve()
  }
}
