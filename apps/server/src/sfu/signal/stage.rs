use super::{Admitted, SfuTarget};
use crate::hub::Hub;

// A socket's admission outlives a change of speaker. Voice publications
// follow the local replicated room for every track, including screen audio.
pub(super) struct Floor(Hub);

impl std::fmt::Debug for Floor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Floor")
    }
}

impl Floor {
    pub(super) fn for_target(hub: &Hub, target: &SfuTarget) -> Option<Self> {
        matches!(target, SfuTarget::Voice { .. }).then(|| Self(hub.clone()))
    }
}

impl Admitted {
    pub(in crate::sfu) fn may_publish(&self) -> bool {
        match (&self.floor, &self.target) {
            (Some(floor), SfuTarget::Voice { channel_id }) => {
                floor.0.voice_publication(*channel_id, &self.user)
            }
            _ => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rchat_wire::VoiceStageAction;

    #[tokio::test]
    async fn an_existing_admission_tracks_the_floor_without_rejoining() {
        let hub = Hub::new();
        let _ = hub.voice_join("mod", 1, "club", 3).await;
        let _ = hub.voice_join("bob", 2, "club", 3).await;
        let mut seat = Admitted::fixture("bob", SfuTarget::Voice { channel_id: 3 });
        seat.floor = Floor::for_target(&hub, seat.target());
        let act = |action| hub.voice_stage("mod", 3, action);
        assert!(seat.may_publish());
        act(VoiceStageAction::Start {
            topic: "Panel".into(),
            event_id: Some(5),
        });
        assert!(!seat.may_publish());
        act(VoiceStageAction::MoveUp {
            username: "bob".into(),
        });
        assert!(seat.may_publish());
        for muted in [true, false] {
            act(VoiceStageAction::Mute {
                username: "bob".into(),
                muted,
            });
            assert_eq!(seat.may_publish(), !muted);
        }
        act(VoiceStageAction::MoveDown {
            username: "bob".into(),
        });
        assert!(!seat.may_publish());
        act(VoiceStageAction::End);
        assert!(seat.may_publish());
        hub.voice_leave("bob").await;
        assert!(!seat.may_publish());
        assert!(Admitted::fixture("bob", SfuTarget::Dm { dm_id: 3 }).may_publish());
        assert!(Admitted::fixture("bob", SfuTarget::P2p { rid: [0; 32] }).may_publish());
    }
}
