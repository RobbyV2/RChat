#[cfg(desktop)]
mod activation;
#[cfg(desktop)]
mod app_menu;
#[cfg(desktop)]
mod capture;
mod files;
#[cfg(desktop)]
mod integration;
mod links;
#[cfg(target_os = "linux")]
mod linux_media;
mod network;
mod pow;
#[cfg(all(desktop, feature = "server"))]
mod server;
#[cfg(desktop)]
mod share_audio;
#[cfg(desktop)]
mod streaming;
#[cfg(desktop)]
mod updates;
#[cfg(desktop)]
mod voice_shortcuts;
// A build without the app's own server: none runs, and the tray has no server block.
#[cfg(all(desktop, not(feature = "server")))]
mod server {
    use rchat_desktop_core::tray_menu::{Effect, Server};
    use tauri::AppHandle;

    pub fn running(_: &AppHandle) -> bool {
        false
    }

    pub fn tray_block(_: &AppHandle) -> Option<Server> {
        None
    }

    pub fn start_later(_: &AppHandle) {}

    pub fn stop_now(_: &AppHandle) {}

    pub fn during_update(
        _: &AppHandle,
        prepare: impl FnOnce(bool) -> Result<(), &'static str>,
        install: impl FnOnce() -> Result<(), &'static str>,
    ) -> Result<(), &'static str> {
        prepare(false)?;
        install()
    }

    pub fn pick(_: &AppHandle, _: Effect) {}
}
#[cfg(feature = "smoke")]
mod smoke;
#[cfg(desktop)]
mod tray;
#[cfg(desktop)]
mod tray_smoke;
#[cfg(target_os = "linux")]
mod webrtc_smoke;

use rchat_desktop_core::settings::{self, Settings};
use std::path::PathBuf;
#[cfg(desktop)]
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use tauri::ipc::{InvokeBody, Request};
use tauri::webview::{NewWindowResponse, PageLoadEvent};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow, WebviewWindowBuilder};
use tauri_plugin_clipboard_manager::ClipboardExt;
#[cfg(mobile)]
use tauri_plugin_deep_link::DeepLinkExt;
use tauri_plugin_dialog::{DialogExt, FilePath};
use tauri_plugin_notification::{NotificationExt, PermissionState};
use tauri_plugin_opener::OpenerExt;
use url::Url;

const MAIN: &str = "main";

struct Shell {
    dir: PathBuf,
    settings: Mutex<Settings>,
    links: Mutex<links::PendingLinks>,
    saves: files::Saves,
    #[cfg(mobile)]
    notification_listener: Mutex<bool>,
    #[cfg(desktop)]
    documents: Mutex<activation::Documents>,
    #[cfg(desktop)]
    menu_section: Mutex<Option<app_menu::Section>>,
    #[cfg(desktop)]
    voice: Mutex<voice_shortcuts::CallShortcuts>,
    #[cfg(desktop)]
    streaming: Mutex<rchat_desktop_core::streaming::Streaming>,
    #[cfg(desktop)]
    share_audio: Mutex<share_audio::ShareSound>,
    #[cfg(desktop)]
    tray: Mutex<Option<tray::Tray>>,
    #[cfg(desktop)]
    reported: Mutex<tray::Reported>,
    #[cfg(desktop)]
    detection: capture::Detection,
    #[cfg(desktop)]
    prompt: Mutex<()>,
    #[cfg(desktop)]
    document: AtomicU64,
    #[cfg(desktop)]
    integration: Mutex<()>,
    #[cfg(desktop)]
    opening: Mutex<()>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Shell {
    fn new(dir: PathBuf, settings: Settings) -> Self {
        Shell {
            dir,
            settings: Mutex::new(settings),
            links: Mutex::default(),
            saves: files::Saves::default(),
            #[cfg(mobile)]
            notification_listener: Mutex::default(),
            #[cfg(desktop)]
            documents: Mutex::default(),
            #[cfg(desktop)]
            menu_section: Mutex::default(),
            #[cfg(desktop)]
            voice: Mutex::default(),
            #[cfg(desktop)]
            streaming: Mutex::default(),
            #[cfg(desktop)]
            share_audio: Mutex::default(),
            #[cfg(desktop)]
            tray: Mutex::new(None),
            #[cfg(desktop)]
            reported: Mutex::default(),
            #[cfg(desktop)]
            detection: capture::Detection::default(),
            #[cfg(desktop)]
            prompt: Mutex::new(()),
            #[cfg(desktop)]
            document: AtomicU64::new(0),
            #[cfg(desktop)]
            integration: Mutex::new(()),
            #[cfg(desktop)]
            opening: Mutex::new(()),
        }
    }

    #[cfg(desktop)]
    fn revoke_prompts(&self) {
        self.document.fetch_add(1, Ordering::SeqCst);
        lock(&self.documents).revoke_read();
    }

    #[cfg(desktop)]
    fn reset_document(&self) {
        self.revoke_prompts();
        lock(&self.voice).reset();
        lock(&self.streaming).reset();
        share_audio::reset(self);
    }

    fn settings(&self) -> Settings {
        lock(&self.settings).clone()
    }

    // Every change to the settings: made and written under one lock, so two writers can't undo
    // each other. A refused change saves nothing.
    fn change<T>(
        &self,
        change: impl FnOnce(&mut Settings) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut current = lock(&self.settings);
        let mut next = current.clone();
        let changed = change(&mut next)?;
        settings::save(&self.dir, &next).map_err(|e| plain(e, "Could not save settings"))?;
        *current = next;
        Ok(changed)
    }
}

fn os() -> &'static str {
    if cfg!(target_os = "android") {
        "android"
    } else if cfg!(target_os = "ios") {
        "ios"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(windows) {
        "windows"
    } else {
        "linux"
    }
}

// Runs before the page's own scripts, so the page can pick its window chrome (or none, on phones)
// before it renders.
fn init_script(version: &str) -> String {
    let info = serde_json::json!({ "os": os(), "version": version });
    format!("Object.defineProperty(window,'__RCHAT_DESKTOP__',{{value:Object.freeze({info})}});")
}

fn main_window(app: &AppHandle) -> Option<WebviewWindow> {
    app.get_webview_window(MAIN)
}

// A tray action has no page and can work in a server-only session. The page has no
// way to request that authority. Its approval belongs to one visible document.
#[cfg(desktop)]
#[derive(Clone, Copy)]
enum Prompt {
    Page(u64),
    Tray,
}

#[cfg(desktop)]
impl Prompt {
    fn page(app: &AppHandle) -> Self {
        Self::Page(app.state::<Shell>().document.load(Ordering::SeqCst))
    }

