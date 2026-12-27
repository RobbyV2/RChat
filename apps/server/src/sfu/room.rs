use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use str0m::bwe::{Bitrate, BweKind};
use str0m::change::SdpOffer;
use str0m::crypto::CryptoProvider;
use str0m::crypto::dtls::DtlsCert;
use str0m::media::{KeyframeRequestKind, MediaData, MediaKind, MediaTime, Mid, Rid};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, IceConnectionState, Input, Rtc};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;

use super::forward::Speakers;
use super::peer::{InMedia, OutMedia, Peer, Polled, TrackIn, TrackOut};
use super::signal::Admitted;
use super::video::{self, Enc, Layers, Recency, Role};
use super::workers::{Shared, Worker};
use super::{Counters, Refusal, SfuConfig, SfuTarget, Sid, Signal};

/// A participant that hasn't connected by then is dropped.
const CONNECT_WITHIN: Duration = Duration::from_secs(30);
/// Calls one account may be in through the media server at once.
pub(super) const USER_SESSIONS: usize = 4;
/// The bandwidth estimate toward a participant starts here.
const FIRST_ESTIMATE_KBPS: u64 = 300;

struct Room {
    _worker: Arc<usize>,
    /// In join order.
    peers: Vec<Sid>,
    speakers: Speakers,
    recency: Recency,
    video_listeners: HashMap<(Sid, Mid), Vec<Sid>>,
}

