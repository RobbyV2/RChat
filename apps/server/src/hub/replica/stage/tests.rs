use super::super::{Audio, Op, Outcome, Replica, VoiceStageAction, WsEvent};

fn join(name: &str, conn: u64) -> Op {
    Op::VoiceJoin {
        user: name.into(),
        conn,
        channel_id: 7,
        server: "town".into(),
        cap: 0,
        addr: None,
        muted: false,
        deafened: false,
    }
}

fn stage(name: &str, action: VoiceStageAction) -> Op {
    Op::VoiceStage {
        user: name.into(),
        channel_id: 7,
        action,
    }
}

fn start() -> Op {
    stage(
        "alice",
        VoiceStageAction::Start {
            topic: "Town hall".into(),
            event_id: Some(5),
        },
    )
}

#[test]
fn guest_leaves_on_start_and_cannot_race_a_new_join() {
    let mut replica = Replica::default();
    let guest = "@guest:0123456789abcdef";
    replica.apply(1, join("alice", 1), 1000);
    replica.apply(1, join(guest, 2), 1001);
    assert!(replica.seated(7, guest));
    let applied = replica.apply(1, start(), 1002);
    assert!(!replica.seated(7, guest));
    assert!(applied.events.iter().any(|ev| matches!(ev,
        WsEvent::VoiceEnded { at, reason }
            if at.channel_id == Some(7) && reason == "Sign in to listen"
            && at.dm_users.as_ref().is_some_and(|names| names.len() == 1 && names[0] == guest)
    )));
    let attempt = replica.apply(1, join(guest, 3), 1003);
    assert!(!matches!(attempt.outcome, Outcome::Ends(_)));
    assert!(!replica.seated(7, guest));
    replica.apply(1, stage("alice", VoiceStageAction::End), 1004);
    replica.apply(1, join(guest, 4), 1005);
    assert!(replica.seated(7, guest));
}

#[test]
fn moderator_mute_survives_a_voice_rejoin_and_is_forgotten_on_member_removal() {
    let mut replica = Replica::default();
    replica.apply(1, join("alice", 1), 1000);
    replica.apply(1, join("bob", 2), 1001);
    replica.apply(1, start(), 1002);
    let up = || {
        stage(
            "alice",
            VoiceStageAction::MoveUp {
                username: "bob".into(),
            },
        )
    };
    replica.apply(1, up(), 1003);
    let audio = |conn| Op::VoiceAudio {
        user: "bob".into(),
        conn,
        muted: false,
        deafened: false,
        camera: true,
        screen: true,
    };
    replica.apply(1, audio(2), 1004);
    assert!(replica.rooms[&7].audio["bob"].screen);
    replica.apply(
        1,
        stage(
            "alice",
            VoiceStageAction::Mute {
                username: "bob".into(),
                muted: true,
            },
        ),
        1005,
    );
    assert_eq!(replica.rooms[&7].audio["bob"], Audio::sound(true, false));
    replica.apply(1, Op::VoiceLeave { user: "bob".into() }, 1006);
    assert!(
        replica.voice_snapshot().iter().all(|ev| {
            !matches!(ev, WsEvent::VoiceStage { stage, .. } if !stage.muted.is_empty())
        })
    );
    replica.apply(1, join("bob", 3), 1007);
    replica.apply(1, up(), 1008);
    replica.apply(1, audio(3), 1009);
    assert!(!replica.stage_can_send_audio(7, "bob"));
    assert_eq!(replica.rooms[&7].audio["bob"], Audio::sound(true, false));
    replica.apply(
        1,
        Op::Broadcast {
            event: WsEvent::MemberLeft {
                server: "town".into(),
                username: "bob".into(),
            },
        },
        1010,
    );
    replica.apply(1, join("bob", 4), 1011);
    replica.apply(1, up(), 1012);
    assert!(replica.stage_can_send_audio(7, "bob"));
}

#[test]
fn the_speaker_queue_follows_arrival_not_username_order() {
    let mut replica = Replica::default();
    replica.apply(1, join("alice", 1), 1000);
    replica.apply(1, join("zoe", 2), 1001);
    replica.apply(1, join("bob", 3), 1002);
    replica.apply(1, start(), 1003);
    replica.apply(1, stage("zoe", VoiceStageAction::RaiseHand), 1004);
    replica.apply(1, stage("bob", VoiceStageAction::RaiseHand), 1005);
    replica.apply(1, stage("zoe", VoiceStageAction::RaiseHand), 1006);
    assert_eq!(replica.rooms[&7].stage.queue(), ["zoe", "bob"]);
}
