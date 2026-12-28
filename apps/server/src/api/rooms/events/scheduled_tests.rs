use super::*;
use crate::api::test_util::{add_member, each_db};
use serde_json::{Value, json};
use std::sync::Arc;

fn request(kind: RoomEventKind, start: i64) -> NewRoomEvent {
    NewRoomEvent {
        title: "Orchard gathering".into(),
        description: "An event".into(),
        starts_at: start,
        ends_at: Some(start + 900),
        kind,
        location: (kind == RoomEventKind::External).then(|| "  Community garden  ".into()),
        repeat_starts: vec![],
    }
}

#[test]
fn old_requests_are_stages_and_series_validate_every_occurrence() {
    let old: NewRoomEvent =
        serde_json::from_value(json!({"title":"Stage", "starts_at":900})).unwrap();
    assert_eq!(old.kind, RoomEventKind::Stage);
    assert!(old.repeat_starts.is_empty());
    for kind in [
        RoomEventKind::Voice,
        RoomEventKind::Channel,
        RoomEventKind::External,
    ] {
        let mut one = request(kind, 1000);
        one.ends_at = None;
        assert!(one.validate(1, None).is_err());
    }
    for location in [
        None,
        Some(" ".into()),
        Some("x".repeat(101)),
        Some("two\nlines".into()),
    ] {
        let mut one = request(RoomEventKind::External, 1000);
        one.location = location;
        assert!(one.validate(1, None).is_err());
    }
    let mut one = request(RoomEventKind::Channel, 1000);
    one.location = Some("Elsewhere".into());
    assert!(one.validate(1, None).is_err());
    one.location = None;
    for starts in [
        vec![1000],
        vec![2000, 1999],
        vec![2000, 2000],
        vec![i64::MAX],
        (2000..2012).collect(),
    ] {
        one.repeat_starts = starts;
        assert!(one.validate(1, None).is_err());
    }
    one.repeat_starts = (2000..2011).collect();
    one.validate(1, None).unwrap();
    one.ends_at = Some(253402300799);
    assert!(one.validate(1, None).is_err());
}

async fn setup(state: &AppState) -> (i64, i64, User, User) {
    let db = &state.db;
    crate::db::NewUser::plain("host").add(db).await;
    crate::db::NewUser::plain("guestmember")
        .admin(true)
        .add(db)
        .await;
    add_member(db, "rchat", "host", 1, Perm::ManageChannels as i64, 1).await;
    add_member(db, "rchat", "guestmember", 0, 0, 1).await;
    let text=sqlx::query_scalar("INSERT INTO channels(server,name,kind,created_at) VALUES('rchat','Orchard','text',1) RETURNING id")
        .fetch_one(db).await.unwrap();
    let voice=sqlx::query_scalar("INSERT INTO channels(server,name,kind,created_at) VALUES('rchat','Talk','voice',1) RETURNING id")
        .fetch_one(db).await.unwrap();
    (
        text,
        voice,
        crate::db::get_user(db, "host").await.unwrap().unwrap(),
        crate::db::get_user(db, "guestmember")
            .await
            .unwrap()
            .unwrap(),
    )
}

async fn create(
    state: &AppState,
    user: &User,
    channel: i64,
    req: NewRoomEvent,
) -> Result<RoomEvent, ApiError> {
    create_event(
        State(state.clone()),
        Authed(user.clone()),
        Path(channel),
        Json(req),
    )
    .await
    .map(|v| v.0)
}

async fn edit(state: &AppState, user: &User, id: i64, patch: Value) -> Result<RoomEvent, ApiError> {
    edit_event(
        State(state.clone()),
        Authed(user.clone()),
        Path(id),
        Json(serde_json::from_value(patch).unwrap()),
    )
    .await
    .map(|v| v.0)
}

async fn events(state: &AppState, user: &User) -> RoomEventPage {
    server_events(
        State(state.clone()),
        Authed(user.clone()),
        Path("rchat".into()),
        Query(RoomEventQuery::default()),
    )
    .await
    .unwrap()
    .0
}