/// The calls assigned to one media worker.
pub(super) struct Core {
    config: SfuConfig,
    public: SocketAddr,
    socket: Arc<UdpSocket>,
    cert: DtlsCert,
    crypto: Arc<CryptoProvider>,
    peers: HashMap<Sid, Peer>,
    rooms: HashMap<SfuTarget, Room>,
    shared: Arc<Shared>,
    stride: Sid,
    next_sid: Sid,
    wakes: BTreeSet<(Instant, Sid)>,
    dirty: VecDeque<Sid>,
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
        shared: Arc<Shared>,
        worker: Worker,
    ) -> Core {
        Core {
            shared,
            config,
            public,
            socket,
            cert,
            crypto,
            peers: HashMap::new(),
            rooms: HashMap::new(),
            stride: worker.count as Sid,
            next_sid: (worker.index + worker.count) as Sid,
            wakes: BTreeSet::new(),
            dirty: VecDeque::new(),
            marked: HashSet::new(),
            polled: Vec::new(),
            counters: Counters::default(),
        }
    }

    fn mark(&mut self, sid: Sid) {
        if self.marked.insert(sid) {
            self.dirty.push_back(sid);
        }
    }

    /// When the next peer needs time.
    pub fn next_wake(&self, now: Instant) -> Instant {
        self.wakes
            .first()
            .map_or(now + Duration::from_secs(1), |(at, _)| *at)
    }

    /// Adds a participant from its offer, and answers it.
    pub fn join(
        &mut self,
        worker: Arc<usize>,
        admitted: Admitted,
        offer: &str,
        receiver_offers: bool,
        out: mpsc::Sender<Signal>,
        now: Instant,
    ) -> Result<(Sid, String), Refusal> {
        if !admitted.current_seat() {
            return Err(Refusal::NotFound);
        }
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
            .enable_vp8(true)
            .enable_bwe(Some(Bitrate::kbps(FIRST_ESTIMATE_KBPS)))
            .build(now);
        let candidate = Candidate::host(self.public, "udp").map_err(|_| Refusal::BadOffer)?;
        rtc.add_local_candidate(candidate);
        let answer = rtc
            .sdp_api()
            .accept_offer(offer)
            .map_err(|_| Refusal::BadOffer)?;
        let sid = self.next_sid;
        self.next_sid += self.stride;
        let budget = self.shared.account(admitted.user())?;
        let credentials = rtc.direct_api().local_ice_credentials();
        self.shared
            .routes
            .write()
            .expect("media routes")
            .credentials(sid, credentials.ufrag);
        let target = admitted.target().clone();
        let mut peer = Peer::new(sid, admitted, rtc, out, now, budget);
        peer.receiver_offers = receiver_offers;
        peer.subscriptions_dirty = receiver_offers;
        if receiver_offers {
            peer.sub.asks.selected_only();
        }
        let room = self.rooms.entry(target).or_insert_with(|| Room {
            _worker: worker,
            peers: Vec::new(),
            speakers: Speakers::default(),
            recency: Recency::default(),
            video_listeners: HashMap::new(),
        });
        for other in &room.peers {
            let Some(o) = self.peers.get_mut(other) else {
                continue;
            };
            peer.tell(Signal::Peer {
                sid: o.sid,
                user: o.admitted.shown().map(str::to_string),
                subscriptions: o.receiver_offers,
            });
            o.tell(Signal::Peer {
                sid,
                user: peer.admitted.shown().map(str::to_string),
                subscriptions: peer.receiver_offers,
            });
        }
        let existing: Vec<(Sid, Mid, OutMedia)> = room
            .peers
            .iter()
            .filter_map(|s| self.peers.get(s))
            .flat_map(|o| {
                o.tracks_in
                    .iter()
                    .filter(|t| {
                        t.started()
                            && !matches!(t.media, InMedia::ScreenAudio)
                            && (!receiver_offers
                                || (matches!(t.media, InMedia::Audio)
                                    && room.speakers.selected((o.sid, t.mid))))
                    })
                    .map(|t| (o.sid, t.mid, OutMedia::of(t)))
            })
            .collect();
        room.peers.push(sid);
        self.peers.insert(sid, peer);
        for (from, mid, media) in existing {
            self.subscribe(sid, (from, mid), media);
        }
        self.mark(sid);
        Ok((sid, answer.to_sdp_string()))
    }

    fn subscribe(&mut self, sid: Sid, from: (Sid, Mid), media: OutMedia) {
        let Some(peer) = self.peers.get_mut(&sid) else {
            return;
        };
        let Ok(stream) = self.shared.streams.clone().try_acquire_owned() else {
            self.counters.refused_streams += 1;
            peer.tell(Signal::Error(Refusal::Full));
            return;
        };
        if let OutMedia::Video { .. } = media
            && let Some(room) = self.rooms.get_mut(peer.admitted.target())
        {
            room.video_listeners.entry(from).or_default().push(sid);
        }
        peer.subscriptions_dirty |= peer.receiver_offers;
        peer.tracks_out.push(TrackOut {
            from,
            media,
            permit: Some(stream),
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

    pub fn layers(&mut self, sid: Sid, layers: Layers) {
        if let Some(peer) = self.peers.get_mut(&sid) {
            peer.sub.asked(layers);
            if peer.receiver_offers {
                self.select_video(sid);
            }
        }
    }

    fn select_video(&mut self, sid: Sid) {
        let listener = &self.peers[&sid];
        let wanted: HashMap<_, _> = self.rooms[listener.admitted.target()]
            .peers
            .iter()
            .copied()
            .filter(|other| *other != sid)
            .flat_map(|other| {
                let tracks = &self.peers[&other].tracks_in;
                let screen = listener.sub.asks.wish(other, Role::Screen) != video::Wish::Off
                    && tracks.iter().any(|t| matches!(&t.media, InMedia::Video { role: Role::Screen, source } if source.started()));
                tracks.iter().filter_map(move |t| match &t.media {
                        InMedia::ScreenAudio if screen => Some(((other, t.mid), OutMedia::ScreenAudio)),
                        InMedia::Video { role, source }
                            if source.started()
                                && listener.sub.asks.wish(other, *role) != video::Wish::Off =>
                        {
                            Some(((other, t.mid), OutMedia::of(t)))
                        }
                        _ => None,
                    })
            })
            .collect();
        self.select(sid, false, wanted);
    }

    fn select(&mut self, sid: Sid, microphones: bool, mut wanted: HashMap<(Sid, Mid), OutMedia>) {
        let Some(peer) = self.peers.get_mut(&sid) else {
            return;
        };
        let before = peer.tracks_out.len();
        let room = self
            .rooms
            .get_mut(peer.admitted.target())
            .expect("joined room");
        peer.tracks_out.retain(|t| {
            let keep = matches!(t.media, OutMedia::Audio) != microphones
                || wanted.remove(&t.from).is_some();
            if !keep
                && matches!(t.media, OutMedia::Video { .. })
                && let Some(listeners) = room.video_listeners.get_mut(&t.from)
            {
                listeners.retain(|s| *s != sid);
            }
            keep
        });
        let ended = before - peer.tracks_out.len();
        if ended > 0 {
            peer.subscriptions_dirty = true;
            peer.sub.invalidate();
        }
        for (from, media) in wanted {
            self.subscribe(sid, from, media);
        }
        self.mark(sid);
    }

    /// Replaces the admission of a participant by a newer one of the same account and call.
    pub fn readmit(&mut self, sid: Sid, admitted: Admitted) {
        if let Some(peer) = self.peers.get_mut(&sid)
            && peer.admitted.user() == admitted.user()
            && peer.admitted.target() == admitted.target()
        {
            peer.admitted = admitted;
        }
    }

    #[cfg(test)]
    pub fn fix_estimate(&mut self, sid: Sid, bps: u64) {
        if let Some(peer) = self.peers.get_mut(&sid) {
            peer.sub.fix(bps);
        }
    }

    pub fn offered(&mut self, sid: Sid, sdp: &str, bindings: &[super::subscriptions::Binding]) {
        if let Some(peer) = self.peers.get_mut(&sid) {
            match peer.offered(sdp) {
                Some(answer) => {
                    if peer.receiver_offers {
                        peer.bind(bindings);
                    }
                    self.shared
                        .routes
                        .write()
                        .expect("media routes")
                        .credentials(sid, peer.rtc.direct_api().local_ice_credentials().ufrag);
                    peer.tell(Signal::Answer(answer));
                }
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
        self.wakes.remove(&(peer.next, sid));
        self.shared
            .routes
            .write()
            .expect("media routes")
            .remove(sid);
        if told {
            peer.tell(Signal::Left);
        }
        let target = peer.admitted.target().clone();
        if let Some(room) = self.rooms.get_mut(&target) {
            room.peers.retain(|s| *s != sid);
            room.speakers.forget(sid);
            room.recency.forget(sid);
            room.video_listeners.retain(|(from, _), listeners| {
                listeners.retain(|s| *s != sid);
                *from != sid && !listeners.is_empty()
            });
            let others = room.peers.clone();
            if others.is_empty() {
                self.rooms.remove(&target);
            }
            for other in others {
                if let Some(o) = self.peers.get_mut(&other) {
                    o.unsubscribe(sid);
                    o.tell(Signal::Gone { sid });
                    self.mark(other);
                }
            }
        }
        drop(peer.budget);
        self.shared.left(peer.admitted.user());
    }

    pub fn datagram(&mut self, sid: Sid, from: SocketAddr, data: &[u8]) {
        let Some(peer) = self.peers.get_mut(&sid) else {
            return;
        };
        let Ok(receive) = Receive::new(Protocol::Udp, from, self.public, data) else {
            return;
        };
        let input = Input::Receive(tokio::time::Instant::now().into_std(), receive);
        if peer.rtc.accepts(&input) {
            if peer.rtc.handle_input(input).is_err() {
                peer.dead = true;
            }
            self.mark(sid);
        }
    }

    /// Gives every peer whose time came its timeout.
    pub fn timeouts(&mut self, now: Instant) {
        while let Some(&(at, sid)) = self.wakes.first() {
            if at > now {
                break;
            }
            self.wakes.pop_first();
            if let Some(peer) = self.peers.get_mut(&sid) {
                let late = !peer.connected && now >= peer.joined + CONNECT_WITHIN;
                if late || peer.rtc.handle_input(Input::Timeout(now)).is_err() {
                    peer.dead = true;
                }
                self.mark(sid);
            }
        }
    }

    pub fn settle(&mut self, now: Instant) {
        while let Some(sid) = self.dirty.pop_front() {
            self.marked.remove(&sid);
            self.drive(sid, now);
            if self.peers.get(&sid).is_some_and(|p| p.dead) {
                self.remove(sid, true);
            }
        }
    }

    fn drive(&mut self, sid: Sid, now: Instant) {
        let mut polled = std::mem::take(&mut self.polled);
        {
            let Some(peer) = self.peers.get_mut(&sid) else {
                return;
            };
            self.wakes.remove(&(peer.next, sid));
            peer.negotiate(now);
            peer.poll(&mut polled);
            if !peer.connected {
                peer.next = peer.next.min(peer.joined + CONNECT_WITHIN);
            }
            self.wakes.insert((peer.next, sid));
        }
        for p in polled.drain(..) {
            match p {
                Polled::Transmit(t) => {
                    // A successful ICE binding response authenticates this source for media.
                    if t.contents.starts_with(&[1, 1]) {
                        self.shared
                            .routes
                            .write()
                            .expect("media routes")
                            .authenticated(sid, t.destination);
                    }
                    if self.socket.try_send_to(&t.contents, t.destination).is_err() {
                        self.counters.send_errors += 1;
                    }
                }
                Polled::Event(e) => self.event(sid, *e, now),
            }
        }
        self.polled = polled;
    }

    fn event(&mut self, sid: Sid, event: Event, now: Instant) {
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
                if !added.direction.is_receiving() {
                    return;
                }
                let Some(peer) = self.peers.get_mut(&sid) else {
                    return;
                };
                let media = match added.kind {
                    MediaKind::Audio
                        if !peer
                            .tracks_in
                            .iter()
                            .any(|t| matches!(t.media, InMedia::Audio)) =>
                    {
                        InMedia::Audio
                    }
                    MediaKind::Audio
                        if peer.receiver_offers
                            && !peer
                                .tracks_in
                                .iter()
                                .any(|t| matches!(t.media, InMedia::ScreenAudio)) =>
                    {
                        InMedia::ScreenAudio
                    }
                    MediaKind::Audio => return,
                    MediaKind::Video => {
                        let camera_taken = peer.tracks_in.iter().any(|t| match t.media {
                            InMedia::Video { .. } => true,
                            InMedia::Audio | InMedia::ScreenAudio => false,
                        });
                        InMedia::Video {
                            role: if camera_taken {
                                Role::Screen
                            } else {
                                Role::Camera
                            },
                            source: video::Source::default(),
                        }
                    }
                };
                let track = TrackIn {
                    mid: added.mid,
                    media,
                };
                let started = track.started();
                peer.tracks_in.push(track);
                if started {
                    self.subscribe_all(sid, added.mid);
                }
            }
            Event::MediaData(data) => self.media(sid, data, now),
            Event::EgressBitrateEstimate(kind) => {
                let estimate = match kind {
                    BweKind::Twcc {
                        estimate,
                        can_probe: _,
                    }
                    | BweKind::Remb { estimate, mid: _ } => estimate,
                    _ => return,
                };
                if let Some(peer) = self.peers.get_mut(&sid) {
                    peer.sub.measured(estimate.as_u64());
                }
            }
            Event::KeyframeRequest(req) => {
                let Some((from, enc)) = self.peers.get(&sid).and_then(|p| p.video_on(req.mid))
                else {
                    return;
                };
                self.ask_keyframe(from, enc, now);
            }
            _ => {}
        }
    }

    /// Opens the track `mid` of `sid` to everyone else in its call.
    fn subscribe_all(&mut self, sid: Sid, mid: Mid) {
        let Some(peer) = self.peers.get(&sid) else {
            return;
        };
        let Some(track) = peer.tracks_in.iter().find(|t| t.mid == mid) else {
            return;
        };
        let Some(room) = self.rooms.get(peer.admitted.target()) else {
            return;
        };
        let mut screens = Vec::new();
        let mut others = Vec::new();
        for &other in &room.peers {
            if other == sid {
                continue;
            }
            let listener = &self.peers[&other];
            if !listener.receiver_offers {
                // Legacy clients exchange the sound of screen shares over the mesh.
                if !matches!(track.media, InMedia::ScreenAudio) {
                    others.push((other, OutMedia::of(track)));
                }
                continue;
            }
            match track.media {
                InMedia::Audio => {}
                InMedia::Video {
                    role: Role::Camera, ..
                } => {
                    if listener.sub.asks.wish(sid, Role::Camera) != video::Wish::Off {
                        others.push((other, OutMedia::of(track)));
                    }
                }
                InMedia::Video {
                    role: Role::Screen, ..
                }
                | InMedia::ScreenAudio => {
                    if listener.sub.asks.wish(sid, Role::Screen) != video::Wish::Off {
                        screens.push(other);
                    }
                }
            }
        }
        for (other, media) in others {
            self.subscribe(other, (sid, mid), media);
        }
        for other in screens {
            self.select_video(other);
        }
    }

    /// Asks the publisher of `from` for a keyframe of `enc`, at most every so often.
    fn ask_keyframe(&mut self, from: (Sid, Mid), enc: Enc, now: Instant) {
        let Some(peer) = self.peers.get_mut(&from.0) else {
            return;
        };
        let Some((_, source)) = peer.video_in(from.1) else {
            return;
        };
        if !source.may_ask(enc, now) {
            return;
        }
        let Some(mut writer) = peer.rtc.writer(from.1) else {
            return;
        };
        let kind = if writer.is_request_keyframe_possible(KeyframeRequestKind::Pli) {
            KeyframeRequestKind::Pli
        } else {
            KeyframeRequestKind::Fir
        };
        if writer
            .request_keyframe(enc.rid().map(Rid::from), kind)
            .is_ok()
        {
            self.counters.keyframe_requests += 1;
            self.mark(from.0);
        }
    }

    /// Takes a frame a participant published. Video goes on only while the participant's
    /// admission lets it publish that video, and everything only within the account's budget;
    /// a video frame that stays here leaves a gap the next ones can't be decoded across.
    fn media(&mut self, sid: Sid, data: MediaData, now: Instant) {
        let Some(peer) = self.peers.get_mut(&sid) else {
            return;
        };
        let Some(track) = peer.tracks_in.iter_mut().find(|t| t.mid == data.mid) else {
            return;
        };
        let allowed = peer.admitted.current_seat()
            && peer.admitted.may_publish()
            && match &track.media {
                InMedia::Audio => peer.admitted.may_speak(),
                InMedia::ScreenAudio => {
                    peer.admitted.may_speak() && peer.admitted.sends(Role::Screen)
                }
                InMedia::Video { role, source: _ } => peer.admitted.sends(*role),
            };
        let goes = allowed
            && peer
                .budget
                .lock()
                .expect("media budget")
                .take(data.data.len(), data.network_time);
        if !goes {
            match allowed {
                true => self.counters.dropped += 1,
                false => self.counters.withheld += 1,
            }
            if let (InMedia::Video { role: _, source }, Some(enc)) =
                (&mut track.media, Enc::of(data.rid.as_deref()))
            {
                source.cut(enc);
            }
            return;
        }
        let screen = matches!(track.media, InMedia::ScreenAudio);
        match track.kind() {
            MediaKind::Audio => self.forward(sid, data, screen),
            MediaKind::Video => self.forward_video(sid, data, now),
        }
    }

    fn forward(&mut self, sid: Sid, data: MediaData, screen: bool) {
        let Some(peer) = self.peers.get(&sid) else {
            return;
        };
        let now = data.network_time;
        let Some(room) = self.rooms.get_mut(peer.admitted.target()) else {
            return;
        };
        let from = (sid, data.mid);
        let heard = screen || {
            room.recency.heard(sid, data.ext_vals.audio_level, now);
            room.speakers.hear(from, data.ext_vals.audio_level, now)
        };
        let changed = std::mem::take(&mut room.speakers.changed);
        if !heard && !changed {
            self.counters.quiet += 1;
            return;
        }
        let to = room.peers.clone();
        if changed {
            let selected = room.speakers.tracks().collect::<Vec<_>>();
            for &other in &to {
                if self.peers[&other].receiver_offers {
                    let wanted = selected
                        .iter()
                        .filter(|(s, _)| *s != other)
                        .map(|t| (*t, OutMedia::Audio))
                        .collect();
                    self.select(other, true, wanted);
                }
            }
        }
        if !heard {
            self.counters.quiet += 1;
            return;
        }
        for other in to {
            let Some(o) = self.peers.get_mut(&other) else {
                continue;
            };
            let Some(mid) = o.out_mid(from) else {
                continue;
            };
            if !o.admitted.current_seat() {
                continue;
            }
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

    fn forward_video(&mut self, sid: Sid, data: MediaData, now: Instant) {
        let Some(enc) = Enc::of(data.rid.as_deref()) else {
            return;
        };
        let Core {
            peers,
            rooms,
            counters,
            dirty,
            marked,
            ..
        } = self;
        let Some(peer) = peers.get_mut(&sid) else {
            return;
        };
        let Some((role, source)) = peer.video_in(data.mid) else {
            return;
        };
        let keyframe = data.is_keyframe();
        let first = source.note(enc, now);
        let whole = source.whole(enc, keyframe, data.contiguous);
        let live = source.live(now);
        let Some(room) = rooms.get_mut(peer.admitted.target()) else {
            return;
        };
        match role {
            Role::Camera => room.recency.camera(sid, now),
            Role::Screen => {}
        }
        if first {
            self.subscribe_all(sid, data.mid);
            return;
        }
        let Some(listeners) = room.video_listeners.get(&(sid, data.mid)) else {
            return;
        };
        room.recency.rank(&room.peers, now);
        let hz = u64::from(data.time.frequency().get());
        let mut asks: Vec<Enc> = Vec::new();
        for &other in listeners {
            let Some(o) = peers.get_mut(&other) else {
                continue;
            };
            if !o.admitted.current_seat() {
                continue;
            }
            let share = o.share(&room.recency, now);
            let in_last = room.recency.within(o.sub.asks.last, other, sid);
            let wish = o.sub.asks.wish(sid, role);
            let Some((mid, pick)) = o.video_out((sid, data.mid)) else {
                continue;
            };
            let want = video::choose(role, wish, in_last, share, live, pick.current());
            let step = pick.frame((enc, keyframe, whole), want, (data.time.numer(), hz), now);
            if step.switched {
                counters.layer_switches += 1;
            }
            if let Some(ask) = step.ask
                && !asks.contains(&ask)
            {
                asks.push(ask);
            }
            let Some(out) = step.out else {
                continue;
            };
            let Some(writer) = o.rtc.writer(mid) else {
                continue;
            };
            let Some(pt) = writer.match_params(data.params) else {
                continue;
            };
            let time = MediaTime::new(out, data.time.frequency());
            match writer.write(pt, data.network_time, time, Arc::clone(&data.data)) {
                Ok(()) => counters.video_forwarded += 1,
                Err(_) => o.dead = true,
            }
            if marked.insert(other) {
                dirty.push_back(other);
            }
        }
        for enc in asks {
            self.ask_keyframe((sid, data.mid), enc, now);
        }
    }
}
