use super::*;
use crate::api::access::perms::Perm;
use crate::api::inbox::{InboxKind, list_inbox};
use crate::api::test_util::{add_member, each_db};

#[test]
fn a_room_mute_has_only_the_three_advertised_lifetimes() {
    assert_eq!(restrictions::end("empty", 77).unwrap(), None);
    assert_eq!(restrictions::end("hour", 77).unwrap(), Some(3677));
    assert_eq!(restrictions::end("day", 77).unwrap(), Some(86477));
    assert!(restrictions::end("forever", 77).is_err());
}

async fn setup(state: &AppState) -> (i64, User, User) {
    let db = &state.db;
    for (name, bits) in [
        (
            "organizer",
            Perm::ManageChannels as i64 | Perm::MentionEveryone as i64,
        ),
        ("listener", 0),
    ] {
        crate::db::NewUser::plain(name).add(db).await;
        add_member(db, "rchat", name, i64::from(bits != 0), bits, 1).await;
    }
    let id = sqlx::query_scalar(
        "INSERT INTO channels(server,name,kind,created_at) VALUES('rchat','Room','voice',1) RETURNING id",
    ).fetch_one(db).await.unwrap();
    let _ = state.hub.voice_join("organizer", 1, "rchat", id).await;
    let _ = state.hub.voice_join("listener", 2, "rchat", id).await;
    (
        id,
        crate::db::get_user(db, "organizer").await.unwrap().unwrap(),
        crate::db::get_user(db, "listener").await.unwrap().unwrap(),
    )
}

#[tokio::test]
async fn mute_survives_end_rejoin_and_an_older_expiry_then_lifts() {
    for (state, temp) in each_db("room_control_lifetimes").await {
        let (id, host, member) = setup(&state).await;
        let now = state.clock.unix();
        let channel = seated(&state, &host, id, true).await.unwrap();
        let mute = |span| restrictions::mute(&state, &channel, "organizer", "listener", Some(span));
        assert!(seated(&state, &member, id, true).await.is_err());
        state.hub.voice_stage(
            "organizer",
            id,
            VoiceStageAction::Start {
                topic: "Meeting".into(),
                event_id: None,
            },
        );
        mute("hour").await.unwrap();
        let old = sqlx::query_scalar("SELECT id FROM room_mutes WHERE channel_id=$1")
            .bind(id)
            .fetch_one(&state.db)
            .await
            .unwrap();
        mute("day").await.unwrap();
        state
            .hub
            .voice_stage("organizer", id, VoiceStageAction::End);
        assert!(!state.hub.stage_can_send_audio(id, "listener"));
        state.hub.voice_leave("listener").await;
        state.hub.voice_leave("organizer").await;
        assert!(admit(&state, id, "listener").await.unwrap());
        let _ = state.hub.voice_join("listener", 3, "rchat", id).await;
        joined(&state, id, "listener").await.unwrap();
        let _ = state
            .hub
            .room_control(
                id,
                RoomControl::Mute {
                    username: "listener".into(),
                    revision: old,
                    on: false,
                },
            )
            .await;
        sweep(&state, now + 3601).await.unwrap();
        assert!(!state.hub.stage_can_send_audio(id, "listener"));
        sweep(&state, now + 86410).await.unwrap();
        assert!(state.hub.stage_can_send_audio(id, "listener"));
        assert!(!admit(&state, id, "listener").await.unwrap());
        temp.done(state).await;
    }
}

