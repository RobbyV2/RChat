//! The webview shares the same live route table as the shell and the app's server.
pub mod commands;
pub mod ice;
use crate::lock;
use rchat_forwarder::{
    Endpoint, Forwarder, Principal,
    relay::RelayPool,
    route::{Platform, Policy},
};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Manager, WebviewWindow};

#[cfg(target_vendor = "apple")]
mod apple;
#[cfg(target_os = "linux")]
mod linux;

pub fn platform(_app: &AppHandle, _policy: &Policy) -> Platform {
    #[cfg(windows)]
    {
        Platform::Windows {
            launch_proxied: _policy.proxy_set(),
        }
    }
    #[cfg(not(windows))]
    {
        #[cfg(target_vendor = "apple")]
        if !apple::supported() {
            return Platform::SystemOnly;
        }
        #[cfg(target_os = "android")]
        {
            use tauri_plugin_rchat_share::ShareExt;
            if !_app.share().proxy_supported() {
                return Platform::SystemOnly;
            }
        }
        Platform::Runtime
    }
}

#[derive(Clone, Default)]
pub struct Page(Arc<Mutex<Option<Arc<Endpoint>>>>);

impl Page {
    fn current(&self) -> Option<Arc<Endpoint>> {
        lock(&self.0).clone()
    }

    #[cfg(any(windows, target_os = "linux"))]
    pub fn url(&self) -> Option<url::Url> {
        let endpoint = self.current()?;
        // Wry installs the listener before navigation. The GTK hook supplies
        // the private credentials, and until then the listener rejects dials.
        let scheme = if cfg!(target_os = "linux") {
            "socks5"
        } else {
            "http"
        };
        Some(
            url::Url::parse(&format!("{scheme}://127.0.0.1:{}", endpoint.port()))
                .expect("loopback proxy URL"),
        )
    }

    #[cfg(target_os = "android")]
    fn apply_android(&self, app: &AppHandle) -> std::io::Result<()> {
        use tauri_plugin_rchat_share::ShareExt;
        let port = self.current().map(|entry| entry.port());
        app.share()
            .proxy_apply(port)
            .map_err(|_| std::io::Error::other("Cannot install Android WebView proxy"))
    }

    async fn prepare(&self, forwarder: &Forwarder) -> std::io::Result<()> {
        if self.current().is_none() {
            #[cfg(windows)]
            let principal = Principal::WebView2 {
                admit: rchat_desktop_core::network::webview_peer,
            };
            #[cfg(target_os = "android")]
            let principal = Principal::Android;
            // Like the shell, GTK uses an authenticated SOCKS5 entry with
            // shared webview routing rules. It gets its own listener and key.
            #[cfg(target_os = "linux")]
            let principal = Principal::Shell { own_ports: vec![] };
            #[cfg(not(any(windows, target_os = "android", target_os = "linux")))]
            let principal = Principal::Webview { own_ports: vec![] };
            let endpoint = forwarder.listen(principal).await?;
            lock(&self.0).get_or_insert_with(|| Arc::new(endpoint));
        }
        Ok(())
    }
}

pub fn init(app: &AppHandle, forwarder: &Forwarder) -> tauri::Result<()> {
    let page = Page::default();
    let policy = forwarder.policy();
    if policy.proxy_set() && policy.platform != Platform::SystemOnly {
        tauri::async_runtime::block_on(page.prepare(forwarder))?;
        #[cfg(target_os = "android")]
        page.apply_android(app)?;
        #[cfg(target_vendor = "apple")]
        apple::apply(None, &page)
            .ok_or_else(|| std::io::Error::other("Cannot install WebKit proxy"))?;
    }
    commands::events(app, forwarder);
    app.manage(page);
    let pool = RelayPool::new(forwarder.clone());
    ice::events(app, &pool);
    app.manage(pool);
    Ok(())
}

pub fn attach(window: &WebviewWindow) -> tauri::Result<()> {
    #[cfg(target_os = "linux")]
    {
        let page = window.state::<Page>().inner().clone();
        if page.current().is_some() {
            window.with_webview(move |view| linux::apply(&view.inner(), &page))?;
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = window;
    Ok(())
}
