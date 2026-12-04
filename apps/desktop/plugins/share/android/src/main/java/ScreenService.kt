package io.github.robbyv2.rchat.share

import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.graphics.Bitmap
import android.graphics.PixelFormat
import android.hardware.display.DisplayManager
import android.hardware.display.VirtualDisplay
import android.media.ImageReader
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.os.Handler
import android.os.HandlerThread
import android.os.IBinder
import android.os.SystemClock
import android.util.Base64
import androidx.core.app.NotificationCompat
import app.tauri.plugin.JSObject
import java.io.ByteArrayOutputStream

// The screen as the page shares it: a foreground service of type mediaProjection mirrors the
// screen into a small virtual display and hands the page one JPEG picture at a time, no faster
// than the share's frame rate. It ends when the page stops it or the system ends the projection.
class ScreenService : Service() {
  companion object {
    const val CODE = "code"
    const val DATA = "data"
    const val HEIGHT = "height"
    const val FPS = "fps"
    private const val CHANNEL = "rchat-screen"
    private const val NOTE = 7301

    @Volatile var sink: ((JSObject) -> Unit)? = null

    fun stop(context: Context) {
      context.stopService(Intent(context, ScreenService::class.java))
    }

    // The mirrored size for a screen of `width` by `height` kept under `most` lines, even sides.
    fun size(width: Int, height: Int, most: Int): Pair<Int, Int> {
      val scale = minOf(1.0, most.toDouble() / maxOf(1, minOf(width, height)))
      val even = { n: Double -> maxOf(2, (n / 2).toInt() * 2) }
      return Pair(even(width * scale), even(height * scale))
    }
  }

  private var projection: MediaProjection? = null
  private var display: VirtualDisplay? = null
  private var reader: ImageReader? = null
  private var worker: HandlerThread? = null
  private var last = 0L
  private var done = false

  override fun onBind(intent: Intent?): IBinder? = null

  override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
    foreground()
    val data: Intent? = if (Build.VERSION.SDK_INT >= 33) {
      intent?.getParcelableExtra(DATA, Intent::class.java)
    } else {
      @Suppress("DEPRECATION")
      intent?.getParcelableExtra(DATA)
    }
    val manager = getSystemService(MediaProjectionManager::class.java)
    val got = if (intent != null && data != null && manager != null) {
      manager.getMediaProjection(intent.getIntExtra(CODE, 0), data)
    } else null
    if (got == null) {
      finish()
      return START_NOT_STICKY
    }
    projection = got
    val thread = HandlerThread("rchat-screen").also { it.start() }
    worker = thread
    val handler = Handler(thread.looper)
    got.registerCallback(object : MediaProjection.Callback() {
      override fun onStop() { handler.post { finish() } }
    }, handler)
    val metrics = resources.displayMetrics
    val (width, height) = size(metrics.widthPixels, metrics.heightPixels, intent!!.getIntExtra(HEIGHT, 720))
    val every = 1000L / intent.getIntExtra(FPS, 10).coerceIn(1, 30)
    val images = ImageReader.newInstance(width, height, PixelFormat.RGBA_8888, 2)
    reader = images
    images.setOnImageAvailableListener({ frame(it, width, height, every) }, handler)
    display = got.createVirtualDisplay("RChat screen", width, height, metrics.densityDpi,
      DisplayManager.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR, images.surface, null, handler)
    return START_NOT_STICKY
  }

  private fun foreground() {
    val manager = getSystemService(NotificationManager::class.java)
    if (Build.VERSION.SDK_INT >= 26) {
      manager?.createNotificationChannel(
        NotificationChannel(CHANNEL, "Screen sharing", NotificationManager.IMPORTANCE_LOW))
    }
    val note = NotificationCompat.Builder(this, CHANNEL)
      .setContentTitle("Sharing your screen")
      .setSmallIcon(applicationInfo.icon)
      .setOngoing(true)
      .build()
    if (Build.VERSION.SDK_INT >= 29) {
      startForeground(NOTE, note, ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION)
    } else {
      startForeground(NOTE, note)
    }
  }

  private fun frame(images: ImageReader, width: Int, height: Int, every: Long) {
    val image = images.acquireLatestImage() ?: return
    try {
      val now = SystemClock.uptimeMillis()
      if (now - last < every) return
      last = now
      val plane = image.planes[0]
      val row = plane.rowStride / plane.pixelStride
      val full = Bitmap.createBitmap(row, height, Bitmap.Config.ARGB_8888)
      full.copyPixelsFromBuffer(plane.buffer)
      val picture = if (row == width) full else Bitmap.createBitmap(full, 0, 0, width, height)
      val out = ByteArrayOutputStream()
      picture.compress(Bitmap.CompressFormat.JPEG, 70, out)
      if (picture !== full) picture.recycle()
      full.recycle()
      sink?.invoke(JSObject().put("jpeg", Base64.encodeToString(out.toByteArray(), Base64.NO_WRAP)))
    } finally {
      image.close()
    }
  }

  private fun finish() {
    if (done) return
    done = true
    display?.release()
    display = null
    reader?.close()
    reader = null
    projection?.stop()
    projection = null
    worker?.quitSafely()
    worker = null
    sink?.invoke(JSObject().put("ended", true))
    sink = null
    stopForeground(STOP_FOREGROUND_REMOVE)
    stopSelf()
  }

  override fun onDestroy() {
    finish()
    super.onDestroy()
  }
}
