use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use str0m::change::SdpOffer;
use str0m::crypto::CryptoProvider;
use str0m::crypto::dtls::DtlsCert;
use str0m::media::{MediaData, MediaKind, Mid};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, IceConnectionState, Input, Rtc};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;

use super::forward::{Budget, Speakers};
use super::peer::{Peer, Polled, TrackOut};
use super::signal::Admitted;
use super::{Counters, Refusal, SfuConfig, SfuTarget, Sid, Signal};

/// A participant that hasn't connected by then is dropped.
const CONNECT_WITHIN: Duration = Duration::from_secs(30);
/// Calls one account may be in through the media server at once.
pub(super) const USER_SESSIONS: usize = 4;

#[derive(Default)]
struct Room {
    peers: Vec<Sid>,
    speakers: Speakers,
}

/// Every call of the media server, owned by its one task.
pub(super) struct Core {
    config: SfuConfig,
    public: SocketAddr,
    socket: Arc<UdpSocket>,
    cert: DtlsCert,
    crypto: Arc<CryptoProvider>,
    peers: HashMap<Sid, Peer>,
    rooms: HashMap<SfuTarget, Room>,
    by_addr: HashMap<SocketAddr, Sid>,
    budget: Budget,
    streams: usize,
    next_sid: Sid,
    dirty: Vec<Sid>,
    marked: HashSet<Sid>,
    polled: Vec<Polled>,
    pub counters: Counters,
}

impl Core {
    pub fn new(
        config: SfuConfig,
        public: SocketAddr,
        socket: Arc<UdpSocket>,
        crypto: Arc<CryptoProvider>,
        cert: DtlsCert,
    ) -> Core {
        Core {
            budget: Budget::new(config.user_bytes_per_sec),
            config,
            public,
            socket,
            cert,
            crypto,
            peers: HashMap::new(),
            rooms: HashMap::new(),
            by_addr: HashMap::new(),
            streams: 0,
            next_sid: 1,
            dirty: Vec::new(),
            marked: HashSet::new(),
            polled: Vec::new(),
            counters: Counters::default(),
        }
    }

    fn mark(&mut self, sid: Sid) {
        if self.marked.insert(sid) {
            self.dirty.push(sid);
        }
    }

    /// When the next peer needs time.
    pub fn next_wake(&self, now: Instant) -> Instant {
        self.peers
            .values()
            .map(|p| p.next)
            .min()
            .unwrap_or(now + Duration::from_secs(1))
            .min(now + Duration::from_secs(1))
    }

    /// Adds a participant from its offer, and answers it.
    pub fn join(
        &mut self,
        admitted: Admitted,
        offer: &str,
        out: mpsc::Sender<Signal>,
        now: Instant,
    ) -> Result<(Sid, String), Refusal> {
        let offer = SdpOffer::from_sdp_string(offer).map_err(|_| Refusal::BadOffer)?;
        let same: Vec<Sid> = self
            .peers
            .values()
            .filter(|p| {
                p.admitted.user() == admitted.user() && p.admitted.target() == admitted.target()
            })
            .map(|p| p.sid)
            .collect();
        for sid in same {
            self.remove(sid, true);
        }
        let sessions = self
            .peers
            .values()
            .filter(|p| p.admitted.user() == admitted.user())
            .count();
        if sessions >= USER_SESSIONS {
            return Err(Refusal::TooMany);
        }
        let room_size = self
            .rooms
            .get(admitted.target())
            .map_or(0, |r| r.peers.len());
        if room_size >= self.config.max_participants {
            return Err(Refusal::CallFull);
        }
        let mut rtc = Rtc::builder()
            .set_ice_lite(true)
            .set_crypto_provider(Arc::clone(&self.crypto))
            .set_dtls_cert(self.cert.clone())
            .clear_codecs()
            .enable_opus(true, false)
            .build(now);
        let candidate = Candidate::host(self.public, "udp").map_err(|_| Refusal::BadOffer)?;
        rtc.add_local_candidate(candidate);
        let answer = rtc
            .sdp_api()
            .accept_offer(offer)
            .map_err(|_| Refusal::BadOffer)?;
        let sid = self.next_sid;
        self.next_sid += 1;
        let target = admitted.target().clone();
        let mut peer = Peer::new(sid, admitted, rtc, out, now);
        let room = self.rooms.entry(target).or_default();
        for other in &room.peers {
            let Some(o) = self.peers.get_mut(other) else {
                continue;
            };
            peer.tell(Signal::Peer {
                sid: o.sid,
                user: o.admitted.shown().map(str::to_string),
            });
            o.tell(Signal::Peer {
                sid,
                user: peer.admitted.shown().map(str::to_string),
            });
        }
        let existing: Vec<(Sid, Mid, MediaKind)> = room
            .peers
            .iter()
            .filter_map(|s| self.peers.get(s))
            .flat_map(|o| o.tracks_in.iter().map(|(mid, kind)| (o.sid, *mid, *kind)))
            .collect();
        room.peers.push(sid);
        self.peers.insert(sid, peer);
        for (from, mid, kind) in existing {
            self.subscribe(sid, (from, mid), kind);
        }
        self.mark(sid);
        Ok((sid, answer.to_sdp_string()))
    }

