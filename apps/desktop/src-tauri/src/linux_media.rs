use gtk::{
    ButtonsType, DialogFlags, MessageDialog, MessageType, ResponseType,
    prelude::{Cast, ContainerExt, DialogExt, DialogExtManual, GtkWindowExt, WidgetExt},
};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use std::{cell::Cell, rc::Rc};
use url::Url;
use webkit2gtk::{
    LoadEvent, PermissionRequestExt, SettingsExt, UserMediaPermissionRequest,
    UserMediaPermissionRequestExt, WebView, WebViewExt, glib::translate::ToGlibPtr,
};

pub fn webkit_version() -> String {
    // SAFETY: version queries with no arguments.
    let (major, minor, micro) = unsafe {
        (
            webkit2gtk::ffi::webkit_get_major_version(),
            webkit2gtk::ffi::webkit_get_minor_version(),
            webkit2gtk::ffi::webkit_get_micro_version(),
        )
    };
    format!("{major}.{minor}.{micro}")
}

const PLAY_HIDDEN_VIDEOS: &str = "WEBKIT_GST_ALLOW_PLAYBACK_OF_INVISIBLE_VIDEOS";

// WebKitGTK 2.54 suspends a muted video that starts before it is laid out in the viewport, and
// never resumes one whose source is a MediaStream: call tiles stay black and the WebRTC plugin's
// hidden capture element never yields a frame. WebKit skips that suspension under this
// variable, which its web processes inherit from this one.
pub fn play_hidden_videos() {
    if std::env::var_os(PLAY_HIDDEN_VIDEOS).is_none() {
        // SAFETY: `run` calls this before the app has started any other thread.
        unsafe { std::env::set_var(PLAY_HIDDEN_VIDEOS, "1") };
    }
}

// linuxdeploy's AppRun sets GStreamer's helper and plugin paths from APPDIR before an extracted
// AppImage has one, which leaves them outside the AppImage: the web process then loads the
// system's plugins next to the bundled GStreamer, or every bundled plugin in its own process for
// want of the scanner, and one of them ends it. Each points back inside where its file is.
const APPIMAGE_GSTREAMER: [&str; 3] = [
    "GST_PLUGIN_SCANNER_1_0",
    "GST_PTP_HELPER_1_0",
    "GST_PLUGIN_PATH_1_0",
];

fn inside_appimage(appdir: &Path, path: &Path, exists: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    let relative = path.strip_prefix("/").ok()?;
    let inside = appdir.join(relative);
    (!path.starts_with(appdir) && exists(&inside)).then_some(inside)
}

pub fn gstreamer_inside_appimage() {
    let Some(appdir) = std::env::var_os("APPDIR").map(PathBuf::from) else {
        return;
    };
    for name in APPIMAGE_GSTREAMER {
        let Some(path) = std::env::var_os(name).map(PathBuf::from) else {
            continue;
        };
        if let Some(inside) = inside_appimage(&appdir, &path, Path::exists) {
            // SAFETY: `run` calls this before the app has started any other thread.
            unsafe { std::env::set_var(name, inside) };
        }
    }
}

// The WebRTC plugin reads its settings from this object when its own script runs. Probing for
// H.264 ends the web process on some WebKitGTK builds, so the answer is fixed and video uses VP8.
const VP8_ONLY: &str = "(() => {
  let settings
  Object.defineProperty(window, '__TAURI_WEBRTC__', {
    configurable: true,
    get: () => settings,
    set: next => (settings = { ...next, h264: false }),
  })
})()";

// The plugin takes each frame it sends from a hidden video element playing the track. WebKitGTK
// never calls back requestVideoFrameCallback for a MediaStream when the DMA-BUF renderer is off;
// without it the plugin takes frames on a timer at the track's frame rate. With the renderer on,
// WebKitGTK 2.54 makes a frame of a video element in GPU memory, which its own encoder refuses,
// so frames of a video element are drawn through a canvas, which keeps them in system memory.
const FRAMES_FROM_VIDEO: &str = "(() => {
  const video = window.HTMLVideoElement?.prototype
  if (!video) return
  delete video.requestVideoFrameCallback
  delete video.cancelVideoFrameCallback
  const { VideoFrame } = window
  if (!VideoFrame) return
  let canvas = null
  let paint = null
  const Drawn = class extends VideoFrame {
    constructor(source, init) {
      if (source instanceof HTMLVideoElement) {
        canvas ??= document.createElement('canvas')
        paint ??= canvas.getContext('2d')
        const { videoWidth: width, videoHeight: height } = source
        if (canvas.width !== width || canvas.height !== height) Object.assign(canvas, { width, height })
        paint.drawImage(source, 0, 0)
        init = { timestamp: Math.round(source.currentTime * 1e6), ...init }
        source = canvas
      }
      super(source, init)
    }
    static [Symbol.hasInstance](value) {
      return value instanceof VideoFrame
    }
  }
  Object.defineProperty(Drawn, 'name', { value: VideoFrame.name })
  window.VideoFrame = Drawn
})()";

