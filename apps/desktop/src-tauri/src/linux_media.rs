use gtk::{
    ButtonsType, DialogFlags, MessageDialog, MessageType, ResponseType,
    prelude::{Cast, DialogExt, DialogExtManual, GtkWindowExt, WidgetExt},
};
use std::{
    cell::Cell,
    ffi::{CStr, c_char, c_void},
    rc::Rc,
};
use url::Url;
use webkit2gtk::{
    LoadEvent, PermissionRequestExt, Settings, SettingsExt, UserMediaPermissionRequest,
    UserMediaPermissionRequestExt, WebView, WebViewExt, glib::translate::ToGlibPtr,
};

// The feature list API (WebKitGTK 2.42), which the generated bindings predate.
unsafe extern "C" {
    fn webkit_settings_get_all_features() -> *mut c_void;
    fn webkit_feature_list_get_length(list: *mut c_void) -> usize;
    fn webkit_feature_list_get(list: *mut c_void, index: usize) -> *mut c_void;
    fn webkit_feature_list_unref(list: *mut c_void);
    fn webkit_feature_get_identifier(feature: *mut c_void) -> *const c_char;
    fn webkit_settings_set_feature_enabled(
        settings: *mut webkit2gtk::ffi::WebKitSettings,
        feature: *mut c_void,
        enabled: i32,
    );
}

// WebKitGTK before 2.52 ends its web process when a page asks WebCodecs what it supports, which
// the WebRTC plugin does as it loads. Without WebCodecs it still carries data and audio.
fn without_webcodecs(settings: &Settings) {
    // SAFETY: version queries with no arguments.
    let version = unsafe {
        (
            webkit2gtk::ffi::webkit_get_major_version(),
            webkit2gtk::ffi::webkit_get_minor_version(),
        )
    };
    if version >= (2, 52) {
        return;
    }
    // SAFETY: the list is owned here and released at the end; its features stay valid while it
    // lives, and their identifiers are static strings.
    unsafe {
        let list = webkit_settings_get_all_features();
        for index in 0..webkit_feature_list_get_length(list) {
            let feature = webkit_feature_list_get(list, index);
            let id = CStr::from_ptr(webkit_feature_get_identifier(feature));
            if id.to_bytes().starts_with(b"WebCodecs") {
                webkit_settings_set_feature_enabled(settings.to_glib_none().0, feature, 0);
            }
        }
        webkit_feature_list_unref(list);
    }
}

fn trusted(uri: &str, dev: Option<&Url>) -> bool {
    Url::parse(uri).is_ok_and(|url| crate::links::is_app_url(&url, dev))
}

// The generated Rust wrapper exposes only the microphone and camera properties.
// WebKitGTK has a separate display query since 2.34, including on releases where
// there is no corresponding GObject property.
fn is_display(request: &UserMediaPermissionRequest) -> bool {
    // SAFETY: the signal supplies a live request of this exact type on the GTK thread.
    // WebKit only borrows it for this synchronous query.
    unsafe {
        webkit2gtk::ffi::webkit_user_media_permission_is_for_display_device(
            request.to_glib_none().0,
        ) != 0
    }
}

fn question(display: bool, audio: bool, video: bool) -> Option<&'static str> {
    match (display, audio, video) {
        (true, true, _) => Some("Allow screen sharing with audio?"),
        (true, false, _) => Some("Allow screen sharing?"),
        (false, true, true) => Some("Allow access to your microphone and camera?"),
        (false, true, false) => Some("Allow access to your microphone?"),
        (false, false, true) => Some("Allow access to your camera?"),
        (false, false, false) => None,
    }
}

pub fn configure(view: &WebView, dev: Option<Url>) {
    if let Some(settings) = WebViewExt::settings(view) {
        let needs_reload = !settings.enables_webrtc() || !settings.enables_media_stream();
        settings.set_enable_media_stream(true);
        settings.set_enable_webrtc(true);
        without_webcodecs(&settings);
        if needs_reload {
            view.reload();
        }
    }

    // Only the foreground document can ask. Reopening the same page or returning
    // from the tray must not revive a prompt that was pending when the view left.
    let document = Rc::new(Cell::new(0u64));
    let invalidate = {
        let epoch = document.clone();
        move || epoch.set(epoch.get().wrapping_add(1))
    };
    let hidden = invalidate.clone();
    view.connect_unmap(move |_| hidden());
    view.connect_load_changed(move |_, event| {
        if event == LoadEvent::Started {
            invalidate();
        }
    });
    let asking = Rc::new(Cell::new(false));
    view.connect_permission_request(move |view, request| {
        let Some(media) = request.downcast_ref::<UserMediaPermissionRequest>() else {
            return false;
        };
        let Some(parent) = view
            .toplevel()
            .and_then(|widget| widget.downcast::<gtk::Window>().ok())
        else {
            request.deny();
            return true;
        };
        let Some(prompt) = question(
            is_display(media),
            media.is_for_audio_device(),
            media.is_for_video_device(),
        ) else {
            request.deny();
            return true;
        };
        if !parent.is_visible()
            || !parent.is_active()
            || !view.is_mapped()
            || !view.uri().is_some_and(|uri| trusted(&uri, dev.as_ref()))
            || asking.replace(true)
        {
            request.deny();
            return true;
        }
        let dialog = MessageDialog::new(
            Some(&parent),
            DialogFlags::MODAL | DialogFlags::DESTROY_WITH_PARENT,
            MessageType::Question,
            ButtonsType::None,
            prompt,
        );
        dialog.add_button("Cancel", ResponseType::Cancel);
        dialog.add_button("Allow", ResponseType::Accept);
        dialog.set_default_response(ResponseType::Cancel);
        let (asking, document) = (asking.clone(), document.clone());
        let page = document.get();
        let request = request.clone();
        webkit2gtk::glib::MainContext::default().spawn_local(async move {
            // GTK can deliver an unmap between requesting access and this idle turn.
            let answer = if page == document.get() && parent.is_mapped() {
                dialog.run_future().await
            } else {
                ResponseType::Cancel
            };
            if answer == ResponseType::Accept
                && page == document.get()
                && parent.is_visible()
                && parent.is_mapped()
            {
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
            "http://tauri.localhost",
            "https://localhost",
            "tauri://localhost:88",
            "http://127.0.0.1:1431",
            "tauri://alice@localhost",
            "tauri://localhost.example.org",
        ] {
            assert!(!trusted(uri, Some(&dev)));
        }
    }

    #[test]
    fn permission_prompts_identify_the_requested_devices() {
        assert!(
            question(false, true, true)
                .unwrap()
                .contains("microphone and camera")
        );
        assert!(question(false, true, false).unwrap().contains("microphone"));
        assert!(question(false, false, true).unwrap().contains("camera"));
        assert!(
            question(true, true, true)
                .unwrap()
                .contains("screen sharing with audio")
        );
        assert!(
            question(true, false, true)
                .unwrap()
                .contains("screen sharing")
        );
        assert_eq!(question(false, false, false), None);
    }
}
