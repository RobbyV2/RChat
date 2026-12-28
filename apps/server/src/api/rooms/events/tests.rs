use super::*;
use crate::api::admin::{PurgeKind, finish_purge, hide_user_rows};
use crate::api::inbox::{
    InboxKind, InboxPage, InboxReadAll, InboxRef, InboxSource, list_inbox, read_all, read_item,
};
use crate::api::test_util::{add_member, each_db};
use serde_json::json;
use std::sync::Arc;

fn new_event(starts_at: i64) -> NewRoomEvent {
    NewRoomEvent {
        kind: RoomEventKind::Stage,
        location: None,
        repeat_starts: vec![],
        title: "  Town hall  ".into(),
        description: "Open discussion".into(),
        starts_at,
        ends_at: None,
    }
}

#[test]
fn schedule_boundaries_and_patch() {
    let now = 10_000;
    for offset in [299, 365 * 86400 + 1] {
        assert!(new_event(now + offset).validate(now, None).is_err());
    }
    for offset in [300, 365 * 86400] {
        let mut req = new_event(now + offset);
        req.validate(now, None).unwrap();
        assert_eq!(req.title, "Town hall");
        req.ends_at = Some(req.starts_at);
        assert!(req.validate(now, None).is_err());
    }
    let mut req = new_event(now + 900);
    req.title = "x".repeat(121);
    assert!(req.validate(now, None).is_err());
    req.title = "🕒".repeat(120);
    req.description = "a".repeat(1001);
    assert!(req.validate(now, None).is_err());
    let patch: EditRoomEvent = serde_json::from_value(json!({"ends_at":null})).unwrap();
    assert_eq!(patch.ends_at, Some(None));
    let patch: EditRoomEvent = serde_json::from_value(json!({})).unwrap();
    assert_eq!(patch.ends_at, None);
}

async fn setup(state: &AppState) -> (i64, User, User) {
    let db = &state.db;
    for name in ["alice", "bob"] {
        crate::db::NewUser::plain(name).add(db).await;
        let moderator = name == "alice";
        let perms = if moderator {
            Perm::ManageChannels as i64
        } else {
            0
        };
        add_member(db, "rchat", name, i64::from(moderator), perms, 1).await;
    }
    let room = sqlx::query_scalar("INSERT INTO channels(server,name,kind,created_at) VALUES('rchat','Town hall','voice',1) RETURNING id")
        .fetch_one(db).await.unwrap();
    (
        room,
        crate::db::get_user(db, "alice").await.unwrap().unwrap(),
        crate::db::get_user(db, "bob").await.unwrap().unwrap(),
    )
}

async fn inbox(state: &AppState, user: &User) -> InboxPage {
    list_inbox(
        State(state.clone()),
        Authed(user.clone()),
        Query(serde_json::from_value(json!({"kind":"events","unread":true})).unwrap()),
    )
    .await
    .unwrap()
    .0
}

#[tokio::test]
async fn moved_due_then_expired_updates_one_row_and_old_marks_do_not_hide_it() {
    for (state, temp) in each_db("room_event_due").await {
        let (cid, alice, bob) = setup(&state).await;
        let start = state.clock.unix() + 3600;
        let id = create_event(
            State(state.clone()),
            Authed(alice.clone()),
            Path(cid),
            Json(new_event(start)),
        )
        .await
        .unwrap()
        .id;
        let _ = interest(&state, &bob, id, true).await.unwrap();
        for (offset, expected) in [(900, 0), (1801, 1), (2800, 1)] {
            let req = serde_json::from_value(json!({"starts_at":start + offset})).unwrap();
            let _ = edit_event(
                State(state.clone()),
                Authed(alice.clone()),
                Path(id),
                Json(req),
            )
            .await
            .unwrap();
            delivery::run_at(&state, start - 60).await.unwrap();
            let page = inbox(&state, &bob).await;
            assert_eq!(page.items.len(), expected);
            if let Some(item) = page.items.first() {
                assert_eq!(item.kind, InboxKind::EventMoved);
            }
        }
        let moved = inbox(&state, &bob).await;
        let due = start + 2800;
        delivery::run_at(&state, due).await.unwrap();
        let page = inbox(&state, &bob).await;
        assert_eq!(page.items[0].kind, InboxKind::EventDue);
        let until = moved.until.unwrap();
        let mark: InboxReadAll =
            serde_json::from_value(json!({"kind":"events","until":until})).unwrap();
        let _ = read_all(State(state.clone()), Authed(bob.clone()), Json(mark))
            .await
            .unwrap();
        assert_eq!(inbox(&state, &bob).await.items.len(), 1);
        let _ = read_item(
            State(state.clone()),
            Authed(bob.clone()),
            Json(InboxRef {
                source: InboxSource::Event,
                id: page.items[0].id,
            }),
        )
        .await
        .unwrap();
        delivery::run_at(&state, due + GRACE - 1).await.unwrap();
        assert!(inbox(&state, &bob).await.items.is_empty());
        delivery::run_at(&state, due + GRACE).await.unwrap();
        assert_eq!(
            inbox(&state, &bob).await.items[0].kind,
            InboxKind::EventCancelled
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM room_event_pings")
                .fetch_one(&state.db)
                .await
                .unwrap(),
            1
        );
        temp.done(state).await;
    }
}