// One WebRTC engine on every distro: most WebKitGTK builds have none, and the rest have an
// incomplete one. The cap sits above the P2P node's own session and handshake limits.
pub fn with_webrtc(builder: tauri::Builder<tauri::Wry>) -> tauri::Builder<tauri::Wry> {
    // Scripts run in the order their plugins were added.
    builder
        .plugin(
            tauri::plugin::Builder::<tauri::Wry>::new("webrtc-codecs")
                .js_init_script_on_all_frames(VP8_ONLY)
                .build(),
        )
        .plugin(
            tauri::plugin::Builder::<tauri::Wry>::new("webrtc-frames")
                .js_init_script_on_all_frames(FRAMES_FROM_VIDEO)
                .build(),
        )
        .plugin(
            tauri_plugin_webrtc::Builder::new()
                .force_shim(true)
                .max_peers_per_webview(256)
                .build(),
        )
        .plugin(
            tauri::plugin::Builder::<tauri::Wry>::new("webrtc-candidates")
                .js_init_script_on_all_frames(CANDIDATES_AFTER_DESCRIPTION)
                .build(),
        )
}

// The plugin reports local candidates while setLocalDescription is still settling. A page that
// sends each one on at once would have them reach the other side before the description, where
// they are refused. They wait until the page has had its turn with the settled description.
const CANDIDATES_AFTER_DESCRIPTION: &str = "(() => {
  const connection = window.__TAURI_WEBRTC__?.available && window.RTCPeerConnection?.prototype
  if (!connection) return
  const { setLocalDescription, dispatchEvent } = connection
  const settling = new WeakMap()
  connection.setLocalDescription = function (...args) {
    const state = settling.get(this) ?? { pending: 0, held: [] }
    settling.set(this, state)
    state.pending++
    const release = () =>
      setTimeout(() => {
        if (--state.pending > 0) return
        for (const event of state.held.splice(0)) dispatchEvent.call(this, event)
      }, 0)
    const settled = setLocalDescription.apply(this, args)
    settled.then(release, release)
    return settled
  }
  connection.dispatchEvent = function (event) {
    const state = settling.get(this)
    if (event.type !== 'icecandidate' || !state?.pending) return dispatchEvent.call(this, event)
    state.held.push(event)
    return true
  }
})()";

pub const CODEC_PROBE: &str = "--video-codec-probe";

// What a page runs before its first video encoder or decoder. WebKitGTK 2.50 registers its
// encoder element before GStreamer has started, which ends the web process, unless something
// started GStreamer first: asking the media player about a type does. The decoder of WebKitGTK
// 2.54 ends the web process when the process has no shared GL display, which only GPU drawing or
// a WebGL context makes; without the DMA-BUF renderer nothing else does.
// A page that opens before the spare process has answered gets codecs that refuse to start until
// the shell opens them; the WebRTC plugin tries again with its next frame.
const PREPARED_CODECS: &str = "(() => {
  const { VideoEncoder, VideoDecoder } = window
  if (!VideoEncoder || !VideoDecoder) return
  let open = OPEN_AT_START
  Object.defineProperty(window, '__rchatOpenVideoCodecs', { value: () => (open = true) })
  let prepared = false
  const prepare = () => {
    if (!open) throw new DOMException('Video is not ready yet', 'NotSupportedError')
    if (prepared) return
    prepared = true
    document.createElement('video').canPlayType('video/webm; codecs=\"vp8\"')
    document.createElement('canvas').getContext('webgl')?.getExtension('WEBGL_lose_context')?.loseContext()
  }
  const ready = Codec => {
    const Ready = class extends Codec {
      constructor(...args) {
        prepare()
        super(...args)
      }
      static isConfigSupported(config) {
        prepare()
        return Codec.isConfigSupported(config)
      }
    }
    Object.defineProperty(Ready, 'name', { value: Codec.name })
    return Ready
  }
  window.VideoEncoder = ready(VideoEncoder)
  window.VideoDecoder = ready(VideoDecoder)
})()";