    fn current(self, app: &AppHandle) -> bool {
        match self {
            Self::Tray => true,
            Self::Page(id) => {
                app.state::<Shell>().document.load(Ordering::SeqCst) == id
                    && main_window(app).is_some_and(|w| w.is_visible().unwrap_or(false))
            }
        }
    }

    // Blocking worker only. Never stack a second approval over an existing one.
    fn ask(self, app: &AppHandle, question: &str, accept: &str, cancel: &str) -> bool {
        use tauri_plugin_dialog::MessageDialogButtons;
        let shell = app.state::<Shell>();
        let Ok(_prompt) = shell.prompt.try_lock() else {
            return false;
        };
        let dialog = app
            .dialog()
            .message(question)
            .buttons(MessageDialogButtons::OkCancelCustom(
                accept.into(),
                cancel.into(),
            ));
        match self {
            Self::Tray => dialog.blocking_show(),
            Self::Page(_) => {
                let Some(window) = main_window(app) else {
                    return false;
                };
                self.current(app)
                    && window.is_focused().unwrap_or(false)
                    && dialog.parent(&window).blocking_show()
                    && self.current(app)
            }
        }
    }
}

fn present(w: &WebviewWindow) {
    #[cfg(desktop)]
    let _ = w.unminimize();
    let _ = w.show();
    let _ = w.set_focus();
}

fn show_main(app: &AppHandle) {
    if let Some(window) = main_window(app) {
        present(&window);
        #[cfg(desktop)]
        return;
    }
    // Server-only login starts without loading accounts. A second launch, a tray action or
    // a link can all ask for the first window. Build once, outside the window event callback.
    #[cfg(desktop)]
    {
        let app = app.clone();
        let _opening = tauri::async_runtime::spawn_blocking(move || {
            let shell = app.state::<Shell>();
            let _guard = lock(&shell.opening);
            match main_window(&app)
                .map(Ok)
                .unwrap_or_else(|| create_main(&app))
            {
                Ok(window) => present(&window),
                Err(_) => app
                    .dialog()
                    .message("Couldn’t open the app window.")
                    .show(|_| {}),
            }
        });
    }
}

fn open_outside(app: &AppHandle, url: &Url) {
    if links::is_external(url) {
        let _ = app.opener().open_url(url.as_str(), None::<&str>);
    }
}

// Queues links for the page and wakes it up; the page takes them with `take_deep_links`, so a
// link that arrives before the page listens is not lost.
fn push_links(app: &AppHandle, urls: impl IntoIterator<Item = String>) {
    let found: Vec<String> = urls
        .into_iter()
        .filter_map(|u| links::deep_link(&u))
        .collect();
    if found.is_empty() {
        return;
    }
    let shell = app.state::<Shell>();
    let batch = lock(&shell.links).push(found);
    show_main(app);
    let _ = app.emit_to(MAIN, "deep-link", batch);
}

fn plain(e: impl std::fmt::Display, text: &str) -> String {
    eprintln!("{text}: {e}");
    text.to_string()
}

// The page gets the server's database address and extra settings blank, each with a flag that
// says whether one is set.
#[tauri::command]
fn desktop_settings(shell: State<'_, Shell>) -> serde_json::Value {
    settings::for_page(&shell.settings())
}

#[tauri::command]
fn set_desktop_settings(app: AppHandle, settings: settings::PageSettings) -> Result<(), String> {
    #[cfg(desktop)]
    {
        updates::save(&app, settings)
    }
    #[cfg(mobile)]
    app.state::<Shell>().change(|current| {
        settings.apply(current);
        Ok(())
    })
}

// Only an opaque delivery id returns to the page. The owning account and destination
// stay in the document that created the notice.
fn notification_actions(app: &AppHandle) -> tauri_plugin_notification::Result<()> {
    let main = app.clone();
    app.notification().on_action(move |action| {
        let Some(notice) = action.notification() else {
            return;
        };
        // Mobile reminders use positive ids. Only local, immediate alerts have a page callback.
        #[cfg(mobile)]
        if notice.id() >= 0 {
            return;
        }
        let clicked = match action.action_id() {
            "tap" => true,
            "dismiss" => false,
            _ => return,
        };
        #[cfg(desktop)]
        if clicked {
            show_main(&main);
        }
        let _ = main.emit_to(MAIN, "notification-action", (notice.id(), clicked));
    })
}

#[tauri::command]
async fn notify_close(app: AppHandle, id: i32) -> Result<(), String> {
    #[cfg(mobile)]
    if id >= 0 {
        return Ok(());
    }
    tauri::async_runtime::spawn_blocking(move || app.notification().remove_active(vec![id]))
        .await
        .map_err(|e| plain(e, "Could not close the notification"))?
        .map_err(|e| plain(e, "Could not close the notification"))
}

// Commands that reach a mobile plugin run off the main thread there, as the plugins' own do.
// While notifications are muted, nothing is shown, whichever page path asked.
#[cfg_attr(desktop, tauri::command)]
#[cfg_attr(mobile, tauri::command(async))]
fn notify(
    app: AppHandle,
    shell: State<'_, Shell>,
    title: String,
    body: String,
    id: Option<i32>,
) -> Result<bool, String> {
    if shell.settings().mute_notifications {
        return Ok(false);
    }
    // Register off the mobile UI thread, before the first alert. A listener failure
    // must not prevent delivery. The next alert retries it.
    #[cfg(mobile)]
    {
        let mut ready = lock(&shell.notification_listener);
        if !*ready {
            *ready = notification_actions(&app).is_ok();
        }
    }
    // A NUL anywhere rejects a D-Bus string. Freedesktop notification bodies
    // also support markup, including links and images supplied by the sender.
    let body = body.replace('\0', " ");
    #[cfg(target_os = "linux")]
    let body = body
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let mut notice = app
        .notification()
        .builder()
        .title(title.replace('\0', " "))
        .body(body);
    if let Some(id) = id {
        notice = notice.id(id);
        #[cfg(target_os = "linux")]
        {
            notice = notice.on_close(move || {
                let _ = app.emit_to(MAIN, "notification-action", (id, false));
            });
        }
    }
    notice
        .show()
        .map(|()| true)
        .map_err(|e| plain(e, "Could not show the notification"))
}

fn permission_name(state: PermissionState) -> &'static str {
    match state {
        PermissionState::Granted => "granted",
        PermissionState::Denied => "denied",
        PermissionState::Prompt | PermissionState::PromptWithRationale => "default",
    }
}

