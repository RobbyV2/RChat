//! Audio calls use the mesh protocol from the web client. A roster change
//! creates or cancels an independent ICE/DTLS/SRTP task per participant.
//! Only the microphone track is negotiated. No key or SDP enters CLI output.
use super::{
    Client, Exit, Result, Target,
    audio::{Frame, SAMPLES},
    requests,
};
use rchat_client::wire::ClientMsg;
use rchat_p2p_native::{
    peerjs::{Config, MediaPlan},
    rtc::MediaTransport,
};
use rchat_route::rtc::{Credentials, Server};
use rusty_opus::{Application, OpusDecoder, OpusEncoder};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    sync::Arc,
    time::{Duration, Instant},
};
use str0m::{
    Candidate, Event, IceConnectionState, Input, Output,
    change::{SdpAnswer, SdpOffer},
    media::{Direction, MediaKind, MediaTime, Mid},
    net::{Protocol, Receive},
};
use tokio::{
    net::{UdpSocket, lookup_host},
    sync::{mpsc, watch},
    task::JoinHandle,
    time::sleep_until,
};

pub(super) async fn plan(client: &Client, relay_only: bool) -> Result<MediaPlan> {
    let url = client.voice_origin().map_err(requests::failure)?;
    let host = url
        .host_str()
        .ok_or(Exit::Refused)?
        .trim_matches(['[', ']']);
    let port = url.port_or_known_default().ok_or(Exit::Refused)?;
    // Ask the OS which source interface reaches the selected instance. UDP
    // connect here only selects a route. No packet is sent to a probe host.
    let mut interface = None;
    for address in lookup_host((host, port))
        .await
        .map_err(|_| Exit::Unreachable)?
    {
        let any = if address.is_ipv4() {
            IpAddr::V4(Ipv4Addr::UNSPECIFIED)
        } else {
            IpAddr::V6(Ipv6Addr::UNSPECIFIED)
        };
        if let Ok(route) = UdpSocket::bind((any, 0)).await
            && route.connect(address).await.is_ok()
            && let Ok(source) = route.local_addr()
        {
            interface = Some(source.ip());
            break;
        }
    }
    let mut config = Config::direct(url, interface.ok_or(Exit::Unreachable)?);
    config.relay_only = relay_only;
    let ice = client
        .api()
        .instance()
        .send()
        .await
        .map_err(requests::failure)?
        .value
        .ice;
    if !relay_only {
        config
            .servers
            .extend(ice.stun.iter().filter_map(|s| Server::parse(s, None)));
    }
    if ice.turn {
        match client.api().ice().send().await {
            Ok(reply) => {
                for entry in reply.value.ice_servers {
                    let (Some(user), Some(password)) =
                        (entry.username.flatten(), entry.credential.flatten())
                    else {
                        continue;
                    };
                    for url in entry.urls {
                        if let Some(credentials) = Credentials::new(user.clone(), password.clone())
                            && let Some(server) = Server::parse(&url, Some(credentials))
                        {
                            config.servers.push(server);
                        }
                    }
                }
            }
            Err(err) if relay_only => return Err(requests::failure(err)),
            Err(_) => eprintln!("Could not obtain a relay. Trying direct WebRTC."),
        }
    }
    config.media().await.map_err(|_| {
        eprintln!("No usable WebRTC route. Relay-only calls require a working TURN relay.");
        Exit::Disabled
    })
}

#[derive(Clone)]
struct Packet {
    timestamp: u64,
    data: Arc<[u8]>,
}

fn encoder() -> Result<Box<OpusEncoder>> {
    let mut codec =
        Box::new(OpusEncoder::new(48000, 1, Application::Voip).map_err(|_| Exit::Error)?);
    codec.bitrate_bps = 32000;
    Ok(codec)
}

fn encode(codec: &mut OpusEncoder, frame: &Frame) -> Result<Arc<[u8]>> {
    let mut buf = [0u8; 1275];
    let n = codec
        .encode(&frame[..], SAMPLES, &mut buf)
        .map_err(|_| Exit::Error)?;
    Ok(Arc::from(&buf[..n]))
}

// Reorder packets by RTP time. Start playout after 60 ms and cap queued
// audio to avoid unbounded delay. A new talkspurt after silence starts fresh.
#[derive(Default)]
struct Jitter {
    packets: BTreeMap<u64, Arc<[u8]>>,
    start: Option<Instant>,
    next: Option<u64>,
    decoder: Option<Box<OpusDecoder>>,
}

