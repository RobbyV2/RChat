//! All changes are serialized by the settings file guard. Credentials are
//! written under new hop IDs before committing the matching non-secret JSON.
use super::{Page, RelayPool};
use crate::{MAIN, lock, main_window};
use rchat_desktop_core::network::ProxyFile;
use rchat_forwarder::{
    Forwarder, Keychain, ProxyState, SecretString,
    route::{Held, Hop, Platform, Protocol, Stored, parse_settings, settings_bytes},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use tauri::{AppHandle, Emitter, Manager};

const INVALID: &str = "Check the proxy address, chain and exceptions.";
const BAD_FILE: &str = "Proxy settings can't be read. Traffic is on hold.";
const SAVE: &str = "Network settings could not be saved. Please reopen Network and try again.";
const KEY: &str = "Unlock the device keychain and enter the proxy password again.";

fn reason(held: Held) -> &'static str {
    match held {
        Held::Newer => "newer",
        Held::Unreadable => "unreadable",
        Held::Paused => "paused",
        Held::Engine => "engine",
        Held::Restart => "restart",
        Held::Unsupported => "unsupported",
    }
}

fn event(state: ProxyState) -> Value {
    match state {
        ProxyState::Ok => json!({"kind":"ok"}),
        ProxyState::Unreachable => json!({"kind":"unreachable"}),
        ProxyState::Refused => json!({"kind":"refused"}),
        ProxyState::Auth => json!({"kind":"auth"}),
        ProxyState::Held(why) => json!({"kind":"held","why":reason(why)}),
        ProxyState::Blocked { host, port } => json!({"kind":"blocked","host":host,"port":port}),
        ProxyState::PreviewsOff => json!({"kind":"previewsOff"}),
    }
}

pub(super) fn events(app: &AppHandle, forwarder: &Forwarder) {
    let mut states = forwarder.subscribe();
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            match states.recv().await {
                Ok(state) => {
                    let _ = app.emit_to(MAIN, "proxy_state", event(state));
                }
                Err(_) if states.is_closed() => break,
                Err(_) => {}
            }
        }
    });
}

#[tauri::command]
pub fn network_state(app: AppHandle) -> Value {
    let file = app.state::<Mutex<ProxyFile>>();
    let file = lock(&file);
    let policy = app.state::<Forwarder>().policy();
    let settings: Option<Value> = file
        .page()
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok());
    json!({
        "settings":settings,
        "enabled":policy.proxy_set(),
        "held":policy.held().map(reason),
        "systemOnly":policy.platform == Platform::SystemOnly,
        "androidShared":cfg!(target_os="android") && policy.platform==Platform::Runtime && policy.proxy_set(),
    })
}

fn needs_key(hop: &Hop) -> bool {
    matches!(
        hop,
        Hop::External {
            protocol: Protocol::Shadowsocks { .. },
            ..
        } | Hop::External {
            protocol: Protocol::Socks5 { .. } | Protocol::Http { .. },
            user: Some(_),
            ..
        }
    )
}

enum Change {
    Save(Vec<u8>, BTreeMap<String, SecretString>),
    Pause(bool),
}

fn save(
    file: &mut ProxyFile,
    keys: &Keychain,
    next: &Stored,
    data: &[u8],
    mut secrets: BTreeMap<String, SecretString>,
) -> Result<(), &'static str> {
    let previous = file.stored().chain().to_vec();
    let mut written = Vec::new();
    let mut persist = || {
        for hop in next.chain().iter().filter(|h| needs_key(h)) {
            if let Some(password) = secrets.remove(hop.id()) {
                if previous.iter().any(|old| old.id() == hop.id()) {
                    return Err(INVALID);
                }
                keys.save(hop, password).map_err(|_| KEY)?;
                written.push(hop);
            } else if !previous.contains(hop) {
                return Err("Enter the password or key for the new proxy.");
            }
        }
        if !secrets.is_empty() {
            return Err(INVALID);
        }
        file.save(data).map_err(|_| SAVE)
    };
    if let Err(error) = persist() {
        for hop in written {
            let _ = keys.forget(hop);
        }
        return Err(error);
    }
    for old in &previous {
        if needs_key(old) && !next.chain().contains(old) {
            let _ = keys.forget(old);
        }
    }
    Ok(())
}

