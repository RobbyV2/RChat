// A hidden start for CI, `rchat --webrtc-smoke`: loads the app's page with the app's own WebRTC
// set-up, has two peer connections in it exchange a message over a data channel, prints
// `WEBRTC SMOKE PASS ...` and exits 0, or prints what failed and exits 1.
use crate::{MAIN, linux_media};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tauri::{AppHandle, Context, Manager, WebviewWindowBuilder};
use url::Url;
use webkit2gtk::WebViewExt;

pub const FLAG: &str = "--webrtc-smoke";

const CHECK: &str = include_str!("../../scripts/webrtc_check.js");
const WAIT: Duration = Duration::from_secs(90);

fn script() -> String {
    format!(
        ";(() => {{
  if (window.top !== window) return
  {CHECK}
  const done = (verdict, why) =>
    (location.href = `smoke://${{verdict}}/${{why.replace(/[^A-Za-z0-9.:()-]+/g, '_')}}`)
  const run = () => webRtcCheck().then(() => done('pass', ''), e => done('fail', e?.message ?? `${{e}}`))
  if (document.readyState === 'complete') run()
  else window.addEventListener('load', run, {{ once: true }})
}})()"
    )
}

// The first verdict stands: the page's report, the end of its process or the time limit.
fn finish(app: &AppHandle, verdict: Result<(), String>) {
    static DONE: AtomicBool = AtomicBool::new(false);
    if DONE.swap(true, Ordering::SeqCst) {
        return;
    }
    let webkit = linux_media::webkit_version();
    match &verdict {
        Ok(()) => {
            let video = match app.state::<linux_media::VideoCodecs>().work() {
                true => "kept",
                false => "left out",
            };
            println!(
                "WEBRTC SMOKE PASS WebKitGTK {webkit}: a data channel carried a message, video codecs {video}"
            )
        }
        Err(e) => println!("WEBRTC SMOKE FAIL WebKitGTK {webkit}: {e}"),
    }
    app.exit(i32::from(verdict.is_err()));
}

fn verdict(url: &Url) -> Option<Result<(), String>> {
    if url.scheme() != "smoke" {
        return None;
    }
    Some(match url.host_str() {
        Some("pass") => Ok(()),
        _ => Err(url.path().trim_start_matches('/').replace('_', " ")),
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
    let window = WebviewWindowBuilder::from_config(app, &config)?
        .incognito(true)
        .initialization_script(app.state::<linux_media::VideoCodecs>().page_script())
        .initialization_script(script())
        .on_navigation(move |url| match verdict(url) {
            Some(verdict) => {
                finish(&nav, verdict);
                false
            }
            None => true,
        })
        .build()?;
    let ended = app.clone();
    window.with_webview(move |view| {
        let view = view.inner();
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
    fn page_reports_become_verdicts() {
        let url = |s: &str| Url::parse(s).unwrap();
        assert_eq!(verdict(&url("tauri://localhost/index.html")), None);
        assert_eq!(verdict(&url("smoke://pass/")), Some(Ok(())));
        assert_eq!(
            verdict(&url("smoke://fail/WebRTC_is_unavailable")),
            Some(Err("WebRTC is unavailable".into()))
        );
    }
}
