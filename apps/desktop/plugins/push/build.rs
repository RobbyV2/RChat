fn main() {
    tauri_plugin::Builder::new(&["application", "token", "display", "take_open", "read"])
        .android_path("android")
        .ios_path("ios")
        .build();
}