    fn subscribe(&mut self, sid: Sid, from: (Sid, Mid), kind: MediaKind) {
        let full = self.streams >= self.config.max_streams;
        let Some(peer) = self.peers.get_mut(&sid) else {
            return;
        };
        if full {
            self.counters.refused_streams += 1;
            peer.tell(Signal::Error(Refusal::Full));
            return;
        }
        self.streams += 1;
        peer.tracks_out.push(TrackOut {
            from,
            kind,
            state: super::peer::OutState::ToOpen,
        });
        self.mark(sid);
    }

    pub fn answered(&mut self, sid: Sid, sdp: &str) {
        if let Some(peer) = self.peers.get_mut(&sid) {
            peer.answered(sdp);
            self.mark(sid);
        }
    }

    pub fn offered(&mut self, sid: Sid, sdp: &str) {
        if let Some(peer) = self.peers.get_mut(&sid) {
            match peer.offered(sdp) {
                Some(answer) => peer.tell(Signal::Answer(answer)),
                None => peer.dead = true,
            }
            self.mark(sid);
        }
    }

    /// Removes a participant, telling the others. `told` sends it `left`.
    pub fn remove(&mut self, sid: Sid, told: bool) {
        let Some(mut peer) = self.peers.remove(&sid) else {
            return;
        };
        self.marked.remove(&sid);
        self.streams -= peer.streams();
        self.by_addr.retain(|_, s| *s != sid);
        if told {
            peer.tell(Signal::Left);
        }
        let target = peer.admitted.target().clone();
        if let Some(room) = self.rooms.get_mut(&target) {
            room.peers.retain(|s| *s != sid);
            room.speakers.forget(sid);
            let others = room.peers.clone();
            if others.is_empty() {
                self.rooms.remove(&target);
            }
            for other in others {
                if let Some(o) = self.peers.get_mut(&other) {
                    self.streams -= o.unsubscribe(sid);
                    o.tell(Signal::Gone { sid });
                    self.mark(other);
                }
            }
        }
        let user = peer.admitted.user();
        if !self.peers.values().any(|p| p.admitted.user() == user) {
            self.budget.forget(user);
        }
    }

    /// Takes a datagram from `source`.
    pub fn datagram(&mut self, data: &[u8], source: SocketAddr, now: Instant) {
        let Ok(receive) = Receive::new(Protocol::Udp, source, self.public, data) else {
            return;
        };
        let input = Input::Receive(now, receive);
        let known = self
            .by_addr
            .get(&source)
            .copied()
            .filter(|sid| self.peers.get(sid).is_some_and(|p| p.rtc.accepts(&input)));
        let Some(sid) = known.or_else(|| {
            self.peers
                .values()
                .find(|p| p.rtc.accepts(&input))
                .map(|p| p.sid)
        }) else {
            return;
        };
        if known.is_none() {
            if self.by_addr.len() > 4 * self.peers.len() + 64 {
                self.by_addr.clear();
            }
            self.by_addr.insert(source, sid);
        }
        if let Some(peer) = self.peers.get_mut(&sid) {
            if peer.rtc.handle_input(input).is_err() {
                peer.dead = true;
            }
            self.mark(sid);
        }
    }

