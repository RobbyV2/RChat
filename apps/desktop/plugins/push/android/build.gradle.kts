import groovy.json.JsonSlurper
import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
  id("com.android.library")
  id("org.jetbrains.kotlin.android")
}

val configPath =
    providers.environmentVariable("RCHAT_FCM_CONFIG").orNull?.takeIf { it.isNotBlank() }
val withFcm = configPath != null

extensions.configure<com.android.build.api.dsl.LibraryExtension> {
  namespace = "io.github.robbyv2.rchat.push"
  compileSdk = 36
  defaultConfig { minSdk = 24 }
  testOptions.unitTests.isIncludeAndroidResources = true
  sourceSets.getByName("main") {
    java.directories.add(if (withFcm) "src/fcm/java" else "src/plain/java")
    if (withFcm) manifest.srcFile("src/fcm/AndroidManifest.xml")
  }
  if (configPath != null) {
    buildFeatures.resValues = true
    val config = JsonSlurper().parse(file(configPath)) as Map<*, *>
    val project = config["project_info"] as Map<*, *>
    val entries = config["client"] as List<*>
    val appId =
        providers
            .environmentVariable("RCHAT_ANDROID_PACKAGE")
            .orElse("io.github.robbyv2.rchat")
            .get()
    val found =
        entries.filterIsInstance<Map<*, *>>().singleOrNull {
          val info = it["client_info"] as? Map<*, *>
          (info?.get("android_client_info") as? Map<*, *>)?.get("package_name") == appId
        }
            ?: error(
                "RCHAT_FCM_CONFIG must contain one Android client matching the application package"
            )
    val app = found["client_info"] as Map<*, *>
    val key =
        (found["api_key"] as List<*>)
            .filterIsInstance<Map<*, *>>()
            .firstOrNull()
            ?.get("current_key")
    val configValues =
        mapOf(
            "rchat_fcm_project" to project["project_id"],
            "rchat_fcm_sender" to project["project_number"],
            "rchat_fcm_app" to app["mobilesdk_app_id"],
            "rchat_fcm_key" to key,
            "rchat_fcm_package" to appId,
        )
    for ((name, value) in configValues) {
      require(value is String && value.isNotBlank()) { "Missing Android Firebase setting: $name" }
      defaultConfig.resValue("string", name, value)
    }
  }
  compileOptions {
    sourceCompatibility = JavaVersion.VERSION_17
    targetCompatibility = JavaVersion.VERSION_17
  }
}

kotlin { compilerOptions { jvmTarget = JvmTarget.JVM_17 } }

dependencies {
  testImplementation("junit:junit:4.13.2")
  testImplementation("org.robolectric:robolectric:4.18.1")
  implementation(project(":tauri-android"))
  implementation("androidx.core:core-ktx:1.9.0")
  if (withFcm) {
    implementation(platform("com.google.firebase:firebase-bom:35.2.0"))
    implementation("com.google.firebase:firebase-installations")
    implementation("com.google.firebase:firebase-messaging")
  }
}
