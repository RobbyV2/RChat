use crate::{Shell, confirm_in_main, lock, main_window};
use std::sync::atomic::Ordering;
use rchat_desktop_core::capture::{self, Choices, Programs, Selection};
use tauri::{AppHandle, Manager, State};

// A poll takes no names from the page. Only the private, saved selection can be matched.
#[tauri::command]
pub async fn capture_running(shell: State<'_, Shell>) -> Result<bool, &'static str> {
    let programs = lock(&shell.settings).capture_programs.clone();
    tauri::async_runtime::spawn_blocking(move || capture::running(&programs))
        .await
        .ok()
        .flatten()
        .ok_or("Could not check running programs")
}

#[tauri::command]
pub fn capture_programs(shell: State<'_, Shell>) -> Selection {
    lock(&shell.settings).capture_programs.selection()
}

// A webview cannot use repeated writes and polls as a way to query arbitrary program names.
#[tauri::command]
pub async fn set_capture_programs(app: AppHandle, programs: Programs) -> Result<bool, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let shell = app.state::<Shell>();
        let _picker = shell.program_picker.try_lock().map_err(|_| "Picker already open")?;
        let current = lock(&shell.settings).capture_programs.clone();
        if programs.extends_access(&current)
            && !confirm_in_main(
                &app,
                "Allow streamer mode to check the selected programs on this computer when automatic detection is on?",
                "Save selection",
            )
        {
            return Ok(false);
        }
        shell.change(|current| {
            current.capture_programs = programs;
            Ok(true)
        })
    })
    .await
    .map_err(|_| "Could not save programs")?
}

#[tauri::command]
pub async fn running_programs(app: AppHandle) -> Result<Option<Choices>, &'static str> {
    tauri::async_runtime::spawn_blocking(move || {
        let shell = app.state::<Shell>();
        let _picker = shell.program_picker.try_lock().map_err(|_| "Picker already open")?;
        let document = shell.document.load(Ordering::SeqCst);
        if !confirm_in_main(
            &app,
            "Show the names of your running programs? Anyone watching your screen can see them.",
            "Show programs",
        ) {
            return Ok(None);
        }
        let names = capture::running_programs().ok_or("Could not list programs")?;
        if document != shell.document.load(Ordering::SeqCst)
            || !main_window(&app).is_some_and(|window| window.is_visible().unwrap_or(false))
        {
            return Ok(None);
        }
        Ok(Some(names))
    })
    .await
    .map_err(|_| "Could not list programs")?
}
