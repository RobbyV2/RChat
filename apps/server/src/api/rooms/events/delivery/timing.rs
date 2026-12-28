use super::*;
use crate::api::inbox::{InboxKind, InboxPage, list_inbox};
use crate::api::test_util::{add_member, each_db};
use crate::clock::Clock;
use serde_json::json;
use tokio::sync::broadcast::Receiver;

async fn setup(state: &mut AppState) -> (i64, i64) {
    state.clock = Clock::fixed(1_900_000_000);
    for name in ["alice", "bob"] {
        crate::db::NewUser::plain(name).add(&state.db).await;
        let host = name == "alice";
        let permissions = if host { Perm::ManageChannels as i64 } else { 0 };
        add_member(&state.db, "rchat", name, i64::from(host), permissions, 1).await;
    }
    let text = channel(state, "calendar", "text").await;
    let voice = channel(state, "meetup", "voice").await;
    (text, voice)
}

async fn channel(state: &AppState, name: &str, kind: &str) -> i64 {
    sqlx::query_scalar(
        "INSERT INTO channels(server, name, kind, created_at)
         VALUES ('rchat', $1, $2, 1) RETURNING id",
    )
    .bind(name)
    .bind(kind)
    .fetch_one(&state.db)
    .await
    .unwrap()
}

// Seed the durable job and one subscriber independently of the API's minimum lead time.
async fn schedule(state: &AppState, cid: i64, kind: &str, start: i64, end: i64) -> i64 {
    let id = sqlx::query_scalar(
        "INSERT INTO room_events(server, channel_id, kind, location, title, starts_at, ends_at, created_by, created_at, interested)
         VALUES ('rchat', $1, $2, $3, 'Meetup', $4, $5, 'alice', 1, 1) RETURNING id",
    )
    .bind(cid)
    .bind(kind)
    .bind((kind == "external").then_some("Park"))
    .bind(start)
    .bind(end)
    .fetch_one(&state.db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO room_event_interest(event_id, username, created_at) VALUES ($1, 'bob', 1)",
    )
    .bind(id)
    .execute(&state.db)
    .await
    .unwrap();
    id
}

async fn tick(state: &AppState) {
    run_at(state, state.clock.unix()).await.unwrap();
}

async fn inbox(state: &AppState, name: &str) -> InboxPage {
    let user = crate::db::get_user(&state.db, name).await.unwrap().unwrap();
    list_inbox(
        State(state.clone()),
        Authed(user),
        Query(serde_json::from_value(json!({"kind": "events"})).unwrap()),
    )
    .await
    .unwrap()
    .0
}

async fn current(state: &AppState, id: i64) -> RoomEvent {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {EVENT_COLUMNS} FROM room_events WHERE id = $1"
    )))
    .bind(id)
    .fetch_one(&state.db)
    .await
    .unwrap();
    event(&row).unwrap()
}

fn drain(rx: &mut Receiver<WsEvent>) -> Vec<WsEvent> {
    let mut out = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if matches!(ev, WsEvent::RoomEvent { .. } | WsEvent::Inbox { .. }) {
            out.push(ev);
        }
    }
    out
}