impl Jitter {
    fn push(&mut self, packet: Packet, now: Instant) {
        if packet.data.is_empty()
            || packet.data.len() > 1275
            || self.next.is_some_and(|n| packet.timestamp < n)
        {
            return;
        }
        if self.packets.len() >= 8 || self.next.is_some_and(|n| packet.timestamp - n > 48000) {
            *self = Self::default();
        }
        self.start.get_or_insert(now);
        self.packets.insert(packet.timestamp, packet.data);
    }

    fn mix(&mut self, frame: &mut Frame, now: Instant) -> Result<()> {
        if self
            .start
            .is_none_or(|start| now.duration_since(start) < Duration::from_millis(60))
        {
            return Ok(());
        }
        if self.packets.is_empty() {
            self.start = None;
            self.next = None;
            return Ok(());
        }
        let timestamp = self
            .next
            .unwrap_or_else(|| *self.packets.first_key_value().unwrap().0);
        let payload = self.packets.remove(&timestamp);
        self.next = timestamp.checked_add(SAMPLES as u64);
        if let Some(next) = self.next {
            self.packets.retain(|t, _| *t >= next);
        }
        if self.decoder.is_none() {
            self.decoder = Some(Box::new(
                OpusDecoder::new(48000, 1).map_err(|_| Exit::Error)?,
            ));
        }
        let mut pcm = [0.; SAMPLES];
        // An empty packet asks Opus for packet loss concealment.
        if let Ok(count) = self.decoder.as_mut().unwrap().decode(
            payload.as_deref().unwrap_or_default(),
            SAMPLES,
            &mut pcm,
        ) {
            for (dest, sample) in frame.iter_mut().zip(pcm.iter().take(count)) {
                if sample.is_finite() {
                    *dest += sample;
                }
            }
        }
        Ok(())
    }
}

enum OutputEvent {
    Signal(Value),
    Audio(Packet),
    Connected,
}

struct Peer {
    task: JoinHandle<()>,
    signal: mpsc::Sender<Value>,
    audio: watch::Sender<Option<Packet>>,
    out: mpsc::Receiver<OutputEvent>,
    remote: Option<String>,
    jitter: Jitter,
    connected: bool,
}

impl Drop for Peer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Peer {
    fn new(plan: Arc<MediaPlan>, offer: bool) -> Self {
        let (signal, signals) = mpsc::channel(48);
        let (audio, input) = watch::channel(None);
        let (tx, out) = mpsc::channel(32);
        let task = tokio::spawn(async move {
            let _ = drive(&plan, offer, signals, input, tx).await;
        });
        Self {
            task,
            signal,
            audio,
            out,
            remote: None,
            jitter: Jitter::default(),
            connected: false,
        }
    }
}

pub(super) struct Mesh {
    plan: Arc<MediaPlan>,
    me: String,
    sid: String,
    peers: HashMap<String, Peer>,
    encoder: Option<Box<OpusEncoder>>,
    timestamp: u64,
}

impl Mesh {
    pub fn new(plan: MediaPlan, me: &str) -> Result<Self> {
        let id = u128::from_le_bytes(rchat_crypto::random::array().map_err(|_| Exit::Error)?);
        Ok(Self {
            plan: Arc::new(plan),
            me: me.to_string(),
            sid: format!("{id:032x}"),
            peers: HashMap::new(),
            encoder: None,
            timestamp: 0,
        })
    }

    pub fn roster(&mut self, users: &[String]) -> Result<()> {
        if users.len() > 128 {
            eprintln!("This room is too large for a direct audio call.\r");
            return Err(Exit::Limit);
        }
        self.peers.retain(|name, _| users.contains(name));
        for user in users {
            if user != &self.me && !self.peers.contains_key(user) {
                self.peers.insert(
                    user.clone(),
                    Peer::new(
                        self.plan.clone(),
                        self.me.encode_utf16().gt(user.encode_utf16()),
                    ),
                );
            }
        }
        Ok(())
    }

    pub fn connected(&self) -> bool {
        self.peers.values().any(|peer| peer.connected)
    }

