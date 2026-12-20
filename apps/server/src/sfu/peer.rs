use super::forward::Budget;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use str0m::bwe::Bitrate;
use str0m::change::{SdpAnswer, SdpOffer, SdpPendingOffer};
use str0m::media::{Direction, MediaKind, Mid};
use str0m::{Event, Output, Rtc};
use tokio::sync::mpsc;

use super::signal::Admitted;
use super::video::{self, Asks, Pick, Recency, Role, Source, Wish};
use super::{Sid, Signal};

/// How long a subscriber's bandwidth share holds before it is worked out again.
const SHARE_EVERY: Duration = Duration::from_millis(250);

/// A participant gets an offer at most this often, and at most once per `OFFER_PER_LINE` for
/// each track it gets. Tracks that start or end in between go out together in the next one, so
/// a call that fills up at once costs each participant a few offers, whose size grows with the
/// call.
pub(super) const OFFER_EVERY: Duration = Duration::from_millis(250);
pub(super) const OFFER_PER_LINE: Duration = Duration::from_millis(10);

/// One track a peer publishes.
pub(super) struct TrackIn {
    pub mid: Mid,
    pub media: InMedia,
}

pub(super) enum InMedia {
    Audio,
    ScreenAudio,
    Video { role: Role, source: Source },
}

impl TrackIn {
    pub fn kind(&self) -> MediaKind {
        match self.media {
            InMedia::Audio | InMedia::ScreenAudio => MediaKind::Audio,
            InMedia::Video { .. } => MediaKind::Video,
        }
    }

    /// Whether others get it yet: audio at once, video after its first frame.
    pub fn started(&self) -> bool {
        match &self.media {
            InMedia::Audio | InMedia::ScreenAudio => true,
            InMedia::Video { role: _, source } => source.started(),
        }
    }
}

/// One forwarded track: `from` (a publisher's track) to this peer, on its own m-line.
pub(super) struct TrackOut {
    pub from: (Sid, Mid),
    pub media: OutMedia,
    pub permit: Option<tokio::sync::OwnedSemaphorePermit>,
    pub state: OutState,
}

pub(super) enum OutMedia {
    Audio,
    ScreenAudio,
    Video { role: Role, pick: Pick },
}

impl OutMedia {
    pub fn of(track: &TrackIn) -> OutMedia {
        match track.media {
            InMedia::Audio => OutMedia::Audio,
            InMedia::ScreenAudio => OutMedia::ScreenAudio,
            InMedia::Video { role, source: _ } => OutMedia::Video {
                role,
                pick: Pick::default(),
            },
        }
    }

    pub fn kind(&self) -> MediaKind {
        match self {
            OutMedia::Audio | OutMedia::ScreenAudio => MediaKind::Audio,
            OutMedia::Video { .. } => MediaKind::Video,
        }
    }

    /// The stream id a forwarded track of `publisher` goes out under: its `sid`, and for a
    /// screen `-screen` after it.
    fn stream(&self, publisher: Sid) -> String {
        match self {
            OutMedia::Audio
            | OutMedia::Video {
                role: Role::Camera,
                pick: _,
            } => publisher.to_string(),
            OutMedia::ScreenAudio
            | OutMedia::Video {
                role: Role::Screen,
                pick: _,
            } => format!("{publisher}-screen"),
        }
    }
}

/// What the bandwidth toward a subscriber is known to be.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Estimate {
    #[default]
    None,
    Measured(u64),
    #[cfg(test)]
    Fixed(u64),
}

/// How a peer receives video: what it asked for, and its bandwidth.
#[derive(Debug, Default)]
pub(super) struct Sub {
    pub asks: Asks,
    estimate: Estimate,
    share: Option<(Instant, Option<u64>)>,
    desired: u64,
}

impl Sub {
    pub fn invalidate(&mut self) {
        self.share = None;
    }

