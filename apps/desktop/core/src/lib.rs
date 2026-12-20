// Desktop shell logic with no Tauri types, so it builds and tests on any host.

pub mod badge;
pub mod capture;
pub mod close;
pub mod launch;
pub mod network;
pub mod pixmap;
#[cfg(all(feature = "server", not(any(target_os = "android", target_os = "ios"))))]
pub mod server;
pub mod settings;
pub mod share_audio;
pub mod streaming;
pub mod tray_menu;
pub mod voice_keys;