#[cfg_attr(desktop, tauri::command)]
#[cfg_attr(mobile, tauri::command(async))]
fn notify_permission(app: AppHandle) -> Result<&'static str, String> {
    app.notification()
        .permission_state()
        .map(permission_name)
        .map_err(|e| plain(e, "Could not check notifications"))
}

#[cfg_attr(desktop, tauri::command)]
#[cfg_attr(mobile, tauri::command(async))]
fn notify_request(app: AppHandle) -> Result<&'static str, String> {
    app.notification()
        .request_permission()
        .map(permission_name)
        .map_err(|e| plain(e, "Could not ask for notifications"))
}

// The operating system gets no message text, account name or note.
#[cfg(mobile)]
#[tauri::command(async)]
fn notify_reminder(
    app: AppHandle,
    shell: State<'_, Shell>,
    id: i32,
    at: Option<i64>,
) -> Result<(), String> {
    use tauri_plugin_notification::Schedule;
    let plugin = app.notification();
    let failed = |e| plain(e, "Could not schedule the reminder");
    plugin.cancel(vec![id]).map_err(failed)?;
    let Some(ms) = at else {
        return Ok(());
    };
    if shell.settings().mute_notifications
        || plugin.permission_state().map_err(failed)? != PermissionState::Granted
    {
        return Ok(());
    }
    let date = time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000)
        .map_err(|_| "Invalid reminder time".to_string())?;
    plugin
        .builder()
        .id(id)
        .title("Reminder")
        .body("Open the app to see your reminder.")
        .schedule(Schedule::At {
            date,
            repeating: false,
            allow_while_idle: false,
        })
        .show()
        .map_err(failed)
}

// Phones show the count in the page title only; the systems keep their own app badges.
#[tauri::command]
fn set_badge(app: AppHandle, count: u32) {
    #[cfg(desktop)]
    desktop::show_badge(&app, count);
    #[cfg(mobile)]
    let _ = (app, count);
}

#[cfg_attr(desktop, tauri::command)]
#[cfg_attr(mobile, tauri::command(async))]
fn copy_text(app: AppHandle, text: String) -> Result<(), String> {
    app.clipboard()
        .write_text(text)
        .map_err(|e| plain(e, "Could not copy"))
}

#[tauri::command]
async fn save_begin(
    app: AppHandle,
    shell: State<'_, Shell>,
    name: String,
) -> Result<Option<u32>, String> {
    let name = files::file_name(&name);
    #[cfg(feature = "smoke")]
    let preset = smoke::save_path(&name);
    #[cfg(not(feature = "smoke"))]
    let preset = None;
    let picked = preset.or_else(|| app.dialog().file().set_file_name(name).blocking_save_file());
    let Some(picked) = picked else {
        return Ok(None);
    };
    let id = start_save(&app, &shell, picked).map_err(|e| plain(e, "Could not save the file"))?;
    Ok(Some(id))
}

// On computers the bytes go to a temp file that replaces the chosen one at the end.
#[cfg(desktop)]
fn start_save(_app: &AppHandle, shell: &Shell, picked: FilePath) -> Result<u32, String> {
    let path = picked.into_path().map_err(|e| e.to_string())?;
    shell.saves.start(path).map_err(|e| e.to_string())
}

