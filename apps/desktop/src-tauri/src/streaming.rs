use crate::{MAIN, Shell, lock};
use tauri::{State, WebviewWindow};

#[tauri::command]
pub fn streaming_hold(
    window: WebviewWindow,
    shell: State<'_, Shell>,
    screen: bool,
) -> Result<u32, String> {
    if window.label() != MAIN {
        return Err("Only the main window shares".into());
    }
    Ok(lock(&shell.streaming).hold(screen))
}

#[tauri::command]
pub fn streaming_release(window: WebviewWindow, shell: State<'_, Shell>, id: u32) {
    if window.label() == MAIN {
        lock(&shell.streaming).release(id);
    }
}
