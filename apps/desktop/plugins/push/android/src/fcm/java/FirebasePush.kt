package io.github.robbyv2.rchat.push

import android.content.ContentProvider
import android.content.ContentValues
import android.content.Context
import android.database.Cursor
import android.net.Uri
import com.google.android.gms.tasks.Task
import com.google.android.gms.tasks.Tasks
import com.google.firebase.FirebaseApp
import com.google.firebase.FirebaseOptions
import com.google.firebase.installations.FirebaseInstallations
import com.google.firebase.messaging.FirebaseMessaging
import com.google.firebase.messaging.FirebaseMessagingService
import com.google.firebase.messaging.RemoteMessage
import java.util.concurrent.TimeUnit

internal class FirebasePush(private val context: Context) {
  companion object {
    private var unregistering: Task<Void>? = null
  }

  fun application(): String? =
    context.getString(R.string.rchat_fcm_project).takeIf {
      context.packageName == context.getString(R.string.rchat_fcm_package)
    }

  fun resume(): FirebaseMessaging? {
    if (application() == null) return null
    return synchronized(FirebasePush::class.java) {
      if (FirebaseApp.getApps(context).none { it.name == FirebaseApp.DEFAULT_APP_NAME }) {
        val options =
          FirebaseOptions.Builder()
            .setApplicationId(context.getString(R.string.rchat_fcm_app))
            .setApiKey(context.getString(R.string.rchat_fcm_key))
            .setGcmSenderId(context.getString(R.string.rchat_fcm_sender))
            .setProjectId(context.getString(R.string.rchat_fcm_project))
            .build()
        FirebaseApp.initializeApp(context, options)
      }
      FirebaseMessaging.getInstance().also { it.isAutoInitEnabled = true }
    }
  }

  fun token(result: (String?) -> Unit) {
    fun register() {
      val messaging = runCatching { resume() }.getOrNull() ?: return result(null)
      val installation =
        messaging.register().onSuccessTask { FirebaseInstallations.getInstance().id }
      Tasks.withTimeout(installation, 20, TimeUnit.SECONDS).addOnCompleteListener {
        result(if (it.isSuccessful) it.result else null)
      }
    }
    val previous = synchronized(FirebasePush::class.java) { unregistering }
    if (previous == null || previous.isComplete) register()
    else previous.addOnCompleteListener { register() }
  }

  fun forget() {
    if (FirebaseApp.getApps(context).none { it.name == FirebaseApp.DEFAULT_APP_NAME }) return
    synchronized(FirebasePush::class.java) {
      val messaging = FirebaseMessaging.getInstance()
      if (!messaging.isAutoInitEnabled) return
      messaging.isAutoInitEnabled = false
      unregistering = messaging.unregister()
    }
  }
}

class PushStartup : ContentProvider() {
  override fun onCreate(): Boolean {
    context?.let { if (MobileNotices.any(it)) FirebasePush(it).resume() }
    return true
  }

  override fun query(
    uri: Uri,
    projection: Array<out String>?,
    selection: String?,
    selectionArgs: Array<out String>?,
    sortOrder: String?,
  ): Cursor? = null

  override fun getType(uri: Uri): String? = null

  override fun insert(uri: Uri, values: ContentValues?): Uri? = null

  override fun delete(uri: Uri, selection: String?, selectionArgs: Array<out String>?): Int = 0

  override fun update(
    uri: Uri,
    values: ContentValues?,
    selection: String?,
    selectionArgs: Array<out String>?,
  ): Int = 0
}

class PushService : FirebaseMessagingService() {
  companion object {
    private var lastId: String? = null
  }

  override fun onRegistered(installationId: String) {
    // Manual registration also delivers this callback. Only a new ID needs another site update.
    if (lastId != installationId) {
      lastId = installationId
      if (MobileNotices.any(this)) PushPlugin.renewed()
    }
  }

  override fun onMessageReceived(message: RemoteMessage) {
    MobileNotices.show(this, message.data)
  }
}
