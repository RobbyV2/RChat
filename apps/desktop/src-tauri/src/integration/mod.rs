// Login entries are per user and bound to the current executable. Reading settings never
// installs or repairs one. Only an explicit action can register the app with the system.
#[cfg(unix)]
mod entry;
pub mod installation;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
use linux::login;
#[cfg(target_os = "macos")]
use macos::login;
#[cfg(windows)]
use windows::login;

use crate::{Prompt, Shell};
use rchat_desktop_core::settings::Boot;
use tauri::{AppHandle, Manager};

const CHOOSE: &str = "Couldn’t locate this installation.";

#[cfg(unix)]
struct Login {
    entry: entry::Entry,
    registered: bool,
}

#[cfg(unix)]
impl Login {
    fn file(
        mut entry: entry::Entry,
        legacy: impl FnOnce(&[u8]) -> bool,
    ) -> Result<Self, &'static str> {
        let existing = entry.read()?;
        let registered = existing.is_some();
        if let Some(data) = existing {
            if data != entry.content && !legacy(&data) {
                return Err(entry::OCCUPIED);
            }
            // Use the exact old bytes for removal and rollback.
            entry.content = data;
        }
        Ok(Self { entry, registered })
    }

    fn set(&self, on: bool) -> Result<(), &'static str> {
        if on {
            self.entry.create()
        } else {
            self.entry.remove()
        }
    }
}

#[tauri::command]
pub fn autostart(app: AppHandle) -> Result<bool, &'static str> {
    Ok(login(&app)?.registered)
}

#[tauri::command]
pub async fn set_autostart(
    app: AppHandle,
    on: bool,
    choices: Option<Boot>,
) -> Result<Option<bool>, String> {
    let prompt = Prompt::page(&app);
    tauri::async_runtime::spawn_blocking(move || {
        let shell = app.state::<Shell>();
        let _guard = shell
            .integration
            .try_lock()
            .map_err(|_| "A desktop change is already open.")?;
        let entry = login(&app)?;
        let saved = shell.settings();
        let mut boot = choices.unwrap_or(saved.boot);
        boot.on = on;
        boot.server &= saved.server.set_up;
        if on && !boot.client && !boot.server {
            boot.client = true;
        }
        if on && (!entry.registered || (boot.server && !saved.boot.server)) {
            let message = match (boot.client, boot.server) {
                (true, true) => "Start the app and your server when you sign in to this computer?",
                (false, true) => {
                    "Start your server in the background when you sign in to this computer?"
                }
                _ => "Start the app when you sign in to this computer?",
            };
            if !prompt.ask(&app, message, "Start on login", "Cancel") {
                return Ok(None);
            }
        }
        if !prompt.current(&app) {
            return Ok(None);
        }
        let changed = entry.registered != on;
        if changed {
            entry.set(on)?;
        }
        if let Err(error) = shell.change(|current| {
            if current.boot != saved.boot || (boot.server && !current.server.set_up) {
                return Err("Login settings changed. Open settings again.".into());
            }
            current.boot = boot;
            Ok(())
        }) {
            if changed {
                entry
                    .set(!on)
                    .map_err(|_| "Check Start on login in your system settings.")?;
            }
            return Err(error);
        }
        Ok(Some(on))
    })
    .await
    .map_err(|_| "Couldn’t change Start on login.")?
}

#[cfg(target_os = "linux")]
#[tauri::command]
pub async fn appimage_menu(app: AppHandle, on: Option<bool>) -> Result<Option<bool>, &'static str> {
    let prompt = Prompt::page(&app);
    tauri::async_runtime::spawn_blocking(move || {
        let shell = app.state::<Shell>();
        let _guard = shell.integration.try_lock().map_err(|_| "A desktop change is already open.")?;
        let current = linux::integration(&app, None)?;
        if let (Some(registered), Some(requested)) = (current, on) {
            let (message, accept) = if requested {
                ("Add this AppImage to your application menu and offer it for .rchat files and rchat links?", "Add to menu")
            } else {
                ("Remove this AppImage from the application menu and the file and link choices? Your data and AppImage stay on this computer.", "Remove from menu")
            };
            if requested != registered && prompt.ask(&app, message, accept, "Cancel") {
                return linux::integration(&app, Some(requested));
            }
        }
        Ok(current)
    }).await.map_err(|_| "Couldn’t open the application menu settings.")?
}
