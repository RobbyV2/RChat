use crate::{MAIN, Shell, lock};
use rchat_desktop_core::share_audio::{self, Capture, Offer};
use tauri::{
    State, WebviewWindow,
    ipc::{Channel, InvokeResponseBody},
};

// The page's one running capture of the computer's sound.
#[derive(Default)]
pub struct ShareSound {
    next: u32,
    running: Option<(u32, Capture)>,
}

impl ShareSound {
    pub fn reset(&mut self) -> Option<Capture> {
        self.running.take().map(|(_, capture)| capture)
    }
}

// Ends a capture away from the main thread: its worker takes up to a tenth of a second to stop.
fn end(capture: Option<Capture>) {
    if let Some(capture) = capture {
        tauri::async_runtime::spawn_blocking(move || capture.stop());
    }
}

#[tauri::command]
pub fn share_audio_offer() -> Offer {
    share_audio::offer()
}

#[tauri::command]
pub async fn share_audio_start(
    window: WebviewWindow,
    shell: State<'_, Shell>,
    frames: Channel<InvokeResponseBody>,
) -> Result<u32, String> {
    if window.label() != MAIN {
        return Err("Only the main window shares".into());
    }
    let capture = tauri::async_runtime::spawn_blocking(move || {
        share_audio::start(Box::new(move |chunk| {
            frames.send(InvokeResponseBody::Raw(chunk.to_vec())).is_ok()
        }))
    })
    .await
    .map_err(|_| "Share audio did not start".to_string())??;
    let mut sound = lock(&shell.share_audio);
    sound.next = sound.next.checked_add(1).unwrap_or(1);
    let id = sound.next;
    let old = sound
        .running
        .replace((id, capture))
        .map(|(_, capture)| capture);
    drop(sound);
    end(old);
    Ok(id)
}

#[tauri::command]
pub fn share_audio_stop(window: WebviewWindow, shell: State<'_, Shell>, id: u32) {
    if window.label() != MAIN {
        return;
    }
    let mut sound = lock(&shell.share_audio);
    if sound
        .running
        .as_ref()
        .is_some_and(|(running, _)| *running == id)
    {
        let old = sound.reset();
        drop(sound);
        end(old);
    }
}

pub fn reset(shell: &Shell) {
    let old = lock(&shell.share_audio).reset();
    end(old);
}
