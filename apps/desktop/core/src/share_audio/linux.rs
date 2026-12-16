use super::{AudioApp, CHANNELS, CHUNK, Offer, Sink};
use serde::Deserialize;
use std::{
    collections::HashMap,
    fs,
    io::Read,
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex, mpsc},
    thread::{self, JoinHandle},
    time::Duration,
};

#[derive(Deserialize, Default)]
#[serde(default)]
struct Properties {
    #[serde(rename = "media.class")]
    class: String,
    #[serde(rename = "application.name")]
    app: String,
    #[serde(rename = "client.id")]
    client: Option<u32>,
    #[serde(rename = "client.api")]
    api: String,
    #[serde(rename = "pipewire.sec.pid")]
    client_pid: Option<u32>,
    #[serde(rename = "application.process.id")]
    app_pid: Option<u32>,
    #[serde(rename = "object.serial")]
    serial: Option<u64>,
}

#[derive(Deserialize, Default)]
struct Info {
    cookie: Option<u32>,
    #[serde(default)]
    props: Properties,
}

#[derive(Deserialize)]
struct Object {
    id: u32,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    info: Info,
}

fn other_process(mut pid: u32) -> bool {
    while pid > 1 && pid != std::process::id() {
        let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
            return false;
        };
        let Some(parent) = stat
            .rsplit_once(')')
            .and_then(|(_, rest)| rest.split_whitespace().nth(1))
            .and_then(|s| s.parse().ok())
        else {
            return false;
        };
        pid = parent;
    }
    pid == 1 && std::process::id() != 1
}

fn applications(graph: &[Object], external: impl Fn(u32) -> bool) -> Option<Vec<AudioApp>> {
    let cookie = graph
        .iter()
        .find(|o| o.kind == "PipeWire:Interface:Core")?
        .info
        .cookie?;
    let clients: HashMap<_, _> = graph
        .iter()
        .filter(|o| o.kind == "PipeWire:Interface:Client")
        .map(|o| (o.id, &o.info.props))
        .collect();
    let mut apps: Vec<_> = graph
        .iter()
        .filter_map(|node| {
            let props = &node.info.props;
            if node.kind != "PipeWire:Interface:Node" || props.class != "Stream/Output/Audio" {
                return None;
            }
            let client = clients.get(&props.client?)?;
            // The PulseAudio protocol server owns the connection on behalf of its client.
            let pid = if client.api == "pipewire-pulse" {
                client.app_pid
            } else {
                client.client_pid
            }?;
            let serial = props.serial?;
            if !external(pid) || serial == 0 {
                return None;
            }
            let label = if props.app.is_empty() {
                &client.app
            } else {
                &props.app
            };
            if label.trim().is_empty() {
                return None;
            }
            Some(AudioApp {
                id: format!("{cookie}:{serial}"),
                label: label.clone(),
            })
        })
        .collect();
    apps.sort_by(|a, b| a.label.cmp(&b.label).then_with(|| a.id.cmp(&b.id)));
    Some(apps)
}

fn list() -> Option<Vec<AudioApp>> {
    let output = Command::new("timeout")
        .args(["-k", "1", "2", "pw-dump", "--no-colors"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let objects: Vec<serde_json::Value> = serde_json::from_slice(&output.stdout).ok()?;
    let graph: Vec<Object> = objects
        .into_iter()
        .filter_map(|o| serde_json::from_value(o).ok())
        .collect();
    applications(&graph, other_process)
}

pub(super) fn offer() -> Offer {
    let tools = Command::new("pw-record")
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    Offer {
        system: false,
        apps: if tools { list() } else { None },
    }
}

pub(super) struct Capture {
    process: Arc<Mutex<Child>>,
    thread: Option<JoinHandle<()>>,
}

fn terminate(process: &Mutex<Child>) {
    let mut child = process.lock().unwrap_or_else(|e| e.into_inner());
    let _ = child.kill();
    let _ = child.wait();
}

impl Drop for Capture {
    fn drop(&mut self) {
        terminate(&self.process);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub(super) fn start(id: &str, mut send: Sink) -> Result<Capture, String> {
    let app = list()
        .and_then(|apps| apps.into_iter().find(|a| a.id == id))
        .ok_or("That application is no longer playing audio")?;
    let (_, serial) = app.id.split_once(':').ok_or("Invalid audio source")?;
    let mut child = Command::new("pw-record")
        .args([
            "--target",
            serial,
            "--properties",
            "{ node.dont-reconnect = true node.dont-fallback = true node.dont-move = true }",
            "--rate",
            "48000",
            "--channels",
            "2",
            "--format",
            "s16",
            "--latency",
            "20ms",
            "-",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|_| "Could not open application audio")?;
    let mut pcm = child.stdout.take().expect("piped stdout");
    let process = Arc::new(Mutex::new(child));
    let mut capture = Capture {
        process: process.clone(),
        thread: None,
    };
    let (ready, started) = mpsc::sync_channel(1);
    capture.thread = Some(
        thread::Builder::new()
            .name("share-audio".into())
            .spawn(move || {
                let mut ready = Some(ready);
                let mut chunk = [0; CHUNK * CHANNELS * 2];
                while pcm.read_exact(&mut chunk).is_ok() {
                    #[cfg(target_endian = "big")]
                    for word in chunk.chunks_exact_mut(2) {
                        word.swap(0, 1);
                    }
                    if !send(&chunk) {
                        break;
                    }
                    if let Some(ready) = ready.take() {
                        let _ = ready.send(());
                    }
                }
                terminate(&process);
            })
            .map_err(|_| "Could not start application audio")?,
    );
    started
        .recv_timeout(Duration::from_secs(3))
        .map_err(|_| "Application audio did not start")?;
    Ok(capture)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_external_playback_streams_are_offered() {
        let node = |serial, client, class| {
            json!({
                "type": "PipeWire:Interface:Node", "id": serial,
                "info": {"props": {"object.serial": serial, "client.id": client, "media.class": class}}
            })
        };
        let client = |id, props| json!({"type": "PipeWire:Interface:Client", "id": id, "info": {"props": props}});
        let graph = serde_json::from_value::<Vec<Object>>(json!([
            {"type":"PipeWire:Interface:Core","id":0,"info":{"cookie":99}},
            client(2, json!({"pipewire.sec.pid":10,"application.name":"Player"})),
            client(3, json!({"pipewire.sec.pid":11,"application.name":"WebView"})),
            client(4, json!({"client.api":"pipewire-pulse","pipewire.sec.pid":10,"application.process.id":11,"application.name":"WebView"})),
            client(5, json!({"client.api":"pipewire-pulse","application.process.id":10,"application.name":"Music"})),
            node(20, 2, "Stream/Output/Audio"), node(21, 3, "Stream/Output/Audio"),
            node(22, 2, "Audio/Sink"), node(23, 4, "Stream/Output/Audio"),
            node(24, 5, "Stream/Output/Audio"), node(25, 2, "Stream/Input/Audio")
        ])).unwrap();
        let sources = applications(&graph, |pid| pid == 10).unwrap();
        assert_eq!(
            sources,
            vec![
                AudioApp {
                    id: "99:24".into(),
                    label: "Music".into()
                },
                AudioApp {
                    id: "99:20".into(),
                    label: "Player".into()
                }
            ]
        );
    }

    #[test]
    fn capture_excludes_this_process_and_its_children() {
        assert!(!other_process(std::process::id()));
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        let external = other_process(child.id());
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(!external);
        assert!(!other_process(u32::MAX));
    }
}
