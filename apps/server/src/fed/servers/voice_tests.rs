use super::*;
use crate::api::test_util::{add_member, done, temp_state};
use serde_json::json;

pub(super) const REMOTE: &str = "alice@member.example:8443";
pub(super) const SERVER: &str = "rchat";

pub(super) async fn fixture(state: &AppState) -> i64 {
    let db = &state.db;
    sqlx::query(
        "INSERT INTO fed_people(name,host,username,display_name,profile_at,first_seen,last_seen)
        VALUES($1,'member.example:8443','alice','Alice',0,0,0)",
    )
    .bind(REMOTE)
    .execute(db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO server_fed(server,members_in,updated_at) VALUES($1,'any',0)")
        .bind(SERVER)
        .execute(db)
        .await
        .unwrap();
    add_member(db, SERVER, REMOTE, 0, 0, 0).await;
    db::NewUser::plain("bob").add(db).await;
    add_member(db, SERVER, "bob", 0, 0, 0).await;
    sqlx::query_scalar("INSERT INTO channels(server,name,kind,created_at) VALUES($1,'voice','voice',0) RETURNING id")
        .bind(SERVER).fetch_one(db).await.unwrap()
}

fn enter(channel_id: i64) -> ClientMsg {
    ClientMsg::VoiceJoin {
        channel_id,
        muted: false,
        deafened: false,
    }
}

fn signal(id: i64, to: &str, payload: Value) -> ClientMsg {
    ClientMsg::RtcSignal {
        to: to.into(),
        channel_id: Some(id),
        dm_id: None,
        payload,
    }
}

#[tokio::test]
async fn voice_seat_is_bound_to_the_member_channel_and_virtual_connection() {
    let (state, path) = temp_state("fed_voice_seat").await;
    let id = fixture(&state).await;
    let conn = state.hub.next_conn();
    let other = state.hub.next_conn();
    assert!(
        dispatch(&state, "bob", conn, SERVER, enter(id))
            .await
            .is_err()
    );
    assert!(
        dispatch(&state, "@guest:1234", conn, SERVER, enter(id))
            .await
            .is_err()
    );
    assert!(
        dispatch(&state, REMOTE, conn, "other", enter(id))
            .await
            .is_err()
    );
    dispatch(&state, REMOTE, conn, SERVER, enter(id))
        .await
        .unwrap();
    assert!(still_joined(&state, REMOTE, conn, SERVER, id).await);
    let offer = || {
        signal(
            id,
            "bob",
            json!({"description":{"type":"offer","sdp":"v=0"}}),
        )
    };
    assert!(
        dispatch(&state, REMOTE, conn, SERVER, offer())
            .await
            .is_err()
    );
    let _ = state
        .hub
        .voice_join("bob", state.hub.next_conn(), SERVER, id)
        .await;
    assert!(
        dispatch(&state, REMOTE, other, SERVER, offer())
            .await
            .is_err()
    );
    let mut events = state.hub.subscribe();
    dispatch(&state, REMOTE, conn, SERVER, offer())
        .await
        .unwrap();
    assert!(
        matches!(events.try_recv(), Ok(WsEvent::RtcSignal { from, to, channel_id: Some(cid), dm_id: None, .. })
        if from == REMOTE && to == "bob" && cid == id)
    );
    let answer = WsEvent::RtcSignal {
        from: "bob".into(),
        to: REMOTE.into(),
        channel_id: Some(id),
        dm_id: None,
        payload: json!({"description":{"type":"answer","sdp":"v=0"}}),
    };
    assert!(wants(&state, REMOTE, conn, SERVER, id, &answer));
    assert!(!wants(&state, REMOTE, other, SERVER, id, &answer));
    assert!(!wants(&state, REMOTE, conn, "other", id, &answer));
    assert!(!wants(&state, REMOTE, conn, SERVER, id + 1, &answer));
    for denied in [
        ClientMsg::RtcSignal {
            to: "bob".into(),
            channel_id: Some(id),
            dm_id: Some(id),
            payload: json!({}),
        },
        signal(id, "bob", json!({"candidate":"z".repeat(ws::SIGNAL_MAX)})),
        signal(id + 1, "bob", json!({})),
        signal(id, "@guest:1234", json!({})),
        ClientMsg::CallLeave { dm_id: id },
        ClientMsg::VoiceStage {
            channel_id: id,
            action: VoiceStageAction::MoveUp {
                username: REMOTE.into(),
            },
        },
    ] {
        assert!(
            dispatch(&state, REMOTE, conn, SERVER, denied)
                .await
                .is_err()
        );
    }
    dispatch(&state, REMOTE, other, SERVER, enter(id))
        .await
        .unwrap();
    assert!(!still_joined(&state, REMOTE, conn, SERVER, id).await);
    disconnect(&state, REMOTE, conn).await;
    assert!(still_joined(&state, REMOTE, other, SERVER, id).await);
    sqlx::query("DELETE FROM members WHERE username=$1 AND server=$2")
        .bind(REMOTE)
        .bind(SERVER)
        .execute(&state.db)
        .await
        .unwrap();
    assert!(!still_joined(&state, REMOTE, other, SERVER, id).await);
    assert!(
        dispatch(&state, REMOTE, other, SERVER, offer())
            .await
            .is_err()
    );
    assert!(!state.hub.in_room(SERVER, id, REMOTE));
    done(state, path).await;
}

#[tokio::test]
async fn connect_speak_video_and_account_switches_apply_to_remote_voice() {
    let (state, path) = temp_state("fed_voice_permissions").await;
    let id = fixture(&state).await;
    let conn = state.hub.next_conn();
    let layer = ws::Layer::for_tests();
    sqlx::query("INSERT INTO channel_perms(channel_id,subject,allow,deny) VALUES($1,$2,0,$3)")
        .bind(id)
        .bind(format!("u:{REMOTE}"))
        .bind(held::CONNECT as i64)
        .execute(&state.db)
        .await
        .unwrap();
    assert!(
        dispatch(&state, REMOTE, conn, SERVER, enter(id))
            .await
            .is_err()
    );
    assert!(!access::ws_voice_viewable(layer, &state.db, SERVER, id, REMOTE).await);
    sqlx::query("UPDATE channel_perms SET deny=$1 WHERE channel_id=$2")
        .bind((held::SPEAK | held::VIDEO) as i64)
        .bind(id)
        .execute(&state.db)
        .await
        .unwrap();
    let _ = state
        .hub
        .voice_join("bob", state.hub.next_conn(), SERVER, id)
        .await;
    dispatch(&state, REMOTE, conn, SERVER, enter(id))
        .await
        .unwrap();
    // A voice rules refresh and a timeout ending use the individual lookup.
    // The initial snapshot instead checks the mixed local and remote roster.
    assert!(access::ws_voice_viewable(layer, &state.db, SERVER, id, REMOTE).await);
    let rights = access::ws_voice_rights(layer, &state.db, SERVER, id, REMOTE).await;
    assert!(rights.holds(held::CONNECT));
    assert!(!rights.holds(held::SPEAK));
    assert!(!rights.holds(held::VIDEO));
    let snap = snapshot(&state, SERVER, id, REMOTE, conn).await.unwrap();
    assert!(snap.iter().any(
        |ev| matches!(ev, WsEvent::VoiceMuted { username, muted:true, .. } if username == REMOTE)
    ));
    assert!(!snap.iter().any(
        |ev| matches!(ev, WsEvent::VoiceMuted { username, muted:true, .. } if username == "bob")
    ));
    assert!(
        snapshot(&state, SERVER, id, REMOTE, conn + 1)
            .await
            .is_err()
    );
    let mut rx = state.hub.subscribe();
    dispatch(
        &state,
        REMOTE,
        conn,
        SERVER,
        signal(id, "bob", json!({"muted":false})),
    )
    .await
    .unwrap();
    assert!(
        matches!(rx.try_recv(), Ok(WsEvent::RtcSignal {payload, ..}) if payload["muted"] == true)
    );
    for denied in [
        signal(id, "bob", json!({"cam":true})),
        signal(id, "bob", json!({"screen":true})),
        signal(
            id,
            "bob",
            json!({"sources":{"camera":"0123456789abcdef","screen":null}}),
        ),
        signal(
            id,
            "bob",
            json!({"sources":{"camera":null,"screen":"0123456789abcdef"}}),
        ),
        ClientMsg::VoiceAudio {
            muted: false,
            deafened: false,
            camera: false,
            screen: true,
        },
        ClientMsg::VoiceAudio {
            muted: false,
            deafened: false,
            camera: true,
            screen: false,
        },
    ] {
        assert!(
            dispatch(&state, REMOTE, conn, SERVER, denied)
                .await
                .is_err()
        );
    }
    sqlx::query("DELETE FROM channel_perms WHERE channel_id=$1 AND subject=$2")
        .bind(id)
        .bind(format!("u:{REMOTE}"))
        .execute(&state.db)
        .await
        .unwrap();
    let restored = access::ws_voice_rights(layer, &state.db, SERVER, id, REMOTE).await;
    assert!(restored.holds(held::SPEAK | held::VIDEO));
    let snap = snapshot(&state, SERVER, id, REMOTE, conn).await.unwrap();
    assert!(!snap.iter().any(
        |ev| matches!(ev, WsEvent::VoiceMuted { username, muted:true, .. } if username == REMOTE)
    ));
    dispatch(&state, REMOTE, conn, SERVER, ClientMsg::VoiceLeave)
        .await
        .unwrap();
    assert!(!state.hub.in_room(SERVER, id, REMOTE));
    sqlx::query("INSERT INTO user_policy(uid,key,value,set_at) SELECT uid,'calls','false',1 FROM users WHERE username='bob'")
        .execute(&state.db).await.unwrap();
    assert!(outbound(&state, "bob", &enter(id)).await.is_err());
    assert!(
        outbound(&state, "bob", &ClientMsg::Typing { scope: "c1".into() })
            .await
            .is_ok()
    );
    assert!(
        outbound(&state, "bob", &ClientMsg::VoiceLeave)
            .await
            .is_ok()
    );
    done(state, path).await;
}

#[tokio::test]
async fn screen_switch_revocation_stops_an_existing_remote_publisher() {
    let (state, path) = temp_state("fed_voice_screen").await;
    let id = fixture(&state).await;
    let conn = state.hub.next_conn();
    dispatch(&state, REMOTE, conn, SERVER, enter(id))
        .await
        .unwrap();
    let share = |screen| ClientMsg::VoiceAudio {
        muted: false,
        deafened: false,
        camera: false,
        screen,
    };
    dispatch(&state, REMOTE, conn, SERVER, share(true))
        .await
        .unwrap();
    assert!(snapshot(&state, SERVER, id, REMOTE, conn).await.is_ok());
    sqlx::query("INSERT INTO server_features(server,feature,enabled) VALUES($1,'screen_share',0)")
        .bind(SERVER)
        .execute(&state.db)
        .await
        .unwrap();
    assert!(snapshot(&state, SERVER, id, REMOTE, conn).await.is_err());
    assert!(
        dispatch(&state, REMOTE, conn, SERVER, share(true))
            .await
            .is_err()
    );
    dispatch(&state, REMOTE, conn, SERVER, share(false))
        .await
        .unwrap();
    assert!(snapshot(&state, SERVER, id, REMOTE, conn).await.is_ok());
    crate::api::test_util::site_sets(&state, json!({"screen_share":false})).await;
    assert!(outbound(&state, "bob", &share(true)).await.is_err());
    assert!(outbound(&state, "bob", &share(false)).await.is_ok());
    disconnect(&state, REMOTE, conn).await;
    done(state, path).await;
}

#[test]
fn guest_connection_identifiers_are_local_even_in_voice_snapshots() {
    let guest = "@guest:opaque";
    let roster = WsEvent::VoiceState {
        server: SERVER.into(),
        channel_id: 1,
        users: [REMOTE.to_owned(), guest.to_owned()].into_iter().collect(),
        audio: Some(vec![ws::SeatAudio {
            username: guest.into(),
            muted: true,
            deafened: false,
            camera: false,
            screen: false,
        }]),
    };
    let safe = for_relay(&roster).unwrap();
    assert!(
        matches!(safe.as_ref(), WsEvent::VoiceState { users, audio: Some(audio), .. }
        if users.len() == 1 && users[0] == REMOTE && audio.is_empty())
    );
    let muted = WsEvent::VoiceMuted {
        server: SERVER.into(),
        channel_id: 1,
        username: guest.into(),
        muted: true,
        staff: true,
    };
    assert!(for_relay(&muted).is_none());
    let signal = WsEvent::RtcSignal {
        from: guest.into(),
        to: REMOTE.into(),
        channel_id: Some(1),
        dm_id: None,
        payload: json!({}),
    };
    assert!(for_relay(&signal).is_none());
}