const OPEN_AT_START: &str = "OPEN_AT_START";

fn prepared_codecs(open: bool) -> String {
    PREPARED_CODECS.replace(OPEN_AT_START, &open.to_string())
}

// Run in a page once the codecs are known to work.
pub const OPEN_CODECS: &str = "window.__rchatOpenVideoCodecs?.()";

// Encodes two frames as VP8 and decodes them again, the way the WebRTC plugin handles video,
// after the preparation every page makes.
fn codec_page() -> String {
    let prepared = prepared_codecs(true);
    format!(
        "<!doctype html><canvas width=320 height=240></canvas><script>{prepared}</script><script>
(async () => {{
  const canvas = document.querySelector('canvas')
  const paint = canvas.getContext('2d')
  const chunks = []
  const encoder = new VideoEncoder({{ output: chunk => chunks.push(chunk), error: () => {{}} }})
  encoder.configure({{ codec: 'vp8', width: 320, height: 240, bitrate: 500000, framerate: 15, latencyMode: 'realtime' }})
  for (let i = 0; i < 2; i++) {{
    paint.fillStyle = i ? '#246' : '#642'
    paint.fillRect(0, 0, 320, 240)
    const frame = new VideoFrame(canvas, {{ timestamp: i * 66666 }})
    encoder.encode(frame, {{ keyFrame: i === 0 }})
    frame.close()
  }}
  await encoder.flush()
  let frames = 0
  const decoder = new VideoDecoder({{ output: frame => (frames++, frame.close()), error: () => {{}} }})
  decoder.configure({{ codec: 'vp8' }})
  for (const chunk of chunks) decoder.decode(chunk)
  await decoder.flush()
  return frames > 0
}})().then(ok => (document.title = ok ? 'works' : 'fails'), () => (document.title = 'fails'))
</script>"
    )
}

// Only a hang takes this long: a first start can spend several seconds on GStreamer's plugin scan.
const CODEC_WAIT: Duration = Duration::from_secs(30);

// The spare process: exits 0 only when the page encoded and decoded video.
pub fn run_codec_probe() -> ! {
    // A web process that ends here is the expected answer on some systems: it leaves no core
    // dump and no crash report.
    let none = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: a plain system call on a value that lives through it.
    unsafe { libc::setrlimit(libc::RLIMIT_CORE, &none) };
    if gtk::init().is_err() {
        std::process::exit(1);
    }
    let view = WebView::new();
    view.connect_title_notify(|view| match view.title().as_deref() {
        Some("works") => std::process::exit(0),
        Some("fails") => std::process::exit(1),
        _ => {}
    });
    view.connect_web_process_terminated(|_, _| std::process::exit(1));
    gtk::glib::timeout_add_local_once(CODEC_WAIT, || std::process::exit(1));
    let window = gtk::OffscreenWindow::new();
    window.add(&view);
    window.show_all();
    view.load_html(&codec_page(), Some("http://127.0.0.1/"));
    gtk::main();
    std::process::exit(1)
}

const NO_VIDEO_CODECS: &str = "delete window.VideoEncoder; delete window.VideoDecoder;";

// A WebKitGTK build whose codecs end the web process even after the preparation must not take
// a page down with it. A spare process tries them, once for each version of the app and of
// WebKitGTK, and the answer is kept. Until it is in, pages get codecs that wait for it; where the
// codecs fail, pages get none. Only this value can say the page may use them, and a window needs
// it to be built.
pub struct VideoCodecs(Arc<OnceLock<bool>>);

fn answer(works: bool) -> &'static str {
    match works {
        true => "works",
        false => "fails",
    }
}

fn versions() -> String {
    format!("{} {}", env!("CARGO_PKG_VERSION"), webkit_version())
}

// The answer kept from an earlier start, when it was found by this app and this WebKitGTK.
fn kept_answer(note: &str, versions: &str) -> Option<bool> {
    let found = note.strip_prefix(versions)?.strip_prefix(' ')?;
    [true, false]
        .into_iter()
        .find(|&works| found == answer(works))
}

