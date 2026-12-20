use super::Page;
use rchat_forwarder::route::WEBVIEW_BYPASS;
use webkit2gtk::{
    AuthenticationRequestExt, AuthenticationScheme, Credential, CredentialPersistence,
    NetworkProxyMode, NetworkProxySettings, SettingsExt, WebView, WebViewExt,
    WebsiteDataManagerExt,
    glib::translate::{ToGlibPtr, ToGlibPtrMut},
};

pub(super) fn apply(view: &WebView, page: &Page) {
    let Some(manager) = view.website_data_manager() else {
        view.stop_loading();
        return;
    };
    if let Some(endpoint) = page.current() {
        // WebKitGTK cannot prompt a CORS preflight for a 407. Give its
        // private proxy resolver the same ephemeral credentials as the
        // authenticate handler. This URI never reaches the page or the OS.
        let (user, token) = endpoint.authentication();
        let url = format!("http://{user}:{token}@127.0.0.1:{}", endpoint.port());
        if let Some(settings) = WebViewExt::settings(view) {
            settings.set_enable_dns_prefetching(false);
        }
        let mut proxy = NetworkProxySettings::new(Some(url.as_str()), WEBVIEW_BYPASS);
        manager.set_network_proxy_settings(NetworkProxyMode::Custom, Some(&mut proxy));
    } else {
        manager.set_network_proxy_settings(NetworkProxyMode::Default, None);
    }
}

pub(super) fn attach(view: &WebView, page: Page) {
    if page.current().is_some() {
        apply(view, &page);
    }
    view.connect_authenticate(move |_, request| {
        let Some(endpoint) = page.current() else {
            return false;
        };
        if !request.is_for_proxy() {
            return false;
        }
        if request.host().as_deref() != Some("127.0.0.1")
            || request.port() != u32::from(endpoint.port().get())
            || request.scheme() != AuthenticationScheme::HttpBasic
            || request.is_retry()
        {
            request.cancel();
            return true;
        }
        request.set_can_save_credentials(false);
        let (user, token) = endpoint.authentication();
        let mut credential = Credential::new(user, token, CredentialPersistence::None);
        // SAFETY: both borrowed objects live through this synchronous WebKit call
        // on the GTK thread. WebKit copies the credential, and cannot persist it.
        unsafe {
            webkit2gtk::ffi::webkit_authentication_request_authenticate(
                request.to_glib_none().0,
                credential.to_glib_none_mut().0,
            );
        }
        true
    });
}