    pub fn signal(&mut self, from: &str, payload: &Value) -> Result<()> {
        let Some(peer) = self.peers.get_mut(from) else {
            return Ok(());
        };
        if payload.get("rsid").is_some_and(|s| s != &self.sid) {
            return Ok(());
        }
        if let Some(sid) = payload.get("sid") {
            let Some(sid) = sid.as_str().filter(|s| {
                !s.is_empty() && s.len() <= 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
            }) else {
                return Ok(());
            };
            if peer.remote.as_deref().is_some_and(|old| old != sid) {
                *peer = Peer::new(
                    self.plan.clone(),
                    self.me.encode_utf16().gt(from.encode_utf16()),
                );
            }
            peer.remote = Some(sid.into());
        }
        // A browser may announce optional frame transforms (fk). Do not
        // acknowledge, store or retransmit its key. The existing peer falls
        // back to the browser's no-transform path for ordinary calls only.
        let mut data = json!({});
        if let Some(desc) = payload.get("description")
            && desc["sdp"].as_str().is_some_and(|s| s.len() <= 100_000)
            && matches!(desc["type"].as_str(), Some("offer" | "answer"))
        {
            data["description"] = json!({"type":desc["type"],"sdp":desc["sdp"]});
        } else if let Some(line) = payload["candidate"]["candidate"]
            .as_str()
            .filter(|s| s.len() <= 2048)
        {
            data["candidate"] = line.into();
        } else {
            return Ok(());
        }
        peer.signal.try_send(data).map_err(|_| Exit::Unreachable)
    }

    pub fn tick(
        &mut self,
        target: &Target,
        input: Option<Frame>,
        mic: bool,
        announce: bool,
        hear: impl Fn(&str) -> bool,
    ) -> Result<(Vec<ClientMsg>, Frame)> {
        let (channel_id, dm_id) = target.ids();
        self.mix(
            input,
            mic,
            announce,
            hear,
            dm_id.is_some(),
            |user, payload| ClientMsg::RtcSignal {
                to: user.to_owned(),
                channel_id,
                dm_id,
                payload,
            },
        )
    }

    /// No hosted envelope or fallback. The caller sends these payloads only
    /// on the authenticated DM pipe, and only to its one bound contact.
    pub fn direct_tick(
        &mut self,
        peer: &str,
        input: Option<Frame>,
        mic: bool,
        announce: bool,
        hear: bool,
    ) -> Result<(Vec<Value>, Frame)> {
        if self.peers.len() != 1 || !self.peers.contains_key(peer) {
            return Err(Exit::Refused);
        }
        self.mix(input, mic, announce, |_| hear, true, |_, payload| payload)
    }

    fn mix<T>(
        &mut self,
        input: Option<Frame>,
        mic: bool,
        announce: bool,
        hear: impl Fn(&str) -> bool,
        direct: bool,
        envelope: impl Fn(&str, Value) -> T,
    ) -> Result<(Vec<T>, Frame)> {
        let now = Instant::now();
        self.timestamp += SAMPLES as u64;
        let mut output = Box::new([0.; SAMPLES]);
        let mut frames = vec![];
        let mut failed = false;
        let packet = if !mic {
            self.encoder = None;
            None
        } else if let Some(frame) = input {
            if self.encoder.is_none() {
                self.encoder = Some(encoder()?);
            }
            Some(Packet {
                timestamp: self.timestamp,
                data: encode(self.encoder.as_mut().unwrap(), &frame)?,
            })
        } else {
            None
        };
        for (user, peer) in &mut self.peers {
            let audible = hear(user);
            if !audible {
                peer.jitter = Jitter::default();
            }
            let mut announce = announce;
            let mut send = |mut payload: Value| {
                payload["sid"] = self.sid.clone().into();
                if let Some(sid) = &peer.remote {
                    payload["rsid"] = sid.clone().into();
                }
                payload["muted"] = (!mic).into();
                frames.push(envelope(user, payload));
            };
            for _ in 0..32 {
                match peer.out.try_recv() {
                    Ok(OutputEvent::Connected) => peer.connected = true,
                    Ok(OutputEvent::Signal(payload)) => {
                        send(payload);
                        announce = false;
                    }
                    Ok(OutputEvent::Audio(p)) if audible => peer.jitter.push(p, now),
                    Ok(OutputEvent::Audio(_)) => (),
                    Err(mpsc::error::TryRecvError::Empty) => break,
                    Err(mpsc::error::TryRecvError::Disconnected) => {
                        failed = true;
                        break;
                    }
                }
            }
            if announce && peer.connected {
                send(json!({}));
            }
            if peer.connected && (packet.is_some() || !mic) {
                peer.audio.send_replace(packet.clone());
            }
            peer.jitter.mix(&mut output, now)?;
        }
        if failed {
            eprintln!("A WebRTC audio link closed or timed out.\r");
            self.peers.retain(|_, p| !p.task.is_finished());
            if direct || self.peers.is_empty() {
                return Err(Exit::Unreachable);
            }
        }
        for sample in output.iter_mut() {
            *sample = sample.clamp(-1.0, 1.0);
        }
        Ok((frames, output))
    }
}

