use gtk::{
    ButtonsType, DialogFlags, MessageDialog, MessageType, ResponseType,
    prelude::{Cast, DialogExt, DialogExtManual, GtkWindowExt, ObjectExt, WidgetExt},
};
use std::{cell::Cell, rc::Rc};
use url::Url;
use webkit2gtk::{
    LoadEvent, PermissionRequestExt, SettingsExt, UserMediaPermissionRequest,
    UserMediaPermissionRequestExt, WebView, WebViewExt,
};

fn trusted(uri: &str, dev: Option<&Url>) -> bool {
    let Ok(url) = Url::parse(uri) else {
        return false;
    };
    url.username().is_empty()
        && url.password().is_none()
        && ((url.scheme() == "tauri" && url.host_str() == Some("localhost") && url.port().is_none())
            || dev.is_some_and(|origin| origin.origin() == url.origin()))
}

fn question(display: bool, audio: bool, video: bool) -> &'static str {
    match (display, audio, video) {
        (true, true, _) => "Allow screen sharing with audio?",
        (true, false, _) | (false, false, false) => "Allow screen sharing?",
        (false, true, true) => "Allow access to your microphone and camera?",
        (false, true, false) => "Allow access to your microphone?",
        (false, false, true) => "Allow access to your camera?",
    }
}

pub fn configure(view: &WebView, dev: Option<Url>) {
    if let Some(settings) = WebViewExt::settings(view) {
        settings.set_enable_media_stream(true);
        settings.set_enable_webrtc(true);
    }

    // The main view only loads bundled pages and disallows frames. Permission belongs to the
    // requesting document, even if a reload returns to the same URL while the dialog is open.
    let document = Rc::new(Cell::new(0u64));
    let loading = document.clone();
    view.connect_load_changed(move |_, event| {
        if event == LoadEvent::Started {
            loading.set(loading.get().wrapping_add(1));
        }
    });
    let asking = Rc::new(Cell::new(false));
    view.connect_permission_request(move |view, request| {
        let Some(media) = request.downcast_ref::<UserMediaPermissionRequest>() else {
            return false;
        };
        let Some(parent) = view.toplevel().and_then(|widget| widget.downcast::<gtk::Window>().ok()) else {
            request.deny();
            return true;
        };
        if !parent.is_visible()
            || !view.uri().is_some_and(|uri| trusted(&uri, dev.as_ref()))
            || asking.replace(true)
        {
            request.deny();
            return true;
        }
        let display = media.find_property("is-for-display-device").is_some()
            && media.property::<bool>("is-for-display-device");
        let dialog = MessageDialog::new(
            Some(&parent),
            DialogFlags::MODAL | DialogFlags::DESTROY_WITH_PARENT,
            MessageType::Question,
            ButtonsType::None,
            question(display, media.is_for_audio_device(), media.is_for_video_device()),
        );
        dialog.add_button("Cancel", ResponseType::Cancel);
        dialog.add_button("Allow", ResponseType::Accept);
        dialog.set_default_response(ResponseType::Cancel);
        let (asking, document) = (asking.clone(), document.clone());
        let page = document.get();
        let request = request.clone();
        webkit2gtk::glib::MainContext::default().spawn_local(async move {
            let answer = dialog.run_future().await;
            if answer == ResponseType::Accept && page == document.get() && parent.is_visible() {
                request.allow();
            } else {
                request.deny();
            }
            asking.set(false);
            if answer != ResponseType::DeleteEvent {
                dialog.close();
            }
        });
        true
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_app_and_the_configured_development_origin_can_ask() {
        let dev = Url::parse("http://127.0.0.1:1430").unwrap();
        assert!(trusted("tauri://localhost/index.html", None));
        assert!(trusted("http://127.0.0.1:1430/chat", Some(&dev)));
        assert!(!trusted("http://127.0.0.1:1430/chat", None));
        for uri in [
            "http://tauri.localhost", "https://localhost", "tauri://localhost:88",
            "http://127.0.0.1:1431", "tauri://alice@localhost", "tauri://localhost.example.org",
        ] {
            assert!(!trusted(uri, Some(&dev)));
        }
    }

    #[test]
    fn permission_prompts_identify_the_requested_devices() {
        assert!(question(false, true, true).contains("microphone and camera"));
        assert!(question(false, true, false).contains("microphone"));
        assert!(question(false, false, true).contains("camera"));
        assert!(question(true, true, true).contains("screen sharing with audio"));
        assert!(question(false, false, false).contains("screen sharing"));
    }
}
