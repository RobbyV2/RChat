// A hidden start for CI, `rchat --webrtc-smoke`: loads the app's page with the app's own WebRTC
// set-up, has two peer connections in it exchange a message over a data channel and then send
// each other video from WebKit's stand-in camera and screen, prints `WEBRTC SMOKE PASS ...` and
// exits 0, or prints what failed and exits 1.
use crate::{MAIN, linux_media};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tauri::{AppHandle, Context, Manager, WebviewWindowBuilder};
use url::Url;
use webkit2gtk::{PermissionRequestExt, SettingsExt, WebViewExt};

pub const FLAG: &str = "--webrtc-smoke";

const CHECK: &str = include_str!("../../scripts/webrtc_check.js");
const WAIT: Duration = Duration::from_secs(150);

// Screen capture starts only from a user gesture. The page asks for one with this navigation,
// and the shell answers by running the page's capture function, which WebKit counts as one.
const GESTURE: &str = "window.__rchatSmokeGesture?.()";

fn script() -> String {
    format!(
        ";(() => {{
  if (window.top !== window) return
  {CHECK}
  const done = (verdict, why) =>
    (location.href = `smoke://${{verdict}}/${{why.replace(/[^A-Za-z0-9.:()-]+/g, '_')}}`)
  const displayMedia = () =>
    new Promise((resolve, reject) => {{
      window.__rchatSmokeGesture = () =>
        window.navigator.mediaDevices.getDisplayMedia({{ video: true }}).then(resolve, reject)
      location.href = 'smoke://gesture/'
    }})
  const run = () =>
    webRtcCheck()
      .then(() => webRtcVideoCheck(displayMedia))
      .then(video => done('pass', video.join(' and ')), e => done('fail', e?.message ?? `${{e}}`))
  if (document.readyState === 'complete') run()
  else window.addEventListener('load', run, {{ once: true }})
}})()"
    )
}

// The first verdict stands: the page's report, the end of its process or the time limit.
fn finish(app: &AppHandle, verdict: Result<String, String>) {
    static DONE: AtomicBool = AtomicBool::new(false);
    if DONE.swap(true, Ordering::SeqCst) {
        return;
    }
    let webkit = linux_media::webkit_version();
    let codecs = match app.state::<linux_media::VideoCodecs>().work() {
        true => "",
        false => " (the spare process found the video codecs failing, so pages have none)",
    };
    match &verdict {
        Ok(video) => println!(
            "WEBRTC SMOKE PASS WebKitGTK {webkit}: a data channel carried a message, video went both ways ({video})"
        ),
        Err(e) => println!("WEBRTC SMOKE FAIL WebKitGTK {webkit}: {e}{codecs}"),
    }
    app.exit(i32::from(verdict.is_err()));
}

enum Report {
    Gesture,
    Verdict(Result<String, String>),
}

fn report(url: &Url) -> Option<Report> {
    if url.scheme() != "smoke" {
        return None;
    }
    let detail = url.path().trim_start_matches('/').replace('_', " ");
    Some(match url.host_str() {
        Some("gesture") => Report::Gesture,
        Some("pass") => Report::Verdict(Ok(detail)),
        _ => Report::Verdict(Err(detail)),
    })
}

fn open(app: &AppHandle) -> tauri::Result<()> {
    let config = app
        .config()
        .app
        .windows
        .iter()
        .find(|w| w.label == MAIN)
        .cloned()
        .ok_or(tauri::Error::WindowNotFound)?;
    let nav = app.clone();
    // A hidden page gets no camera: WebKit holds capture requests until the page is visible.
    let window = WebviewWindowBuilder::from_config(app, &config)?
        .incognito(true)
        .visible(true)
        .initialization_script(app.state::<linux_media::VideoCodecs>().page_script())
        .initialization_script(script())
        .on_navigation(move |url| {
            match report(url) {
                Some(Report::Verdict(verdict)) => finish(&nav, verdict),
                Some(Report::Gesture) => {
                    let page = nav.clone();
                    let _ = nav.run_on_main_thread(move || {
                        if let Some(window) = page.get_webview_window(MAIN) {
                            let _ = window.eval(GESTURE);
                        }
                    });
                }
                None => return true,
            }
            false
        })
        .build()?;
    let ended = app.clone();
    window.with_webview(move |view| {
        let view = view.inner();
        // WebKit's stand-in camera and screen, and no prompt to answer for them. This handler
        // runs before the app's own and ends the request. The page's console goes to the log,
        // which is all a failed run leaves behind.
        if let Some(settings) = WebViewExt::settings(&view) {
            settings.set_enable_mock_capture_devices(true);
            settings.set_enable_write_console_messages_to_stdout(true);
        }
        view.connect_permission_request(|_, request| {
            request.allow();
            true
        });
        linux_media::configure(&view, None);
        view.connect_web_process_terminated(move |_, reason| {
            finish(&ended, Err(format!("the web process ended ({reason:?})")));
        });
    })
}

pub fn run(context: Context) {
    let app = linux_media::with_webrtc(tauri::Builder::default())
        .manage(linux_media::VideoCodecs::tried())
        .setup(|app| {
            let handle = app.handle().clone();
            if let Err(e) = open(&handle) {
                finish(&handle, Err(format!("no window: {e}")));
            }
            std::thread::spawn(move || {
                std::thread::sleep(WAIT);
                finish(&handle, Err("the page did not answer".into()));
            });
            Ok(())
        })
        .build(context)
        .expect("failed to build the app");
    app.run(|_, _| {});
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_reports_become_verdicts_or_gestures() {
        let url = |s: &str| report(&Url::parse(s).unwrap());
        assert!(url("tauri://localhost/index.html").is_none());
        assert!(matches!(url("smoke://gesture/"), Some(Report::Gesture)));
        assert!(matches!(
            url("smoke://pass/camera_640x480_and_screen_1504x846"),
            Some(Report::Verdict(Ok(video))) if video == "camera 640x480 and screen 1504x846"
        ));
        assert!(matches!(
            url("smoke://fail/WebRTC_is_unavailable"),
            Some(Report::Verdict(Err(e))) if e == "WebRTC is unavailable"
        ));
    }
}