fn candidate(link: &mut MediaTransport, line: &str) {
    if let Ok(candidate) = Candidate::from_sdp_string(line)
        && candidate.proto() == Protocol::Udp
        && !candidate.addr().ip().is_multicast()
        && !candidate.addr().ip().is_unspecified()
    {
        link.rtc.add_remote_candidate(candidate);
    }
}

async fn drive(
    plan: &MediaPlan,
    offer: bool,
    mut signals: mpsc::Receiver<Value>,
    mut audio: watch::Receiver<Option<Packet>>,
    out: mpsc::Sender<OutputEvent>,
) -> Result<()> {
    let mut link = plan.open().await.map_err(|_| Exit::Unreachable)?;
    let mut track: Option<Mid> = None;
    let mut pending = None;
    let mut connected = false;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    let description = |kind: &str, sdp: String| {
        out.try_send(OutputEvent::Signal(
            json!({"description":{"type":kind,"sdp":plan.local_description(&sdp)}}),
        ))
        .map_err(|_| Exit::Busy)
    };
    if offer {
        let mut change = link.rtc.sdp_api();
        track = Some(change.add_media(MediaKind::Audio, Direction::SendRecv, None, None, None));
        let (sdp, next) = change.apply().ok_or(Exit::Error)?;
        pending = Some(next);
        description("offer", sdp.to_sdp_string())?;
    }
    let mut buf = [0; 4096];
    let mut lookups = tokio::task::JoinSet::<Vec<String>>::new();
    loop {
        let wake = match link.rtc.poll_output().map_err(|_| Exit::Unreachable)? {
            Output::Transmit(packet) => {
                link.send(&packet).await.map_err(|_| Exit::Unreachable)?;
                continue;
            }
            Output::Event(event) => {
                match event {
                    Event::Connected => {
                        connected = true;
                        out.try_send(OutputEvent::Connected)
                            .map_err(|_| Exit::Busy)?;
                    }
                    Event::MediaAdded(m) if m.kind == MediaKind::Audio => {
                        track.get_or_insert(m.mid);
                    }
                    Event::MediaData(m) if Some(m.mid) == track && m.time.denom() == 48000 => {
                        let _ = out.try_send(OutputEvent::Audio(Packet {
                            timestamp: m.time.numer(),
                            data: m.data,
                        }));
                    }
                    Event::Closed
                    | Event::IceConnectionStateChange(IceConnectionState::Disconnected) => {
                        return Err(Exit::Unreachable);
                    }
                    _ => (),
                }
                continue;
            }
            Output::Timeout(t) => t,
        };
        tokio::select! {
            _ = sleep_until(deadline), if !connected => return Err(Exit::Unreachable),
            _ = sleep_until(wake.into()) => link.rtc.handle_input(Input::Timeout(Instant::now())).map_err(|_| Exit::Unreachable)?,
            packet = link.receive(&mut buf) => {
                let (n, src, dst) = packet.map_err(|_| Exit::Unreachable)?;
                if let Ok(receive) = Receive::new(Protocol::Udp, src,dst,&buf[..n]) {
                    link.rtc.handle_input(Input::Receive(Instant::now(),receive)).map_err(|_| Exit::Unreachable)?;
                }
            }
            changed = audio.changed() => {
                changed.map_err(|_|Exit::Unreachable)?;
                let packet = audio.borrow_and_update().clone();
                if let Some(packet) = packet && connected && let Some(mid) = track && let Some(writer) = link.rtc.writer(mid) {
                    let pt = writer.payload_params().next().map(|p| p.pt());
                    if let Some(pt) = pt {
                        writer.write(pt, Instant::now(), MediaTime::from_millis(packet.timestamp/48), packet.data).map_err(|_|Exit::Unreachable)?;
                    }
                }
            }
            Some(Ok(hosts)) = lookups.join_next(), if !lookups.is_empty() => {
                for line in hosts { candidate(&mut link, &line); }
            }
            msg = signals.recv() => {
                let msg = msg.ok_or(Exit::Unreachable)?;
                let remote = if let Some(line) = msg["candidate"].as_str() {
                    candidate(&mut link, line);
                    line
                } else {
                    let desc = &msg["description"];
                    let sdp = desc["sdp"].as_str().ok_or(Exit::Refused)?;
                    if desc["type"] == "offer" {
                        if pending.is_some() { continue; }
                        let offer = SdpOffer::from_sdp_string(sdp).map_err(|_|Exit::Refused)?;
                        let answer = link.rtc.sdp_api().accept_offer(offer).map_err(|_| Exit::Refused)?;
                        description("answer", answer.to_sdp_string())?;
                    } else if let Some(next) = pending.take() {
                        let answer = SdpAnswer::from_sdp_string(sdp).map_err(|_|Exit::Refused)?;
                        link.rtc.sdp_api().accept_answer(next,answer).map_err(|_| Exit::Refused)?;
                    }
                    sdp
                };
                if remote.contains(".local") && link.direct_ipv4() && lookups.len() < 8 {
                    let owned = remote.to_owned();
                    lookups.spawn(async move { MediaTransport::hosts(&owned).await });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone() -> Frame {
        Box::new(std::array::from_fn(|i| {
            (std::f32::consts::TAU * i as f32 / 48.).sin() * 0.5
        }))
    }

    #[test]
    fn opus_mono_round_trip_reorders_and_waits_sixty_milliseconds() {
        let now = Instant::now();
        let mut codec = encoder().unwrap();
        let mut jitter = Jitter::default();
        let first = encode(&mut codec, &tone()).unwrap();
        let second = encode(&mut codec, &tone()).unwrap();
        jitter.push(
            Packet {
                timestamp: 960,
                data: second,
            },
            now,
        );
        jitter.push(
            Packet {
                timestamp: 0,
                data: first,
            },
            now,
        );
        let mut out = Box::new([0.; SAMPLES]);
        jitter
            .mix(&mut out, now + Duration::from_millis(59))
            .unwrap();
        assert!(out.iter().all(|x| *x == 0.));
        jitter
            .mix(&mut out, now + Duration::from_millis(60))
            .unwrap();
        assert_eq!(jitter.next, Some(960));
        assert!(out.iter().any(|x| x.abs() > 0.01));
    }

    #[tokio::test]
    async fn peer_call_audio_uses_only_the_bound_contacts_rtc_payloads() {
        use rchat_p2p_native::core::proto::{bytes::b64u, signal};
        let plan = || {
            Config::direct(
                "https://chat.example".parse().unwrap(),
                Ipv4Addr::LOCALHOST.into(),
            )
            .media()
        };
        let (a, b) = (b64u(&[1; 32]), b64u(&[2; 32]));
        let mut listener = Mesh::new(plan().await.unwrap(), &a).unwrap();
        let mut speaker = Mesh::new(plan().await.unwrap(), &b).unwrap();
        listener.roster(std::slice::from_ref(&b)).unwrap();
        speaker.roster(std::slice::from_ref(&a)).unwrap();
        assert!(matches!(
            speaker.direct_tick("different", None, false, false, true),
            Err(Exit::Refused)
        ));
        tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                let (signals, heard) = listener.direct_tick(&b, None, false, false, true).unwrap();
                for payload in signals {
                    assert!(payload.get("dm_id").is_none() && payload.get("to").is_none());
                    speaker
                        .signal(&a, &signal::payload(&payload).unwrap())
                        .unwrap();
                }
                let ready = speaker.connected();
                let (signals, silent) = speaker
                    .direct_tick(&a, ready.then(tone), ready, false, true)
                    .unwrap();
                for payload in signals {
                    listener
                        .signal(&b, &signal::payload(&payload).unwrap())
                        .unwrap();
                }
                assert!(silent.iter().all(|x| *x == 0.));
                if heard.iter().any(|x| x.abs() > 0.01) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert!(listener.connected() && speaker.connected());
    }

    #[tokio::test]
    async fn two_direct_participants_exchange_a_microphone_track_over_loopback() {
        let config = || {
            Config::direct(
                "https://chat.example".parse().unwrap(),
                Ipv4Addr::LOCALHOST.into(),
            )
        };
        let mut a = Mesh::new(config().media().await.unwrap(), "alice").unwrap();
        let mut b = Mesh::new(config().media().await.unwrap(), "bob").unwrap();
        let users = vec!["alice".into(), "bob".into()];
        a.roster(&users).unwrap();
        b.roster(&users).unwrap();
        assert!(!a.connected() && !b.connected());
        let room = Target::Channel {
            can_speak: true,
            server: "club".into(),
            id: 5,
            name: "Lounge".into(),
        };
        tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                let (frames, heard) = a.tick(&room, None, false, false, |_| true).unwrap();
                for frame in frames {
                    let ClientMsg::RtcSignal { payload, .. } = frame else {
                        panic!()
                    };
                    b.signal("alice", &payload).unwrap();
                }
                let ready = b.connected();
                let (frames, silent) = b
                    .tick(&room, ready.then(tone), ready, false, |_| true)
                    .unwrap();
                for frame in frames {
                    let ClientMsg::RtcSignal { payload, .. } = frame else {
                        panic!()
                    };
                    a.signal("bob", &payload).unwrap();
                }
                assert!(silent.iter().all(|x| *x == 0.));
                if heard.iter().any(|x| x.abs() > 0.01) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert!(a.connected() && b.connected());
        a.roster(&[]).unwrap();
        assert!(a.peers.is_empty() && !a.connected());
    }
}

// RCHAT_VOICE_CHROMIUM=/path/to/chrome cargo test -p rchat-cli-core
// --bin rchat-cli chromium_sends_a_tone -- --ignored
#[cfg(test)]
#[tokio::test]
#[ignore = "requires node, playwright-core and a Chromium executable"]
async fn chromium_sends_a_tone() {
    use std::io::{BufRead, BufReader, Write};
    use std::process::{Command, Stdio};
    for native_offers in [true, false] {
        let config = Config::direct(
            "https://chat.example".parse().unwrap(),
            Ipv4Addr::LOCALHOST.into(),
        );
        let me = if native_offers { "zoe" } else { "alice" };
        let mut mesh = Mesh::new(config.media().await.unwrap(), me).unwrap();
        let room = Target::Dm {
            id: 4,
            peer: "bob".into(),
        };
        mesh.roster(&[me.into(), "bob".into()]).unwrap();

        let mut node = Command::new("node");
        node.arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/bin/rchat-cli/voice/browser.mjs"
        ))
        .arg(if native_offers { "native" } else { "browser" })
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
        for key in [
            "PATH",
            "HOME",
            "TMPDIR",
            "RCHAT_VOICE_CHROMIUM",
            "PLAYWRIGHT_BROWSERS_PATH",
        ] {
            if let Some(v) = std::env::var_os(key) {
                node.env(key, v);
            }
        }
        let mut child = node.spawn().unwrap();
        let mut input = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let mut remote = tokio::task::spawn_blocking(move || {
            let mut line = String::new();
            BufReader::new(stdout).read_line(&mut line).unwrap();
            serde_json::from_str::<Value>(&line).expect("Chromium SDP")
        });
        let mut received = false;
        let mut tone_frames = 0;
        let result = tokio::time::timeout(Duration::from_secs(12), async {
            loop {
                tokio::select! {
                    reply = &mut remote, if !received => {
                        let description = reply.unwrap();
                        mesh.signal("bob",&json!({"description":description})).unwrap();
                        received = true;
                    }
                    _ = tokio::time::sleep(Duration::from_millis(20)) => {
                        let (frames, audio) = mesh.tick(&room,None,false,false,|_|true).unwrap();
                        for frame in frames {
                            let ClientMsg::RtcSignal {payload,..} = frame else {panic!()};
                            if let Some(description) = payload.get("description") {
                                writeln!(input,"{description}").unwrap();
                            }
                        }
                        // Project each decoded 20 ms frame onto the known
                        // 1 kHz tone and its quadrature, independent of phase.
                        let (mut a,mut b) = (0.,0.);
                        for (i,sample) in audio.iter().enumerate() {
                            let (sin,cos) = (std::f32::consts::TAU * i as f32 / 48.).sin_cos();
                            a += sample*sin;
                            b += sample*cos;
                        }
                        if a.hypot(b) / SAMPLES as f32 > 0.02 {
                            tone_frames += 1;
                            if tone_frames >= 5 {break;}
                        }
                    }
                }
            }
        })
        .await;
        drop(input);
        let status = child.wait().unwrap();
        assert!(status.success());
        result.expect("five decoded Chromium tone frames");
    }
}
