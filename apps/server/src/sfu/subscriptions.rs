//! Receiver-negotiated subscriptions. Each selected publisher gets its own receiver and MID;
//! stopping a receiver lets WebRTC recycle its SDP slot without reusing another sender's keys.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use str0m::media::{Direction, Mid};

use super::peer::{OutMedia, OutState, Peer};
use super::video::Role;
use super::{Sid, Signal};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Source {
    Audio,
    ScreenAudio,
    Camera,
    Screen,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Subscription {
    pub(super) sid: Sid,
    pub(super) track: String,
    pub(super) source: Source,
}

#[derive(Debug, Deserialize, Serialize)]
#[cfg_attr(test, derive(PartialEq))]
pub(crate) struct Binding {
    pub(super) sid: Sid,
    pub(super) track: String,
    pub(super) mid: String,
}

impl Peer {
    pub fn send_subscriptions(&mut self) {
        self.subscriptions_dirty = false;
        let tracks = self
            .tracks_out
            .iter()
            .map(|track| Subscription {
                sid: track.from.0,
                track: track.from.1.to_string(),
                source: match track.media {
                    OutMedia::Audio => Source::Audio,
                    OutMedia::ScreenAudio => Source::ScreenAudio,
                    OutMedia::Video {
                        role: Role::Camera, ..
                    } => Source::Camera,
                    OutMedia::Video {
                        role: Role::Screen, ..
                    } => Source::Screen,
                },
            })
            .collect();
        self.tell(Signal::Subscriptions(tracks));
    }

    /// A receiver can bind only tracks selected for this participant by its room. A MID can
    /// carry one track, and only in the direction and media kind its SDP negotiated.
    pub fn bind(&mut self, bindings: &[Binding]) {
        let by_source: HashMap<_, _> = bindings
            .iter()
            .filter_map(|b| {
                let mid = Mid::from(b.mid.as_str());
                (b.mid.as_str() == &*mid).then_some(((b.sid, b.track.as_str()), mid))
            })
            .collect();
        let mut used = HashSet::new();
        for track in &mut self.tracks_out {
            let mid = by_source
                .get(&(track.from.0, &*track.from.1))
                .copied()
                .filter(|mid| {
                    self.rtc.media(*mid).is_some_and(|m| {
                        m.direction() == Direction::SendOnly && m.kind() == track.media.kind()
                    }) && used.insert(*mid)
                });
            track.state = mid.map_or(OutState::ToOpen, OutState::Open);
        }
        self.sub.invalidate();
    }
}