#[tokio::test]
async fn caps_permissions_cancellation_and_reused_names() {
    for (mut state, temp) in each_db("room_event_access").await {
        let limits = Arc::make_mut(&mut state.limits);
        limits.room_events_max = 1;
        limits.room_event_interest_max = 1;
        let (cid, alice, bob) = setup(&state).await;
        let start = state.clock.unix() + 3600;
        let create = |who: &User| {
            create_event(
                State(state.clone()),
                Authed(who.clone()),
                Path(cid),
                Json(new_event(start)),
            )
        };
        assert!(create(&bob).await.is_err());
        let id = create(&alice).await.unwrap().id;
        assert!(create(&alice).await.is_err());
        for _ in 0..2 {
            assert_eq!(
                interest(&state, &bob, id, true).await.unwrap().interested,
                1
            );
        }
        assert!(interest(&state, &alice, id, true).await.is_err());
        assert_eq!(
            interest(&state, &bob, id, false).await.unwrap().interested,
            0
        );
        let _ = interest(&state, &bob, id, true).await.unwrap();
        assert!(
            interested(
                State(state.clone()),
                Authed(bob.clone()),
                Path(id),
                Query(RoomEventQuery::default())
            )
            .await
            .is_err()
        );
        let _ = cancel_event(State(state.clone()), Authed(alice), Path(id))
            .await
            .unwrap();
        delivery::run_at(&state, start).await.unwrap();
        assert_eq!(
            inbox(&state, &bob).await.items[0].kind,
            InboxKind::EventCancelled
        );
        sqlx::query("UPDATE channels SET restrict_view = 1 WHERE id = $1")
            .bind(cid)
            .execute(&state.db)
            .await
            .unwrap();
        assert!(inbox(&state, &bob).await.items.is_empty());
        assert!(interest(&state, &bob, id, false).await.is_err());
        hide_user_rows(&state, "bob", PurgeKind::User)
            .await
            .unwrap();
        finish_purge(&state, PurgeKind::User, "bob").await.unwrap();
        crate::db::NewUser::plain("bob").add(&state.db).await;
        add_member(&state.db, "rchat", "bob", 0, 0, 1).await;
        sqlx::query("UPDATE channels SET restrict_view = 0 WHERE id = $1")
            .bind(cid)
            .execute(&state.db)
            .await
            .unwrap();
        assert!(inbox(&state, &bob).await.items.is_empty());
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT interested FROM room_events WHERE id = $1")
                .bind(id)
                .fetch_one(&state.db)
                .await
                .unwrap(),
            0
        );
        temp.done(state).await;
    }
}

#[tokio::test]
async fn starting_requires_a_seat_and_links_the_hub_until_end() {
    for (state, temp) in each_db("room_event_live").await {
        let (cid, alice, bob) = setup(&state).await;
        let id = create_event(
            State(state.clone()),
            Authed(alice.clone()),
            Path(cid),
            Json(new_event(state.clock.unix() + 3600)),
        )
        .await
        .unwrap()
        .id;
        let _ = interest(&state, &bob, id, true).await.unwrap();
        let start = || {
            start_event(
                State(state.clone()),
                Authed(alice.clone()),
                Path(cid),
                Json(StartRoomEvent {
                    event_id: id,
                    topic: None,
                    notify: None,
                }),
            )
        };
        assert!(start().await.is_err());
        let _ = state.hub.voice_join("alice", 1, "rchat", cid).await;
        assert_eq!(start().await.unwrap().status, "live");
        assert_eq!(state.hub.live_event(cid), Some(id));
        delivery::run_at(&state, state.clock.unix()).await.unwrap();
        assert_eq!(
            inbox(&state, &bob).await.items[0].kind,
            InboxKind::EventStarted
        );
        let _ = end_event(State(state.clone()), Authed(alice), Path(cid))
            .await
            .unwrap();
        assert!(!state.hub.stage_live(cid));
        let page = server_events(
            State(state.clone()),
            Authed(bob),
            Path("rchat".into()),
            Query(RoomEventQuery::default()),
        )
        .await
        .unwrap();
        assert!(page.events.is_empty());
        temp.done(state).await;
    }
}

#[tokio::test]
async fn a_short_stage_keeps_the_start_job_but_a_quiet_start_sends_nothing() {
    for (state, temp) in each_db("room_event_short").await {
        let (cid, alice, bob) = setup(&state).await;
        let _ = state.hub.voice_join("alice", 1, "rchat", cid).await;
        let now = state.clock.unix();
        for (notify, expected) in [("none", 0), ("interested", 1)] {
            let id = create_event(
                State(state.clone()),
                Authed(alice.clone()),
                Path(cid),
                Json(new_event(now + 3600)),
            )
            .await
            .unwrap()
            .id;
            let _ = interest(&state, &bob, id, true).await.unwrap();
            let _ = start_event(
                State(state.clone()),
                Authed(alice.clone()),
                Path(cid),
                Json(StartRoomEvent {
                    event_id: id,
                    topic: None,
                    notify: Some(notify.into()),
                }),
            )
            .await
            .unwrap();
            let _ = end_event(State(state.clone()), Authed(alice.clone()), Path(cid))
                .await
                .unwrap();
            for _ in 0..2 {
                delivery::run_at(&state, now + 3600).await.unwrap();
                let page = inbox(&state, &bob).await;
                assert_eq!(page.items.len(), expected);
                if let Some(item) = page.items.first() {
                    assert_eq!(item.kind, InboxKind::EventStarted);
                }
            }
        }
        temp.done(state).await;
    }
}
