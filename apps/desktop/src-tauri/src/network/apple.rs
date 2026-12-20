//! WKWebsiteDataStore uses Network.framework proxies on macOS 14 / iOS 17.
//! Resolve only those newer symbols at runtime so older app targets still start.
use super::Page;
use objc2::{MainThreadMarker, available, class, msg_send, rc::Retained, runtime::AnyObject};
use rchat_forwarder::route::WEBVIEW_BYPASS;
use std::ffi::{CString, c_char, c_void};

type Object = *mut AnyObject;
type Create = unsafe extern "C" fn(Object, Object) -> Object;
type SetLogin = unsafe extern "C" fn(Object, *const c_char, *const c_char);
type Exclude = unsafe extern "C" fn(Object, *const c_char);
type Failover = unsafe extern "C" fn(Object, bool);

struct Functions {
    create: Create,
    login: SetLogin,
    exclude: Exclude,
    failover: Failover,
}

#[link(name = "Network", kind = "framework")]
unsafe extern "C" {
    fn nw_endpoint_create_host(host: *const c_char, port: *const c_char) -> Object;
}

fn functions() -> Option<Functions> {
    if !available!(macos = 14.0, ios = 17.0) {
        return None;
    }
    // SAFETY: the Network framework is linked for the lifetime of the app.
    // The signatures match nw_proxy_config.h and each lookup is checked.
    unsafe {
        macro_rules! function {
            ($name:expr,$ty:ty) => {{
                let symbol = libc::dlsym(libc::RTLD_DEFAULT, $name.as_ptr());
                if symbol.is_null() {
                    return None;
                }
                std::mem::transmute::<*mut c_void, $ty>(symbol)
            }};
        }
        Some(Functions {
            create: function!(c"nw_proxy_config_create_http_connect", Create),
            login: function!(c"nw_proxy_config_set_username_and_password", SetLogin),
            exclude: function!(c"nw_proxy_config_add_excluded_domain", Exclude),
            failover: function!(c"nw_proxy_config_set_failover_allowed", Failover),
        })
    }
}

pub(super) fn supported() -> bool {
    functions().is_some()
}

/// Before creating the first window, configure Wry's default persistent data
/// store. Runtime changes use the store of the actual WKWebView.
pub(super) fn apply(view: Option<*mut c_void>, page: &Page) -> Option<()> {
    let _main = MainThreadMarker::new()?;
    let api = functions()?;
    // SAFETY: called on the main thread. A view pointer is supplied only by
    // Tauri's with_webview callback and is borrowed for that callback alone.
    // Both Network create functions return retained Objective-C objects.
    unsafe {
        let store: Retained<AnyObject> = match view {
            Some(view) => {
                let view = view.cast::<AnyObject>().as_ref()?;
                let config: Retained<AnyObject> = msg_send![view, configuration];
                msg_send![&*config, websiteDataStore]
            }
            None => msg_send![class!(WKWebsiteDataStore), defaultDataStore],
        };
        let proxies: Retained<AnyObject> = if let Some(endpoint) = page.current() {
            let port = CString::new(endpoint.port().to_string()).ok()?;
            let target = Retained::from_raw(nw_endpoint_create_host(
                c"127.0.0.1".as_ptr(),
                port.as_ptr(),
            ))?;
            let proxy = Retained::from_raw((api.create)(
                Retained::as_ptr(&target).cast_mut(),
                std::ptr::null_mut(),
            ))?;
            let raw = Retained::as_ptr(&proxy).cast_mut();
            let (user, token) = endpoint.authentication();
            let user = CString::new(user).ok()?;
            let token = CString::new(token).ok()?;
            (api.login)(raw, user.as_ptr(), token.as_ptr());
            (api.failover)(raw, false);
            for host in WEBVIEW_BYPASS {
                let excluded = CString::new(*host).ok()?;
                (api.exclude)(raw, excluded.as_ptr());
            }
            msg_send![class!(NSArray), arrayWithObject:&*proxy]
        } else {
            msg_send![class!(NSArray), array]
        };
        let _: () = msg_send![&*store,setProxyConfigurations:&*proxies];
        Some(())
    }
}