// Phones hand out a document (an Android content URI or an iOS file URL) that only the system
// can open, so the bytes go straight into it.
#[cfg(mobile)]
fn start_save(app: &AppHandle, shell: &Shell, picked: FilePath) -> Result<u32, String> {
    use tauri_plugin_fs::{FsExt, OpenOptions};
    let mut opts = OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    let file = app.fs().open(picked, opts).map_err(|e| e.to_string())?;
    Ok(shell.saves.start_direct(file))
}

#[cfg(desktop)]
fn read_picked(
    _app: &AppHandle,
    picked: FilePath,
    max_bytes: u64,
) -> Result<Option<String>, String> {
    let path = picked.into_path().map_err(|e| e.to_string())?;
    Ok(files::read_text(&path, max_bytes))
}

#[cfg(mobile)]
fn read_picked(
    app: &AppHandle,
    picked: FilePath,
    max_bytes: u64,
) -> Result<Option<String>, String> {
    use tauri_plugin_fs::{FsExt, OpenOptions};
    let mut opts = OpenOptions::new();
    opts.read(true);
    let file = app.fs().open(picked, opts).map_err(|e| e.to_string())?;
    Ok(files::read_limited(file, max_bytes))
}

// Async so writing a large piece does not hold up the main thread.
#[tauri::command]
async fn save_chunk(shell: State<'_, Shell>, request: Request<'_>) -> Result<(), String> {
    let id = request
        .headers()
        .get("x-save")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u32>().ok())
        .ok_or("Unknown save")?;
    match request.body() {
        InvokeBody::Raw(bytes) => shell
            .saves
            .write(id, bytes)
            .map_err(|e| plain(e, "Could not save the file")),
        InvokeBody::Json(_) => Err("Expected raw bytes".into()),
    }
}

#[tauri::command]
async fn save_end(shell: State<'_, Shell>, id: u32, ok: bool) -> Result<(), String> {
    if ok {
        shell
            .saves
            .finish(id)
            .map_err(|e| plain(e, "Could not save the file"))
    } else {
        shell.saves.abort(id);
        Ok(())
    }
}

#[tauri::command]
async fn open_text(
    app: AppHandle,
    accept: String,
    max_bytes: u64,
) -> Result<Option<String>, String> {
    let exts = files::extensions(&accept);
    let ext_refs: Vec<&str> = exts.iter().map(String::as_str).collect();
    let dialog = app.dialog().file();
    let dialog = if ext_refs.is_empty() {
        dialog
    } else {
        dialog.add_filter("Text", &ext_refs)
    };
    let Some(picked) = dialog.blocking_pick_file() else {
        return Ok(None);
    };
    read_picked(&app, picked, max_bytes).map_err(|e| plain(e, "Could not open the file"))
}

#[cfg_attr(desktop, tauri::command)]
#[cfg_attr(mobile, tauri::command(async))]
fn open_external(app: AppHandle, url: String) -> Result<(), String> {
    let url = Url::parse(&url).map_err(|_| "Not a link")?;
    if !links::is_external(&url) {
        return Err("Not a web link".into());
    }
    app.opener()
        .open_url(url.as_str(), None::<&str>)
        .map_err(|e| plain(e, "Could not open the link"))
}

#[tauri::command]
fn take_deep_links(shell: State<'_, Shell>, batch: Option<u64>) -> Vec<String> {
    lock(&shell.links).take(batch)
}

#[tauri::command]
async fn take_incoming_share(app: AppHandle) -> Result<serde_json::Value, String> {
    #[cfg(mobile)]
    {
        use tauri_plugin_rchat_share::ShareExt;
        let incoming = tauri::async_runtime::spawn_blocking(move || app.share().take_incoming())
            .await
            .map_err(|_| "Could not receive share")??;
        serde_json::to_value(incoming).map_err(|_| "Could not receive share".into())
    }
    #[cfg(desktop)]
    {
        let _ = app;
        Ok(serde_json::Value::Null)
    }
}

// The system share sheet; true when shared, false when the user closed it. Phones only.
#[tauri::command]
async fn share_text(app: AppHandle, title: Option<String>, text: String) -> Result<bool, String> {
    #[cfg(mobile)]
    {
        use tauri_plugin_rchat_share::ShareExt;
        app.share()
            .text(title.as_deref(), &text)
            .map_err(|e| plain(e, "Could not share"))
    }
    #[cfg(desktop)]
    {
        let _ = (app, title, text);
        Err("Sharing is not available here".into())
    }
}

// The phone's screen as a share: pictures go to `frames` until the page stops it or the system
// ends it. Android only.
#[tauri::command]
async fn screen_start(
    app: AppHandle,
    frames: tauri::ipc::Channel,
    height: u32,
    fps: u32,
) -> Result<bool, String> {
    #[cfg(target_os = "android")]
    {
        use tauri_plugin_rchat_share::ShareExt;
        app.share()
            .screen_start(frames, height.clamp(144, 1080), fps.clamp(1, 30))
            .await
            .map_err(|e| plain(e, "Could not share the screen"))
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (app, frames, height, fps);
        Err("Screen sharing isn't available on this device".into())
    }
}