    pub fn measured(&mut self, bps: u64) {
        match self.estimate {
            Estimate::None | Estimate::Measured(_) => {
                self.estimate = Estimate::Measured(bps);
                self.share = None;
            }
            #[cfg(test)]
            Estimate::Fixed(_) => {}
        }
    }

    #[cfg(test)]
    pub fn fix(&mut self, bps: u64) {
        self.estimate = Estimate::Fixed(bps);
        self.share = None;
    }

    pub fn asked(&mut self, layers: video::Layers) {
        self.asks.apply(layers);
        self.share = None;
    }

    fn bps(&self) -> Option<u64> {
        match self.estimate {
            Estimate::None => None,
            Estimate::Measured(bps) => Some(bps),
            #[cfg(test)]
            Estimate::Fixed(bps) => Some(bps),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum OutState {
    ToOpen,
    Negotiating(Mid),
    Open(Mid),
    ToStop(Mid),
    NegotiatingStop(Mid),
}

impl TrackOut {
    /// Whether it still counts against `SFU_MAX_STREAMS`.
    pub fn live(&self) -> bool {
        matches!(
            self.state,
            OutState::ToOpen | OutState::Negotiating(_) | OutState::Open(_)
        )
    }
}

/// One participant: its peer connection and what it sends and gets.
pub(super) struct Peer {
    pub sid: Sid,
    pub admitted: Admitted,
    pub rtc: Rtc,
    pub budget: Arc<Mutex<Budget>>,
    pub out: mpsc::Sender<Signal>,
    pub next: Instant,
    pub joined: Instant,
    pub connected: bool,
    pub dead: bool,
    /// The tracks it publishes.
    pub tracks_in: Vec<TrackIn>,
    pub tracks_out: Vec<TrackOut>,
    pub sub: Sub,
    pub receiver_offers: bool,
    pub subscriptions_dirty: bool,
    pending: Option<SdpPendingOffer>,
    /// When its last offer went out, and when the changes that wait may go out.
    offered: Option<Instant>,
    offer_due: Option<Instant>,
}

/// What polling a peer gave besides packets: events for the room.
pub(super) enum Polled {
    Event(Box<Event>),
    Transmit(str0m::net::Transmit),
}

impl Peer {
    pub fn new(
        sid: Sid,
        admitted: Admitted,
        rtc: Rtc,
        out: mpsc::Sender<Signal>,
        now: Instant,
        budget: Arc<Mutex<Budget>>,
    ) -> Peer {
        Peer {
            sid,
            admitted,
            rtc,
            budget,
            out,
            next: now,
            joined: now,
            connected: false,
            dead: false,
            tracks_in: Vec::new(),
            tracks_out: Vec::new(),
            sub: Sub::default(),
            receiver_offers: false,
            subscriptions_dirty: false,
            pending: None,
            offered: None,
            offer_due: None,
        }
    }

    /// Tells the participant `signal`; a participant whose socket can't keep up is dropped.
    pub fn tell(&mut self, signal: Signal) {
        if self.out.try_send(signal).is_err() {
            self.dead = true;
        }
    }

    /// Polls until the next timeout, collecting packets and events.
    pub fn poll(&mut self, into: &mut Vec<Polled>) {
        loop {
            if !self.rtc.is_alive() {
                self.dead = true;
                return;
            }
            match self.rtc.poll_output() {
                Ok(Output::Timeout(t)) => {
                    self.next = self.offer_due.map_or(t, |due| t.min(due));
                    return;
                }
                Ok(Output::Transmit(t)) => into.push(Polled::Transmit(t)),
                Ok(Output::Event(e)) => into.push(Polled::Event(Box::new(e))),
                Err(_) => {
                    self.dead = true;
                    return;
                }
            }
        }
    }

    /// Offers the m-lines that changed, unless an offer is out already or the last one went out
    /// too recently; the peer then wakes when the next may go.
    pub fn negotiate(&mut self, now: Instant) {
        if self.pending.is_some() || self.dead {
            return;
        }
        let waits = if self.receiver_offers {
            self.subscriptions_dirty
        } else {
            self.tracks_out
                .iter()
                .any(|t| matches!(t.state, OutState::ToOpen | OutState::ToStop(_)))
        };
        let lines = u32::try_from(self.tracks_out.len()).unwrap_or(u32::MAX);
        let every = OFFER_EVERY.max(OFFER_PER_LINE.saturating_mul(lines));
        self.offer_due = match self.offered.map(|at| at + every) {
            Some(due) if waits && now < due => Some(due),
            Some(_) | None => None,
        };
        if !waits || self.offer_due.is_some() {
            return;
        }
        if self.receiver_offers {
            self.send_subscriptions();
            self.offered = Some(now);
            return;
        }
        let mut change = self.rtc.sdp_api();
        for track in &mut self.tracks_out {
            match track.state {
                OutState::ToOpen => {
                    let mid = change.add_media(
                        track.media.kind(),
                        Direction::SendOnly,
                        Some(track.media.stream(track.from.0)),
                        Some(track.from.1.to_string()),
                        None,
                    );
                    track.state = OutState::Negotiating(mid);
                }
                OutState::ToStop(mid) => {
                    change.stop_media(mid);
                    track.state = OutState::NegotiatingStop(mid);
                }
                OutState::Negotiating(_) | OutState::Open(_) | OutState::NegotiatingStop(_) => {}
            }
        }
        if !change.has_changes() {
            return;
        }
        let Some((offer, pending)) = change.apply() else {
            return;
        };
        self.pending = Some(pending);
        self.offered = Some(now);
        self.tell(Signal::Offer(offer.to_sdp_string()));
    }

    /// Takes the answer to the offer out.
    pub fn answered(&mut self, sdp: &str) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        let Ok(answer) = SdpAnswer::from_sdp_string(sdp) else {
            self.dead = true;
            return;
        };
        if self.rtc.sdp_api().accept_answer(pending, answer).is_err() {
            self.dead = true;
            return;
        }
        for track in &mut self.tracks_out {
            if let OutState::Negotiating(m) = track.state {
                track.state = OutState::Open(m);
            }
        }
        self.tracks_out
            .retain(|t| !matches!(t.state, OutState::NegotiatingStop(_)));
        self.sub.share = None;
    }

    /// Answers an offer of the participant. It replaces the server's own offer, which goes out
    /// again afterwards.
    pub fn offered(&mut self, sdp: &str) -> Option<String> {
        let offer = SdpOffer::from_sdp_string(sdp).ok()?;
        let answer = self.rtc.sdp_api().accept_offer(offer).ok()?;
        self.pending = None;
        for track in &mut self.tracks_out {
            match track.state {
                OutState::Negotiating(_) => track.state = OutState::ToOpen,
                OutState::NegotiatingStop(m) => track.state = OutState::ToStop(m),
                OutState::ToOpen | OutState::Open(_) | OutState::ToStop(_) => {}
            }
        }
        Some(answer.to_sdp_string())
    }

    /// Stops forwarding the publisher and releases its stream capacity.
    pub fn unsubscribe(&mut self, sid: Sid) {
        if self.receiver_offers {
            let before = self.tracks_out.len();
            self.tracks_out.retain(|t| t.from.0 != sid);
            let ended = before - self.tracks_out.len();
            self.subscriptions_dirty |= ended > 0;
            self.sub.invalidate();
            return;
        }
        self.tracks_out.retain_mut(|t| {
            if t.from.0 != sid {
                return true;
            }
            t.permit.take();
            match t.state {
                OutState::ToOpen => false,
                OutState::Negotiating(m) | OutState::Open(m) => {
                    t.state = OutState::ToStop(m);
                    true
                }
                OutState::ToStop(_) | OutState::NegotiatingStop(_) => true,
            }
        });
        self.sub.share = None;
    }

    /// The m-line that carries `from` here, when it is open.
    pub fn out_mid(&self, from: (Sid, Mid)) -> Option<Mid> {
        self.tracks_out
            .iter()
            .find(|t| t.from == from)
            .and_then(|t| match t.state {
                OutState::Open(m) => Some(m),
                OutState::ToOpen
                | OutState::Negotiating(_)
                | OutState::ToStop(_)
                | OutState::NegotiatingStop(_) => None,
            })
    }

    /// The open m-line that carries the video `from` here, and what it gets of it.
    pub fn video_out(&mut self, from: (Sid, Mid)) -> Option<(Mid, &mut Pick)> {
        self.tracks_out
            .iter_mut()
            .find(|t| t.from == from)
            .and_then(|t| match (&mut t.media, t.state) {
                (OutMedia::Video { role: _, pick }, OutState::Open(m)) => Some((m, pick)),
                (OutMedia::Audio | OutMedia::ScreenAudio, _)
                | (
                    OutMedia::Video { .. },
                    OutState::ToOpen
                    | OutState::Negotiating(_)
                    | OutState::ToStop(_)
                    | OutState::NegotiatingStop(_),
                ) => None,
            })
    }

    /// The video track forwarded here on `mid`, and the encoding it gets of it.
    pub fn video_on(&self, mid: Mid) -> Option<((Sid, Mid), video::Enc)> {
        self.tracks_out
            .iter()
            .find_map(|t| match (&t.media, t.state) {
                (OutMedia::Video { role: _, pick }, OutState::Open(m)) if m == mid => {
                    pick.current().map(|enc| (t.from, enc))
                }
                _ => None,
            })
    }

    /// The video track `mid` it publishes.
    pub fn video_in(&mut self, mid: Mid) -> Option<(Role, &mut Source)> {
        self.tracks_in
            .iter_mut()
            .find(|t| t.mid == mid)
            .and_then(|t| match &mut t.media {
                InMedia::Video { role, source } => Some((*role, source)),
                InMedia::Audio | InMedia::ScreenAudio => None,
            })
    }

    /// What each camera it gets may use of its bandwidth, worked out again at most every
    /// `SHARE_EVERY`. It also tells the bandwidth estimator what the wanted video needs.
    pub fn share(&mut self, recency: &Recency, now: Instant) -> Option<u64> {
        if let Some((at, share)) = self.sub.share
            && now.saturating_duration_since(at) < SHARE_EVERY
        {
            return share;
        }
        let (mut audio, mut screen_audio, mut screens, mut cameras, mut wanted) = (0, 0, 0, 0, 0);
        for t in self.tracks_out.iter().filter(|t| t.live()) {
            match &t.media {
                OutMedia::Audio => audio += 1,
                OutMedia::ScreenAudio => screen_audio += 1,
                OutMedia::Video {
                    role: Role::Screen,
                    pick: _,
                } => match self.sub.asks.wish(t.from.0, Role::Screen) {
                    Wish::Up(_) => screens += 1,
                    Wish::Off => {}
                },
                OutMedia::Video {
                    role: Role::Camera,
                    pick: _,
                } => {
                    let publisher = t.from.0;
                    let shown = recency.camera_live(publisher, now)
                        && recency.within(self.sub.asks.last, self.sid, publisher);
                    match self.sub.asks.wish(publisher, Role::Camera) {
                        Wish::Up(cap) if shown => {
                            cameras += 1;
                            wanted += cap.bps();
                        }
                        Wish::Up(_) | Wish::Off => {}
                    }
                }
            }
        }
        let reserved = screen_audio * video::AUDIO_BPS;
        let share = video::share(
            self.sub.bps().map(|bps| bps.saturating_sub(reserved)),
            audio,
            screens,
            cameras,
        );
        self.sub.share = Some((now, share));
        let desired = wanted
            + reserved
            + screens as u64 * video::HIGH_BPS
            + audio.min(super::forward::LOUDEST) as u64 * video::AUDIO_BPS;
        if desired != self.sub.desired {
            self.sub.desired = desired;
            self.rtc
                .bwe()
                .set_bitrate(Bitrate::ZERO, Bitrate::bps(desired));
        }
        share
    }
}
