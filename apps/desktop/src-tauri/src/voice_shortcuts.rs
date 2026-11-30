use crate::{MAIN, Shell, lock};
use rchat_desktop_core::voice_keys::system::{self, Availability, Event, Listener, Shortcut};
use tauri::{State, WebviewWindow, ipc::Channel};

#[derive(Default)]
pub struct CallShortcuts {
    // Every change has a newer serial. A delayed start or stop cannot replace the next call.
    serial: u32,
    page: u32,
    listener: Option<Listener>,
}

impl CallShortcuts {
    pub fn reset(&mut self) {
        self.page = self.page.wrapping_add(1);
        self.serial = 0;
        self.listener = None;
    }

    fn replace(&mut self, page: u32, serial: u32) -> bool {
        if page != self.page || serial <= self.serial {
            return false;
        }
        self.serial = serial;
        self.listener = None;
        true
    }
}

#[tauri::command]
pub fn voice_shortcut_page(shell: State<'_, Shell>) -> u32 {
    lock(&shell.voice).page
}

#[tauri::command]
pub async fn voice_shortcut_status(direct: bool, request: bool) -> Result<Availability, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if request {
            system::request_permission()
        } else {
            system::availability(direct)
        }
    })
    .await
    .map_err(|_| "Could not check system-wide keys".into())
}

#[derive(serde::Deserialize)]
pub struct Registration {
    page: u32,
    serial: u32,
    shortcuts: Vec<Shortcut>,
    direct: bool,
    setup: bool,
}

#[tauri::command]
pub fn voice_shortcuts(
    window: WebviewWindow,
    shell: State<'_, Shell>,
    registration: Registration,
    events: Channel<Event>,
) -> Result<(), String> {
    let Registration {
        page,
        serial,
        shortcuts,
        direct,
        setup,
    } = registration;
    if window.label() != MAIN || !system::supported(&shortcuts) {
        return Err("Invalid voice shortcuts".into());
    }
    let mut call = lock(&shell.voice);
    if !call.replace(page, serial) || shortcuts.is_empty() {
        return Ok(());
    }
    call.listener = Some(system::start(shortcuts, direct, setup, move |event| {
        events.send(event).is_ok()
    })?);
    Ok(())
}

#[tauri::command]
pub fn renew_voice_shortcuts(shell: State<'_, Shell>, page: u32, serial: u32) -> bool {
    let call = lock(&shell.voice);
    page == call.page
        && serial == call.serial
        && call.listener.as_ref().is_some_and(Listener::renew)
}

#[tauri::command]
pub fn stop_voice_shortcuts(shell: State<'_, Shell>, page: u32, serial: u32) {
    lock(&shell.voice).replace(page, serial);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_current_page_can_replace_its_registration_with_a_newer_command() {
        let mut call = CallShortcuts::default();
        assert!(call.replace(0, 2));
        assert!(!call.replace(0, 1));
        assert!(!call.replace(0, 2));
        call.reset();
        assert!(!call.replace(0, 10));
        assert!(call.replace(1, 1));
        assert!(!call.replace(0, 11));
        assert!(call.replace(1, 2));
    }
}