#[tokio::test]
async fn a_series_is_atomic_with_independent_edits_reminders_and_audits() {
    for (mut state, temp) in each_db("room_series").await {
        let (text, _, host, member) = setup(&state).await;
        Arc::make_mut(&mut state.limits).room_events_max = 3;
        let start = state.clock.unix() + 3600;
        let mut req = request(RoomEventKind::External, start);
        req.repeat_starts = vec![start + 3600, start + 7200, start + 10800];
        assert!(create(&state, &host, text, req.clone()).await.is_err());
        assert!(events(&state, &host).await.events.is_empty());
        req.repeat_starts.pop();
        let first = create(&state, &host, text, req).await.unwrap();
        assert_eq!(first.location.as_deref(), Some("Community garden"));
        let page = events(&state, &host).await;
        assert!(page.timed);
        assert_eq!(page.events.len(), 3);
        assert_eq!(page.events[0].id, first.id);
        for (i, event) in page.events.iter().enumerate() {
            assert!(event.can_manage);
            assert_eq!(event.kind, RoomEventKind::External);
            assert_eq!(event.starts_at, start + 3600 * i as i64);
            assert_eq!(event.ends_at, Some(event.starts_at + 900));
        }
        let second = page.events[1].id;
        let _ = interest(&state, &member, second, true).await.unwrap();
        let home = upcoming_events(State(state.clone()), Authed(member.clone()))
            .await
            .unwrap();
        assert_eq!(
            home.iter().map(|e| e.mine).collect::<Vec<_>>(),
            [false, true, false]
        );
        assert!(home.iter().all(|e| !e.can_manage));
        assert!(
            edit(&state, &host, second, json!({"ends_at":null}))
                .await
                .is_err()
        );
        edit(&state, &host, second, json!({"location":"Town square"}))
            .await
            .unwrap();
        let updated = events(&state, &member).await;
        assert_eq!(updated.events[1].location.as_deref(), Some("Town square"));
        assert_eq!(updated.events[0].location, first.location);
        assert!(updated.events[1].mine);
        let _ = cancel_event(State(state.clone()), Authed(host), Path(first.id))
            .await
            .unwrap();
        assert_eq!(events(&state, &member).await.events.len(), 2);
        let rows:Vec<String>=sqlx::query_scalar("SELECT action FROM audit_log WHERE target_id=$1 AND actor='host' AND action LIKE 'channel.event_%' ORDER BY id")
            .bind(text).fetch_all(&state.db).await.unwrap();
        assert_eq!(
            rows,
            [
                "channel.event_create",
                "channel.event_create",
                "channel.event_create",
                "channel.event_update",
                "channel.event_cancel"
            ]
        );
        temp.done(state).await;
    }
}

#[tokio::test]
async fn starting_early_keeps_a_timed_event_in_the_calendar_limit() {
    for (mut state, temp) in each_db("timed_capacity").await {
        let (text, _, host, _) = setup(&state).await;
        Arc::make_mut(&mut state.limits).room_events_max = 1;
        let next = || request(RoomEventKind::Channel, state.clock.unix() + 3600);
        let first = create(&state, &host, text, next()).await.unwrap();
        edit(&state, &host, first.id, json!({"status":"live"}))
            .await
            .unwrap();
        assert!(create(&state, &host, text, next()).await.is_err());
        edit(&state, &host, first.id, json!({"status":"ended"}))
            .await
            .unwrap();
        assert!(create(&state, &host, text, next()).await.is_ok());
        temp.done(state).await;
    }
}

