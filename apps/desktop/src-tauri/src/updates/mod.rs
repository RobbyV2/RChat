// One update per running app. Only the native side owns an offer, the verified bytes and
// the installation decision. Settings, the app menu and the tray observe the same work.
mod release;

use crate::{MAIN, Prompt, Shell, lock, main_window, server};
use rchat_desktop_core::settings::{Channel, PageSettings};
use release::{Installer, Offer, Verified};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_dialog::DialogExt;
use tokio::sync::oneshot;

type Problem = &'static str;
const STALE: Problem = "The update changed. Try again.";
const BUSY: Problem = "An update is in progress.";
const INSTALL_FAILED: Problem = "Couldn’t finish installing the update.";

#[derive(Serialize)]
#[serde(tag = "phase", rename_all = "camelCase")]
enum Phase {
    Unavailable {
        reason: Problem,
    },
    Idle {
        error: Option<Problem>,
    },
    Checking,
    Current,
    Available {
        offer: Offer,
        error: Option<Problem>,
    },
    Downloading {
        offer: Offer,
        received: u64,
        total: Option<u64>,
        // Replacing this state drops the sender, interrupting the HTTP request immediately.
        #[serde(skip)]
        _cancel: oneshot::Sender<()>,
    },
    Verifying {
        offer: Offer,
    },
    Ready {
        offer: Verified,
        error: Option<Problem>,
    },
    Confirming {
        offer: Verified,
    },
    Installing {
        offer: Verified,
    },
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    Check,
    Download,
    Cancel,
    Discard,
    Install,
}

enum Work {
    Check(Installer, Channel),
    Download(Offer, oneshot::Receiver<()>),
    Confirm(Verified),
    Done,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Updates {
    #[serde(skip)]
    installer: Result<Installer, Problem>,
    channel: Channel,
    // Progress reports change the revision, but keep the action token valid for Cancel.
    revision: u64,
    token: u64,
    checked_at: Option<u64>,
    #[serde(flatten)]
    phase: Phase,
}

impl Updates {
    fn new(installer: Result<Installer, Problem>, channel: Channel) -> Self {
        let phase = match installer {
            Ok(_) => Phase::Idle { error: None },
            Err(reason) => Phase::Unavailable { reason },
        };
        Self {
            installer,
            channel,
            phase,
            revision: 0,
            token: 0,
            checked_at: None,
        }
    }

    fn transition(&mut self, phase: Phase) {
        self.phase = phase;
        self.token += 1;
        self.revision += 1;
    }

    fn snapshot(&self) -> Value {
        serde_json::to_value(self).expect("update status contains only strings and counters")
    }

    fn begin(&mut self, token: u64, action: Action) -> Result<Work, Problem> {
        if self.token != token {
            return Err(STALE);
        }
        let installer = self.installer?;
        let (phase, work) = match (&self.phase, action) {
            (Phase::Idle { .. } | Phase::Current, Action::Check) => {
                (Phase::Checking, Work::Check(installer, self.channel))
            }
            (Phase::Available { offer, .. }, Action::Download) => {
                let (_cancel, stop) = oneshot::channel();
                (
                    Phase::Downloading {
                        offer: offer.clone(),
                        received: 0,
                        total: None,
                        _cancel,
                    },
                    Work::Download(offer.clone(), stop),
                )
            }
            (Phase::Downloading { offer, .. }, Action::Cancel) => (
                Phase::Available {
                    offer: offer.clone(),
                    error: None,
                },
                Work::Done,
            ),
            (Phase::Available { .. } | Phase::Ready { .. }, Action::Discard) => {
                (Phase::Idle { error: None }, Work::Done)
            }
            (Phase::Ready { offer, .. }, Action::Install) => (
                Phase::Confirming {
                    offer: offer.clone(),
                },
                Work::Confirm(offer.clone()),
            ),
            _ => return Err(STALE),
        };
        self.transition(phase);
        Ok(work)
    }