#[tauri::command]
fn screen_stop(app: AppHandle) -> Result<(), String> {
    #[cfg(target_os = "android")]
    {
        use tauri_plugin_rchat_share::ShareExt;
        app.share()
            .screen_stop()
            .map_err(|e| plain(e, "Could not stop sharing the screen"))
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = app;
        Ok(())
    }
}

#[cfg(desktop)]
mod desktop {
    use super::*;
    use rchat_desktop_core::close::{self, Close, Quit};
    use rchat_desktop_core::launch::{self, Launch, Plan};
    use rchat_desktop_core::tray_menu::Snapshot;
    use tauri_plugin_dialog::MessageDialogButtons;

    const QUIT_QUESTION: &str =
        "Quit and stop your server? People connected to it are disconnected.";

    fn has_tray(app: &AppHandle) -> bool {
        lock(&app.state::<Shell>().tray).is_some()
    }

    // What this start does. A start after "Install and restart" takes its one-time flags, which
    // are cleared here so the next start is an ordinary one.
    pub fn plan(app: &AppHandle, tray: bool) -> Plan {
        let shell = app.state::<Shell>();
        let loaded = shell.settings();
        let args = || std::env::args_os().skip(1);
        let plan = if args().any(|a| a == launch::AFTER_UPDATE) {
            launch::after_update(&loaded, tray)
        } else {
            let requested = Launch::from_args(args().filter_map(|a| a.into_string().ok()));
            let launch = if requested == Launch::LegacyHidden
                && integration::autostart(app.clone()).unwrap_or(false)
            {
                Launch::Autostart
            } else {
                requested
            };
            launch::plan(launch, &loaded, tray)
        };
        if loaded.resume_server || loaded.resume_window {
            let cleared = shell.change(|current| {
                current.resume_server = false;
                current.resume_window = false;
                Ok(())
            });
            if let Err(e) = cleared {
                eprintln!("{e}");
            }
        }
        plan
    }

    fn ask_to_quit(app: &AppHandle) {
        let quit = app.clone();
        app.dialog()
            .message(QUIT_QUESTION)
            .buttons(MessageDialogButtons::OkCancelCustom(
                "Quit".into(),
                "Cancel".into(),
            ))
            .show(move |yes| {
                if yes && !updates::installing(&quit) {
                    quit.exit(0);
                }
            });
    }

    // Quitting stops the server for everyone connected to it, so it asks first while one runs.
    pub fn request_quit(app: &AppHandle) {
        if updates::installing(app) {
            return;
        }
        let settings = app.state::<Shell>().settings();
        match close::on_quit(&settings, server::running(app)) {
            Quit::Now => app.exit(0),
            Quit::Ask => ask_to_quit(app),
        }
    }

    // An exit nobody confirmed (the last window went away, or the system's own Quit) waits for
    // the answer while the server runs. `code` is set when the app itself decided to exit.
    pub fn on_exit_requested(app: &AppHandle, code: Option<i32>, api: &tauri::ExitRequestApi) {
        if code != Some(tauri::RESTART_EXIT_CODE) && updates::installing(app) {
            api.prevent_exit();
            return;
        }
        let settings = app.state::<Shell>().settings();
        if code.is_none() && close::on_quit(&settings, server::running(app)) == Quit::Ask {
            api.prevent_exit();
            ask_to_quit(app);
        }
    }

    // Puts up the tray; true when there is one.
    fn start_tray(app: &AppHandle) -> bool {
        let shell = app.state::<Shell>();
        let tray::Reported { unread, offline } = *lock(&shell.reported);
        let snapshot = Snapshot {
            webview: main_window(app).is_some(),
            offline,
            muted: shell.settings().mute_notifications,
            server: server::tray_block(app),
        };
        match tray::start(app, snapshot, unread, crate::show_main) {
            Ok(Some(tray)) => {
                *lock(&shell.tray) = Some(tray);
                let _ = app.emit_to(MAIN, "shell-settings", ());
                true
            }
            Ok(None) => false,
            Err(e) => {
                eprintln!("tray unavailable: {e}");
                false
            }
        }
    }

    // True when the tray is up. Linux has none without a StatusNotifierItem host; there the
    // tray comes up when a host appears later in the session.
    pub fn tray_now_or_later(app: &AppHandle) -> bool {
        if start_tray(app) {
            return true;
        }
        #[cfg(target_os = "linux")]
        tray::when_host_appears(app, start_tray);
        false
    }

    // Closing the main window hides it while the tray can bring it back, or quits.
    pub fn on_window_event(window: &tauri::Window, event: &tauri::WindowEvent) {
        if let tauri::WindowEvent::CloseRequested { api, .. } = event
            && window.label() == MAIN
        {
            let app = window.app_handle();
            if updates::installing(app) {
                api.prevent_close();
                return;
            }
            let settings = app.state::<Shell>().settings();
            match close::on_close(&settings, has_tray(app), server::running(app)) {
                Close::Hide => {
                    api.prevent_close();
                    // Hiding revokes page prompts even if the same window is immediately
                    // reopened. Calls, streaming and notification state continue in the tray.
                    app.state::<Shell>().revoke_prompts();
                    let _ = app.emit_to(MAIN, "window-hiding", ());
                    let _ = window.hide();
                }
                Close::Quit(Quit::Ask) => {
                    api.prevent_close();
                    ask_to_quit(app);
                }
                Close::Quit(Quit::Now) => {}
            }
        }
    }