// Runs the spare process and waits for its answer; one that takes too long counts as a failure.
fn try_codecs() -> bool {
    let Ok(mut child) = std::env::current_exe().and_then(|exe| {
        Command::new(exe)
            .arg(CODEC_PROBE)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
    }) else {
        return false;
    };
    let end = Instant::now() + CODEC_WAIT + Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

impl VideoCodecs {
    // Reads the answer kept in `note`, or finds it in the background, keeps it there and passes
    // it to `answered`.
    pub fn remembered(note: PathBuf, answered: impl FnOnce(bool) + Send + 'static) -> Self {
        let versions = versions();
        let known = std::fs::read_to_string(&note)
            .ok()
            .and_then(|kept| kept_answer(&kept, &versions));
        let codecs = Self(Arc::default());
        match known {
            Some(works) => {
                let _ = codecs.0.set(works);
            }
            None => {
                let found = codecs.0.clone();
                std::thread::spawn(move || {
                    let works = try_codecs();
                    let _ = found.set(works);
                    let _ = std::fs::create_dir_all(note.parent().unwrap_or(Path::new(".")));
                    let _ = std::fs::write(&note, format!("{versions} {}", answer(works)));
                    answered(works);
                });
            }
        }
        codecs
    }

    // Finds the answer now, for a run that has no earlier start to learn from.
    pub fn tried() -> Self {
        let codecs = Self(Arc::default());
        let _ = codecs.0.set(try_codecs());
        codecs
    }

    pub fn work(&self) -> bool {
        self.0.get() == Some(&true)
    }

    // The script a new page starts with: prepared video codecs where they work or may, and none
    // where using them would end the page.
    pub fn page_script(&self) -> String {
        match self.0.get() {
            Some(true) => prepared_codecs(true),
            Some(false) => NO_VIDEO_CODECS.into(),
            None => prepared_codecs(false),
        }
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
    fn gstreamer_paths_outside_an_extracted_appimage_point_back_inside() {
        let appdir = Path::new("/tmp/app/squashfs-root");
        let scanner = Path::new("/usr/lib/gstreamer1.0/gstreamer-1.0/gst-plugin-scanner");
        let bundled = appdir.join("usr/lib/gstreamer1.0/gstreamer-1.0/gst-plugin-scanner");
        let present = |path: &Path| path == bundled;
        assert_eq!(
            inside_appimage(appdir, scanner, present),
            Some(bundled.clone())
        );
        assert_eq!(inside_appimage(appdir, &bundled, |_| true), None);
        assert_eq!(inside_appimage(appdir, scanner, |_| false), None);
        assert_eq!(
            inside_appimage(appdir, Path::new("relative/scanner"), |_| true),
            None
        );
    }

    #[test]
    fn a_kept_answer_decides_the_page_script_without_the_spare_process() {
        let dir = tempfile::tempdir().unwrap();
        let note = dir.path().join("video-codecs");
        fn unasked(_: bool) {
            panic!("the spare process ran")
        }
        std::fs::write(&note, format!("{} works", versions())).unwrap();
        let works = VideoCodecs::remembered(note.clone(), unasked);
        assert!(works.work());
        assert_eq!(works.page_script(), prepared_codecs(true));
        std::fs::write(&note, format!("{} fails", versions())).unwrap();
        let fails = VideoCodecs::remembered(note, unasked);
        assert!(!fails.work());
        assert_eq!(fails.page_script(), NO_VIDEO_CODECS);
    }

    #[test]
    fn pages_opened_before_the_answer_get_codecs_that_wait_for_it() {
        let waiting = VideoCodecs(Arc::default()).page_script();
        assert!(waiting.contains("let open = false"));
        assert!(!waiting.contains(OPEN_AT_START));
        assert!(prepared_codecs(true).contains("let open = true"));
    }

    #[test]
    fn a_kept_codec_answer_counts_only_for_the_same_versions() {
        assert_eq!(
            kept_answer("0.4.0 2.52.6 works", "0.4.0 2.52.6"),
            Some(true)
        );
        assert_eq!(
            kept_answer("0.4.0 2.50.4 fails", "0.4.0 2.50.4"),
            Some(false)
        );
        for note in [
            "0.4.0 2.52.6 works",
            "0.4.1 2.50.4 works",
            "",
            "0.4.1 2.52.6",
            "0.4.1 2.52.60 works",
            "0.4.1 2.52.6 maybe",
        ] {
            assert_eq!(kept_answer(note, "0.4.1 2.52.6"), None);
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