    fn can_switch(&self) -> bool {
        matches!(
            self.phase,
            Phase::Idle { .. } | Phase::Current | Phase::Available { .. }
        )
    }
}

type State = Mutex<Updates>;

pub fn init(app: &AppHandle, channel: Channel) {
    app.manage(State::new(Updates::new(Installer::for_app(app), channel)));
}

pub fn installing(app: &AppHandle) -> bool {
    app.try_state::<State>().is_some_and(|state| {
        matches!(
            lock(&state).phase,
            Phase::Confirming { .. } | Phase::Installing { .. }
        )
    })
}

fn publish(app: &AppHandle, snapshot: &Value) {
    let _ = app.emit_to(MAIN, "update-state", snapshot);
}

// Serialize a channel change with the check it selects. Failed saves leave the offer intact.
// Downloaded bytes are only discarded by an explicit action.
pub fn save(app: &AppHandle, sent: PageSettings) -> Result<(), String> {
    let state = app.state::<State>();
    let mut updates = lock(&state);
    let channel = sent.channel;
    let changed = channel != updates.channel;
    if changed && !updates.can_switch() {
        return Err("Finish or discard the update before changing releases.".into());
    }
    app.state::<Shell>().change(|current| {
        sent.apply(current);
        Ok(())
    })?;
    if changed {
        updates.channel = channel;
        updates.checked_at = None;
        updates.transition(Phase::Idle { error: None });
        let snapshot = updates.snapshot();
        drop(updates);
        publish(app, &snapshot);
    }
    Ok(())
}

#[tauri::command]
pub fn update_status(app: AppHandle) -> Value {
    lock(&app.state::<State>()).snapshot()
}

// A late task may never complete a different request or resurrect a cancelled download.
fn finish(app: &AppHandle, token: u64, phase: Phase) -> Result<u64, Problem> {
    let state = app.state::<State>();
    let mut updates = lock(&state);
    if updates.token != token {
        return Err(STALE);
    }
    if matches!(updates.phase, Phase::Checking)
        && matches!(phase, Phase::Current | Phase::Available { .. })
    {
        updates.checked_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .map(|d| d.as_secs());
    }
    updates.transition(phase);
    let token = updates.token;
    let snapshot = updates.snapshot();
    drop(updates);
    publish(app, &snapshot);
    Ok(token)
}

fn progress(app: &AppHandle, token: u64, bytes: u64, length: Option<u64>) {
    let state = app.state::<State>();
    let mut updates = lock(&state);
    if updates.token != token {
        return;
    }
    if let Phase::Downloading {
        received, total, ..
    } = &mut updates.phase
    {
        *received = bytes;
        *total = length;
        updates.revision += 1;
        let snapshot = updates.snapshot();
        drop(updates);
        publish(app, &snapshot);
    }
}

async fn run(app: &AppHandle, token: u64, action: Action, prompt: Prompt) -> Result<(), Problem> {
    let (token, work, snapshot) = {
        let state = app.state::<State>();
        let mut updates = lock(&state);
        let work = updates.begin(token, action)?;
        (updates.token, work, updates.snapshot())
    };
    publish(app, &snapshot);
    match work {
        Work::Done => {}
        Work::Check(installer, channel) => {
            let phase = match release::check(app, installer, channel).await {
                Ok(None) => Phase::Current,
                Ok(Some(offer)) => Phase::Available { offer, error: None },
                Err(e) => Phase::Idle { error: Some(e) },
            };
            finish(app, token, phase)?;
        }
        Work::Download(offer, stop) => {
            let result = tokio::select! {
                _ = stop => return Ok(()),
                result = offer.download(|n, total| progress(app, token, n, total)) => result,
            };
            match result {
                Ok(bytes) => {
                    let token = finish(
                        app,
                        token,
                        Phase::Verifying {
                            offer: offer.clone(),
                        },
                    )?;
                    let result =
                        tauri::async_runtime::spawn_blocking(move || offer.verify(bytes)).await;
                    let phase = match result.unwrap_or(Err("Couldn’t verify the download.")) {
                        Ok(offer) => Phase::Ready { offer, error: None },
                        // Recheck the release instead of retrying an invalid signature.
                        Err(e) => Phase::Idle { error: Some(e) },
                    };
                    finish(app, token, phase)?;
                }
                Err(e) => {
                    finish(
                        app,
                        token,
                        Phase::Available {
                            offer,
                            error: Some(e),
                        },
                    )?;
                }
            }
        }
        Work::Confirm(offer) => {
            let message = format!(
                "Install version {} and restart? Calls will end. Anyone using a server on this computer will disconnect until it restarts.",
                offer.version(),
            );
            let yes = confirm(app, prompt, message, "Install and restart").await;
            if !yes {
                finish(app, token, Phase::Ready { offer, error: None })?;
                return Ok(());
            }
            let token = finish(
                app,
                token,
                Phase::Installing {
                    offer: offer.clone(),
                },
            )?;
            let handle = app.clone();
            let verified = offer.clone();
            let result = tauri::async_runtime::spawn_blocking(move || install(&handle, &verified))
                .await
                .unwrap_or(Err(INSTALL_FAILED));
            match result {
                Ok(()) => app.request_restart(),
                Err(error) => {
                    finish(
                        app,
                        token,
                        Phase::Ready {
                            offer,
                            error: Some(error),
                        },
                    )?;
                }
            }
        }
    }
    Ok(())
}

fn install(app: &AppHandle, verified: &Verified) -> Result<(), Problem> {
    let visible = main_window(app).is_some_and(|window| window.is_visible().unwrap_or(false));
    let resume = |server: bool, shown: bool| {
        app.state::<Shell>()
            .change(|current| {
                current.resume_server = server;
                current.resume_window = shown;
                Ok(())
            })
            .map_err(|_| "Couldn’t save the restart settings.")
    };
    server::during_update(
        app,
        |running| resume(running, visible),
        || {
            if let Err(problem) = verified.install() {
                resume(false, false)?;
                return Err(problem);
            }
            Ok(())
        },
    )
}

#[tauri::command]
pub async fn update_action(app: AppHandle, token: u64, action: Action) -> Result<Value, Problem> {
    // A hidden webview cannot initiate network work or a restart. Checks requested by
    // the user from the tray and the explicit startup preference use native paths.
    let prompt = Prompt::page(&app);
    if matches!(action, Action::Check | Action::Download | Action::Install) && !prompt.current(&app)
    {
        return Err("Open the app window to manage updates.");
    }
    run(&app, token, action, prompt).await?;
    Ok(update_status(app))
}

fn check_token(app: &AppHandle) -> Option<u64> {
    let state = app.state::<State>();
    let updates = lock(&state);
    matches!(updates.phase, Phase::Idle { .. } | Phase::Current).then_some(updates.token)
}

pub fn check_if_idle(app: &AppHandle) {
    let Some(token) = check_token(app) else {
        return;
    };
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let _ = run(&app, token, Action::Check, Prompt::Tray).await;
    });
}

