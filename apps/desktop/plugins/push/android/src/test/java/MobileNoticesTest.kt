package io.github.robbyv2.rchat.push

import android.app.Application
import android.app.Notification
import android.app.NotificationManager
import android.content.ComponentName
import android.content.Intent
import android.content.IntentFilter
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [28])
class MobileNoticesTest {
  @Test
  fun removingTheLastAccountKeepsAnEnrollmentAlreadyInFlight() {
    val app: Application = RuntimeEnvironment.getApplication()
    val first = "a".repeat(32)
    val joining = "b".repeat(32)
    var unregisters = 0
    MobileNotices.display(app, first, true, false, true)
    assertEquals(true, MobileNotices.enroll(joining))
    MobileNotices.display(app, first, false, false, false)
    MobileNotices.finish(app, first) { unregisters++ }
    assertEquals(0, unregisters)
    MobileNotices.display(app, joining, true, false, true)
    MobileNotices.finish(app, joining) { unregisters++ }
    assertEquals(0, unregisters)
    MobileNotices.display(app, joining, false, false, false)
    MobileNotices.finish(app, joining) { unregisters++ }
    assertEquals(1, unregisters)
  }

  @Test
  fun legacyPreviewChoicesKeepTheGenericBodyAndEachAccountsClickAndReadState() {
    val app: Application = RuntimeEnvironment.getApplication()
    val manager = app.getSystemService(NotificationManager::class.java)
    val launcher = ComponentName(app, "org.example.Launcher")
    val packages = shadowOf(app.packageManager)
    packages.addActivityIfNotPresent(launcher)
    packages.addIntentFilterForActivity(
      launcher,
      IntentFilter(Intent.ACTION_MAIN).apply { addCategory(Intent.CATEGORY_LAUNCHER) },
    )
    app.applicationInfo.icon = android.R.drawable.ic_dialog_info
    val alice = "a".repeat(32)
    val bob = "b".repeat(32)
    val tag = "message-c3"
    fun show(device: String, path: String) {
      MobileNotices.show(
        app,
        mapOf(
          "rchat_device" to device,
          "rchat_tag" to tag,
          "rchat_path" to path,
          "rchat_body" to "New message",
          "rchat_preview" to "Private text",
          "rchat_sound" to "1",
        ),
      )
    }
    fun text(device: String) =
      manager.activeNotifications
        .firstOrNull { it.tag == "$device/$tag" }
        ?.notification
        ?.extras
        ?.getCharSequence(Notification.EXTRA_TEXT)
        ?.toString()
    show(alice, "/s/foo/3/4/")
    assertNull(text(alice))
    MobileNotices.display(app, alice, true, false, false)
    MobileNotices.display(app, bob, true, true, true)
    show(alice, "/s/foo/3/4/")
    show(bob, "/s/foo/3/4/")
    assertEquals("New message", text(alice))
    assertEquals("New message", text(bob))
    MobileNotices.read(app, alice, mapOf("c3" to 3L))
    assertEquals("New message", text(alice))
    MobileNotices.read(app, alice, mapOf("c3" to 4L))
    assertNull(text(alice))
    assertEquals("New message", text(bob))
    fun click(id: String) =
      Intent().putExtra("rchat_device", id).putExtra("rchat_path", "/s/foo/3/4/")
    MobileNotices.accept(app, click(bob))
    MobileNotices.display(app, bob, false, false, false)
    assertNull(MobileNotices.take(app))
    assertNull(text(bob))
    show(bob, "/s/foo/3/4/")
    assertNull(text(bob))
    MobileNotices.accept(app, click(alice))
    assertEquals(alice, MobileNotices.take(app)?.optString("device"))
    assertNull(MobileNotices.take(app))
  }
}
