use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use str0m::change::{SdpAnswer, SdpOffer};
use str0m::format::Codec;
use str0m::media::{
    Direction, Frequency, KeyframeRequestKind, MediaKind, MediaTime, Mid, Rid, Simulcast,
    SimulcastLayer,
};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, Input, Output, Rtc};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message as T;

use super::{Admitted, Sfu, SfuConfig, SfuTarget, Sid, Signal};
use crate::api::test_util::{done, temp_state};
use crate::state::AppState;

fn config() -> SfuConfig {
    SfuConfig {
        bind: "127.0.0.1:0".parse().expect("addr"),
        public: "127.0.0.1:0".parse().expect("addr"),
        max_participants: 100,
        max_streams: 2000,
        user_bytes_per_sec: 4096.0 * 1024.0,
    }
}

fn p2p(n: u8) -> SfuTarget {
    SfuTarget::P2p { rid: [n; 32] }
}

/// What one test participant got: audio frames by the sender's id, video frames by the
/// sender's id and track id, the video m-lines opened to it and their stream ids, the keyframe
/// requests it got as a publisher (by rid), and the signals it saw.
#[derive(Default)]
struct Got {
    frames: HashMap<Sid, Vec<Vec<u8>>>,
    video: HashMap<(Sid, String), Vec<Vec<u8>>>,
    video_lines: Vec<(Sid, String)>,
    video_streams: Vec<String>,
    asked: Vec<Option<String>>,
    errors: Vec<super::Refusal>,
    peers: Vec<(Sid, Option<String>)>,
    gone: Vec<Sid>,
}

/// What a test participant publishes besides its audio: a camera m-line with these simulcast
/// rids (none for one encoding), then a screen m-line.
#[derive(Clone, Copy)]
struct Publish {
    camera: Option<&'static [&'static str]>,
    screen: bool,
}

const AUDIO: Publish = Publish {
    camera: None,
    screen: false,
};
const CAMERA: Publish = Publish {
    camera: Some(&[]),
    screen: false,
};
const SIMULCAST: &[&str] = &["l", "m", "h"];
const CAMERA_M: usize = 1;
const SCREEN_M: usize = 2;

/// What a test participant sends.
enum Out {
    Audio(Vec<u8>, Option<i8>),
    Video {
        m: usize,
        rid: Option<&'static str>,
        data: Vec<u8>,
    },
    /// A keyframe request for the track `track` of `from` it gets.
    Pli {
        from: Sid,
        track: String,
    },
}