#[tokio::test]
async fn every_timed_kind_starts_and_ends_once_without_opening_a_call() {
    for (mut state, temp) in each_db("room_event_timing").await {
        let (text, voice) = setup(&mut state).await;
        let start = state.clock.unix() + 300;
        let end = start + 90;
        let ids = [
            schedule(&state, text, "channel", start, end).await,
            schedule(&state, text, "external", start, end).await,
            schedule(&state, voice, "voice", start, end).await,
        ];
        let mut rx = state.hub.subscribe();
        state.clock.set(start - 1);
        tick(&state).await;
        assert!(drain(&mut rx).is_empty());
        state.clock.advance(1);
        // The revision claim can be raced by another job owner.
        tokio::try_join!(run_at(&state, start), run_at(&state, start)).unwrap();
        let changes = drain(&mut rx);
        assert_eq!(changes.len(), 6);
        for id in ids {
            let item = current(&state, id).await;
            assert_eq!(item.status, "live");
            assert_eq!(item.started_at, Some(start));
            let matching = changes
                .iter()
                .filter(|ev| {
                    matches!(ev,
                        WsEvent::RoomEvent { id: key, event: Some(e), .. }
                            if *key == id && e.status == "live" && !e.mine && !e.can_manage
                                && e.kind == item.kind && e.location == item.location
                    )
                })
                .count();
            assert_eq!(matching, 1);
        }
        assert_eq!(
            changes
                .iter()
                .filter(|ev| matches!(ev,
                    WsEvent::Inbox { username, what, .. } if username == "bob" && what == "live"
                ))
                .count(),
            3
        );
        assert!(!state.hub.stage_live(voice));
        assert!(!state.hub.in_room("rchat", voice, "alice"));
        assert!(!state.hub.in_room("rchat", voice, "bob"));
        let page = inbox(&state, "bob").await;
        assert_eq!(page.items.len(), 3);
        assert!(
            page.items
                .iter()
                .all(|item| item.kind == InboxKind::EventStarted)
        );
        state.clock.set(end - 1);
        tick(&state).await;
        assert!(drain(&mut rx).is_empty());
        state.clock.advance(1);
        tick(&state).await;
        tick(&state).await;
        let changes = drain(&mut rx);
        assert_eq!(changes.len(), 3);
        let audit = sqlx::query_scalar::<_, String>(
            "SELECT details FROM audit_log
             WHERE action = 'channel.event_update' AND actor IS NULL AND staff = 0",
        )
        .fetch_all(&state.db)
        .await
        .unwrap()
        .into_iter()
        .map(|details| serde_json::from_str::<serde_json::Value>(&details).unwrap())
        .collect::<Vec<_>>();
        assert_eq!(audit.len(), 6);
        for id in ids {
            assert_eq!(current(&state, id).await.status, "ended");
            assert!(changes.iter().any(|ev| matches!(ev,
                WsEvent::RoomEvent { id: key, event: None, .. } if *key == id
            )));
            for status in ["live", "ended"] {
                assert!(
                    audit
                        .iter()
                        .any(|entry| entry["event_id"] == id && entry["status"] == status)
                );
            }
        }
        temp.done(state).await;
    }
}

#[tokio::test]
async fn an_elapsed_backlog_is_bounded_and_never_delivers_old_starts() {
    for (mut state, temp) in each_db("room_event_timing_backlog").await {
        let (text, _) = setup(&mut state).await;
        sqlx::query(
            "WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM seq WHERE n <= $2)
             INSERT INTO room_events(server, channel_id, kind, title, status, starts_at,
                                     ends_at, created_at, started_at, notice, notice_at)
             SELECT 'rchat', $1, 'channel', 'Backlog', 'live', 1, n + 1, 1, 1, 'live', 1 FROM seq",
        )
        .bind(text)
        .bind(TRANSITIONS as i64)
        .execute(&state.db)
        .await
        .unwrap();
        let now = state.clock.unix();
        for remaining in [1, 0] {
            advance(&state, now).await.unwrap();
            let jobs: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM room_events WHERE status = 'live' OR notice IS NOT NULL",
            )
            .fetch_one(&state.db)
            .await
            .unwrap();
            assert_eq!(jobs, remaining);
            assert!(!batch(&state, now).await.unwrap());
        }
        temp.done(state).await;
    }
}