fn change(app: &AppHandle, change: Change) -> Result<(), &'static str> {
    let file = app.state::<Mutex<ProxyFile>>();
    let mut file = lock(&file);
    let forwarder = app.state::<Forwarder>();
    let page = app.state::<Page>();
    let (data, secrets) = match change {
        Change::Save(data, secrets) => (data, secrets),
        Change::Pause(paused) => {
            let original = file.page().map_err(|_| BAD_FILE)?;
            (
                settings_bytes(Some(&original), Some(paused)).map_err(|_| BAD_FILE)?,
                BTreeMap::new(),
            )
        }
    };
    let stored = parse_settings(Some(&data));
    if file.stored().error().is_some() {
        return Err(BAD_FILE);
    }
    if stored.error().is_some() {
        return Err(INVALID);
    }
    let mut next = forwarder.policy();
    let was_held = next.held().is_some();
    let system_only = next.platform == Platform::SystemOnly;
    if system_only && stored.paused() {
        return Err("Holding traffic is unavailable on this device.");
    }
    next.stored = stored;
    if next.held() == Some(Held::Unsupported) {
        return Err("This device cannot apply that proxy setting.");
    }
    let resuming = was_held && next.held().is_none();
    let new_page = !system_only && next.proxy_set() && page.current().is_none();
    if new_page {
        tauri::async_runtime::block_on(page.prepare(&forwarder)).map_err(|_| SAVE)?;
    }
    if let Err(error) = save(
        &mut file,
        app.state::<Arc<Keychain>>().inner(),
        &next.stored,
        &data,
        secrets,
    ) {
        if new_page {
            lock(&page.0).take();
        }
        return Err(error);
    }
    let enabled = next.proxy_set();
    let changes = forwarder.update(next);
    app.state::<RelayPool>().reroute();
    if !enabled && !cfg!(windows) {
        lock(&page.0).take();
    }
    drop(file);
    #[cfg(windows)]
    if changes.restart {
        app.restart();
    }
    if let Some(window) = main_window(app) {
        let reload =
            resuming || changes.close_page || changes.reload_webview || !changes.close.is_empty();
        if reload {
            let _ = app.emit_to(MAIN, "proxy_state", json!({"kind":"reroute"}));
        }
        #[cfg(target_os = "linux")]
        if changes.reload_webview {
            let page = page.inner().clone();
            window
                .with_webview(move |view| super::linux::apply(&view.inner(), &page))
                .map_err(|_| SAVE)?;
        }
        #[cfg(target_os = "android")]
        if !system_only && changes.reload_webview && page.apply_android(app).is_err() {
            let _ = window.destroy();
            return Err(SAVE);
        }
        #[cfg(target_vendor = "apple")]
        if !system_only && changes.reload_webview {
            let page = page.inner().clone();
            let (tx, rx) = std::sync::mpsc::channel();
            window
                .with_webview(move |view| {
                    let _ = tx.send(super::apple::apply(Some(view.inner()), &page).is_some());
                })
                .map_err(|_| SAVE)?;
            if rx.recv() != Ok(true) {
                // A saved route may never continue using the previous data store.
                let _ = window.destroy();
                return Err(SAVE);
            }
        }
        if reload {
            window.reload().map_err(|_| SAVE)?;
        }
    }
    let _ = app.emit_to(MAIN, "proxy_state", json!({"kind":"changed"}));
    Ok(())
}

async fn apply(app: AppHandle, update: Change) -> Result<Value, &'static str> {
    let handle = app.clone();
    tauri::async_runtime::spawn_blocking(move || change(&handle, update))
        .await
        .map_err(|_| SAVE)??;
    Ok(network_state(app))
}

#[tauri::command]
pub async fn network_save(
    app: AppHandle,
    settings: Value,
    secrets: BTreeMap<String, String>,
) -> Result<Value, &'static str> {
    if secrets.len() > 2 {
        return Err(INVALID);
    }
    let secrets = secrets
        .into_iter()
        .map(|(id, secret)| (id, SecretString::from(secret)))
        .collect();
    let bytes = serde_json::to_vec(&settings).map_err(|_| INVALID)?;
    apply(app, Change::Save(bytes, secrets)).await
}

#[tauri::command]
pub async fn network_pause(app: AppHandle, paused: bool) -> Result<Value, &'static str> {
    apply(app, Change::Pause(paused)).await
}