    /// Gives every peer whose time came its timeout.
    pub fn timeouts(&mut self, now: Instant) {
        let due: Vec<Sid> = self
            .peers
            .values()
            .filter(|p| p.next <= now || (!p.connected && now >= p.joined + CONNECT_WITHIN))
            .map(|p| p.sid)
            .collect();
        for sid in due {
            if let Some(peer) = self.peers.get_mut(&sid) {
                let late = !peer.connected && now >= peer.joined + CONNECT_WITHIN;
                if late || peer.rtc.handle_input(Input::Timeout(now)).is_err() {
                    peer.dead = true;
                }
            }
            self.mark(sid);
        }
    }

    /// Polls every marked peer until nothing is left to do, then drops the dead.
    pub fn settle(&mut self) {
        while let Some(sid) = self.dirty.pop() {
            self.marked.remove(&sid);
            self.drive(sid);
        }
        let dead: Vec<Sid> = self
            .peers
            .values()
            .filter(|p| p.dead)
            .map(|p| p.sid)
            .collect();
        for sid in dead {
            self.remove(sid, true);
        }
        if !self.dirty.is_empty() {
            self.settle();
        }
    }

    fn drive(&mut self, sid: Sid) {
        let mut polled = std::mem::take(&mut self.polled);
        {
            let Some(peer) = self.peers.get_mut(&sid) else {
                return;
            };
            peer.negotiate();
            peer.poll(&mut polled);
        }
        for p in polled.drain(..) {
            match p {
                Polled::Transmit(t) => {
                    if self.socket.try_send_to(&t.contents, t.destination).is_err() {
                        self.counters.send_errors += 1;
                    }
                }
                Polled::Event(e) => self.event(sid, *e),
            }
        }
        self.polled = polled;
    }

    fn event(&mut self, sid: Sid, event: Event) {
        match event {
            Event::IceConnectionStateChange(state) => {
                if let Some(peer) = self.peers.get_mut(&sid) {
                    match state {
                        IceConnectionState::Connected | IceConnectionState::Completed => {
                            peer.connected = true;
                        }
                        IceConnectionState::Disconnected => peer.dead = true,
                        IceConnectionState::New | IceConnectionState::Checking => {}
                    }
                }
            }
            Event::MediaAdded(added) => {
                if added.kind != MediaKind::Audio || !added.direction.is_receiving() {
                    return;
                }
                let Some(peer) = self.peers.get_mut(&sid) else {
                    return;
                };
                peer.tracks_in.push((added.mid, added.kind));
                let target = peer.admitted.target().clone();
                let others: Vec<Sid> = self
                    .rooms
                    .get(&target)
                    .map(|r| r.peers.iter().copied().filter(|s| *s != sid).collect())
                    .unwrap_or_default();
                for other in others {
                    self.subscribe(other, (sid, added.mid), added.kind);
                }
            }
            Event::MediaData(data) => self.forward(sid, data),
            _ => {}
        }
    }

    fn forward(&mut self, sid: Sid, data: MediaData) {
        let Some(peer) = self.peers.get(&sid) else {
            return;
        };
        let now = data.network_time;
        if !self.budget.take(peer.admitted.user(), data.data.len(), now) {
            self.counters.dropped += 1;
            return;
        }
        let Some(room) = self.rooms.get_mut(peer.admitted.target()) else {
            return;
        };
        let from = (sid, data.mid);
        if !room.speakers.hear(from, data.ext_vals.audio_level, now) {
            self.counters.quiet += 1;
            return;
        }
        let to: Vec<Sid> = room.peers.iter().copied().filter(|s| *s != sid).collect();
        for other in to {
            let Some(o) = self.peers.get_mut(&other) else {
                continue;
            };
            let Some(mid) = o.out_mid(from) else {
                continue;
            };
            let Some(writer) = o.rtc.writer(mid) else {
                continue;
            };
            let Some(pt) = writer.match_params(data.params) else {
                continue;
            };
            let writer = match (data.ext_vals.audio_level, data.ext_vals.voice_activity) {
                (Some(level), activity) => writer.audio_level(level, activity.unwrap_or(false)),
                (None, _) => writer,
            };
            match writer.write(pt, data.network_time, data.time, Arc::clone(&data.data)) {
                Ok(()) => self.counters.forwarded += 1,
                Err(_) => o.dead = true,
            }
            self.mark(other);
        }
    }
}