async fn confirm(app: &AppHandle, prompt: Prompt, message: String, accept: &'static str) -> bool {
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || prompt.ask(&app, &message, accept, "Later"))
        .await
        .unwrap_or(false)
}

// A menu request can finish while the main window is hidden. Each action runs at most once.
// Cancelling a download from Settings must not prompt the user to download it again.
pub fn from_menu(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(message) = menu_steps(&app).await {
            app.dialog().message(message).show(|_| {});
        }
    });
}

async fn menu_steps(app: &AppHandle) -> Result<(), Problem> {
    let state = app.state::<State>();
    if let Some(token) = check_token(app) {
        run(app, token, Action::Check, Prompt::Tray).await?;
    }
    let available = {
        let updates = lock(&state);
        match &updates.phase {
            Phase::Available { offer, .. } => Some((updates.token, offer.version().to_owned())),
            Phase::Ready { .. } => None,
            Phase::Unavailable { reason } => return Err(reason),
            Phase::Idle { error } => return Err(error.unwrap_or(STALE)),
            Phase::Current => {
                drop(updates);
                app.dialog()
                    .message("No newer version on this channel.")
                    .show(|_| {});
                return Ok(());
            }
            _ => return Err(BUSY),
        }
    };
    if let Some((token, version)) = available {
        let message = format!("Version {version} is available. Download it from GitHub?");
        if !confirm(app, Prompt::Tray, message, "Download").await {
            return Ok(());
        }
        run(app, token, Action::Download, Prompt::Tray).await?;
    }
    let token = {
        let updates = lock(&state);
        match &updates.phase {
            Phase::Ready { .. } => updates.token,
            Phase::Idle { error: Some(error) }
            | Phase::Available {
                error: Some(error), ..
            } => return Err(error),
            _ => return Ok(()),
        }
    };
    run(app, token, Action::Install, Prompt::Tray).await?;
    if let Phase::Ready {
        error: Some(error), ..
    } = &lock(&state).phase
    {
        return Err(error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_check_in_unconfigured_builds() {
        let mut updates = Updates::new(Err("unavailable"), Channel::Stable);
        assert!(updates.begin(0, Action::Check).is_err());
        assert_eq!(updates.snapshot()["phase"], "unavailable");
        assert_eq!(updates.token, 0);
    }

    #[test]
    fn stale_or_impossible_actions_do_not_mutate_state() {
        let mut updates = Updates::new(Ok(Installer::Image), Channel::Weekly);
        assert!(updates.begin(0, Action::Install).is_err());
        assert!(matches!(
            updates.begin(0, Action::Check),
            Ok(Work::Check(_, Channel::Weekly))
        ));
        assert!(!updates.can_switch());
        let snapshot = updates.snapshot();
        assert_eq!(snapshot["revision"], 1);
        assert_eq!(snapshot["channel"], "weekly");
        for action in [
            Action::Check,
            Action::Cancel,
            Action::Download,
            Action::Discard,
            Action::Install,
        ] {
            assert!(updates.begin(0, action).is_err());
            assert!(updates.begin(1, action).is_err());
            assert_eq!(updates.snapshot(), snapshot);
        }
        updates.transition(Phase::Current);
        assert!(updates.can_switch());
        assert!(updates.begin(1, Action::Check).is_err());
        assert!(updates.begin(2, Action::Check).is_ok());
    }
}
