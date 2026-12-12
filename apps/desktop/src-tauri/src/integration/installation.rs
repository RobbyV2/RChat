// The distribution owns its updater and uninstaller. The page receives a kind, never
// the executable path, and cannot ask the shell to run an uninstaller or delete files.
use super::CHOOSE;
use crate::main_window;
use std::path::{Path, PathBuf};
use tauri::AppHandle;
use tauri::utils::{config::BundleType, platform::bundle_type};
use tauri_plugin_opener::OpenerExt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Installation {
    Package,
    Scoop,
    Nsis,
    Msi,
    Mac,
    AppImage,
    Other,
}

fn image(app: &AppHandle) -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    return super::linux::appimage(app);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = app;
        None
    }
}

pub(super) fn bundle_for(exe: &Path) -> Option<&Path> {
    if !exe.is_absolute()
        || !exe.ends_with("Contents/MacOS/rchat")
        || exe.starts_with("/Volumes")
        || exe
            .components()
            .any(|part| part.as_os_str() == "AppTranslocation")
    {
        return None;
    }
    exe.ancestors()
        .nth(3)
        .filter(|bundle| bundle.extension().is_some_and(|ext| ext == "app"))
}

fn mac_bundle() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
    bundle_for(&exe).map(Path::to_path_buf)
}

// Scoop extracts the NSIS payload. Its private marker can only opt out of self-updates.
pub(super) fn scoop(exe: &Path) -> bool {
    exe.with_file_name(".rchat-scoop").is_file()
}

#[tauri::command]
pub fn installation(app: AppHandle) -> Installation {
    if cfg!(windows) && std::env::current_exe().is_ok_and(|exe| scoop(&exe)) {
        return Installation::Scoop;
    }
    match bundle_type() {
        Some(BundleType::Deb | BundleType::Rpm) => Installation::Package,
        Some(BundleType::AppImage) if image(&app).is_some() => Installation::AppImage,
        Some(BundleType::App) if mac_bundle().is_some() => Installation::Mac,
        Some(BundleType::Nsis) => Installation::Nsis,
        Some(BundleType::Msi) => Installation::Msi,
        _ => Installation::Other,
    }
}

#[tauri::command]
pub async fn locate_installation(app: AppHandle) -> Result<(), &'static str> {
    tauri::async_runtime::spawn_blocking(move || {
        let window = main_window(&app).ok_or(CHOOSE)?;
        if !window.is_visible().unwrap_or(false) || !window.is_focused().unwrap_or(false) {
            return Err("Focus the main window first.");
        }
        let opener = app.opener();
        match installation(app.clone()) {
            Installation::Nsis | Installation::Msi => {
                opener.open_url("ms-settings:appsfeatures", None::<&str>)
            }
            Installation::Mac => opener.reveal_item_in_dir(mac_bundle().ok_or(CHOOSE)?),
            Installation::AppImage => opener.reveal_item_in_dir(image(&app).ok_or(CHOOSE)?),
            _ => return Err(CHOOSE),
        }
        .map_err(|_| CHOOSE)
    })
    .await
    .map_err(|_| CHOOSE)?
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn finder_only_selects_an_installed_bundle() {
        assert_eq!(
            bundle_for(Path::new("/Applications/Chat.app/Contents/MacOS/rchat")),
            Some(Path::new("/Applications/Chat.app"))
        );
        for path in [
            "/Volumes/Disk/Chat.app/Contents/MacOS/rchat",
            "/tmp/AppTranslocation/hash/d/RChat.app/Contents/MacOS/rchat",
            "/Users/me/Downloads/Contents/MacOS/rchat",
            "/work/target/release/rchat",
        ] {
            assert!(bundle_for(Path::new(path)).is_none());
        }
    }
}
