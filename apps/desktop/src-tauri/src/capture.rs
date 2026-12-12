use crate::{Shell, confirm_in_main, lock, main_window};
use std::sync::{Arc, Mutex, atomic::Ordering};
use std::time::{Duration, Instant};
use rchat_desktop_core::capture::{self, Choices, Programs, Selection};
use tauri::{AppHandle, Manager, State};

const FAILED: &str = "Could not check running programs";

#[derive(Default)]
pub struct Detection {
    picker: Mutex<()>,
    poll: Arc<tokio::sync::Mutex<Sample>>,
}

// The normal interval is ten seconds. Limit duplicate IPC requests independently of
// the page, retaining only whether any approved program matched, never a process list.
#[derive(Default)]
struct Sample(Option<(Instant, Option<bool>)>);

impl Sample {
    fn recent(&self, now: Instant) -> Option<Result<bool, &'static str>> {
        let (when, result) = self.0?;
        (now.saturating_duration_since(when) < Duration::from_secs(2))
            .then_some(result.ok_or(FAILED))
    }
}

#[tauri::command]
pub async fn capture_running(shell: State<'_, Shell>) -> Result<bool, &'static str> {
    // Acquire before dispatching work. Concurrent callers cannot queue another scan.
    let mut sample = shell.detection.poll.clone().try_lock_owned().map_err(|_| FAILED)?;
    if let Some(result) = sample.recent(Instant::now()) {
        return result;
    }
    let programs = lock(&shell.settings).capture_programs.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let result = capture::running(&programs);
        sample.0 = Some((Instant::now(), result));
        result.ok_or(FAILED)
    }).await.map_err(|_| FAILED)?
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
        let _picker = shell.detection.picker.try_lock().map_err(|_| "Picker already open")?;
        let document = shell.document.load(Ordering::SeqCst);
        let current = lock(&shell.settings).capture_programs.clone();
        if current == programs {
            return Ok(true);
        }
        let additions = programs.additions(&current);
        // Show the exact new names, even if a compromised page draws a different list.
        // Bound each native dialog and commit the entire selection only after approval.
        let groups = additions.chunks(8);
        let count = groups.len();
        for (index, group) in groups.enumerate() {
            let step = if count > 1 { format!(" ({} of {count})", index + 1) } else { String::new() };
            let names = group.join("\n");
            let question = format!(
                "Allow streamer mode to check these programs when automatic detection is on?{step}\n\n{names}"
            );
            if document != shell.document.load(Ordering::SeqCst)
                || !confirm_in_main(&app, &question, if index + 1 == count { "Save selection" } else { "Continue" })
            {
                return Ok(false);
            }
        }
        let mut sample = shell.detection.poll.blocking_lock();
        if document != shell.document.load(Ordering::SeqCst)
            || !main_window(&app).is_some_and(|window| window.is_visible().unwrap_or(false))
        {
            return Ok(false);
        }
        shell.change(|current| {
            current.capture_programs = programs;
            Ok(())
        })?;
        *sample = Sample::default();
        Ok(true)
    })
    .await
    .map_err(|_| "Could not save programs")?
}

#[tauri::command]
pub async fn running_programs(app: AppHandle) -> Result<Option<Choices>, &'static str> {
    tauri::async_runtime::spawn_blocking(move || {
        let shell = app.state::<Shell>();
        let _picker = shell.detection.picker.try_lock().map_err(|_| "Picker already open")?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_polls_keep_the_aggregate_or_error_until_expiration() {
        let now = Instant::now();
        for result in [Some(true), Some(false), None] {
            let sample = Sample(Some((now, result)));
            assert_eq!(sample.recent(now), Some(result.ok_or(FAILED)));
            assert_eq!(sample.recent(now + Duration::from_secs(2)), None);
        }
        assert!(Sample::default().recent(now).is_none());
    }
}