#[tokio::test]
async fn default_mute_needs_five_continuous_empty_minutes_and_keepout_blocks_only_that_room() {
    for (state, temp) in each_db("room_control_grace").await {
        let (id, host, _) = setup(&state).await;
        let now = state.clock.unix();
        let channel = seated(&state, &host, id, true).await.unwrap();
        restrictions::mute(&state, &channel, "organizer", "listener", Some("empty"))
            .await
            .unwrap();
        state.hub.voice_leave("listener").await;
        state.hub.voice_leave("organizer").await;
        sweep(&state, now).await.unwrap();
        sweep(&state, now + 299).await.unwrap();
        assert!(admit(&state, id, "listener").await.unwrap());
        let _ = state.hub.voice_join("organizer", 3, "rchat", id).await;
        joined(&state, id, "organizer").await.unwrap();
        sweep(&state, now + 305).await.unwrap();
        assert!(admit(&state, id, "listener").await.unwrap());
        let _ = state.hub.voice_join("listener", 4, "rchat", id).await;
        joined(&state, id, "listener").await.unwrap();
        assert!(!state.hub.stage_can_send_audio(id, "listener"));
        restrictions::disconnect(&state, &channel, "organizer", "listener", Some(5))
            .await
            .unwrap();
        assert!(admit(&state, id, "listener").await.is_err());
        assert!(!admit(&state, id + 1, "listener").await.unwrap());
        state.hub.voice_leave("organizer").await;
        sweep(&state, now + 310).await.unwrap();
        sweep(&state, now + 610).await.unwrap();
        assert!(!admit(&state, id, "listener").await.unwrap());
        temp.done(state).await;
    }
}

#[tokio::test]
async fn an_invite_needs_consent_and_lowering_a_hand_starts_a_cooldown() {
    for (state, temp) in each_db("room_control_invites").await {
        let (id, host, listener) = setup(&state).await;
        let _ = start_stage(
            State(state.clone()),
            Authed(host.clone()),
            Path(id),
            Json(StartStage {
                topic: "Announcements".into(),
                notify: Some("everyone".into()),
            }),
        )
        .await
        .unwrap();
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM group_pings g JOIN messages m ON m.id=g.message_id WHERE m.channel_id=$1 AND m.kind='stage_start' AND g.kind='everyone'"
        ).bind(id).fetch_one(&state.db).await.unwrap();
        assert_eq!(count, 1);
        let page = list_inbox(
            State(state.clone()),
            Authed(listener.clone()),
            Query(
                serde_json::from_value(serde_json::json!({"kind":"mentions","unread":true}))
                    .unwrap(),
            ),
        )
        .await
        .unwrap();
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].kind, InboxKind::Everyone);
        assert!(
            start_stage(
                State(state.clone()),
                Authed(host.clone()),
                Path(id),
                Json(StartStage {
                    topic: "Second topic".into(),
                    notify: Some("everyone".into())
                })
            )
            .await
            .is_err()
        );
        state
            .hub
            .voice_stage("listener", id, VoiceStageAction::RaiseHand);
        let _ = lower_hands(
            State(state.clone()),
            Authed(host.clone()),
            Path(id),
            Query(LowerQuery { username: None }),
        )
        .await
        .unwrap();
        assert!(
            restrictions::can_raise(&state, id, "listener")
                .await
                .is_err()
        );
        let _ = offer_speaker(
            State(state.clone()),
            Authed(host.clone()),
            Path(id),
            Json(SpeakerRequest {
                username: "listener".into(),
                how: "invite".into(),
                confirmed: None,
            }),
        )
        .await
        .unwrap();
        assert!(!state.hub.stage_can_send_audio(id, "listener"));
        let status = room_status(State(state.clone()), Authed(listener.clone()), Path(id))
            .await
            .unwrap();
        assert_eq!(status.invited_by.as_deref(), Some("organizer"));
        assert!(status.invited.is_empty() && !status.can_manage && !status.can_announce);
        assert!(
            answer_invite(
                State(state.clone()),
                Authed(listener.clone()),
                Path(id),
                Json(InviteAnswer {
                    accept: true,
                    by: Some("former".into())
                })
            )
            .await
            .is_err()
        );
        assert!(!state.hub.stage_can_send_audio(id, "listener"));
        let _ = answer_invite(
            State(state.clone()),
            Authed(listener),
            Path(id),
            Json(InviteAnswer {
                accept: true,
                by: Some("organizer".into()),
            }),
        )
        .await
        .unwrap();
        assert!(state.hub.stage_can_send_audio(id, "listener"));
        let _ = events::end_event(State(state.clone()), Authed(host), Path(id))
            .await
            .unwrap();
        assert!(!state.hub.stage_live(id));
        temp.done(state).await;
    }
}
