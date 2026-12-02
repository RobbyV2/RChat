package io.github.robbyv2.rchat.push

import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import org.json.JSONObject

internal object MobileNotices {
  private val handle = Regex("[0-9a-f]{32}")
  private val tagPattern = Regex("[A-Za-z0-9_-]{1,100}")

  private fun prefs(context: Context) =
    context.getSharedPreferences("rchat_remote_alerts", Context.MODE_PRIVATE)

  private fun manager(context: Context) = context.getSystemService(NotificationManager::class.java)

  private fun choices(context: Context, id: String): JSONObject? {
    if (!handle.matches(id)) return null
    val raw = prefs(context).getString("device/$id", null) ?: return null
    return runCatching { JSONObject(raw) }.getOrNull()
  }

  fun any(context: Context) = prefs(context).all.keys.any { it.startsWith("device/") }

  // The OS gives the entire app a single registration, including while a second account enrolls.
  private val enrolling = mutableSetOf<String>()

  @Synchronized
  fun enroll(device: String): Boolean {
    if (!handle.matches(device)) return false
    enrolling.add(device)
    return true
  }

  @Synchronized
  fun finish(context: Context, device: String, whenUnused: () -> Unit) {
    enrolling.remove(device)
    if (enrolling.isEmpty() && !any(context)) whenUnused()
  }

  fun display(context: Context, id: String, enabled: Boolean, previews: Boolean, sound: Boolean) {
    require(handle.matches(id)) { "Invalid push device" }
    val edit = prefs(context).edit()
    if (enabled)
      edit.putString(
        "device/$id",
        JSONObject().put("previews", previews).put("sound", sound).toString(),
      )
    else edit.remove("device/$id")
    check(edit.commit()) { "Could not save notification choices" }
    if (!enabled)
      manager(context)
        .activeNotifications
        .filter { it.tag?.startsWith("$id/") == true }
        .forEach { manager(context).cancel(it.tag, it.id) }
  }

  fun show(context: Context, data: Map<String, String>) {
    val id = data["rchat_device"] ?: return
    val choices = choices(context, id) ?: return
    val tag = data["rchat_tag"]?.takeIf { tagPattern.matches(it) } ?: return
    val path =
      data["rchat_path"]?.takeIf { it.startsWith("/") && !it.startsWith("//") && it.length <= 1024 }
        ?: return
    if (!NotificationManagerCompat.from(context).areNotificationsEnabled()) return
    val sound = choices.optBoolean("sound") && data["rchat_sound"] == "1"
    val channel = if (sound) "rchat_push" else "rchat_push_silent"
    val manager = manager(context)
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
      val notificationChannel =
        NotificationChannel(
          channel,
          if (sound) "Messages" else "Quiet messages",
          if (sound) NotificationManager.IMPORTANCE_DEFAULT else NotificationManager.IMPORTANCE_LOW,
        )
      if (!sound) notificationChannel.setSound(null, null)
      manager.createNotificationChannel(notificationChannel)
    }
    val message =
      if (choices.optBoolean("previews")) data["rchat_preview"] ?: data["rchat_body"]
      else data["rchat_body"]
    val launch = context.packageManager.getLaunchIntentForPackage(context.packageName) ?: return
    launch.putExtra("rchat_device", id).putExtra("rchat_path", path)
    launch.data = Uri.Builder().scheme("rchat-notice").authority(id).appendPath(tag).build()
    val click =
      PendingIntent.getActivity(
        context,
        0,
        launch,
        PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
      )
    val note =
      NotificationCompat.Builder(context, channel)
        .setContentTitle("RChat")
        .setContentText(message ?: "New notification")
        .setSmallIcon(context.applicationInfo.icon)
        .setContentIntent(click)
        .setAutoCancel(true)
        .setSilent(!sound)
        .build()
    note.extras.putString("rchat_path", path)
    data["rchat_read_through"]?.toLongOrNull()?.let { through ->
      read(context, id, mapOf(scope(path).first to through))
    }
    try {
      manager.notify("$id/$tag", 1, note)
    } catch (_: SecurityException) {
      /* Permission changed during delivery. */
    }
  }

  private val channelPath = Regex("^/s/[^/]+/(\\d+)/(?:t/(\\d+)/)?(\\d+)/$")
  private val dmPath = Regex("^/dm/(\\d+)/(?:t/(\\d+)/)?(\\d+)/$")

  private fun scope(path: String): Pair<String, Long> {
    val channel = channelPath.matchEntire(path)
    val match = channel ?: dmPath.matchEntire(path) ?: return "" to 0
    val (place, thread, message) = match.destructured
    return (if (thread.isNotEmpty()) "t$thread"
    else if (channel != null) "c$place" else "d$place") to (message.toLongOrNull() ?: 0)
  }

  fun read(context: Context, device: String, scopes: Map<String, Long>) {
    if (!handle.matches(device) || scopes.isEmpty()) return
    val manager = manager(context)
    for (notice in manager.activeNotifications) {
      if (notice.tag?.startsWith("$device/message-") != true) continue
      val (key, id) = scope(notice.notification.extras.getString("rchat_path") ?: continue)
      if (id > 0 && id <= (scopes[key] ?: 0)) manager.cancel(notice.tag, notice.id)
    }
  }

  fun accept(context: Context, intent: Intent?) {
    val id = intent?.getStringExtra("rchat_device") ?: return
    val path = intent.getStringExtra("rchat_path") ?: return
    intent.removeExtra("rchat_device")
    intent.removeExtra("rchat_path")
    if (
      choices(context, id) != null &&
        path.startsWith("/") &&
        !path.startsWith("//") &&
        path.length <= 1024
    )
      prefs(context)
        .edit()
        .putString("open", JSONObject().put("device", id).put("path", path).toString())
        .apply()
  }

  @Synchronized
  fun take(context: Context): JSONObject? {
    val prefs = prefs(context)
    val raw = prefs.getString("open", null) ?: return null
    prefs.edit().remove("open").apply()
    val open = runCatching { JSONObject(raw) }.getOrNull() ?: return null
    return open.takeIf { choices(context, it.optString("device")) != null }
  }
}