#[tokio::test]
async fn timed_events_and_a_real_stage_have_separate_transitions() {
    for (state, temp) in each_db("timed_stage").await {
        let (text, voice, host, member) = setup(&state).await;
        let at = state.clock.unix() + 3600;
        let stage = create(&state, &host, voice, request(RoomEventKind::Stage, at))
            .await
            .unwrap();
        let talk = create(&state, &host, voice, request(RoomEventKind::Voice, at))
            .await
            .unwrap();
        let chat = create(&state, &host, text, request(RoomEventKind::Channel, at))
            .await
            .unwrap();
        let status = |s: &str| json!({"status":s});
        assert!(edit(&state, &host, stage.id, status("live")).await.is_err());
        assert!(
            edit(&state, &member, chat.id, status("live"))
                .await
                .is_err()
        );
        assert!(edit(&state, &host, chat.id, status("ended")).await.is_err());
        assert!(
            edit(
                &state,
                &host,
                chat.id,
                json!({"status":"live","title":"Changed"})
            )
            .await
            .is_err()
        );
        assert!(
            edit(&state, &host, chat.id, json!({"location":"New"}))
                .await
                .is_err()
        );
        for event in [&talk, &chat] {
            let live = edit(&state, &host, event.id, status("live")).await.unwrap();
            assert_eq!(live.status, "live");
            assert!(live.started_at.is_some());
            assert!(edit(&state, &host, event.id, status("live")).await.is_err());
            assert!(
                edit(&state, &host, event.id, json!({"title":"Changed"}))
                    .await
                    .is_err()
            );
            let notice: String = sqlx::query_scalar("SELECT notice FROM room_events WHERE id=$1")
                .bind(event.id)
                .fetch_one(&state.db)
                .await
                .unwrap();
            assert_eq!(notice, "live");
        }
        assert!(!state.hub.stage_live(voice));
        assert!(!finish(&state, voice, talk.id).await.unwrap());
        let _ = state.hub.voice_join("host", 1, "rchat", voice).await;
        let start = |event_id| {
            start_event(
                State(state.clone()),
                Authed(host.clone()),
                Path(voice),
                Json(StartRoomEvent {
                    event_id,
                    topic: None,
                    notify: None,
                }),
            )
        };
        assert!(start(talk.id).await.is_err());
        assert_eq!(start(stage.id).await.unwrap().status, "live");
        assert!(!finish(&state, voice, stage.id).await.unwrap());
        assert!(
            edit(&state, &host, stage.id, status("ended"))
                .await
                .is_err()
        );
        for event in [&talk, &chat] {
            let ended = edit(&state, &host, event.id, status("ended"))
                .await
                .unwrap();
            assert_eq!(ended.status, "ended");
            assert!(edit(&state, &host, event.id, status("live")).await.is_err());
        }
        assert_eq!(state.hub.live_event(voice), Some(stage.id));
        let _ = end_event(State(state.clone()), Authed(host), Path(voice))
            .await
            .unwrap();
        assert!(events(&state, &member).await.events.is_empty());
        temp.done(state).await;
    }
}

