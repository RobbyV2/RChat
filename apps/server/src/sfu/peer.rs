use std::time::Instant;

use str0m::change::{SdpAnswer, SdpOffer, SdpPendingOffer};
use str0m::media::{Direction, MediaKind, Mid};
use str0m::{Event, Output, Rtc};
use tokio::sync::mpsc;

use super::signal::Admitted;
use super::{Sid, Signal};

/// One forwarded track: `from` (a publisher's track) to this peer, on its own m-line.
pub(super) struct TrackOut {
    pub from: (Sid, Mid),
    pub kind: MediaKind,
    pub state: OutState,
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
    pub out: mpsc::Sender<Signal>,
    pub next: Instant,
    pub joined: Instant,
    pub connected: bool,
    pub dead: bool,
    /// The tracks it publishes.
    pub tracks_in: Vec<(Mid, MediaKind)>,
    pub tracks_out: Vec<TrackOut>,
    pending: Option<SdpPendingOffer>,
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
    ) -> Peer {
        Peer {
            sid,
            admitted,
            rtc,
            out,
            next: now,
            joined: now,
            connected: false,
            dead: false,
            tracks_in: Vec::new(),
            tracks_out: Vec::new(),
            pending: None,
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
                    self.next = t;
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

    /// Offers the m-lines that changed, unless an offer is out already.
    pub fn negotiate(&mut self) {
        if self.pending.is_some() || self.dead {
            return;
        }
        let mut change = self.rtc.sdp_api();
        for track in &mut self.tracks_out {
            match track.state {
                OutState::ToOpen => {
                    let mid = change.add_media(
                        track.kind,
                        Direction::SendOnly,
                        Some(track.from.0.to_string()),
                        None,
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

    /// Stops forwarding every track of `sid` here. Returns how many live streams that ended.
    pub fn unsubscribe(&mut self, sid: Sid) -> usize {
        let mut ended = 0;
        self.tracks_out.retain_mut(|t| {
            if t.from.0 != sid {
                return true;
            }
            if t.live() {
                ended += 1;
            }
            match t.state {
                OutState::ToOpen => false,
                OutState::Negotiating(m) | OutState::Open(m) => {
                    t.state = OutState::ToStop(m);
                    true
                }
                OutState::ToStop(_) | OutState::NegotiatingStop(_) => true,
            }
        });
        ended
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

    /// Live streams it gets.
    pub fn streams(&self) -> usize {
        self.tracks_out.iter().filter(|t| t.live()).count()
    }
}
