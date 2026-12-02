package io.github.robbyv2.rchat.push

import android.content.Context

internal class FirebasePush(private val context: Context) {
  fun application(): String? = null

  fun token(result: (String?) -> Unit) = result(null)

  fun forget() {}
}