    pub fn show_badge(app: &AppHandle, count: u32) {
        lock(&app.state::<Shell>().reported).unread = count;
        if let Err(e) = tray::set_unread(app, count) {
            eprintln!("tray icon: {e}");
        }
        let Some(w) = main_window(app) else { return };
        #[cfg(windows)]
        {
            use rchat_desktop_core::badge;
            let dot = (count > 0).then(|| tauri::image::Image::new_owned(badge::dot(16), 16, 16));
            let _ = w.set_overlay_icon(dot);
        }
        #[cfg(not(windows))]
        let _ = w.set_badge_count((count > 0).then_some(i64::from(count)));
    }

    // The page reports whether its accounts appear offline, for the tray's Status.
    #[tauri::command]
    pub fn set_tray_state(app: AppHandle, offline: bool) {
        lock(&app.state::<Shell>().reported).offline = Some(offline);
        if let Err(e) = tray::update(&app, |s| s.offline = Some(offline)) {
            eprintln!("tray menu: {e}");
        }
    }
}

fn create_main(app: &AppHandle) -> tauri::Result<WebviewWindow> {
    let config = app
        .config()
        .app
        .windows
        .iter()
        .find(|w| w.label == MAIN)
        .cloned()
        .ok_or_else(|| tauri::Error::WindowNotFound)?;
    let dev = if cfg!(dev) {
        app.config().build.dev_url.clone()
    } else {
        None
    };
    let nav_app = app.clone();
    let new_app = app.clone();
    let builder = WebviewWindowBuilder::from_config(app, &config)?
        .initialization_script(init_script(&app.package_info().version.to_string()));
    // Install the launch route before Wry can navigate. The platform hook
    // below supplies the loopback exceptions and credential challenge handler.
    #[cfg(any(windows, target_os = "linux"))]
    let builder = match app.state::<network::Page>().url() {
        Some(url) => builder.proxy_url(url),
        None => builder,
    };
    // A held device without webview proxy support must still load the bundled
    // recovery UI. Its document can use shell IPC and local resources only.
    let builder = {
        use tauri::http::header::{CONTENT_SECURITY_POLICY, HeaderValue};
        const RECOVERY: &str = concat!(
            "connect-src 'self' ipc: http://ipc.localhost; ",
            "img-src 'self' data: blob:; media-src 'self' data: blob:; frame-src 'none'"
        );
        let routes = app.state::<rchat_forwarder::Forwarder>().inner().clone();
        builder.on_web_resource_request(move |_, response| {
            use tauri::http::header::CONTENT_TYPE;
            if response
                .headers()
                .get(CONTENT_TYPE)
                .is_some_and(|v| v.as_bytes().starts_with(b"text/html"))
            {
                let policy = routes.policy();
                if policy.proxy_set() {
                    response
                        .headers_mut()
                        .insert("x-dns-prefetch-control", HeaderValue::from_static("off"));
                }
                if policy.platform == rchat_forwarder::route::Platform::SystemOnly
                    && policy.held().is_some()
                {
                    response
                        .headers_mut()
                        .append(CONTENT_SECURITY_POLICY, HeaderValue::from_static(RECOVERY));
                }
            }
        })
    };
    #[cfg(windows)]
    let builder = {
        let policy = app.state::<rchat_forwarder::Forwarder>().policy();
        if let Some(port) = app
            .state::<network::Page>()
            .url()
            .and_then(|u| u.port())
            .and_then(std::num::NonZeroU16::new)
        {
            // Wry replaces the default arguments when any custom flags are set.
            let mut flags = policy.windows_launch_flags(port);
            flags.extend(["--dns-prefetch-disable".into(), "--disable-quic".into()]);
            builder.additional_browser_args(&flags.join(" "))
        } else {
            builder
        }
    };
    #[cfg(feature = "smoke")]
    let builder = match smoke::script() {
        Some(js) => builder.initialization_script(js),
        None => builder,
    };
    #[cfg(target_os = "linux")]
    let builder =
        builder.initialization_script(app.state::<linux_media::VideoCodecs>().page_script());
    #[cfg(target_os = "linux")]
    let media_origin = dev.clone();
    let window = builder
        .on_navigation(move |url| {
            #[cfg(feature = "smoke")]
            if smoke::verdict(&nav_app, url) {
                return false;
            }
            let inside = links::is_app_url(url, dev.as_ref());
            if !inside {
                open_outside(&nav_app, url);
            }
            inside
        })
        .on_page_load(|webview, payload| match payload.event() {
            PageLoadEvent::Started => {
                webview.state::<Shell>().saves.clear();
                #[cfg(desktop)]
                webview.state::<Shell>().reset_document();
            }
            PageLoadEvent::Finished =>
            {
                #[cfg(target_os = "linux")]
                if webview.state::<linux_media::VideoCodecs>().work() {
                    let _ = webview.eval(linux_media::OPEN_CODECS);
                }
            }
        })
        .on_new_window(move |url, _| {
            open_outside(&new_app, &url);
            NewWindowResponse::Deny
        })
        .build()?;
    network::attach(&window)?;
    #[cfg(target_os = "linux")]
    window.with_webview(move |view| linux_media::configure(&view.inner(), media_origin))?;
    #[cfg(desktop)]
    {
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            let _ = tray::update(&handle, |state| state.webview = true);
        });
    }
    Ok(window)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    #[cfg(target_os = "linux")]
    linux_media::gstreamer_inside_appimage();
    #[cfg(target_os = "linux")]
    linux_media::play_hidden_videos();
    #[cfg(target_os = "linux")]
    if std::env::args_os().any(|a| a == linux_media::CODEC_PROBE) {
        linux_media::run_codec_probe();
    }
    let context = tauri::generate_context!();
    // GTK reads the program name before creating the event loop. Use the same ID for
    // Wayland, the X11 fallback and every window, even when launched from an AppImage.
    #[cfg(target_os = "linux")]
    {
        gtk::glib::set_prgname(Some(context.config().identifier.as_str()));
        gtk::glib::set_application_name("RChat");
    }
    #[cfg(desktop)]
    if std::env::args_os().any(|a| a == tray_smoke::FLAG) {
        return tray_smoke::run(context);
    }
    #[cfg(target_os = "linux")]
    if std::env::args_os().any(|a| a == webrtc_smoke::FLAG) {
        return webrtc_smoke::run(context);
    }
    #[cfg(all(desktop, feature = "server"))]
    if std::env::args_os().any(|a| a == rchat_desktop_core::server::smoke::FLAG) {
        std::process::exit(rchat_desktop_core::server::smoke::run());
    }
    let builder = tauri::Builder::default().manage(pow::Solves::default());
    #[cfg(desktop)]
    let builder = {
        use tauri_plugin_window_state::StateFlags;
        let flags = StateFlags::SIZE | StateFlags::POSITION | StateFlags::MAXIMIZED;
        // The updater and restart use the managed environment. Never feed the installer
        // deep links, SSO responses, paths or login flags from the original invocation.
        let mut restart = tauri::utils::Env::default();
        restart.args_os.truncate(1);
        restart
            .args_os
            .push(rchat_desktop_core::launch::AFTER_UPDATE.into());
        builder
            .manage(restart)
            .plugin(tauri_plugin_single_instance::init(|app, args, _| {
                let handle = app.clone();
                let _ = app.run_on_main_thread(move || activation::arguments(&handle, &args, true));
            }))
            .plugin(
                tauri_plugin_window_state::Builder::new()
                    .with_state_flags(flags)
                    .build(),
            )
            .plugin(tauri_plugin_updater::Builder::new().build())
    };
    #[cfg(mobile)]
    let builder = builder
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_rchat_share::init())
        .plugin(tauri_plugin_deep_link::init());
    let builder = builder.plugin(tauri_plugin_notification::init());
    #[cfg(target_os = "linux")]
    let builder = linux_media::with_webrtc(builder);
    // The mobile delegate forwards local alerts to the notification plugin.
    #[cfg(mobile)]
    let builder = builder.plugin(tauri_plugin_rchat_push::init());
    builder
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            desktop_settings,
            set_desktop_settings,
            notify,
            notify_close,
            notify_permission,
            notify_request,
            #[cfg(mobile)]
            notify_reminder,
            set_badge,
            copy_text,
            save_begin,
            save_chunk,
            save_end,
            open_text,
            open_external,
            take_deep_links,
            share_text,
            take_incoming_share,
            screen_start,
            screen_stop,
            network::commands::network_state,
            network::commands::network_save,
            network::commands::network_pause,
            network::ice::network_ice,
            pow::pow_solve,
            pow::pow_cancel,
            #[cfg(desktop)]
            activation::config_pending,
            #[cfg(desktop)]
            app_menu::take_menu_section,
            #[cfg(any(windows, target_os = "linux"))]
            app_menu::app_menu,
            #[cfg(desktop)]
            activation::config_preview,
            #[cfg(desktop)]
            activation::config_chunk,
            #[cfg(desktop)]
            activation::config_dismiss,
            #[cfg(desktop)]
            capture::capture_running,
            #[cfg(desktop)]
            capture::capture_programs,
            #[cfg(desktop)]
            capture::set_capture_programs,
            #[cfg(desktop)]
            capture::running_programs,
            #[cfg(desktop)]
            integration::autostart,
            #[cfg(desktop)]
            integration::installation::installation,
            #[cfg(desktop)]
            integration::installation::locate_installation,
            #[cfg(desktop)]
            integration::set_autostart,
            #[cfg(target_os = "linux")]
            integration::appimage_menu,
            #[cfg(desktop)]
            updates::update_status,
            #[cfg(desktop)]
            updates::update_action,
            #[cfg(desktop)]
            desktop::set_tray_state,
            #[cfg(desktop)]
            tray::tray_preferences,
            #[cfg(desktop)]
            tray::set_mute_notifications,
            #[cfg(desktop)]
            voice_shortcuts::voice_shortcut_page,
            #[cfg(desktop)]
            voice_shortcuts::voice_shortcut_status,
            #[cfg(desktop)]
            voice_shortcuts::voice_shortcuts,
            #[cfg(desktop)]
            voice_shortcuts::renew_voice_shortcuts,
            #[cfg(desktop)]
            voice_shortcuts::stop_voice_shortcuts,
            #[cfg(desktop)]
            streaming::streaming_hold,
            #[cfg(desktop)]
            streaming::streaming_release,
            #[cfg(desktop)]
            share_audio::share_audio_offer,
            #[cfg(desktop)]
            share_audio::share_audio_start,
            #[cfg(desktop)]
            share_audio::share_audio_stop,
            #[cfg(all(desktop, feature = "server"))]
            server::server_status,
            #[cfg(all(desktop, feature = "server"))]
            server::server_save,
            #[cfg(all(desktop, feature = "server"))]
            server::server_start,
            #[cfg(all(desktop, feature = "server"))]
            server::server_stop,
            #[cfg(all(desktop, feature = "server"))]
            server::server_restart,
            #[cfg(all(desktop, feature = "server"))]
            server::server_logs,
            #[cfg(all(desktop, feature = "server"))]
            server::server_backup,
            #[cfg(all(desktop, feature = "server"))]
            server::server_restore,
            #[cfg(all(desktop, feature = "server"))]
            server::server_test_address,
            #[cfg(all(desktop, feature = "server"))]
            server::server_move,
            #[cfg(all(desktop, feature = "server"))]
            server::server_pick_folder,
            #[cfg(all(desktop, feature = "server"))]
            server::server_open_folder,
            #[cfg(all(desktop, feature = "server"))]
            server::server_remove,
        ])
        .setup(|app| {
            let handle = app.handle().clone();
            #[cfg(target_os = "linux")]
            {
                let id = app.config().identifier.as_str();
                gtk::gdk::set_program_class(id);
                gtk::Window::set_default_icon_name(id);
            }
            #[cfg(target_os = "linux")]
            {
                let pages = handle.clone();
                app.manage(linux_media::VideoCodecs::remembered(
                    app.path().app_cache_dir()?.join("video-codecs"),
                    move |works| {
                        if works {
                            for window in pages.webview_windows().values() {
                                let _ = window.eval(linux_media::OPEN_CODECS);
                            }
                        }
                    },
                ));
            }
            let network = rchat_desktop_core::network::ProxyFile::load(&app.path().app_data_dir()?);
            use rchat_forwarder::{
                Forwarder, Keychain,
                route::{Platform, Policy},
            };
            let mut policy = Policy::new(network.stored().clone(), Platform::Runtime);
            policy.platform = network::platform(&handle, &policy);
            let keychain = std::sync::Arc::new(Keychain::new("default").expect("valid profile"));
            let forwarder = Forwarder::new(policy, keychain.clone());
            network::init(&handle, &forwarder)?;
            app.manage(forwarder);
            app.manage(keychain);
            app.manage(Mutex::new(network));
            let dir = app.path().app_config_dir()?;
            let loaded = settings::load(&dir);
            #[cfg(desktop)]
            let auto_update = loaded.auto_update;
            #[cfg(desktop)]
            updates::init(&handle, loaded.channel);
            app.manage(Shell::new(dir, loaded));
            #[cfg(all(desktop, feature = "server"))]
            server::init(&handle)?;
            #[cfg(all(desktop, feature = "server", feature = "smoke"))]
            smoke::own_server(&handle);
            #[cfg(desktop)]
            {
                notification_actions(&handle)?;
                app_menu::init(&handle)?;
                let tray = desktop::tray_now_or_later(&handle);
                let plan = desktop::plan(&handle, tray);
                if plan.webview {
                    let window = create_main(&handle)?;
                    if plan.show {
                        window.show()?;
                    }
                }
                if plan.server {
                    server::start_later(&handle);
                }
            }
            #[cfg(mobile)]
            create_main(&handle)?.show()?;
            #[cfg(desktop)]
            {
                // Unlike a generic deep-link event, a file activation never sends a path
                // or a file URL to the page. macOS also delivers Finder opens in RunEvent.
                let args: Vec<_> = std::env::args_os()
                    .take(3)
                    .map(|arg| arg.into_string().unwrap_or_default())
                    .collect();
                activation::arguments(&handle, &args, false);
            }
            #[cfg(mobile)]
            {
                let link_app = handle.clone();
                app.deep_link().on_open_url(move |event| {
                    push_links(&link_app, event.urls().iter().map(Url::to_string));
                });
                if let Ok(Some(urls)) = app.deep_link().get_current() {
                    push_links(&handle, urls.iter().map(Url::to_string));
                }
            }
            #[cfg(desktop)]
            if auto_update {
                updates::check_if_idle(&handle);
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            #[cfg(desktop)]
            {
                desktop::on_window_event(window, event);
                if window.label() == MAIN && matches!(event, tauri::WindowEvent::Destroyed) {
                    window.state::<Shell>().reset_document();
                }
            }
            #[cfg(mobile)]
            let _ = (window, event);
        })
        .build(context)
        .expect("failed to build the app")
        .run(|app, event| {
            #[cfg(desktop)]
            match &event {
                tauri::RunEvent::ExitRequested { code, api, .. } => {
                    desktop::on_exit_requested(app, *code, api);
                }
                // The server ends with the app: open requests get their time to finish.
                tauri::RunEvent::Exit => {
                    lock(&app.state::<Shell>().voice).reset();
                    lock(&app.state::<Shell>().streaming).reset();
                    if let Some(capture) = lock(&app.state::<Shell>().share_audio).reset() {
                        capture.stop();
                    }
                    server::stop_now(app);
                }
                #[cfg(target_os = "macos")]
                tauri::RunEvent::Opened { urls } => {
                    for url in urls.iter().take(20) {
                        activation::open(app, url.as_str());
                    }
                }
                #[cfg(target_os = "macos")]
                tauri::RunEvent::Reopen { .. } => show_main(app),
                _ => {}
            }
            let _ = (app, event);
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_script_names_the_os() {
        let script = init_script("1.2.3");
        assert!(script.starts_with("Object.defineProperty(window,'__RCHAT_DESKTOP__'"));
        assert!(script.contains(&format!("\"os\":\"{}\"", os())));
        assert!(script.contains("\"version\":\"1.2.3\""));
    }
}