/// A participant in the same process: a str0m peer with its own UDP socket, which publishes
/// one audio track and what `Publish` adds.
struct Client {
    sid: Sid,
    mids: Vec<Mid>,
    got: Arc<Mutex<Got>>,
    send: mpsc::UnboundedSender<Out>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Client {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn client_rtc() -> Rtc {
    Rtc::builder()
        .set_crypto_provider(Arc::new(str0m::crypto::from_feature_flags()))
        .clear_codecs()
        .enable_opus(true, false)
        .enable_vp8(true)
        .build(Instant::now().into_std())
}

/// A client's peer connection with its sending m-lines (audio first), and its offer.
async fn offerer(
    publish: Publish,
) -> (
    Rtc,
    UdpSocket,
    str0m::change::SdpPendingOffer,
    String,
    Vec<Mid>,
) {
    let socket = UdpSocket::bind("127.0.0.1:0").await.expect("udp");
    let mut rtc = client_rtc();
    rtc.add_local_candidate(
        Candidate::host(socket.local_addr().expect("addr"), "udp").expect("candidate"),
    );
    let mut change = rtc.sdp_api();
    let mut mids = vec![change.add_media(MediaKind::Audio, Direction::SendOnly, None, None, None)];
    if let Some(rids) = publish.camera {
        let simulcast = (!rids.is_empty()).then(|| {
            let mut s = Simulcast::new();
            for rid in rids {
                s.add_send_layer(SimulcastLayer::new(rid));
            }
            s
        });
        mids.push(change.add_media(MediaKind::Video, Direction::SendOnly, None, None, simulcast));
    }
    if publish.screen {
        mids.push(change.add_media(MediaKind::Video, Direction::SendOnly, None, None, None));
    }
    let (offer, pending) = change.apply().expect("offer");
    (rtc, socket, pending, offer.to_sdp_string(), mids)
}

/// The publisher a forwarded track's stream id names: its `sid`, before `-screen` on a screen.
fn publisher(stream: &str) -> Sid {
    stream
        .split('-')
        .next()
        .and_then(|sid| sid.parse().ok())
        .unwrap_or(0)
}

async fn join(sfu: &Arc<Sfu>, user: &str, target: SfuTarget) -> Client {
    join_with(sfu, user, target, AUDIO).await
}

async fn join_with(sfu: &Arc<Sfu>, user: &str, target: SfuTarget, publish: Publish) -> Client {
    join_as(sfu, Admitted::fixture(user, target), publish).await
}

async fn join_as(sfu: &Arc<Sfu>, admitted: Admitted, publish: Publish) -> Client {
    publisher_client(sfu, admitted, publish, false).await
}

async fn publisher_client(
    sfu: &Arc<Sfu>,
    admitted: Admitted,
    publish: Publish,
    selected: bool,
) -> Client {
    let (mut rtc, socket, pending, offer, mut mids) = offerer(publish).await;
    let (out, mut signals) = mpsc::channel(sfu.signal_room());
    let (sid, answer) = sfu
        .join(admitted, offer, selected, out)
        .await
        .expect("joined");
    let answer = SdpAnswer::from_sdp_string(&answer).expect("answer");
    rtc.sdp_api()
        .accept_answer(pending, answer)
        .expect("accepted");
    if selected && publish.screen {
        let mut change = rtc.sdp_api();
        mids.push(change.add_media(MediaKind::Audio, Direction::SendOnly, None, None, None));
        let (offer, pending) = change.apply().expect("screen audio");
        sfu.offer(sid, offer.to_sdp_string(), Vec::new()).await;
        loop {
            if let Signal::Answer(sdp) = signals.recv().await.expect("signal") {
                let answer = SdpAnswer::from_sdp_string(&sdp).expect("answer");
                rtc.sdp_api()
                    .accept_answer(pending, answer)
                    .expect("accepted");
                break;
            }
        }
    }
    let got = Arc::new(Mutex::new(Got::default()));
    let (send, sends) = mpsc::unbounded_channel();
    let task = tokio::spawn(drive(
        rtc,
        socket,
        Arc::clone(sfu),
        (sid, mids.clone()),
        signals,
        sends,
        Arc::clone(&got),
    ));
    Client {
        sid,
        mids,
        got,
        send,
        task,
    }
}

async fn drive(
    mut rtc: Rtc,
    socket: UdpSocket,
    sfu: Arc<Sfu>,
    (sid, mids): (Sid, Vec<Mid>),
    mut signals: mpsc::Receiver<Signal>,
    mut sends: mpsc::UnboundedReceiver<Out>,
    got: Arc<Mutex<Got>>,
) {
    let local = socket.local_addr().expect("addr");
    let mut buf = vec![0u8; 2048];
    let mut sent_at: u64 = 0;
    let started = Instant::now();
    let mut lines: Vec<Mid> = Vec::new();
    loop {
        let wake = loop {
            match rtc.poll_output() {
                Ok(Output::Timeout(t)) => break t,
                Ok(Output::Transmit(t)) => {
                    let _ = socket.try_send_to(&t.contents, t.destination);
                }
                Ok(Output::Event(Event::MediaData(d))) => {
                    let Some(media) = rtc.media(d.mid) else {
                        continue;
                    };
                    let from = publisher(media.stream_id());
                    let mut got = got.lock().expect("got");
                    match media.kind() {
                        MediaKind::Audio => got.frames.entry(from).or_default(),
                        MediaKind::Video => got
                            .video
                            .entry((from, media.track_id().to_string()))
                            .or_default(),
                    }
                    .push(d.data.to_vec());
                }
                Ok(Output::Event(Event::MediaAdded(added))) => {
                    lines.push(added.mid);
                    if let (MediaKind::Video, Some(media)) = (added.kind, rtc.media(added.mid)) {
                        let from = publisher(media.stream_id());
                        let track = media.track_id().to_string();
                        let mut got = got.lock().expect("got");
                        got.video_streams.push(media.stream_id().to_string());
                        got.video_lines.push((from, track));
                    }
                }
                Ok(Output::Event(Event::KeyframeRequest(req))) => {
                    let rid = req.rid.map(|r| r.to_string());
                    got.lock().expect("got").asked.push(rid);
                }
                Ok(Output::Event(_)) => {}
                Err(_) => return,
            }
        };
        let wake = Instant::from_std(wake).min(Instant::now() + Duration::from_millis(50));
        tokio::select! {
            r = socket.recv_from(&mut buf) => {
                let Ok((n, source)) = r else { return };
                if let Ok(receive) = Receive::new(Protocol::Udp, source, local, &buf[..n]) {
                    let _ = rtc.handle_input(Input::Receive(Instant::now().into_std(), receive));
                }
            }
            signal = signals.recv() => {
                let Some(signal) = signal else { return };
                match signal {
                    Signal::Offer(sdp) => {
                        let offer = SdpOffer::from_sdp_string(&sdp).expect("offer");
                        let answer = rtc.sdp_api().accept_offer(offer).expect("answer");
                        sfu.answer(sid, answer.to_sdp_string()).await;
                    }
                    Signal::Error(r) => got.lock().expect("got").errors.push(r),
                    Signal::Peer { sid, user, .. } => got.lock().expect("got").peers.push((sid, user)),
                    Signal::Gone { sid } => got.lock().expect("got").gone.push(sid),
                    Signal::Subscriptions(_) | Signal::Answer(_) | Signal::Left => {}
                }
            }
            out = sends.recv() => {
                let Some(out) = out else { return };
                let now = Instant::now().into_std();
                match out {
                    Out::Audio(data, level) => {
                        let pt = rtc
                            .writer(mids[0])
                            .and_then(|w| w.payload_params().next().map(|p| p.pt()));
                        if let Some(pt) = pt
                            && let Some(writer) = rtc.writer(mids[0])
                        {
                            sent_at += 960;
                            let writer = match level {
                                Some(level) => writer.audio_level(level, true),
                                None => writer,
                            };
                            let at = MediaTime::new(sent_at, Frequency::FORTY_EIGHT_KHZ);
                            let _ = writer.write(pt, now, at, data);
                        }
                    }
                    Out::Video { m, rid, data } => {
                        let pt = rtc.writer(mids[m]).and_then(|w| {
                            w.payload_params()
                                .find(|p| p.spec().codec == Codec::Vp8)
                                .map(|p| p.pt())
                        });
                        if let Some(pt) = pt
                            && let Some(writer) = rtc.writer(mids[m])
                        {
                            let ticks = started.elapsed().as_micros() as u64 * 9 / 100;
                            let writer = match rid {
                                Some(rid) => writer.rid(Rid::from(rid)),
                                None => writer,
                            };
                            let at = MediaTime::new(ticks, Frequency::NINETY_KHZ);
                            let _ = writer.write(pt, now, at, data);
                        }
                    }
                    Out::Pli { from, track } => {
                        let line = lines.iter().copied().find(|m| {
                            rtc.media(*m).is_some_and(|media| {
                                publisher(media.stream_id()) == from && media.track_id() == track
                            })
                        });
                        if let Some(mut writer) = line.and_then(|m| rtc.writer(m)) {
                            let _ = writer.request_keyframe(None, KeyframeRequestKind::Pli);
                        }
                    }
                }
            }
            () = tokio::time::sleep_until(wake) => {
                let _ = rtc.handle_input(Input::Timeout(Instant::now().into_std()));
            }
        }
    }
}

impl Client {
    fn frames_from(&self, sid: Sid) -> usize {
        self.got
            .lock()
            .expect("got")
            .frames
            .get(&sid)
            .map_or(0, Vec::len)
    }

    fn errors(&self) -> Vec<super::Refusal> {
        self.got.lock().expect("got").errors.clone()
    }

    /// The video frames it got of `from`'s m-line `m`.
    fn video_from(&self, from: &Client, m: usize) -> Vec<Vec<u8>> {
        self.got
            .lock()
            .expect("got")
            .video
            .get(&(from.sid, from.mids[m].to_string()))
            .cloned()
            .unwrap_or_default()
    }

    /// The keyframe requests it got as a publisher for `rid`.
    fn asked(&self, rid: Option<&str>) -> usize {
        self.got
            .lock()
            .expect("got")
            .asked
            .iter()
            .filter(|r| r.as_deref() == rid)
            .count()
    }
}

/// Sends a frame from `from` every 20 ms until `done` holds; the ceiling bounds only a failing
/// run.
async fn send_until(from: &Client, frame: &[u8], mut done: impl FnMut() -> bool) -> usize {
    let ceiling = Instant::now() + Duration::from_secs(20);
    let mut sent = 0;
    while !done() {
        assert!(Instant::now() < ceiling, "the frames never arrived");
        let _ = from.send.send(Out::Audio(frame.to_vec(), None));
        sent += 1;
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    sent
}

#[tokio::test]
async fn audio_reaches_others_not_the_sender() {
    let sfu = Arc::new(Sfu::start(&config()).await.expect("sfu"));
    let a = join(&sfu, "ann", p2p(1)).await;
    let b = join(&sfu, "bo", p2p(1)).await;
    let c = join(&sfu, "cy", p2p(1)).await;
    let elsewhere = join(&sfu, "di", p2p(2)).await;
    let frame = b"opaque frame from ann, never read";
    send_until(&a, frame, || {
        a.sid != 0 && b.frames_from(a.sid) > 0 && c.frames_from(a.sid) > 0
    })
    .await;
    for listener in [&b, &c] {
        let got = listener.got.lock().expect("got");
        assert!(
            got.frames[&a.sid].iter().all(|f| f == frame),
            "payloads go out unchanged"
        );
        assert_eq!(
            got.peers.iter().filter(|(_, user)| user.is_some()).count(),
            0,
            "P2P calls name nobody"
        );
    }
    assert_eq!(a.frames_from(a.sid), 0);
    assert_eq!(elsewhere.got.lock().expect("got").frames.len(), 0);
    sfu.leave(b.sid).await;
    let ceiling = Instant::now() + Duration::from_secs(10);
    while !a.got.lock().expect("got").gone.contains(&b.sid) {
        assert!(Instant::now() < ceiling, "the others hear that b left");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(sfu.counters().await.forwarded > 0);
}

/// What one test participant keeps sending: audio at a level, or video frames on each
/// encoding of an m-line.
enum Feed<'a> {
    Audio(&'a Client, i8),
    Video(&'a Client, usize, &'static [&'static str]),
}

/// A VP8 frame: a keyframe or not by its payload header, then a tag and a count.
fn vp8(keyframe: bool, tag: u8, n: u8) -> Vec<u8> {
    let mut frame = vec![u8::from(!keyframe), tag, n];
    frame.resize(64, 0);
    frame
}

fn is_keyframe(frame: &[u8]) -> bool {
    frame[0] & 1 == 0
}

/// Sends every feed each 20 ms until `done` holds. Each video encoding starts with a keyframe
/// and sends one after each keyframe request for it, as an encoder does. The ceiling bounds only
/// a failing run.
async fn feed_until(feeds: &[Feed<'_>], mut done: impl FnMut() -> bool) {
    let ceiling = Instant::now() + Duration::from_secs(20);
    let mut answered: HashMap<(Sid, usize, Option<&str>), usize> = HashMap::new();
    let mut n: u8 = 0;
    while !done() {
        assert!(Instant::now() < ceiling, "the frames never arrived");
        n = n.wrapping_add(1);
        for feed in feeds {
            match feed {
                Feed::Audio(c, level) => {
                    let _ = c.send.send(Out::Audio(b"voice".to_vec(), Some(*level)));
                }
                Feed::Video(c, m, rids) => {
                    let encs: Vec<Option<&'static str>> = match rids {
                        [] => vec![None],
                        rids => rids.iter().map(|r| Some(*r)).collect(),
                    };
                    for rid in encs {
                        let asked = c.asked(rid);
                        let seen = answered.entry((c.sid, *m, rid)).or_insert(usize::MAX);
                        let keyframe = *seen != asked;
                        *seen = asked;
                        let tag = rid.map_or(b'o', |r| r.as_bytes()[0]);
                        let data = vp8(keyframe, tag, n);
                        let _ = c.send.send(Out::Video { m: *m, rid, data });
                    }
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Feeds until `to` got `n` more audio frames of `from`. Feeds listed before the audio of `from`
/// have arrived by then, or never will.
async fn feed_past(feeds: &[Feed<'_>], from: &Client, to: &Client, n: usize) {
    let seen = to.frames_from(from.sid);
    feed_until(feeds, || to.frames_from(from.sid) >= seen + n).await;
}

#[tokio::test]
async fn a_camera_reaches_others_once_it_sends() {
    let sfu = Arc::new(Sfu::start(&config()).await.expect("sfu"));
    let a = join_with(&sfu, "ann", p2p(1), CAMERA).await;
    let b = join(&sfu, "bo", p2p(1)).await;
    send_until(&a, b"hello", || b.frames_from(a.sid) > 0).await;
    assert!(
        b.got.lock().expect("got").video_lines.is_empty(),
        "no m-line for a camera that sends nothing"
    );
    let feeds = [Feed::Video(&a, CAMERA_M, &[])];
    feed_until(&feeds, || b.video_from(&a, CAMERA_M).len() >= 5).await;
    let c = join(&sfu, "cy", p2p(1)).await;
    feed_until(&feeds, || c.video_from(&a, CAMERA_M).len() >= 5).await;
    for viewer in [&b, &c] {
        let frames = viewer.video_from(&a, CAMERA_M);
        assert!(is_keyframe(&frames[0]), "it starts at a keyframe");
        assert!(
            frames.iter().all(|f| f.len() == 64 && f[1] == b'o'),
            "payloads go out unchanged"
        );
        let lines = viewer.got.lock().expect("got").video_lines.clone();
        assert_eq!(lines, [(a.sid, a.mids[CAMERA_M].to_string())]);
    }
    assert!(a.video_from(&a, CAMERA_M).is_empty());
    let counters = sfu.counters().await;
    assert!(counters.video_forwarded >= 10, "{counters:?}");
}

/// A publishes a simulcast camera; B, whose estimate is held at `bps`, gets its low layer.
async fn simulcast_call(sfu: &Arc<Sfu>, bps: u64) -> (Client, Client) {
    let a = join_with(
        sfu,
        "ann",
        p2p(1),
        Publish {
            camera: Some(SIMULCAST),
            screen: false,
        },
    )
    .await;
    let b = join(sfu, "bo", p2p(1)).await;
    sfu.estimate(b.sid, bps).await;
    let feeds = [Feed::Video(&a, CAMERA_M, SIMULCAST)];
    feed_until(&feeds, || b.video_from(&a, CAMERA_M).len() >= 10).await;
    let frames = b.video_from(&a, CAMERA_M);
    assert!(is_keyframe(&frames[0]));
    assert!(frames.iter().all(|f| f[1] == b'l'), "only the low layer");
    (a, b)
}

#[tokio::test]
async fn the_layer_rises_with_the_estimate_at_a_keyframe() {
    let sfu = Arc::new(Sfu::start(&config()).await.expect("sfu"));
    let (a, b) = simulcast_call(&sfu, 100_000).await;
    assert_eq!(a.asked(Some("h")), 0);
    sfu.estimate(b.sid, 10_000_000).await;
    let feeds = [Feed::Video(&a, CAMERA_M, SIMULCAST)];
    feed_until(&feeds, || {
        b.video_from(&a, CAMERA_M)
            .iter()
            .filter(|f| f[1] == b'h')
            .count()
            >= 5
    })
    .await;
    assert!(
        a.asked(Some("h")) >= 1,
        "the publisher is asked for a keyframe"
    );
    let frames = b.video_from(&a, CAMERA_M);
    let first_high = frames.iter().position(|f| f[1] == b'h').expect("high");
    assert!(
        is_keyframe(&frames[first_high]),
        "the switch is at a keyframe"
    );
    assert!(frames[..first_high].iter().all(|f| f[1] == b'l'));
    assert!(frames[first_high..].iter().all(|f| f[1] == b'h'));
    assert_eq!(a.asked(Some("m")), 0);
    let counters = sfu.counters().await;
    assert!(counters.layer_switches >= 2, "{counters:?}");
    assert!(counters.keyframe_requests >= 2, "{counters:?}");
}

#[tokio::test]
async fn a_subscribers_keyframe_request_reaches_the_publisher_for_its_layer() {
    let sfu = Arc::new(Sfu::start(&config()).await.expect("sfu"));
    let (a, b) = simulcast_call(&sfu, 100_000).await;
    let feeds = [Feed::Video(&a, CAMERA_M, SIMULCAST)];
    let settled = Instant::now() + Duration::from_millis(600);
    feed_until(&feeds, || Instant::now() >= settled).await;
    let before = a.asked(Some("l"));
    let track = a.mids[CAMERA_M].to_string();
    let _ = b.send.send(Out::Pli { from: a.sid, track });
    feed_until(&feeds, || a.asked(Some("l")) > before).await;
    assert_eq!((a.asked(Some("m")), a.asked(Some("h"))), (0, 0));
}

#[tokio::test]
async fn last_n_forwards_the_cameras_of_recent_speakers_and_every_screen() {
    let sfu = Arc::new(Sfu::start(&config()).await.expect("sfu"));
    let c = join_with(&sfu, "cy", p2p(1), CAMERA).await;
    let a = join_with(&sfu, "ann", p2p(1), CAMERA).await;
    let b = join_with(&sfu, "bo", p2p(1), CAMERA).await;
    let s = join_with(
        &sfu,
        "sam",
        p2p(1),
        Publish {
            camera: Some(&[]),
            screen: true,
        },
    )
    .await;
    let d = join(&sfu, "di", p2p(1)).await;
    sfu.layers(d.sid, super::Layers::parse(Some(&json!(2)), None, None))
        .await;
    let voices = [
        Feed::Audio(&a, -10),
        Feed::Audio(&b, -12),
        Feed::Audio(&c, -127),
    ];
    feed_until(&voices, || {
        d.frames_from(a.sid) > 0 && d.frames_from(b.sid) > 0 && d.frames_from(c.sid) > 0
    })
    .await;
    let all = [
        Feed::Audio(&a, -10),
        Feed::Audio(&b, -12),
        Feed::Audio(&c, -127),
        Feed::Video(&a, CAMERA_M, &[]),
        Feed::Video(&b, CAMERA_M, &[]),
        Feed::Video(&s, SCREEN_M, &[]),
        Feed::Video(&c, CAMERA_M, &[]),
    ];
    feed_until(&all, || {
        d.video_from(&a, CAMERA_M).len() >= 5
            && d.video_from(&b, CAMERA_M).len() >= 5
            && d.video_from(&s, SCREEN_M).len() >= 5
            && a.video_from(&c, CAMERA_M).len() >= 5
    })
    .await;
    assert!(d.video_from(&c, CAMERA_M).is_empty(), "c never spoke");
    let off = json!([{ "sid": a.sid, "q": "off" }]);
    let layers = super::Layers::parse(Some(&json!(2)), None, Some(&off));
    sfu.layers(d.sid, layers).await;
    let quiet = Instant::now() + Duration::from_millis(300);
    feed_until(&all, || Instant::now() >= quiet).await;
    let (from_a, from_b) = (
        d.video_from(&a, CAMERA_M).len(),
        d.video_from(&b, CAMERA_M).len(),
    );
    feed_until(&all, || d.video_from(&b, CAMERA_M).len() >= from_b + 10).await;
    assert_eq!(
        d.video_from(&a, CAMERA_M).len(),
        from_a,
        "a camera turned off stops"
    );
    assert!(d.video_from(&c, CAMERA_M).is_empty());
    assert!(d.video_from(&s, CAMERA_M).is_empty());
}

#[tokio::test]
async fn a_screen_and_its_audio_are_selected_together_and_leave_the_microphone_alone() {
    let sfu = Arc::new(Sfu::start(&config()).await.expect("sfu"));
    let sender = publisher_client(
        &sfu,
        Admitted::fixture("ann", p2p(1)),
        Publish {
            camera: Some(&[]),
            screen: true,
        },
        true,
    )
    .await;
    let (_rtc, _socket, _pending, offer, _) = offerer(AUDIO).await;
    let (out, mut signals) = mpsc::channel(sfu.signal_room());
    let (sid, _) = sfu
        .join(Admitted::fixture("bo", p2p(1)), offer, true, out)
        .await
        .expect("joined");
    let layers = |want: Value| super::Layers::parse(None, Some(&json!("off")), Some(&want));
    sfu.layers(
        sid,
        layers(json!([{"sid":sender.sid, "q":"h","screen":true}])),
    )
    .await;
    let mut latest = Vec::new();
    let feeds = [
        Feed::Audio(&sender, -15),
        Feed::Video(&sender, SCREEN_M, &[]),
    ];
    feed_until(&feeds, || {
        while let Ok(signal) = signals.try_recv() {
            if let Signal::Subscriptions(tracks) = signal {
                latest = tracks;
            }
        }
        latest.len() == 3
    })
    .await;
    let selected = serde_json::to_value(&latest).unwrap();
    for (source, index) in [("audio", 0), ("screen", SCREEN_M), ("screen_audio", 3)] {
        assert!(selected.as_array().unwrap().contains(
            &json!({"sid":sender.sid, "track":sender.mids[index].to_string(),"source":source})
        ));
    }
    sfu.layers(sid, layers(json!([]))).await;
    feed_until(&feeds, || {
        while let Ok(signal) = signals.try_recv() {
            if let Signal::Subscriptions(tracks) = signal {
                latest = tracks;
            }
        }
        latest.len() == 1
    })
    .await;
    assert_eq!(serde_json::to_value(latest).unwrap()[0]["source"], "audio");
}

#[tokio::test]
async fn a_viewer_gets_only_the_video_it_asked_for() {
    let sfu = Arc::new(Sfu::start(&config()).await.expect("sfu"));
    let both = Publish {
        camera: Some(&[]),
        screen: true,
    };
    let a = join_with(&sfu, "ann", p2p(1), both).await;
    let b = join_with(&sfu, "bo", p2p(1), both).await;
    let d = join(&sfu, "di", p2p(1)).await;
    let e = join(&sfu, "eve", p2p(1)).await;
    let want = json!([
        { "sid": a.sid, "q": "h" },
        { "sid": b.sid, "q": "h", "screen": true },
    ]);
    let layers = super::Layers::parse(None, Some(&json!("off")), Some(&want));
    sfu.layers(d.sid, layers).await;
    let all = [
        Feed::Video(&a, CAMERA_M, &[]),
        Feed::Video(&a, SCREEN_M, &[]),
        Feed::Video(&b, CAMERA_M, &[]),
        Feed::Video(&b, SCREEN_M, &[]),
    ];
    feed_until(&all, || {
        d.video_from(&a, CAMERA_M).len() >= 5
            && d.video_from(&b, SCREEN_M).len() >= 5
            && [
                (&a, CAMERA_M),
                (&a, SCREEN_M),
                (&b, CAMERA_M),
                (&b, SCREEN_M),
            ]
            .iter()
            .all(|(from, m)| e.video_from(from, *m).len() >= 5)
    })
    .await;
    assert!(d.video_from(&a, SCREEN_M).is_empty(), "a screen not named");
    assert!(d.video_from(&b, CAMERA_M).is_empty(), "a camera not named");
    let streams = |c: &Client| {
        let mut lines = c.got.lock().expect("got").video_streams.clone();
        lines.sort();
        lines
    };
    let named = [
        format!("{}", a.sid),
        format!("{}-screen", a.sid),
        format!("{}", b.sid),
        format!("{}-screen", b.sid),
    ];
    let mut named = named.to_vec();
    named.sort();
    assert_eq!(streams(&e), named, "a screen's stream id says so");
}

#[tokio::test]
async fn video_goes_out_only_while_the_call_lets_its_sender_publish_it() {
    let sfu = Arc::new(Sfu::start(&config()).await.expect("sfu"));
    let both = Publish {
        camera: Some(&[]),
        screen: true,
    };
    let ann = || Admitted::fixture("ann", p2p(1));
    let a = join_as(&sfu, ann().sending(false, true), both).await;
    let b = join(&sfu, "bo", p2p(1)).await;
    let all = [
        Feed::Video(&a, CAMERA_M, &[]),
        Feed::Video(&a, SCREEN_M, &[]),
        Feed::Audio(&a, -10),
    ];
    feed_until(&all, || b.video_from(&a, SCREEN_M).len() >= 10).await;
    assert!(b.video_from(&a, CAMERA_M).is_empty());
    let lines = b.got.lock().expect("got").video_lines.clone();
    assert_eq!(
        lines,
        [(a.sid, a.mids[SCREEN_M].to_string())],
        "no m-line for video it may not publish"
    );
    assert!(sfu.counters().await.withheld > 0);

    sfu.readmit(a.sid, ann()).await;
    feed_until(&all, || b.video_from(&a, CAMERA_M).len() >= 5).await;
    assert!(is_keyframe(&b.video_from(&a, CAMERA_M)[0]));

    let got = |b: &Client| {
        (
            b.video_from(&a, CAMERA_M).len(),
            b.video_from(&a, SCREEN_M).len(),
        )
    };
    sfu.readmit(a.sid, ann().sending(false, false)).await;
    sfu.counters().await;
    feed_past(&all, &a, &b, 10).await;
    let before = got(&b);
    feed_past(&all, &a, &b, 10).await;
    assert_eq!(got(&b), before, "nothing once it may publish no video");

    sfu.readmit(a.sid, Admitted::fixture("zed", p2p(1))).await;
    sfu.readmit(a.sid, Admitted::fixture("ann", p2p(2))).await;
    sfu.counters().await;
    feed_past(&all, &a, &b, 10).await;
    assert_eq!(
        got(&b),
        before,
        "another account's or call's admission changes nothing"
    );

    sfu.readmit(a.sid, ann()).await;
    feed_until(&all, || {
        let now = got(&b);
        now.0 >= before.0 + 5 && now.1 >= before.1 + 5
    })
    .await;
    assert!(
        is_keyframe(&b.video_from(&a, CAMERA_M)[before.0])
            && is_keyframe(&b.video_from(&a, SCREEN_M)[before.1]),
        "after a gap each starts at a keyframe again"
    );
}

#[tokio::test]
async fn user_bandwidth_cap_drops_excess() {
    let sfu = Arc::new(
        Sfu::start(&SfuConfig {
            user_bytes_per_sec: 1024.0,
            ..config()
        })
        .await
        .expect("sfu"),
    );
    let a = join(&sfu, "ann", p2p(1)).await;
    let b = join(&sfu, "bo", p2p(1)).await;
    let frame = vec![7u8; 600];
    send_until(&a, &frame, || b.frames_from(a.sid) > 0).await;
    for _ in 0..50 {
        let _ = a.send.send(Out::Audio(frame.clone(), None));
    }
    let ceiling = Instant::now() + Duration::from_secs(10);
    while sfu.counters().await.dropped == 0 {
        assert!(Instant::now() < ceiling, "nothing was dropped");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(b.frames_from(a.sid) < 20, "{} frames", b.frames_from(a.sid));
}

#[tokio::test]
async fn stream_cap_refuses_new_subscriptions() {
    let sfu = Arc::new(
        Sfu::start(&SfuConfig {
            max_streams: 2,
            ..config()
        })
        .await
        .expect("sfu"),
    );
    let a = join(&sfu, "ann", p2p(1)).await;
    let b = join(&sfu, "bo", p2p(1)).await;
    send_until(&a, b"x", || b.frames_from(a.sid) > 0).await;
    send_until(&b, b"y", || a.frames_from(b.sid) > 0).await;
    let c = join(&sfu, "cy", p2p(1)).await;
    let ceiling = Instant::now() + Duration::from_secs(10);
    while c.errors().len() < 2 {
        assert!(Instant::now() < ceiling, "c is told the server is full");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(c.errors(), [super::Refusal::Full, super::Refusal::Full]);
    while a.errors().is_empty() || b.errors().is_empty() {
        assert!(Instant::now() < ceiling, "a and b can't get c either");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let e = super::Refusal::Full.error();
    assert_eq!(
        e.reason().and_then(|r| r.control.as_deref()),
        Some("sfu_max_streams")
    );
    assert_eq!(sfu.counters().await.refused_streams, 4);
    assert_eq!(b.frames_from(c.sid), 0);
}

#[tokio::test]
async fn calls_on_different_workers_share_capacity_and_reuse_it_after_leave() {
    let sfu = Arc::new(
        Sfu::start(&SfuConfig {
            max_streams: 4,
            ..config()
        })
        .await
        .expect("sfu"),
    );
    let a = join(&sfu, "ann", p2p(1)).await;
    let b = join(&sfu, "bo", p2p(1)).await;
    let c = join(&sfu, "ann", p2p(2)).await;
    let d = join(&sfu, "dee", p2p(2)).await;
    if sfu.workers.len() > 1 {
        assert!(!sfu.worker(a.sid).same_channel(sfu.worker(c.sid)));
    }
    send_until(&a, b"first", || b.frames_from(a.sid) > 0).await;
    send_until(&c, b"second", || d.frames_from(c.sid) > 0).await;
    assert_eq!(d.frames_from(a.sid), 0);
    let e = join(&sfu, "eli", p2p(3)).await;
    let f = join(&sfu, "flo", p2p(3)).await;
    tokio::time::timeout(Duration::from_secs(10), async {
        while e.errors().is_empty() || f.errors().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("both calls report capacity");
    assert_eq!(e.errors(), [super::Refusal::Full]);
    sfu.leave(b.sid).await;
    sfu.counters().await;
    let g = join(&sfu, "gia", p2p(1)).await;
    send_until(&a, b"again", || g.frames_from(a.sid) > 0).await;
}

#[tokio::test]
async fn a_full_call_and_a_busy_account_are_refused() {
    let sfu = Arc::new(
        Sfu::start(&SfuConfig {
            max_participants: 2,
            ..config()
        })
        .await
        .expect("sfu"),
    );
    let _a = join(&sfu, "ann", p2p(1)).await;
    let _b = join(&sfu, "bo", p2p(1)).await;
    let (_, _, _, offer, _) = offerer(AUDIO).await;
    let (out, _signals) = mpsc::channel(super::SIGNALS);
    let refused = sfu
        .join(Admitted::fixture("cy", p2p(1)), offer, false, out)
        .await
        .expect_err("full");
    assert_eq!(refused, super::Refusal::CallFull);
    let mut held = Vec::new();
    for n in 2..1 + super::room::USER_SESSIONS as u8 {
        held.push(join(&sfu, "ann", p2p(n)).await);
    }
    let (_, _, _, offer, _) = offerer(AUDIO).await;
    let (out, _signals) = mpsc::channel(super::SIGNALS);
    let refused = sfu
        .join(Admitted::fixture("ann", p2p(99)), offer, false, out)
        .await
        .expect_err("busy");
    assert_eq!(refused, super::Refusal::TooMany);
    let (_, _, _, offer, _) = offerer(AUDIO).await;
    let (out, _signals) = mpsc::channel(super::SIGNALS);
    let refused = sfu
        .join(Admitted::fixture("ann", p2p(1)), "v=0".into(), false, out)
        .await
        .expect_err("unreadable");
    assert_eq!(refused, super::Refusal::BadOffer);
    drop(offer);
}

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn serve(state: &AppState) -> SocketAddr {
    let trusted =
        crate::server::client_ip::ProxyTrust::from_config(false, Some("127.0.0.1")).expect("trust");
    let app = crate::api::routes(
        state.clone(),
        &crate::config::Roles::ALL,
        crate::server::client_ip::ClientIp(trusted),
        None,
    )
    .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });
    addr
}

async fn exec(state: &AppState, sql: &'static str) {
    sqlx::query(sql).execute(&state.db).await.expect("sql");
}

async fn account(state: &AppState, name: &str) -> String {
    crate::db::NewUser::plain(name)
        .hash("x")
        .add(&state.db)
        .await;
    let token = format!("{name}-token");
    sqlx::query("INSERT INTO tokens(token, username, created_at) VALUES($1, $2, $3)")
        .bind(crate::db::secret_key(&token))
        .bind(name)
        .bind(crate::db::now())
        .execute(&state.db)
        .await
        .expect("token");
    token
}

async fn dial(addr: SocketAddr, token: Option<&str>) -> Ws {
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/sfu/ws"))
        .await
        .expect("ws");
    let auth = json!({ "type": "auth", "token": token }).to_string();
    ws.send(T::text(auth)).await.expect("auth");
    ws
}

async fn next_frame(ws: &mut Ws) -> Value {
    let ceiling = Instant::now() + Duration::from_secs(10);
    loop {
        match tokio::time::timeout_at(ceiling, ws.next())
            .await
            .expect("a frame in time")
        {
            Some(Ok(T::Text(text))) => return serde_json::from_str(&text).expect("json"),
            Some(Ok(_)) => {}
            other => panic!("socket ended: {other:?}"),
        }
    }
}

async fn join_frame(ws: &mut Ws, target: Value) -> Value {
    let (_, _, _, offer, _) = offerer(AUDIO).await;
    let frame = json!({ "type": "join", "target": target, "sdp": offer, "extra": 1 });
    ws.send(T::text(frame.to_string())).await.expect("join");
    next_frame(ws).await
}

async fn sfu_state(tag: &str) -> (AppState, std::path::PathBuf, SocketAddr) {
    let (state, path) = temp_state(tag).await;
    let sfu = Arc::new(Sfu::start(&config()).await.expect("sfu"));
    let state = state.with_sfu(Some(sfu));
    crate::api::test_util::site_sets(&state, json!({ "sfu": true })).await;
    let addr = serve(&state).await;
    (state, path, addr)
}

async fn voice_world(state: &AppState) -> (i64, i64) {
    exec(state, "INSERT INTO servers(name, display_name, creator, created_at) VALUES('hall', 'Hall', 'ann', 1)").await;
    for user in ["ann", "bo"] {
        sqlx::query("INSERT INTO members(server, username, joined_at) VALUES('hall', $1, 1)")
            .bind(user)
            .execute(&state.db)
            .await
            .expect("member");
    }
    let voice: i64 = sqlx::query_scalar(
        "INSERT INTO channels(server, name, kind, created_at) VALUES('hall', 'talk', 'voice', 1) RETURNING id",
    )
    .fetch_one(&state.db)
    .await
    .expect("voice");
    let dm: i64 =
        sqlx::query_scalar("INSERT INTO dms(user_a, user_b) VALUES('ann', 'bo') RETURNING id")
            .fetch_one(&state.db)
            .await
            .expect("dm");
    (voice, dm)
}

fn not_found(frame: &Value) -> bool {
    *frame == json!({ "type": "error", "message": "Not found" })
}

#[tokio::test]
async fn negotiated_signaling_preserves_admission_and_sdp() {
    use prost::Message;
    use rchat_fed::pb::sfu::{
        self as pb, client_frame::Kind as Client, server_frame::Kind as Server,
    };
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;

    async fn dial_binary(addr: SocketAddr) -> Ws {
        let mut request = format!("ws://{addr}/sfu/ws").into_client_request().unwrap();
        request
            .headers_mut()
            .insert("sec-websocket-protocol", "rchat.sfu.v1".parse().unwrap());
        let (socket, response) = tokio_tungstenite::connect_async(request).await.unwrap();
        assert_eq!(response.headers()["sec-websocket-protocol"], "rchat.sfu.v1");
        socket
    }

    async fn send(ws: &mut Ws, kind: Client) {
        let frame = pb::ClientFrame { kind: Some(kind) };
        ws.send(T::binary(frame.encode_to_vec())).await.unwrap();
    }

    async fn receive(ws: &mut Ws) -> Server {
        let frame = tokio::time::timeout(Duration::from_secs(10), ws.next())
            .await
            .unwrap();
        let Some(Ok(T::Binary(bytes))) = frame else {
            panic!("expected a binary SFU frame")
        };
        pb::ServerFrame::decode(bytes).unwrap().kind.unwrap()
    }

    let (state, path, addr) = sfu_state("sfu_protobuf").await;
    let ann = account(&state, "ann").await;
    account(&state, "bo").await;
    let (channel_id, _) = voice_world(&state).await;
    let (mut rtc, _socket, pending, sdp, _) = offerer(AUDIO).await;
    let join = || {
        Client::Join(pb::Join {
            target: Some(SfuTarget::Voice { channel_id }.into()),
            sdp: sdp.clone(),
            subscriptions: false,
        })
    };
    let mut ws = dial_binary(addr).await;
    send(&mut ws, Client::Auth(pb::Auth { token: Some(ann) })).await;
    send(&mut ws, join()).await;
    assert!(matches!(receive(&mut ws).await, Server::Error(e)
        if e.message == "Not found" && e.reason.is_none()));
    state.hub.voice_join("ann", 1, "hall", channel_id).await;
    // A text message cannot switch protocols or join the socket.
    ws.send(T::text(
        json!({"type":"join","target":{"kind":"dm","dm_id":5},"sdp":"invalid"}).to_string(),
    ))
    .await
    .unwrap();
    send(&mut ws, join()).await;
    let Server::Joined(joined) = receive(&mut ws).await else {
        panic!("admitted voice participant")
    };
    assert!(joined.sid > 0);
    rtc.sdp_api()
        .accept_answer(pending, SdpAnswer::from_sdp_string(&joined.sdp).unwrap())
        .unwrap();
    send(&mut ws, Client::Leave(pb::Empty {})).await;
    assert!(matches!(receive(&mut ws).await, Server::Left(_)));
    done(state, path).await;
}

#[tokio::test]
async fn guest_and_no_access_get_the_same_refusal() {
    let (state, path, addr) = sfu_state("sfu_refusals").await;
    let ann = account(&state, "ann").await;
    let _bo = account(&state, "bo").await;
    let cy = account(&state, "cy").await;
    let (voice, dm) = voice_world(&state).await;
    state.hub.voice_join("ann", 1, "hall", voice).await;
    let targets = [
        json!({ "kind": "voice", "channel_id": voice }),
        json!({ "kind": "voice", "channel_id": 999_999 }),
        json!({ "kind": "dm", "dm_id": dm }),
        json!({ "kind": "p2p", "rid": "short" }),
        json!({ "kind": "later", "id": 1 }),
    ];
    for target in &targets {
        for token in [None, Some(cy.as_str()), Some("not-a-session")] {
            let mut ws = dial(addr, token).await;
            let frame = join_frame(&mut ws, target.clone()).await;
            assert!(not_found(&frame), "{target} with {token:?}: {frame}");
        }
    }
    let mut ws = dial(addr, Some(&ann)).await;
    let frame = join_frame(&mut ws, targets[0].clone()).await;
    assert_eq!(frame["type"], "joined", "{frame}");
    let p2p = json!({ "kind": "p2p", "rid": "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE" });
    let mut ws = dial(addr, None).await;
    assert!(not_found(&join_frame(&mut ws, p2p.clone()).await));
    let mut ws = dial(addr, Some(&cy)).await;
    assert_eq!(join_frame(&mut ws, p2p).await["type"], "joined");
    done(state, path).await;
}

#[tokio::test]
async fn not_in_voice_is_refused() {
    let (state, path, addr) = sfu_state("sfu_not_in_voice").await;
    let ann = account(&state, "ann").await;
    let bo = account(&state, "bo").await;
    let (voice, dm) = voice_world(&state).await;
    let target = json!({ "kind": "voice", "channel_id": voice });
    let mut ws = dial(addr, Some(&bo)).await;
    assert!(not_found(&join_frame(&mut ws, target.clone()).await));
    state.hub.voice_join("bo", 7, "hall", voice).await;
    let frame = join_frame(&mut ws, target.clone()).await;
    assert_eq!(frame["type"], "joined", "{frame}");
    let call = json!({ "kind": "dm", "dm_id": dm });
    let mut caller = dial(addr, Some(&ann)).await;
    assert!(not_found(&join_frame(&mut caller, call.clone()).await));
    state
        .hub
        .call_start(
            "ann",
            3,
            dm,
            vec!["ann".into(), "bo".into()],
            crate::ws::CallKind::Rtc,
            false,
            1,
            None,
        )
        .await
        .expect("ringing");
    assert!(
        not_found(&join_frame(&mut caller, call.clone()).await),
        "a ringing call doesn't count"
    );
    state
        .hub
        .call_accept("bo", 8, dm, None)
        .await
        .expect("answered");
    assert_eq!(join_frame(&mut caller, call).await["type"], "joined");
    state.hub.voice_leave("bo").await;
    let ceiling = Instant::now() + Duration::from_secs(20);
    loop {
        let frame = tokio::time::timeout_at(ceiling, ws.next())
            .await
            .expect("bo is taken out when they leave voice");
        if let Some(Ok(T::Text(text))) = frame
            && serde_json::from_str::<Value>(&text).expect("json")["type"] == "left"
        {
            break;
        }
    }
    done(state, path).await;
}

#[tokio::test]
async fn video_needs_what_its_signals_need() {
    use super::video::Role;
    use crate::api::access::perms::held;
    let (state, path, _addr) = sfu_state("sfu_video_rights").await;
    for name in ["ann", "bo"] {
        account(&state, name).await;
    }
    let (voice, dm) = voice_world(&state).await;
    let bo = crate::db::get_user(&state.db, "bo")
        .await
        .expect("read")
        .expect("bo");
    let may = async |target: SfuTarget| {
        let admitted = super::signal::admit(&state, Some(&bo), target)
            .await
            .expect("admitted");
        (admitted.sends(Role::Camera), admitted.sends(Role::Screen))
    };
    let site = async |video: bool, screen_share: bool| {
        let sets = json!({ "video": video, "screen_share": screen_share });
        crate::api::test_util::site_sets(&state, sets).await;
    };
    let in_voice = || SfuTarget::Voice { channel_id: voice };

    state.hub.voice_join("bo", 7, "hall", voice).await;
    assert_eq!(may(in_voice()).await, (true, true));
    let rule = async |deny: u64| {
        let clear =
            format!("DELETE FROM channel_perms WHERE channel_id = {voice} AND subject = 'u:bo'");
        let store = format!(
            "INSERT INTO channel_perms(channel_id, subject, allow, deny) SELECT {voice}, 'u:bo', 0, {deny} WHERE {deny} <> 0"
        );
        for sql in [clear, store] {
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .execute(&state.db)
                .await
                .expect("rule");
        }
    };
    rule(held::VIDEO).await;
    assert_eq!(
        may(in_voice()).await,
        (false, false),
        "no Video permission in the channel"
    );
    rule(0).await;
    let time_out = async |until: i64| {
        sqlx::query("INSERT INTO member_timeouts(server, username, until, created_at) VALUES('hall', 'bo', $1, 0) ON CONFLICT(server, username) DO UPDATE SET until = excluded.until")
            .bind(until)
            .execute(&state.db)
            .await
            .expect("timeout");
    };
    time_out(crate::db::now() + 600).await;
    assert_eq!(
        may(in_voice()).await,
        (false, false),
        "timed out in the server"
    );
    time_out(0).await;
    assert_eq!(may(in_voice()).await, (true, true));
    site(true, false).await;
    assert_eq!(
        [may(in_voice()).await, may(p2p(1)).await],
        [(true, false); 2]
    );
    site(false, true).await;
    assert_eq!(
        [may(in_voice()).await, may(p2p(1)).await],
        [(false, true); 2]
    );
    site(true, true).await;

    state
        .hub
        .call_start(
            "ann",
            3,
            dm,
            vec!["ann".into(), "bo".into()],
            crate::ws::CallKind::Rtc,
            true,
            1,
            None,
        )
        .await
        .expect("ringing");
    state
        .hub
        .call_accept("bo", 8, dm, None)
        .await
        .expect("answered");
    let in_call = || SfuTarget::Dm { dm_id: dm };
    assert_eq!(may(in_call()).await, (true, true));
    site(true, false).await;
    assert_eq!(may(in_call()).await, (true, false));
    site(false, true).await;
    assert_eq!(may(in_call()).await, (false, true));
    done(state, path).await;
}

#[tokio::test]
async fn bad_layers_frames_keep_the_socket() {
    let (state, path, addr) = sfu_state("sfu_layers").await;
    let ann = account(&state, "ann").await;
    let mut ws = dial(addr, Some(&ann)).await;
    let p2p = json!({ "kind": "p2p", "rid": "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE" });
    assert_eq!(join_frame(&mut ws, p2p).await["type"], "joined");
    let frames = [
        json!({ "type": "layers", "last": "two", "want": 5, "extra": 1 }),
        json!({ "type": "layers", "last": -1, "want": [{ "sid": "a" }, 7, { "q": "h" }] }),
        json!({ "type": "layers", "want": [{ "sid": 1, "q": "best" }] }),
        json!({ "type": "layers", "last": 2, "want": [{ "sid": 1, "q": "l", "more": [] }] }),
        json!({ "type": "layers", "last": 1e3 }),
        json!({ "type": "layers", "rest": 7, "want": [{ "sid": 1, "q": "h", "screen": "yes" }] }),
        json!({ "type": "layers", "rest": "off", "want": [{ "sid": 1, "q": "h", "screen": true }] }),
    ];
    for frame in frames {
        ws.send(T::text(frame.to_string())).await.expect("layers");
    }
    ws.send(T::text(json!({ "type": "leave" }).to_string()))
        .await
        .expect("leave");
    assert_eq!(next_frame(&mut ws).await["type"], "left");
    done(state, path).await;
}

#[tokio::test]
async fn a_newcomer_hears_of_everyone_in_a_large_call() {
    let sfu = Arc::new(Sfu::start(&config()).await.expect("sfu"));
    let there = super::SIGNALS + 2;
    let mut held = Vec::new();
    for n in 0..there {
        let (_rtc, _socket, _pending, offer, _mids) = offerer(AUDIO).await;
        let (out, signals) = mpsc::channel(sfu.signal_room());
        sfu.join(
            Admitted::fixture(&format!("user{n}"), p2p(1)),
            offer,
            false,
            out,
        )
        .await
        .expect("joined");
        held.push(signals);
    }
    let (_rtc, _socket, _pending, offer, _mids) = offerer(AUDIO).await;
    let (out, mut signals) = mpsc::channel(sfu.signal_room());
    sfu.join(Admitted::fixture("last", p2p(1)), offer, false, out)
        .await
        .expect("joined");
    let _ = sfu.counters().await;
    let mut peers = 0;
    while let Ok(signal) = signals.try_recv() {
        match signal {
            Signal::Peer { .. } => peers += 1,
            Signal::Left => panic!("the newcomer was dropped"),
            Signal::Subscriptions(_)
            | Signal::Offer(_)
            | Signal::Answer(_)
            | Signal::Gone { sid: _ }
            | Signal::Error(_) => {}
        }
    }
    assert_eq!(peers, there);
}

#[tokio::test]
async fn a_long_frame_fits_while_calls_may_be_large() {
    use super::signal::frame_max;
    assert_eq!(frame_max(2), 70 * 1024);
    assert_eq!(frame_max(100), 364 * 1024);
    assert_eq!(frame_max(10_000), 4 * 1024 * 1024);
    let (state, path, addr) = sfu_state("sfu_long_frame").await;
    let ann = account(&state, "ann").await;
    let mut ws = dial(addr, Some(&ann)).await;
    let p2p = json!({ "kind": "p2p", "rid": "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE" });
    assert_eq!(join_frame(&mut ws, p2p).await["type"], "joined");
    let long = json!({ "type": "layers", "pad": "x".repeat(300 * 1024) });
    ws.send(T::text(long.to_string()))
        .await
        .expect("a long frame");
    ws.send(T::text(json!({ "type": "leave" }).to_string()))
        .await
        .expect("leave");
    assert_eq!(next_frame(&mut ws).await["type"], "left");
    done(state, path).await;
}

#[tokio::test]
async fn offers_to_a_participant_keep_their_pace() {
    use super::peer::{OFFER_EVERY, OFFER_PER_LINE, OutMedia, OutState, Peer, TrackOut};
    fn answer(signals: &mut mpsc::Receiver<Signal>, client: &mut Rtc, peer: &mut Peer) -> usize {
        let Ok(Signal::Offer(sdp)) = signals.try_recv() else {
            panic!("an offer");
        };
        let offer = SdpOffer::from_sdp_string(&sdp).expect("offer");
        let answer = client.sdp_api().accept_offer(offer).expect("answer");
        peer.answered(&answer.to_sdp_string());
        sdp.matches("m=audio").count()
    }
    let now = Instant::now().into_std();
    let mut client = client_rtc();
    let mut change = client.sdp_api();
    change.add_media(MediaKind::Audio, Direction::SendOnly, None, None, None);
    let (offer, pending) = change.apply().expect("offer");
    let mut rtc = Rtc::builder()
        .set_ice_lite(true)
        .set_crypto_provider(Arc::new(str0m::crypto::from_feature_flags()))
        .clear_codecs()
        .enable_opus(true, false)
        .build(now);
    let first = rtc.sdp_api().accept_offer(offer).expect("answer");
    client
        .sdp_api()
        .accept_answer(pending, first)
        .expect("accepted");
    let (out, mut signals) = mpsc::channel(8);
    let mut peer = Peer::new(
        1,
        Admitted::fixture("ann", p2p(1)),
        rtc,
        out,
        now,
        Arc::new(std::sync::Mutex::new(super::forward::Budget::new(1024.0))),
    );
    let track = |from: Sid| TrackOut {
        from: (from, Mid::from("a")),
        media: OutMedia::Audio,
        permit: None,
        state: OutState::ToOpen,
    };

    peer.tracks_out.push(track(2));
    peer.negotiate(now);
    let lines = answer(&mut signals, &mut client, &mut peer);

    peer.tracks_out.push(track(3));
    peer.negotiate(now + OFFER_EVERY / 2);
    assert!(signals.try_recv().is_err(), "an offer inside the pace");
    peer.poll(&mut Vec::new());
    assert!(peer.next <= now + OFFER_EVERY, "it wakes for what waits");

    peer.tracks_out.push(track(4));
    peer.negotiate(now + OFFER_EVERY);
    let both = answer(&mut signals, &mut client, &mut peer);
    assert_eq!(both, lines + 2, "what waited goes out together");

    peer.negotiate(now + OFFER_EVERY * 4);
    assert!(signals.try_recv().is_err(), "nothing waits");

    // With many tracks, offers are as far apart as the tracks make them.
    let at = now + OFFER_EVERY * 4;
    for from in 5..60 {
        peer.tracks_out.push(track(from));
    }
    peer.negotiate(at);
    answer(&mut signals, &mut client, &mut peer);
    peer.tracks_out.push(track(60));
    let spaced = OFFER_PER_LINE * u32::try_from(peer.tracks_out.len()).expect("tracks");
    peer.negotiate(at + OFFER_EVERY);
    assert!(signals.try_recv().is_err(), "a large call waits longer");
    peer.negotiate(at + spaced);
    answer(&mut signals, &mut client, &mut peer);
}

#[tokio::test]
async fn a_session_that_must_change_its_password_is_refused() {
    let (state, path, addr) = sfu_state("sfu_change_first").await;
    account(&state, "ann").await;
    crate::api::temp_passwords::reset(
        &state.db,
        "ann",
        crate::api::temp_passwords::Issuer::Cli,
        72,
        crate::db::now(),
    )
    .await
    .expect("reset");
    sqlx::query("INSERT INTO tokens(token, username, created_at) VALUES($1, 'ann', $2)")
        .bind(crate::db::secret_key("ann-after"))
        .bind(crate::db::now())
        .execute(&state.db)
        .await
        .expect("token");
    let mut ws = dial(addr, Some("ann-after")).await;
    let frame = next_frame(&mut ws).await;
    assert_eq!(frame["message"], crate::api::CHANGE_FIRST, "{frame}");
    done(state, path).await;
}

#[tokio::test]
async fn disabled_hides_it() {
    let (state, path) = temp_state("sfu_disabled").await;
    let addr = serve(&state).await;
    let res = reqwest::get(format!("http://{addr}/sfu/ws"))
        .await
        .expect("get");
    assert_eq!(res.status(), reqwest::StatusCode::NOT_FOUND);
    let info: Value = serde_json::from_str(
        &reqwest::get(format!("http://{addr}/instance"))
            .await
            .expect("instance")
            .text()
            .await
            .expect("body"),
    )
    .expect("json");
    assert_eq!(info["sfu"], false, "{info}");
    let (on, on_path, on_addr) = sfu_state("sfu_switch_off").await;
    crate::api::test_util::site_sets(&on, json!({ "sfu": false })).await;
    let bo = account(&on, "bo").await;
    let mut ws = dial(on_addr, Some(&bo)).await;
    let p2p = json!({ "kind": "p2p", "rid": "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE" });
    assert!(not_found(&join_frame(&mut ws, p2p).await));
    done(on, on_path).await;
    done(state, path).await;
}

#[test]
fn config_rejects_bad_values() {
    use crate::config::AppConfig;
    let load = |pairs: &[(&str, &str)]| AppConfig::from_map(pairs);
    assert_eq!(load(&[]).expect("default").sfu().expect("off"), None);
    let on = load(&[("SFU_ENABLED", "true"), ("SFU_PUBLIC_IP", "203.0.113.7")])
        .expect("on")
        .sfu()
        .expect("valid")
        .expect("runs");
    assert_eq!(on.public, "203.0.113.7:10000".parse().expect("addr"));
    assert_eq!((on.max_participants, on.max_streams), (100, 2000));
    let relayed = load(&[("SFU_ENABLED", "true"), ("RELAY_PUBLIC_IP", "198.51.100.4")])
        .expect("on")
        .sfu()
        .expect("valid")
        .expect("runs");
    assert_eq!(relayed.public.ip().to_string(), "198.51.100.4");
    let bad: [&[(&str, &str)]; 7] = [
        &[("SFU_ENABLED", "true")],
        &[("SFU_ENABLED", "true"), ("SFU_PUBLIC_IP", "chat.example")],
        &[("SFU_ENABLED", "true"), ("SFU_PUBLIC_IP", "0.0.0.0")],
        &[
            ("SFU_ENABLED", "true"),
            ("SFU_PUBLIC_IP", "203.0.113.7"),
            ("SFU_PORT", "0"),
        ],
        &[
            ("SFU_ENABLED", "true"),
            ("SFU_PUBLIC_IP", "203.0.113.7"),
            ("SFU_MAX_STREAMS", "0"),
        ],
        &[
            ("SFU_ENABLED", "true"),
            ("SFU_PUBLIC_IP", "203.0.113.7"),
            ("SFU_USER_KIB_PER_SEC", "0"),
        ],
        &[
            ("SFU_ENABLED", "true"),
            ("SFU_PUBLIC_IP", "203.0.113.7"),
            ("RELAY_ENABLED", "true"),
            ("RELAY_TURN", "false"),
            ("SFU_PORT", "3478"),
        ],
    ];
    for pairs in bad {
        let err = load(pairs).expect_err("refused").to_string();
        assert!(err.contains("SFU_"), "{pairs:?}: {err}");
    }
    let api_only = load(&[
        ("SFU_ENABLED", "true"),
        ("SFU_PUBLIC_IP", "203.0.113.7"),
        ("RCHAT_ROLES", "api"),
        ("DATABASE_URL", "postgres://rchat@db.example/rchat"),
        ("REDIS_URL", "redis://cache.example"),
    ])
    .expect("api role");
    assert_eq!(api_only.sfu().expect("valid"), None);
}
