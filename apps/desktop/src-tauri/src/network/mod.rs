//! The webview shares the same live route table as the shell and the app's server.
pub mod commands;
pub mod ice;
use crate::lock;
use rchat_forwarder::{Endpoint, Forwarder, Principal, relay::RelayPool};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Manager, WebviewWindow};

#[cfg(target_os = "linux")]
mod linux;

#[derive(Clone, Default)]
pub struct Page(Arc<Mutex<Option<Arc<Endpoint>>>>);

impl Page {
    fn current(&self) -> Option<Arc<Endpoint>> {
        lock(&self.0).clone()
    }

    pub fn url(&self) -> Option<url::Url> {
        let endpoint = self.current()?;
        Some(
            url::Url::parse(&format!("http://127.0.0.1:{}", endpoint.port()))
                .expect("loopback proxy URL"),
        )
    }

    async fn prepare(&self, forwarder: &Forwarder) -> std::io::Result<()> {
        if self.current().is_none() {
            #[cfg(windows)]
            let principal = Principal::WebView2 {
                admit: rchat_desktop_core::network::webview_peer,
            };
            #[cfg(not(windows))]
            let principal = Principal::Webview { own_ports: vec![] };
            let endpoint = forwarder.listen(principal).await?;
            lock(&self.0).get_or_insert_with(|| Arc::new(endpoint));
        }
        Ok(())
    }
}

pub fn init(app: &AppHandle, forwarder: &Forwarder) -> tauri::Result<()> {
    let page = Page::default();
    if forwarder.policy().proxy_set() {
        tauri::async_runtime::block_on(page.prepare(forwarder))?;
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
        window.with_webview(move |view| linux::attach(&view.inner(), page))?;
    }
    #[cfg(not(target_os = "linux"))]
    let _ = window;
    Ok(())
}
