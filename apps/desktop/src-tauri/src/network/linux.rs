use super::Page;
use rchat_forwarder::route::WEBVIEW_BYPASS;
use webkit2gtk::{
    NetworkProxyMode, NetworkProxySettings, SettingsExt, WebView, WebViewExt, WebsiteDataManagerExt,
};

pub(super) fn apply(view: &WebView, page: &Page) {
    let Some(manager) = view.website_data_manager() else {
        view.stop_loading();
        return;
    };
    if let Some(endpoint) = page.current() {
        // WebKitGTK cannot prompt a CORS preflight for a 407. In libsoup an
        // HTTP proxy with userinfo can also lose the path on retry. Authenticate
        // before HTTP starts and let the forwarder resolve every remote name.
        let (user, token) = endpoint.authentication();
        let url = format!("socks5://{user}:{token}@127.0.0.1:{}", endpoint.port());
        if let Some(settings) = WebViewExt::settings(view) {
            settings.set_enable_dns_prefetching(false);
        }
        let mut proxy = NetworkProxySettings::new(Some(url.as_str()), WEBVIEW_BYPASS);
        manager.set_network_proxy_settings(NetworkProxyMode::Custom, Some(&mut proxy));
    } else {
        manager.set_network_proxy_settings(NetworkProxyMode::Default, None);
    }
}
