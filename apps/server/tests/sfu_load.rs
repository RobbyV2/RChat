//! Load on the media server. Synthetic participants in this process join calls on the server
//! binary over its signaling socket, send frames the size of a browser's Opus and VP8 frames,
//! and take what the server forwards. Each test prints the server's CPU, the time a frame takes
//! from its sender to a receiver, and the frames that never arrived.
//!
//! `cargo test --release --test sfu_load -- --ignored --nocapture`
//!
//! `SFU_LOAD_PEOPLE` (in each call), `SFU_LOAD_CALLS` and `SFU_LOAD_SECONDS` change the load, and
//! `SFU_LOAD_SERVER` names another server binary to run. `SFU_LOAD_LEGACY=1` requests
//! server-initiated offers so both negotiations can run with the same test.
// The load runs against another process on the machine's clock, and reads its size from the
// environment.
#![allow(clippy::disallowed_methods)]
#![cfg(target_os = "linux")]

use std::collections::{HashMap, HashSet};
use std::fs;
use std::net::{SocketAddr, TcpListener};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use str0m::change::{SdpAnswer, SdpOffer};
use str0m::format::Codec;
use str0m::media::{
    Direction, Frequency, MediaKind, MediaTime, Mid, Rid, Simulcast, SimulcastLayer,
};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, Input, Output, Rtc};
use tokio::net::UdpSocket;
use tokio::sync::watch;
use tokio::time::{Instant, MissedTickBehavior};
use tokio_tungstenite::tungstenite::Message;

/// An Opus frame every 20 ms, about 40 kbit/s.
const AUDIO_EVERY: Duration = Duration::from_millis(20);
const AUDIO_BYTES: usize = 100;
/// A camera at 30 frames a second in three layers of 150, 500 and 1,500 kbit/s.
const VIDEO_EVERY: Duration = Duration::from_micros(33_333);
const LAYERS: [(&str, usize); 3] = [("l", 625), ("m", 2083), ("h", 6250)];
/// A keyframe is this many times a layer's usual frame.
const KEYFRAME_TIMES: usize = 4;
/// People talking at once in each call; the others send silence.
const SPEAKERS: usize = 4;
/// Cameras each participant watches, at the middle layer.
const WATCHED: usize = 5;
/// A new participant every so often.
const JOIN_EVERY: Duration = Duration::from_millis(50);
/// The join wave ends once no participant got an offer for this long, at most this late.
const OFFERS_QUIET: Duration = Duration::from_secs(3);
const WAVE_MAX: Duration = Duration::from_secs(180);
/// Media runs this long after the join wave before the measurement, for the bandwidth estimates
/// to settle.
const WARM_UP: Duration = Duration::from_secs(10);

