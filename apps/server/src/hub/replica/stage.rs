use super::{Audio, Replica, Room, StageState, WsEvent, audio_ev};
use crate::ws::{At, is_guest};

impl StageState {
    pub(super) fn allows(&self, user: &str) -> bool {
        self.room_mutes
            .get(user)
            .is_none_or(|revision| *revision <= 0)
            && (self.mode != "stage"
                || !self.live
                || (self.speakers.contains(user) && !self.muted.contains(user)))
    }

    pub(super) fn queue(&self) -> Vec<String> {
        let mut hands: Vec<_> = self.hands.iter().collect();
        hands.sort_unstable_by(|a, b| a.1.cmp(b.1).then_with(|| a.0.cmp(b.0)));
        hands.into_iter().map(|(name, _)| name.clone()).collect()
    }
}

impl Room {
    // A seat can change role between the socket's check and application of a
    // replicated audio update. Decide again using the same state as the SFU.
    pub(super) fn publish_audio(
        &mut self,
        id: i64,
        user: &str,
        said: Audio,
        events: &mut Vec<WsEvent>,
    ) {
        let shown = if self.stage.allows(user) {
            said
        } else {
            Audio::sound(true, said.deafened)
        };
        if self.set_audio(user, shown) {
            events.push(audio_ev(&self.server, id, user, shown));
        }
    }

    pub(super) fn quiet_listeners(&mut self, id: i64, events: &mut Vec<WsEvent>) {
        for (user, _) in &self.users {
            if self.stage.allows(user) {
                continue;
            }
            let audio = self.audio.entry(user.clone()).or_default();
            let quiet = Audio::sound(true, audio.deafened);
            if *audio != quiet {
                *audio = quiet;
                events.push(audio_ev(&self.server, id, user, quiet));
            }
        }
    }
}

impl Replica {
    // Guests admitted to an open room leave when it becomes a live stage.
    // Do this in the replicated transition, so no guest keeps a mesh seat.
    pub(super) fn leave_stage_guests(&mut self, id: i64, t: i64, events: &mut Vec<WsEvent>) {
        let Some(room) = self.rooms.get(&id) else {
            return;
        };
        let guests: Vec<_> = room
            .users
            .iter()
            .filter(|(name, _)| is_guest(name))
            .map(|(name, _)| name.clone())
            .collect();
        if guests.is_empty() {
            return;
        }
        self.leave_rooms(vec![id], |_, user, _| is_guest(user), t, events);
        for name in guests {
            events.push(WsEvent::VoiceEnded {
                at: At {
                    server: None,
                    channel_id: Some(id),
                    dm_id: None,
                    dm_users: Some(vec![name]),
                },
                reason: "Sign in to listen".into(),
            });
        }
    }
}

impl crate::hub::Hub {
    // A single local read per published frame. A departed seat has no
    // authority even when the room disappeared ahead of SFU re-admission.
    pub(crate) fn voice_publication(&self, channel: i64, user: &str) -> bool {
        self.replica(|r| {
            r.index
                .user_rooms
                .get(user)
                .is_some_and(|ids| ids.contains(&channel))
                && r.stage_can_send_audio(channel, user)
        })
    }
}

#[cfg(test)]
mod tests;