#[tokio::test]
async fn recovery_skips_elapsed_jobs_and_catches_up_a_long_running_event() {
    for (mut state, temp) in each_db("room_event_recovery").await {
        let (text, voice) = setup(&mut state).await;
        let start = state.clock.unix();
        let delayed = schedule(&state, voice, "voice", start, start + 10).await;
        let missed = schedule(&state, text, "channel", start + 1, start + 10).await;
        let active = schedule(&state, text, "external", start + 1, start + GRACE * 2).await;
        advance(&state, start).await.unwrap();
        // Lose the worker after committing the start but before the first delivery.
        sqlx::query("UPDATE room_events SET notice = 'moved', notice_at = $1 WHERE id = $2")
            .bind(start)
            .bind(missed)
            .execute(&state.db)
            .await
            .unwrap();
        let mut rx = state.hub.subscribe();
        state.clock.advance(GRACE + 20);
        // Even if these events are outside the next transition batch, neither
        // a superseded move nor a stale start may be sent.
        assert!(!batch(&state, state.clock.unix()).await.unwrap());
        tick(&state).await;
        tick(&state).await;
        let changes = drain(&mut rx);
        assert_eq!(changes.len(), 4);
        for id in [delayed, missed] {
            assert_eq!(current(&state, id).await.status, "ended");
            assert!(changes.iter().any(|ev| matches!(ev,
                WsEvent::RoomEvent { id: key, event: None, .. } if *key == id
            )));
        }
        assert!(current(&state, missed).await.started_at.is_none());
        let event = current(&state, active).await;
        assert_eq!(event.started_at, Some(start + 1));
        assert_eq!(event.status, "live");
        let pings: Vec<(i64, String)> =
            sqlx::query_as("SELECT event_id, what FROM room_event_pings WHERE username = 'bob'")
                .fetch_all(&state.db)
                .await
                .unwrap();
        assert_eq!(pings, [(active, "live".to_owned())]);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn a_timed_voice_event_never_changes_a_live_stage_in_the_same_room() {
    for (mut state, temp) in each_db("room_event_stage_peer").await {
        let (_, voice) = setup(&mut state).await;
        let now = state.clock.unix();
        let stage = schedule(&state, voice, "stage", now, now + 60).await;
        let meeting = schedule(&state, voice, "voice", now + 1, now + 90).await;
        let mut rx = state.hub.subscribe();
        tick(&state).await;
        assert_eq!(current(&state, stage).await.status, "scheduled");
        assert!(!state.hub.stage_live(voice));
        assert_eq!(
            inbox(&state, "bob").await.items[0].kind,
            InboxKind::EventDue
        );
        assert!(matches!(drain(&mut rx).as_slice(),
            [WsEvent::Inbox { username, what, .. }] if username == "bob" && what == "due"
        ));
        let alice = crate::db::get_user(&state.db, "alice")
            .await
            .unwrap()
            .unwrap();
        let _ = state.hub.voice_join("alice", 1, "rchat", voice).await;
        let _ = start_event(
            State(state.clone()),
            Authed(alice),
            Path(voice),
            Json(StartRoomEvent {
                event_id: stage,
                topic: None,
                notify: None,
            }),
        )
        .await
        .unwrap();
        tick(&state).await;
        let page = inbox(&state, "bob").await;
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0].kind, InboxKind::EventStarted);
        assert!(drain(&mut rx).iter().any(|ev| matches!(ev,
            WsEvent::Inbox { username, what, id, .. }
                if username == "bob" && what == "started" && *id == page.items[0].id
        )));
        state.clock.advance(1);
        tick(&state).await;
        assert_eq!(inbox(&state, "bob").await.items.len(), 2);
        state.clock.advance(59);
        tick(&state).await;
        assert_eq!(current(&state, meeting).await.status, "live");
        state.clock.advance(30);
        tick(&state).await;
        assert_eq!(current(&state, meeting).await.status, "ended");
        assert_eq!(current(&state, stage).await.status, "live");
        assert_eq!(state.hub.live_event(voice), Some(stage));
        assert!(state.hub.in_room("rchat", voice, "alice"));
        temp.done(state).await;
    }
}