struct Server {
    child: Child,
    dir: PathBuf,
    port: u16,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn free_tcp() -> u16 {
    let socket = TcpListener::bind("127.0.0.1:0").expect("tcp");
    socket.local_addr().expect("addr").port()
}

fn free_udp() -> u16 {
    let socket = std::net::UdpSocket::bind("127.0.0.1:0").expect("udp");
    socket.local_addr().expect("addr").port()
}

/// The server binary with the media server on and room for `streams` forwarded streams, once
/// it answers.
async fn start(name: &str, people: usize, streams: usize) -> Server {
    let dir = std::env::temp_dir().join(format!("rchat-sfu-load-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("a scratch directory");
    let log = fs::File::create(dir.join("log")).expect("a log file");
    let port = free_tcp();
    let bin = std::env::var("SFU_LOAD_SERVER")
        .unwrap_or_else(|_| env!("CARGO_BIN_EXE_server").to_string());
    let child = Command::new(bin)
        .current_dir(&dir)
        .env_clear()
        .env("DATABASE_URL", dir.join("load.db"))
        .env("SERVER_PORT", port.to_string())
        .env("SFU_ENABLED", "true")
        .env("FEATURE_SFU", "on")
        .env("FEATURE_POW", "off")
        .env("SFU_PUBLIC_IP", "127.0.0.1")
        .env("SFU_PORT", free_udp().to_string())
        .env("SFU_MAX_PARTICIPANTS", people.max(2).to_string())
        .env("SFU_MAX_STREAMS", streams.to_string())
        .env("WS_SOCKETS_PER_IP", "100000")
        .env("RATE_LIMIT_PER_SECOND", "1000")
        .env("RATE_LIMIT_BURST", "100000")
        .env("RATE_LIMIT_STRICT_PER_SECOND", "1000")
        .env("RATE_LIMIT_STRICT_BURST", "100000")
        .env("RARE_REQUESTS_PER_HOUR", "0")
        .env("RARE_REQUESTS_PER_DAY", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log)
        .spawn()
        .expect("the server binary starts");
    let mut server = Server { child, dir, port };
    let deadline = Instant::now() + Duration::from_secs(120);
    let http = reqwest::Client::new();
    loop {
        let said = || fs::read_to_string(server.dir.join("log")).unwrap_or_default();
        match server.child.try_wait().expect("the server's state") {
            Some(status) => panic!("the server ended with {status}: {}", said()),
            None if Instant::now() > deadline => panic!("the server never answered: {}", said()),
            None => {}
        }
        let health = http
            .get(format!("http://127.0.0.1:{port}/api/health"))
            .send()
            .await;
        if health.is_ok_and(|r| r.status().is_success()) {
            return server;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The CPU seconds the process has used, in user and kernel mode.
fn cpu_seconds(pid: u32) -> f64 {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).expect("the server's stat");
    let fields: Vec<&str> = stat
        .rsplit_once(')')
        .map_or("", |(_, rest)| rest)
        .split_whitespace()
        .collect();
    let ticks = |i: usize| {
        fields
            .get(i)
            .and_then(|f| f.parse::<f64>().ok())
            .unwrap_or(0.0)
    };
    // utime and stime are the 14th and 15th fields, in hundredths of a second.
    (ticks(11) + ticks(12)) / 100.0
}

async fn register(http: &reqwest::Client, port: u16, name: &str) -> String {
    let res = http
        .post(format!("http://127.0.0.1:{port}/api/v1/auth/register"))
        .header("content-type", "application/json")
        .body(
            json!({ "username": name, "password": "a load test password", "avatar_kind": "identicon" })
                .to_string(),
        )
        .send()
        .await
        .expect("register");
    let status = res.status();
    let body: Value = serde_json::from_slice(&res.bytes().await.expect("body")).unwrap_or_default();
    body["token"]
        .as_str()
        .unwrap_or_else(|| panic!("registering {name} answered {status}: {body}"))
        .to_string()
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Joining,
    Settled,
    Measuring,
    Leaving,
    Done,
}

/// The frames of one sender one receiver got while measuring: the first and last frame number
/// and how many arrived.
#[derive(Clone, Copy)]
struct Span {
    first: u32,
    last: u32,
    count: u64,
}

/// What one participant saw.
#[derive(Default)]
struct Tally {
    joined: bool,
    errors: Vec<String>,
    corrupt: usize,
    gone: bool,
    continued: bool,
    /// Microseconds from sending to arrival, of each frame that arrived while measuring.
    audio_us: Vec<u32>,
    video_us: Vec<u32>,
    audio: HashMap<u64, Span>,
    video: HashMap<u64, Span>,
    by_layer: [u64; 3],
    sent_bytes: u64,
    got_bytes: u64,
    offers: u64,
    largest_answer: usize,
}

struct Seat {
    base: SocketAddr,
    token: String,
    target: Value,
    camera: bool,
    speaker: bool,
    selected: bool,
    neighbors: usize,
    rosters: Arc<AtomicUsize>,
    leaves: bool,
    departing: Arc<AtomicU64>,
    continued: Arc<AtomicUsize>,
    epoch: Instant,
    joined: Arc<AtomicUsize>,
    /// When the latest offer was answered, in microseconds since `epoch`.
    offered: Arc<AtomicU64>,
    phase: watch::Receiver<Phase>,
}

fn stamp(frame: &mut [u8], at: usize, micros: u64, number: u32, sid: u64) {
    frame[16..24].copy_from_slice(&sid.to_le_bytes());
    frame[24..].fill(number as u8);
    frame[at..at + 8].copy_from_slice(&micros.to_le_bytes());
    frame[at + 8..at + 12].copy_from_slice(&number.to_le_bytes());
}

fn stamped(frame: &[u8], at: usize) -> Option<(u64, u32)> {
    let micros = frame.get(at..at + 8)?.try_into().ok()?;
    let number = frame.get(at + 8..at + 12)?.try_into().ok()?;
    Some((u64::from_le_bytes(micros), u32::from_le_bytes(number)))
}

fn note(spans: &mut HashMap<u64, Span>, from: u64, number: u32) {
    let span = spans.entry(from).or_insert(Span {
        first: number,
        last: number,
        count: 0,
    });
    span.first = span.first.min(number);
    span.last = span.last.max(number);
    span.count += 1;
}

#[derive(Default)]
struct Subscriptions {
    tracks: HashMap<(u64, String), Mid>,
    publishers: HashMap<Mid, u64>,
}

impl Subscriptions {
    fn select(
        &mut self,
        rtc: &mut Rtc,
        tracks: &[Value],
    ) -> Option<(Value, str0m::change::SdpPendingOffer)> {
        let mut change = rtc.sdp_api();
        let wanted: HashSet<_> = tracks
            .iter()
            .map(|t| {
                (
                    t["sid"].as_u64().expect("publisher"),
                    t["track"].as_str().expect("track").to_owned(),
                )
            })
            .collect();
        self.tracks.retain(|t, mid| {
            if wanted.contains(t) {
                return true;
            }
            change.stop_media(*mid);
            self.publishers.remove(mid);
            false
        });
        for t in tracks {
            let sid = t["sid"].as_u64().expect("publisher");
            let key = (sid, t["track"].as_str().expect("track").to_owned());
            self.tracks.entry(key).or_insert_with(|| {
                let kind = if t["source"] == "audio" || t["source"] == "screen_audio" {
                    MediaKind::Audio
                } else {
                    MediaKind::Video
                };
                let mid = change.add_media(kind, Direction::RecvOnly, None, None, None);
                self.publishers.insert(mid, sid);
                mid
            });
        }
        let (sdp, pending) = change.apply()?;
        let bindings: Vec<_> = self
            .tracks
            .iter()
            .map(|((sid, track), mid)| {
                json!({
                    "sid":sid, "track":track, "mid":mid.to_string(),
                })
            })
            .collect();
        Some((
            json!({"type":"offer","sdp":sdp.to_sdp_string(),"bindings":bindings}),
            pending,
        ))
    }
}

/// One participant: a peer with its own UDP socket and signaling socket that sends its
/// microphone, its camera in three layers when it has one, and counts what it gets.
async fn participant(mut seat: Seat) -> Tally {
    let mut tally = Tally::default();
    let mut subscriptions = Subscriptions::default();
    let mut wanted: Option<Vec<Value>> = None;
    let socket = UdpSocket::bind("127.0.0.1:0").await.expect("udp");
    let local = socket.local_addr().expect("addr");
    let mut rtc = Rtc::builder()
        .set_crypto_provider(Arc::new(str0m::crypto::from_feature_flags()))
        .clear_codecs()
        .enable_opus(true, false)
        .enable_vp8(true)
        .build(Instant::now().into_std());
    rtc.add_local_candidate(Candidate::host(local, "udp").expect("candidate"));
    let mut change = rtc.sdp_api();
    let audio = change.add_media(MediaKind::Audio, Direction::SendOnly, None, None, None);
    let camera: Option<Mid> = seat.camera.then(|| {
        let mut simulcast = Simulcast::new();
        for (rid, _) in LAYERS {
            simulcast.add_send_layer(SimulcastLayer::new(rid));
        }
        change.add_media(
            MediaKind::Video,
            Direction::SendOnly,
            None,
            None,
            Some(simulcast),
        )
    });
    let (offer, pending) = change.apply().expect("offer");
    let mut pending = Some(pending);
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{}/api/v1/sfu/ws", seat.base))
        .await
        .expect("the signaling socket");
    let auth = json!({ "type": "auth", "token": seat.token });
    let join = json!({ "type": "join", "target": seat.target, "sdp": offer.to_sdp_string(), "subscriptions": seat.selected });
    for frame in [auth, join] {
        ws.send(Message::text(frame.to_string()))
            .await
            .expect("signaling");
    }

    let mut audio_tick = tokio::time::interval(AUDIO_EVERY);
    let mut video_tick = tokio::time::interval(VIDEO_EVERY);
    audio_tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    video_tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut buf = vec![0u8; 2048];
    let mut sid: Option<u64> = None;
    let mut others: Vec<u64> = Vec::new();
    let mut keyframe = [true; LAYERS.len()];
    let (mut audio_no, mut video_no) = (0u32, 0u32);
    let mut measuring = false;
    let mut roster_ready = false;
    loop {
        // A joined reply precedes this client's peer list. In particular the last
        // arrival can still know no publishers when everyone has joined.
        if !roster_ready && tally.joined && others.len() == seat.neighbors {
            roster_ready = true;
            seat.rosters.fetch_add(1, Ordering::SeqCst);
        }
        if pending.is_none()
            && let Some(tracks) = wanted.take()
            && let Some((offer, next)) = subscriptions.select(&mut rtc, &tracks)
        {
            tally.largest_answer = tally
                .largest_answer
                .max(offer["sdp"].as_str().expect("sdp").len());
            pending = Some(next);
            let _ = ws.send(Message::text(offer.to_string())).await;
        }
        let wake = loop {
            match rtc.poll_output() {
                Ok(Output::Timeout(t)) => break t,
                Ok(Output::Transmit(t)) => {
                    let _ = socket.send_to(&t.contents, t.destination).await;
                }
                Ok(Output::Event(Event::MediaData(d))) => {
                    let Some(media) = rtc.media(d.mid) else {
                        continue;
                    };
                    let from = media
                        .stream_id()
                        .split('-')
                        .next()
                        .and_then(|s| s.parse::<u64>().ok())
                        .or_else(|| subscriptions.publishers.get(&d.mid).copied())
                        .unwrap_or(0);
                    let now = seat.epoch.elapsed().as_micros() as u64;
                    if tally.gone
                        && !tally.continued
                        && media.kind() == MediaKind::Audio
                        && from != seat.departing.load(Ordering::SeqCst)
                    {
                        tally.continued = true;
                        seat.continued.fetch_add(1, Ordering::SeqCst);
                    }
                    if !measuring {
                        continue;
                    }
                    let offset = if media.kind() == MediaKind::Audio {
                        0
                    } else {
                        4
                    };
                    let intact = stamped(&d.data, offset).is_some_and(|(_, number)| {
                        d.data
                            .get(24..)
                            .is_some_and(|tail| tail.iter().all(|b| *b == number as u8))
                    });
                    let expected_len = match media.kind() {
                        MediaKind::Audio => Some(AUDIO_BYTES),
                        MediaKind::Video => d
                            .data
                            .get(1)
                            .and_then(|i| LAYERS.get(*i as usize))
                            .map(|(_, bytes)| {
                                bytes * if d.data[0] == 0 { KEYFRAME_TIMES } else { 1 }
                            }),
                    };
                    if !intact
                        || expected_len != Some(d.data.len())
                        || d.data.get(16..24) != Some(from.to_le_bytes().as_slice())
                        || Some(from) == sid
                        || !others.contains(&from)
                    {
                        tally.corrupt += 1;
                    }
                    tally.got_bytes += d.data.len() as u64;
                    match media.kind() {
                        MediaKind::Audio => {
                            if let Some((at, number)) = stamped(&d.data, 0) {
                                tally.audio_us.push(now.saturating_sub(at) as u32);
                                note(&mut tally.audio, from, number);
                            }
                        }
                        MediaKind::Video => {
                            if let Some((at, number)) = stamped(&d.data, 4) {
                                tally.video_us.push(now.saturating_sub(at) as u32);
                                note(&mut tally.video, from, number);
                                let layer = usize::from(d.data[1]).min(LAYERS.len() - 1);
                                tally.by_layer[layer] += 1;
                            }
                        }
                    }
                }
                Ok(Output::Event(Event::KeyframeRequest(req))) => {
                    for (i, (rid, _)) in LAYERS.iter().enumerate() {
                        if req.rid.is_none_or(|r| r == Rid::from(*rid)) {
                            keyframe[i] = true;
                        }
                    }
                }
                Ok(Output::Event(_)) => {}
                Err(e) => {
                    tally.errors.push(format!("rtc: {e}"));
                    return tally;
                }
            }
        };
        let wake = Instant::from_std(wake).min(Instant::now() + Duration::from_millis(50));
        tokio::select! {
            changed = seat.phase.changed() => {
                let phase = *seat.phase.borrow();
                if changed.is_err() || phase == Phase::Done {
                    break;
                }
                measuring = phase == Phase::Measuring;
                if phase == Phase::Leaving && seat.leaves {
                    let _ = ws.send(Message::text(r#"{"type":"leave"}"#)).await;
                }
                if let (Phase::Settled, Some(me), true) = (phase, sid, seat.camera) {
                    let mut all = others.clone();
                    all.push(me);
                    all.sort_unstable();
                    let at = all.iter().position(|s| *s == me).unwrap_or(0);
                    let want: Vec<Value> = (1..=WATCHED.min(all.len() - 1))
                        .map(|k| json!({ "sid": all[(at + k) % all.len()], "q": "m" }))
                        .collect();
                    let layers = json!({ "type": "layers", "rest": "off", "want": want });
                    let _ = ws.send(Message::text(layers.to_string())).await;
                }
            }
            r = socket.recv_from(&mut buf) => {
                let Ok((n, source)) = r else { break };
                if let Ok(receive) = Receive::new(Protocol::Udp, source, local, &buf[..n]) {
                    let _ = rtc.handle_input(Input::Receive(Instant::now().into_std(), receive));
                }
            }
            frame = ws.next() => {
                let text = match frame {
                    Some(Ok(Message::Text(text))) => text,
                    Some(Ok(_)) => continue,
                    Some(Err(_)) | None => {
                        tally.errors.push("the signaling socket closed".into());
                        break;
                    }
                };
                let frame: Value = serde_json::from_str(&text).unwrap_or_default();
                match frame["type"].as_str() {
                    Some("joined") => {
                        let answer = SdpAnswer::from_sdp_string(frame["sdp"].as_str().unwrap_or(""));
                        if let (Ok(answer), Some(pending)) = (answer, pending.take())
                            && rtc.sdp_api().accept_answer(pending, answer).is_ok()
                        {
                            sid = frame["sid"].as_u64();
                            if seat.leaves { seat.departing.store(sid.expect("sid"), Ordering::SeqCst); }
                            tally.joined = true;
                            seat.joined.fetch_add(1, Ordering::SeqCst);
                        }
                    }
                    Some("subscriptions") => wanted = frame["tracks"].as_array().cloned(),
                    Some("answer") => {
                        let answer = SdpAnswer::from_sdp_string(frame["sdp"].as_str().unwrap_or(""));
                        if pending.take().zip(answer.ok()).is_some_and(|(p,a)| rtc.sdp_api().accept_answer(p,a).is_ok()) {
                                seat.offered.fetch_max(seat.epoch.elapsed().as_micros() as u64, Ordering::SeqCst);
                                tally.offers += 1;
                        } else { tally.errors.push("an answer it could not apply".into()); }
                    }
                    Some("offer") => {
                        let offer = SdpOffer::from_sdp_string(frame["sdp"].as_str().unwrap_or(""));
                        let answer = offer.ok().and_then(|o| rtc.sdp_api().accept_offer(o).ok());
                        match answer {
                            Some(answer) => {
                                let sdp = answer.to_sdp_string();
                                tally.offers += 1;
                                tally.largest_answer = tally.largest_answer.max(sdp.len());
                                let at = seat.epoch.elapsed().as_micros() as u64;
                                seat.offered.fetch_max(at, Ordering::SeqCst);
                                let answer = json!({ "type": "answer", "sdp": sdp });
                                let _ = ws.send(Message::text(answer.to_string())).await;
                            }
                            None => tally.errors.push("an offer it could not answer".into()),
                        }
                    }
                    Some("peer") => others.extend(frame["sid"].as_u64()),
                    Some("gone") => {
                        let left = frame["sid"].as_u64();
                        others.retain(|s| Some(*s) != left);
                        tally.gone |= left == Some(seat.departing.load(Ordering::SeqCst));
                    }
                    Some("error") => tally.errors.push(frame["message"].to_string()),
                    Some("left") => {
                        if !seat.leaves || *seat.phase.borrow() != Phase::Leaving {
                            tally.errors.push("the server ended the call".into());
                        }
                        break;
                    }
                    _ => {}
                }
            }
            _ = audio_tick.tick(), if sid.is_some() => {
                let pt = rtc.writer(audio).and_then(|w| w.payload_params().next().map(|p| p.pt()));
                if let (Some(pt), Some(writer)) = (pt, rtc.writer(audio)) {
                    let mut frame = vec![0u8; AUDIO_BYTES];
                    stamp(&mut frame, 0, seat.epoch.elapsed().as_micros() as u64, audio_no, sid.expect("joined"));
                    let level = if seat.speaker { -15 } else { -127 };
                    let at = MediaTime::new(u64::from(audio_no) * 960, Frequency::FORTY_EIGHT_KHZ);
                    audio_no += 1;
                    tally.sent_bytes += if measuring { frame.len() as u64 } else { 0 };
                    let _ = writer
                        .audio_level(level, seat.speaker)
                        .write(pt, Instant::now().into_std(), at, frame);
                }
            }
            _ = video_tick.tick(), if sid.is_some() && camera.is_some() => {
                let Some(mid) = camera else { continue };
                let ticks = seat.epoch.elapsed().as_micros() as u64 * 9 / 100;
                for (i, (rid, bytes)) in LAYERS.iter().enumerate() {
                    let pt = rtc.writer(mid).and_then(|w| {
                        w.payload_params().find(|p| p.spec().codec == Codec::Vp8).map(|p| p.pt())
                    });
                    let (Some(pt), Some(writer)) = (pt, rtc.writer(mid)) else {
                        continue;
                    };
                    let key = std::mem::take(&mut keyframe[i]);
                    let mut frame = vec![0u8; if key { bytes * KEYFRAME_TIMES } else { *bytes }];
                    frame[0] = u8::from(!key);
                    frame[1] = i as u8;
                    stamp(&mut frame, 4, seat.epoch.elapsed().as_micros() as u64, video_no, sid.expect("joined"));
                    tally.sent_bytes += if measuring { frame.len() as u64 } else { 0 };
                    let at = MediaTime::new(ticks, Frequency::NINETY_KHZ);
                    let _ = writer
                        .rid(Rid::from(*rid))
                        .write(pt, Instant::now().into_std(), at, frame);
                }
                video_no += 1;
            }
            () = tokio::time::sleep_until(wake) => {
                let _ = rtc.handle_input(Input::Timeout(Instant::now().into_std()));
            }
        }
    }
    tally
}

fn setting(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// The value a `share` of the sorted values lie at or under, in milliseconds.
fn at(sorted: &[u32], share: f64) -> f64 {
    match sorted.len() {
        0 => f64::NAN,
        n => f64::from(sorted[((n as f64 * share) as usize).min(n - 1)]) / 1000.0,
    }
}

/// Frames that arrived and frames missing between the first and the last that did.
fn arrived(spans: impl Iterator<Item = Span>) -> (u64, u64) {
    spans.fold((0, 0), |(got, lost), s| {
        let sent = u64::from(s.last - s.first) + 1;
        (got + s.count, lost + sent.saturating_sub(s.count))
    })
}

fn line(what: &str, mut micros: Vec<u32>, (got, lost): (u64, u64)) {
    micros.sort_unstable();
    println!(
        "  {what}: {got} frames arrived, p50 {:.1} ms, p99 {:.1} ms, longest {:.1} ms, lost {lost} ({:.3}%)",
        at(&micros, 0.5),
        at(&micros, 0.99),
        at(&micros, 1.0),
        100.0 * lost as f64 / (got + lost).max(1) as f64,
    );
}

/// Runs `calls` calls of `people` each for the measured time and prints what came of it.
async fn load(name: &str, people: usize, camera: bool) {
    let people = setting("SFU_LOAD_PEOPLE", people);
    let calls = setting("SFU_LOAD_CALLS", 1);
    let seconds = setting("SFU_LOAD_SECONDS", 20) as u64;
    let selected = setting("SFU_LOAD_LEGACY", 0) == 0;
    let rosters = Arc::new(AtomicUsize::new(0));
    let tracks = if camera { 2 } else { 1 };
    let streams = calls * people * people * tracks;
    let server = start(name, people, streams).await;
    let http = reqwest::Client::new();
    let base: SocketAddr = format!("127.0.0.1:{}", server.port).parse().expect("addr");
    let mut tokens = Vec::new();
    for n in 0..calls * people {
        tokens.push(register(&http, server.port, &format!("load{n}")).await);
    }
    let pid = server.child.id();
    let wave_cpu = cpu_seconds(pid);
    let epoch = Instant::now();
    let joined = Arc::new(AtomicUsize::new(0));
    let offered = Arc::new(AtomicU64::new(0));
    let (phase, seen) = watch::channel(Phase::Joining);
    let mut seats = Vec::new();
    let departing: Vec<_> = (0..calls).map(|_| Arc::new(AtomicU64::new(0))).collect();
    let continued = Arc::new(AtomicUsize::new(0));
    for (n, token) in tokens.into_iter().enumerate() {
        let call = n / people;
        let rid = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode([call as u8 + 1; 32]);
        seats.push(tokio::spawn(participant(Seat {
            base,
            token,
            target: json!({ "kind": "p2p", "rid": rid }),
            camera,
            speaker: n % people < SPEAKERS,
            selected,
            neighbors: people - 1,
            rosters: Arc::clone(&rosters),
            leaves: n % people == 0,
            departing: departing[call].clone(),
            continued: continued.clone(),
            epoch,
            joined: Arc::clone(&joined),
            offered: Arc::clone(&offered),
            phase: seen.clone(),
        })));
        tokio::time::sleep(JOIN_EVERY).await;
    }
    let deadline = Instant::now() + Duration::from_secs(120);
    while rosters.load(Ordering::SeqCst) < calls * people && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let in_calls = joined.load(Ordering::SeqCst);
    assert_eq!(
        rosters.load(Ordering::SeqCst),
        calls * people,
        "everyone has a complete roster"
    );
    let all_in = epoch.elapsed();
    phase.send_replace(Phase::Settled);
    loop {
        let last = Duration::from_micros(offered.load(Ordering::SeqCst));
        if epoch.elapsed() > (last + OFFERS_QUIET).max(all_in) || epoch.elapsed() > WAVE_MAX {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let wave = Duration::from_micros(offered.load(Ordering::SeqCst)).max(all_in);
    let (wave_cpu, waited) = (cpu_seconds(pid) - wave_cpu, epoch.elapsed());
    tokio::time::sleep(WARM_UP).await;
    let (cpu, own, from) = (
        cpu_seconds(pid),
        cpu_seconds(std::process::id()),
        Instant::now(),
    );
    phase.send_replace(Phase::Measuring);
    tokio::time::sleep(Duration::from_secs(seconds)).await;
    let (cpu, own, took) = (
        cpu_seconds(pid) - cpu,
        cpu_seconds(std::process::id()) - own,
        from.elapsed().as_secs_f64(),
    );
    let leave = Instant::now();
    phase.send_replace(Phase::Leaving);
    let listeners = calls * (people - 1);
    while continued.load(Ordering::SeqCst) < listeners && leave.elapsed() < Duration::from_secs(10)
    {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let leave = leave.elapsed();
    phase.send_replace(Phase::Done);
    let mut all = Vec::new();
    for seat in seats {
        all.push(seat.await.expect("a participant"));
    }

    let mut errors: HashMap<&str, usize> = HashMap::new();
    for error in all.iter().flat_map(|t| &t.errors) {
        *errors.entry(error.as_str()).or_default() += 1;
    }
    let fewest = all.iter().map(|t| t.audio.len()).min().unwrap_or(0);
    let seen = all.iter().map(|t| t.video.len()).min().unwrap_or(0);
    let megabits = |bytes: u64| bytes as f64 * 8.0 / took / 1e6;
    println!(
        "\n{calls} call(s) of {people} {}, {seconds} s measured {} s after the join wave",
        if camera {
            "with cameras"
        } else {
            "with audio only"
        },
        WARM_UP.as_secs(),
    );
    println!(
        "  joined {in_calls} of {}; forwarded streams allowed {streams}",
        calls * people
    );
    println!(
        "  everyone in after {:.1} s, the last offer answered after {:.1} s; server CPU {:.2} cores over those {:.1} s",
        all_in.as_secs_f64(),
        wave.as_secs_f64(),
        wave_cpu / waited.as_secs_f64(),
        waited.as_secs_f64(),
    );
    println!(
        "  server CPU {:.2} cores ({cpu:.2} s over {took:.1} s); the participants' CPU {:.2} cores",
        cpu / took,
        own / took
    );
    line(
        "audio",
        all.iter()
            .flat_map(|t| t.audio_us.iter().copied())
            .collect(),
        arrived(all.iter().flat_map(|t| t.audio.values().copied())),
    );
    if camera {
        line(
            "video",
            all.iter()
                .flat_map(|t| t.video_us.iter().copied())
                .collect(),
            arrived(all.iter().flat_map(|t| t.video.values().copied())),
        );
        let by_layer = all.iter().fold([0u64; 3], |mut sum, t| {
            for (s, n) in sum.iter_mut().zip(t.by_layer) {
                *s += n;
            }
            sum
        });
        println!(
            "  cameras seen by each participant: at least {seen}. Video frames by layer: l {}, m {}, h {}",
            by_layer[0], by_layer[1], by_layer[2]
        );
    }
    println!(
        "  senders heard by each participant: at least {fewest}; frame bytes sent {:.1} Mbit/s, arrived {:.1} Mbit/s",
        megabits(all.iter().map(|t| t.sent_bytes).sum()),
        megabits(all.iter().map(|t| t.got_bytes).sum()),
    );
    println!(
        "  offers answered per participant: at most {}; largest answer {} bytes; errors: {errors:?}",
        all.iter().map(|t| t.offers).max().unwrap_or(0),
        all.iter().map(|t| t.largest_answer).max().unwrap_or(0),
    );
    let corrupt: usize = all.iter().map(|t| t.corrupt).sum();
    println!(
        "  after one speaker left per call, {} of {listeners} remaining listeners saw the leave and heard another publisher in {:.3} s; frames with wrong publisher or payload {corrupt}",
        continued.load(Ordering::SeqCst),
        leave.as_secs_f64()
    );
    assert_eq!(
        corrupt, 0,
        "each frame arrived intact from its named publisher"
    );
    if people > 2 {
        assert_eq!(continued.load(Ordering::SeqCst), listeners);
    }
    assert_eq!(in_calls, calls * people, "everyone joined");
    if camera {
        assert_eq!(
            seen,
            WATCHED.min(people - 1),
            "everyone saw the cameras they selected"
        );
    }
    assert!(
        all.iter().all(|t| t.joined && !t.audio.is_empty()),
        "everyone heard someone"
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "a load run that prints its numbers"]
async fn a_call_of_25_with_cameras() {
    load("video", 25, true).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "a load run that prints its numbers"]
async fn a_call_of_100_with_audio_only() {
    load("audio", 100, false).await;
}