#[tokio::test]
async fn ordinary_text_channels_require_membership_view_and_channel_management() {
    for (state, temp) in each_db("channel_schedule").await {
        let (text, voice, host, member) = setup(&state).await;
        let at = state.clock.unix() + 3600;
        let req = request(RoomEventKind::Channel, at);
        assert!(create(&state, &host, voice, req.clone()).await.is_err());
        assert!(
            create(&state, &host, text, request(RoomEventKind::Voice, at))
                .await
                .is_err()
        );
        assert!(create(&state, &member, text, req.clone()).await.is_err());
        let page = events(&state, &host).await;
        assert!(page.manageable.contains(&text) && page.manageable.contains(&voice));
        assert!(
            !managed(
                &state.db,
                room(&state.db, &host, text).await.unwrap().server(),
                "host"
            )
            .await
            .unwrap()
            .contains(&text)
        );
        let event = create(&state, &host, text, req.clone()).await.unwrap();
        sqlx::query("UPDATE members SET is_admin=1, perms=$1 WHERE server='rchat' AND username='guestmember'")
            .bind(Perm::TimeoutMembers as i64).execute(&state.db).await.unwrap();
        let page = events(&state, &member).await;
        assert!(page.manageable.contains(&voice));
        assert!(!page.manageable.contains(&text));
        assert!(create(&state, &member, text, req.clone()).await.is_err());
        sqlx::query("UPDATE channels SET restrict_view=1 WHERE id=$1")
            .bind(text)
            .execute(&state.db)
            .await
            .unwrap();
        assert!(events(&state, &member).await.events.is_empty());
        assert!(interest(&state, &member, event.id, true).await.is_err());
        assert!(
            upcoming_events(State(state.clone()), Authed(member.clone()))
                .await
                .unwrap()
                .is_empty()
        );
        sqlx::query("UPDATE channels SET restrict_view=0,sensitive=1 WHERE id=$1")
            .bind(text)
            .execute(&state.db)
            .await
            .unwrap();
        assert!(events(&state, &host).await.events.is_empty());
        assert!(create(&state, &host, text, req.clone()).await.is_err());
        sqlx::query("UPDATE channels SET sensitive=0,subkind='forum' WHERE id=$1")
            .bind(text)
            .execute(&state.db)
            .await
            .unwrap();
        assert!(events(&state, &host).await.events.is_empty());
        assert!(create(&state, &host, text, req.clone()).await.is_err());
        sqlx::query("UPDATE channels SET subkind='' WHERE id=$1")
            .bind(text)
            .execute(&state.db)
            .await
            .unwrap();
        let _ = interest(&state, &member, event.id, true).await.unwrap();
        let people = || {
            interested(
                State(state.clone()),
                Authed(host.clone()),
                Path(event.id),
                Query(RoomEventQuery::default()),
            )
        };
        assert_eq!(people().await.unwrap().users.len(), 1);
        sqlx::query("UPDATE members SET gate=2 WHERE username='guestmember' AND server='rchat'")
            .execute(&state.db)
            .await
            .unwrap();
        assert!(interest(&state, &member, event.id, true).await.is_err());
        assert!(
            upcoming_events(State(state.clone()), Authed(member.clone()))
                .await
                .unwrap()
                .is_empty()
        );
        assert!(people().await.unwrap().users.is_empty());
        sqlx::query("DELETE FROM members WHERE username='guestmember' AND server='rchat'")
            .execute(&state.db)
            .await
            .unwrap();
        assert!(interest(&state, &member, event.id, true).await.is_err());
        temp.done(state).await;
    }
}

#[tokio::test]
async fn due_but_unprocessed_event_can_end_without_a_late_start_notice() {
    for (state, temp) in each_db("room_job_gap").await {
        let (text, _, host, member) = setup(&state).await;
        let now = state.clock.unix();
        let item = create(
            &state,
            &host,
            text,
            request(RoomEventKind::Channel, now + 3600),
        )
        .await
        .unwrap();
        let _ = interest(&state, &member, item.id, true).await.unwrap();
        sqlx::query("UPDATE room_events SET starts_at=$2,notice='moved' WHERE id=$1")
            .bind(item.id)
            .bind(now - 1)
            .execute(&state.db)
            .await
            .unwrap();
        assert!(
            edit(&state, &host, item.id, json!({"title":"Late"}))
                .await
                .is_err()
        );
        assert!(
            cancel_event(State(state.clone()), Authed(host.clone()), Path(item.id))
                .await
                .is_err()
        );
        assert!(interest(&state, &host, item.id, true).await.is_err());
        let ended = edit(&state, &host, item.id, json!({"status":"ended"}))
            .await
            .unwrap();
        assert_eq!(ended.started_at, Some(now - 1));
        assert_eq!(ended.status, "ended");
        delivery::run_at(&state, now + 1).await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM room_event_pings WHERE event_id=$1")
                .bind(item.id)
                .fetch_one(&state.db)
                .await
                .unwrap(),
            0
        );
        temp.done(state).await;
    }
}