#[tokio::test]
async fn a_new_restriction_or_block_prevents_a_queued_live_notice() {
    for (mut state, temp) in each_db("room_event_timing_access").await {
        let (text, voice) = setup(&mut state).await;
        let now = state.clock.unix();
        schedule(&state, text, "channel", now, now + 90).await;
        schedule(&state, voice, "voice", now, now + 90).await;
        advance(&state, now).await.unwrap();
        sqlx::query("UPDATE channels SET sensitive = 1 WHERE id = $1")
            .bind(text)
            .execute(&state.db)
            .await
            .unwrap();
        sqlx::query("UPDATE channels SET restrict_view = 1 WHERE id = $1")
            .bind(voice)
            .execute(&state.db)
            .await
            .unwrap();
        let mut rx = state.hub.subscribe();
        tick(&state).await;
        assert!(drain(&mut rx).is_empty());
        schedule(&state, voice, "voice", now, now + 90).await;
        sqlx::query("UPDATE channels SET restrict_view = 0 WHERE id = $1")
            .bind(voice)
            .execute(&state.db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO blocks(blocker, blocked, created_at) VALUES ('bob', 'alice', 1)")
            .execute(&state.db)
            .await
            .unwrap();
        tick(&state).await;
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM room_event_pings")
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert_eq!(count, 0);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn moves_and_cancellations_recheck_the_role_and_membership_before_showing_titles() {
    for (mut state, temp) in each_db("room_event_notice_access").await {
        let (text, voice) = setup(&mut state).await;
        let db = &state.db;
        let host = crate::db::get_user(db, "alice").await.unwrap().unwrap();
        let role: i64 = sqlx::query_scalar(
            "INSERT INTO roles(server, name, color, perms) VALUES ('rchat', 'Guests', '#ffffff', 0) RETURNING id",
        )
        .fetch_one(db)
        .await
        .unwrap();
        for name in ["bob", "carol", "dan", "eve"] {
            if name != "bob" {
                crate::db::NewUser::plain(name).add(db).await;
                add_member(db, "rchat", name, 0, 0, 1).await;
            }
            sqlx::query(
                "INSERT INTO user_roles(server, username, role_id) VALUES ('rchat', $1, $2)",
            )
            .bind(name)
            .bind(role)
            .execute(db)
            .await
            .unwrap();
        }
        for cid in [text, voice] {
            sqlx::query("UPDATE channels SET restrict_view = 1 WHERE id = $1")
                .bind(cid)
                .execute(db)
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO channel_perms(channel_id, subject, can_view) VALUES ($1, $2, 1)",
            )
            .bind(cid)
            .bind(format!("r:{role}"))
            .execute(db)
            .await
            .unwrap();
        }
        let mut rx = state.hub.subscribe();
        let mut ids = Vec::new();
        let start = state.clock.unix() + 3600;
        for (cid, kind) in [
            (text, "channel"),
            (text, "external"),
            (voice, "voice"),
            (voice, "stage"),
        ] {
            let id = schedule(&state, cid, kind, start, start + 3600).await;
            ids.push(id);
            for name in ["carol", "dan", "eve"] {
                let user = crate::db::get_user(db, name).await.unwrap().unwrap();
                let _ = interest(&state, &user, id, true).await.unwrap();
            }
            let patch = serde_json::from_value(json!({"starts_at":start + 1800})).unwrap();
            let _ = edit_event(
                State(state.clone()),
                Authed(host.clone()),
                Path(id),
                Json(patch),
            )
            .await
            .unwrap();
        }
        tick(&state).await;
        let changes = drain(&mut rx);
        for name in ["bob", "carol", "dan", "eve"] {
            let page = inbox(&state, name).await;
            assert_eq!(page.items.len(), ids.len());
            for item in page.items {
                assert_eq!(item.kind, InboxKind::EventMoved);
                assert!(changes.iter().any(|ev| matches!(ev,
                    WsEvent::Inbox { username, server, channel_id, id, title, what }
                        if username == name && server == "rchat" && *id == item.id
                        && title == "Meetup" && what == "moved"
                        && item.scope == Some(format!("c{channel_id}"))
                )));
            }
        }

        for &id in &ids {
            let _ = cancel_event(State(state.clone()), Authed(host.clone()), Path(id))
                .await
                .unwrap();
        }
        // A lost view role, a departure and an onboarding hold must also
        // hide the titles delivered before those restrictions.
        sqlx::query("DELETE FROM user_roles WHERE server = 'rchat' AND username = 'carol'")
            .execute(db)
            .await
            .unwrap();
        sqlx::query("DELETE FROM members WHERE server = 'rchat' AND username = 'dan'")
            .execute(db)
            .await
            .unwrap();
        sqlx::query("UPDATE members SET gate = 2 WHERE server = 'rchat' AND username = 'eve'")
            .execute(db)
            .await
            .unwrap();
        tick(&state).await;
        let changes = drain(&mut rx);
        assert_eq!(changes.len(), 2 * ids.len());
        for id in ids {
            assert!(changes.iter().any(|ev| matches!(ev,
                WsEvent::RoomEvent { id: key, event: None, .. } if *key == id
            )));
        }
        let page = inbox(&state, "bob").await;
        assert_eq!(page.items.len(), 4);
        for item in page.items {
            assert_eq!(item.kind, InboxKind::EventCancelled);
            assert!(changes.iter().any(|ev| matches!(ev,
                WsEvent::Inbox { username, id, title, what, .. }
                    if username == "bob" && *id == item.id && title == "Meetup" && what == "cancelled"
            )));
        }
        for name in ["carol", "dan", "eve"] {
            assert!(inbox(&state, name).await.items.is_empty());
        }
        temp.done(state).await;
    }
}
