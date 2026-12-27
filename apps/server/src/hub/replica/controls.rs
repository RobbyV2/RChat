use super::{Op, Outcome, Room, STAGE_SPEAKERS_MAX, StageState, WsEvent, stage_state};
use crate::hub::Hub;
use crate::ws::VoiceStageState;
use serde::{Deserialize, Serialize};

/// Internal, replicated room commands. The client continues to receive
/// voice_stage, including an invalidation when a private invitation changes.
#[derive(Clone, Serialize, Deserialize)]
pub enum RoomControl {
    Mute {
        username: String,
        revision: i64,
        on: bool,
    },
    Offer {
        by: String,
        username: String,
    },
    Answer {
        username: String,
        by: String,
        accept: bool,
    },
    Lower {
        by: String,
        users: Vec<String>,
    },
}

impl StageState {
    pub(super) fn note_silence(&mut self, now: i64) {
        if self.live && self.speakers.is_empty() {
            self.silent_since.get_or_insert(now);
        } else {
            self.silent_since = None;
        }
    }
}

impl Room {
    pub(super) fn control(
        &mut self,
        id: i64,
        control: RoomControl,
        evs: &mut Vec<WsEvent>,
    ) -> bool {
        let seated = |user: &str| self.users.iter().any(|(u, _)| u == user);
        let stage = &mut self.stage;
        match control {
            RoomControl::Mute {
                username,
                revision,
                on,
            } => {
                if revision <= 0
                    || (!seated(&username) && !stage.room_mutes.contains_key(&username))
                {
                    return false;
                }
                let previous = stage.room_mutes.get(&username).copied().unwrap_or_default();
                if previous.abs() > revision
                    || previous == -revision
                    || (on && previous == revision)
                {
                    return true;
                }
                stage.muted.remove(&username);
                stage
                    .room_mutes
                    .insert(username, if on { revision } else { -revision });
                if on {
                    self.quiet_listeners(id, evs);
                }
            }
            RoomControl::Offer { by, username } => {
                if !stage.live
                    || !seated(&by)
                    || !seated(&username)
                    || by == username
                    || stage.speakers.contains(&username)
                    || stage.speakers.len() >= STAGE_SPEAKERS_MAX
                {
                    return false;
                }
                stage.hands.remove(&username);
                stage.invites.insert(username, by);
            }
            RoomControl::Answer {
                username,
                by,
                accept,
            } => {
                if !stage.live
                    || !seated(&username)
                    || !seated(&by)
                    || stage.invites.get(&username) != Some(&by)
                    || (accept && stage.speakers.len() >= STAGE_SPEAKERS_MAX)
                {
                    return false;
                }
                stage.invites.remove(&username);
                if accept {
                    stage.hands.remove(&username);
                    stage.speakers.insert(username);
                    stage.silent_since = None;
                }
            }
            RoomControl::Lower { by, users } => {
                if !stage.live || !seated(&by) {
                    return false;
                }
                for username in users {
                    stage.hands.remove(&username);
                }
            }
        }
        evs.push(stage_state(id, self));
        true
    }
}

impl Hub {
    pub(crate) async fn room_control(&self, channel_id: i64, control: RoomControl) -> bool {
        // Mute changes already committed to storage. The row version makes
        // retrying one safe even when an unmute or duration change overtook it.
        let durable = matches!(control, RoomControl::Mute { .. });
        let op = Op::RoomControl {
            channel_id,
            control,
        };
        let result = if durable {
            self.call_applied(op).await
        } else {
            self.ask(op).await
        };
        matches!(result, Outcome::Done)
    }

    pub(crate) fn room_stage(&self, id: i64) -> Option<VoiceStageState> {
        self.replica(|r| r.rooms.get(&id).map(|room| room.stage.wire()))
    }

    pub(crate) fn invited_by(&self, id: i64, user: &str) -> Option<String> {
        self.replica(|r| r.rooms.get(&id)?.stage.invites.get(user).cloned())
    }

    pub(crate) fn stage_invited(&self, id: i64) -> Vec<String> {
        self.replica(|r| {
            r.rooms
                .get(&id)
                .map(|room| room.stage.invites.keys().cloned().collect())
                .unwrap_or_default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Op, Outcome, Replica, VoiceStageAction};
    use super::RoomControl;

    fn room() -> Replica {
        let mut state = Replica::default();
        for (name, conn) in [("host", 1), ("member", 2)] {
            state.apply(
                1,
                Op::VoiceJoin {
                    user: name.into(),
                    conn,
                    channel_id: 42,
                    server: "town".into(),
                    addr: None,
                    cap: 0,
                    muted: false,
                    deafened: false,
                },
                1000,
            );
        }
        state
    }

    fn stage(action: VoiceStageAction) -> Op {
        Op::VoiceStage {
            user: "host".into(),
            channel_id: 42,
            action,
        }
    }

    fn command(control: RoomControl) -> Op {
        Op::RoomControl {
            channel_id: 42,
            control,
        }
    }

    fn start() -> Op {
        stage(VoiceStageAction::Start {
            topic: "News".into(),
            event_id: None,
        })
    }

    #[test]
    fn out_of_order_replicated_mute_changes_cannot_restore_or_lift_the_wrong_mute() {
        let mut state = room();
        let mute = |revision, on| {
            command(RoomControl::Mute {
                username: "member".into(),
                revision,
                on,
            })
        };
        state.apply(1, mute(4, true), 2000);
        state.apply(1, mute(3, false), 3000);
        assert!(!state.stage_can_send_audio(42, "member"));
        state.apply(1, mute(4, false), 4000);
        state.apply(1, mute(4, true), 5000);
        assert!(state.stage_can_send_audio(42, "member"));
        assert!(state.rooms[&42].stage.wire().muted.is_empty());
    }

    #[test]
    fn decline_is_final_and_a_speakerless_stage_ends_after_ten_minutes() {
        let mut state = room();
        state.apply(1, start(), 2000);
        state.apply(
            1,
            command(RoomControl::Offer {
                by: "host".into(),
                username: "member".into(),
            }),
            3000,
        );
        let respond = |accept| {
            command(RoomControl::Answer {
                username: "member".into(),
                by: "host".into(),
                accept,
            })
        };
        assert!(matches!(
            state.apply(1, respond(false), 4000).outcome,
            Outcome::Done
        ));
        assert!(matches!(
            state.apply(1, respond(true), 5000).outcome,
            Outcome::Lost
        ));
        state.apply(
            1,
            stage(VoiceStageAction::MoveDown {
                username: "host".into(),
            }),
            6000,
        );
        state.apply(1, Op::SweepVoice { idle: 3600 }, 605999);
        assert!(state.rooms[&42].stage.live);
        assert!(!state.stage_can_send_audio(42, "member"));
        state.apply(1, Op::SweepVoice { idle: 3600 }, 606000);
        assert!(!state.rooms[&42].stage.live);
        assert!(state.stage_can_send_audio(42, "member"));
    }
}
