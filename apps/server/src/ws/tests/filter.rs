use std::collections::HashMap;

use tokio::time::Instant;

use super::*;
use crate::api::{Member, Message, Settings, UserRef};
use crate::db::now;
use crate::fanout::Topic;
use crate::ws::access::{Access, channel_gate, reauthorize};
use crate::ws::conn::look;
use crate::ws::filter::{on_event, self_grant, track, wants};
use crate::ws::rewrite::presence_snapshot;

#[tokio::test]
async fn poll_updates_respect_the_read_history_floor() {
    let (state, path) = crate::api::test_util::temp_state("ws_poll_floor").await;
    let db = &state.db;
    for name in ["bob", "erin", "nina"] {
        add_user(db, name).await;
    }
    exec(db, "INSERT INTO members(server, username, joined_at) VALUES('rchat', 'bob', 1), ('rchat', 'erin', 500)").await;
    let cid: i64 = sqlx::query("SELECT id FROM channels WHERE server = 'rchat'")
        .fetch_one(db)
        .await
        .unwrap()
        .try_get(0)
        .unwrap();
    let ev = |created_at: i64| WsEvent::PollUpdated {
        at: crate::ws::At {
            server: Some("rchat".to_string()),
            channel_id: Some(cid),
            dm_id: None,
            dm_users: None,
        },
        message_id: 1,
        thread_root_id: None,
        created_at,
        poll: Box::new(crate::api::polls::sample_poll()),
    };
    let conn = state.hub.next_conn();
    let mut bob = Access::new(Some("bob".to_string()), false, set(&["rchat"]));
    let mut erin = Access::new(Some("erin".to_string()), false, set(&["rchat"]));
    let mut guest = Access::new(None, false, HashSet::new());
    guest.subs = set(&["rchat"]);
    for access in [&mut bob, &mut erin, &mut guest] {
        assert_eq!(
            on_event(&state, conn, access, &ev(100)).await,
            Some(true),
            "read history for all"
        );
    }
    sqlx::query("INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history) VALUES($1, 'u:erin', 1, 1, 0)")
        .bind(cid)
        .execute(db)
        .await
        .unwrap();
    let changed = WsEvent::ChannelPermsChanged {
        server: s("rchat"),
        channel_id: cid,
    };
    state.hub.broadcast(changed.clone());
    for access in [&mut bob, &mut erin, &mut guest] {
        track(&changed, access);
    }
    assert_eq!(on_event(&state, conn, &mut bob, &ev(100)).await, Some(true));
    assert_eq!(
        on_event(&state, conn, &mut erin, &ev(100)).await,
        Some(false),
        "a poll from before erin joined"
    );
    assert_eq!(
        on_event(&state, conn, &mut erin, &ev(600)).await,
        Some(true)
    );
    assert_eq!(
        on_event(&state, conn, &mut guest, &ev(100)).await,
        Some(true)
    );
    let dm = WsEvent::PollUpdated {
        at: crate::ws::At {
            server: None,
            channel_id: None,
            dm_id: Some(1),
            dm_users: Some(vec!["bob".to_string(), "erin".to_string()]),
        },
        message_id: 2,
        thread_root_id: None,
        created_at: 1,
        poll: Box::new(crate::api::polls::sample_poll()),
    };
    let mut nina = Access::new(Some("nina".to_string()), false, HashSet::new());
    assert_eq!(on_event(&state, conn, &mut erin, &dm).await, Some(true));
    assert_eq!(on_event(&state, conn, &mut nina, &dm).await, Some(false));
    crate::api::test_util::done(state, path).await;
}

#[tokio::test]
async fn replayed_messages_respect_the_read_history_floor() {
    let (state, path) = crate::api::test_util::temp_state("ws_replay_floor").await;
    let db = &state.db;
    for name in ["bob", "erin"] {
        add_user(db, name).await;
    }
    exec(db, "INSERT INTO members(server, username, joined_at) VALUES('rchat', 'bob', 1), ('rchat', 'erin', 500)").await;
    let cid: i64 = sqlx::query("SELECT id FROM channels WHERE server = 'rchat'")
        .fetch_one(db)
        .await
        .unwrap()
        .try_get(0)
        .unwrap();
    sqlx::query("INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history) VALUES($1, 'u:erin', 1, 1, 0)")
        .bind(cid)
        .execute(db)
        .await
        .unwrap();
    let ev = |created_at: i64| WsEvent::Message {
        at: crate::ws::At {
            server: Some("rchat".to_string()),
            channel_id: Some(cid),
            dm_id: None,
            dm_users: None,
        },
        message: Box::new(Message {
            channel_id: Some(cid),
            dm_id: None,
            created_at,
            edited_at: Some(created_at + 1),
            ..message()
        }),
    };
    let conn = state.hub.next_conn();
    let mut bob = Access::new(Some("bob".to_string()), false, set(&["rchat"]));
    let mut erin = Access::new(Some("erin".to_string()), false, set(&["rchat"]));
    assert_eq!(on_event(&state, conn, &mut bob, &ev(100)).await, Some(true));
    assert_eq!(
        on_event(&state, conn, &mut erin, &ev(100)).await,
        Some(false),
        "a replayed message from before erin joined"
    );
    assert_eq!(
        on_event(&state, conn, &mut erin, &ev(now())).await,
        Some(true)
    );
    let mut expired = ev(now());
    let WsEvent::Message { message, .. } = &mut expired else {
        unreachable!()
    };
    message.expires_at = Some(state.clock.unix());
    let update = WsEvent::MessageUpdated {
        server: Some(s("rchat")),
        channel_id: Some(cid),
        update: Updated::Full {
            message: message.clone(),
        },
        dm_users: Vec::new(),
    };
    for delayed in [expired, update] {
        assert_eq!(
            on_event(&state, conn, &mut bob, &delayed).await,
            Some(false)
        );
    }
    crate::api::test_util::done(state, path).await;
}

async fn schedule_pair(db: &Db, staff: bool) -> (i64, [WsEvent; 2]) {
    use rchat_wire::{RoomEvent, RoomEventKind};

    crate::db::NewUser::plain("reader")
        .admin(staff)
        .add(db)
        .await;
    add_user(db, "other").await;
    for user in ["reader", "other"] {
        crate::api::test_util::add_member(db, "rchat", user, 0, 0, 1).await;
    }
    let channel = insert_id(db,
        "INSERT INTO channels(server, name, kind, created_at) VALUES('rchat', 'event-lobby', 'text', 1) RETURNING id",
    ).await;
    let start = now() + 900;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO room_events(server, channel_id, kind, title, starts_at, ends_at, created_by, created_at)
         VALUES('rchat', $1, 'channel', 'Members only', $2, $3, 'other', 1) RETURNING id"
    ).bind(channel).bind(start).bind(start + 900).fetch_one(db).await.unwrap();
    sqlx::query(
        "INSERT INTO room_event_interest(username, event_id, created_at) VALUES('reader', $1, 1)",
    )
    .bind(id)
    .execute(db)
    .await
    .unwrap();
    sqlx::query("INSERT INTO room_event_pings(username, event_id, what, created_at, stamp) VALUES('reader', $1, 'moved', 2, 77)")
        .bind(id).execute(db).await.unwrap();
    let update = WsEvent::RoomEvent {
        server: s("rchat"),
        channel_id: channel,
        id,
        event: Some(Box::new(RoomEvent {
            id,
            server: s("rchat"),
            channel_id: channel,
            kind: RoomEventKind::Channel,
            location: None,
            title: s("Members only"),
            description: String::new(),
            starts_at: start,
            ends_at: Some(start + 900),
            status: s("scheduled"),
            interested: 1,
            created_by: Some(s("other")),
            created_at: 1,
            started_at: None,
            mine: false,
            can_manage: false,
        })),
    };
    let inbox = WsEvent::Inbox {
        username: s("reader"),
        server: s("rchat"),
        channel_id: channel,
        id: 77,
        title: s("Members only"),
        what: s("moved"),
    };
    (channel, [update, inbox])
}

async fn check_schedule(
    state: &AppState,
    access: &mut Access,
    events: &[WsEvent; 2],
    expected: [bool; 2],
) {
    let conn = state.hub.next_conn();
    for (slot, (event, allowed)) in events.iter().zip(expected).enumerate() {
        assert_eq!(
            on_event(state, conn, access, event).await,
            Some(allowed),
            "schedule delivery slot {slot}"
        );
    }
}

#[tokio::test]
async fn scheduled_events_require_joined_members_even_with_a_waiting_room_or_cached_access() {
    for (state, temp) in crate::api::test_util::each_db("ws_event_gate").await {
        let db = &state.db;
        let (channel, events) = schedule_pair(db, false).await;
        let mut guest = Access::new(None, false, HashSet::new());
        guest.subs = set(&["rchat"]);
        check_schedule(&state, &mut guest, &events, [false, false]).await;
        let mut other = Access::new(Some(s("other")), false, set(&["rchat"]));
        check_schedule(&state, &mut other, &events, [true, false]).await;
        let mut reader = Access::new(Some(s("reader")), false, set(&["rchat"]));
        check_schedule(&state, &mut reader, &events, [true, true]).await;
        let config = serde_json::json!({"enabled":true,"pending_view":"waiting_room","waiting_room":[channel]});
        sqlx::query("INSERT INTO server_onboarding(server, enabled, pending_view, config, updated_at) VALUES('rchat', 1, 'waiting_room', $1, 1)")
            .bind(config.to_string()).execute(db).await.unwrap();
        for (gate, allowed) in [(1_i64, false), (2, false), (3, true), (0, true)] {
            sqlx::query("UPDATE members SET gate=$1 WHERE server='rchat' AND username='reader'")
                .bind(gate)
                .execute(db)
                .await
                .unwrap();
            reader.viewable.insert(channel, (s("rchat"), true, None));
            check_schedule(&state, &mut reader, &events, [allowed, allowed]).await;
        }
        exec(
            db,
            "UPDATE channels SET sensitive=1 WHERE name='event-lobby'",
        )
        .await;
        check_schedule(&state, &mut reader, &events, [false, false]).await;
        exec(
            db,
            "UPDATE channels SET sensitive=0, subkind='forum' WHERE name='event-lobby'",
        )
        .await;
        check_schedule(&state, &mut reader, &events, [false, false]).await;
        exec(
            db,
            "UPDATE channels SET subkind='' WHERE name='event-lobby'",
        )
        .await;
        exec(
            db,
            "DELETE FROM members WHERE server='rchat' AND username='reader'",
        )
        .await;
        check_schedule(&state, &mut reader, &events, [false, false]).await;
        temp.done(state).await;
    }
}

#[tokio::test]
async fn scheduled_events_ignore_staff_grants_and_honor_current_member_rules() {
    for (state, temp) in crate::api::test_util::each_db("ws_event_staff").await {
        let db = &state.db;
        let (channel, events) = schedule_pair(db, true).await;
        exec(
            db,
            "UPDATE channels SET restrict_view=1 WHERE name='event-lobby'",
        )
        .await;
        crate::api::staff_audit::tests::confirmed(db, "reader", "rchat", channel).await;
        let mut reader = Access::new(Some(s("reader")), true, set(&["rchat"]));
        assert_eq!(
            channel_gate(&state, &mut reader, "rchat", channel).await,
            Some(true)
        );
        check_schedule(&state, &mut reader, &events, [false, false]).await;
        sqlx::query(
            "INSERT INTO channel_perms(channel_id, subject, can_view) VALUES($1, 'u:reader', 1)",
        )
        .bind(channel)
        .execute(db)
        .await
        .unwrap();
        check_schedule(&state, &mut reader, &events, [true, true]).await;
        exec(db, "DELETE FROM channel_perms WHERE subject='u:reader'").await;
        check_schedule(&state, &mut reader, &events, [false, false]).await;
        temp.done(state).await;
    }
}

#[tokio::test]
async fn scheduled_events_require_matching_payload_and_current_inbox_receipt() {
    for (state, temp) in crate::api::test_util::each_db("ws_event_receipt").await {
        let db = &state.db;
        let (_, mut events) = schedule_pair(db, false).await;
        let mut reader = Access::new(Some(s("reader")), false, set(&["rchat"]));
        let mut wrong = events.clone();
        if let WsEvent::RoomEvent { event: Some(e), .. } = &mut wrong[0] {
            e.channel_id += 1;
        }
        if let WsEvent::Inbox { id, .. } = &mut wrong[1] {
            *id += 1;
        }
        check_schedule(&state, &mut reader, &wrong, [false, false]).await;
        exec(
            db,
            "INSERT INTO blocks(blocker, blocked, created_at) VALUES('reader', 'other', 1)",
        )
        .await;
        check_schedule(&state, &mut reader, &events, [true, false]).await;
        exec(db, "DELETE FROM blocks WHERE blocker='reader'").await;
        exec(
            db,
            "UPDATE room_event_pings SET seen=1 WHERE username='reader'",
        )
        .await;
        check_schedule(&state, &mut reader, &events, [true, false]).await;
        exec(db, "UPDATE room_events SET status='cancelled'").await;
        check_schedule(&state, &mut reader, &events, [false, false]).await;
        if let WsEvent::RoomEvent { event, .. } = &mut events[0] {
            *event = None;
        }
        check_schedule(&state, &mut reader, &events, [true, false]).await;
        temp.done(state).await;
    }
}

#[tokio::test]
async fn channel_events_need_the_owning_server() {
    let (state, path) = crate::api::test_util::temp_state("ws_owner").await;
    let db = &state.db;
    add_user(db, "bob").await;
    exec(
        db,
        "INSERT INTO servers(name, display_name, created_at) VALUES('a', 'a', 1)",
    )
    .await;
    exec(
        db,
        "INSERT INTO servers(name, display_name, created_at) VALUES('b', 'b', 1)",
    )
    .await;
    exec(
        db,
        "INSERT INTO members(server, username, joined_at) VALUES('b', 'bob', 1)",
    )
    .await;
    let text = insert_id(
        db,
        "INSERT INTO channels(server, name, created_at) VALUES('b', 'chat', 1) RETURNING id",
    )
    .await;
    let talk = insert_id(db, "INSERT INTO channels(server, name, kind, created_at) VALUES('b', 'talk', 'voice', 1) RETURNING id").await;
    let role = insert_id(
        db,
        "INSERT INTO roles(server, name, color, perms) VALUES('b', 'crew', '#fff', 0) RETURNING id",
    )
    .await;
    sqlx::query("INSERT INTO user_roles(server, username, role_id) VALUES('b', 'bob', $1)")
        .bind(role)
        .execute(db)
        .await
        .unwrap();
    sqlx::query("INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history) VALUES($1, $2, 1, 1, 1)")
        .bind(talk)
        .bind(format!("r:{role}"))
        .execute(db)
        .await
        .unwrap();
    crate::api::test_util::restrict_ruled(db).await;
    let mut bob = Access::new(Some(s("bob")), false, set(&["b"]));
    let mut guest = Access::new(None, false, HashSet::new());
    assert_eq!(channel_gate(&state, &mut bob, "a", text).await, Some(false));
    assert_eq!(bob.viewable.get(&text), Some(&(s("b"), true, None)));
    assert_eq!(channel_gate(&state, &mut bob, "b", text).await, Some(true));
    assert_eq!(channel_gate(&state, &mut bob, "a", text).await, Some(false));
    assert_eq!(channel_gate(&state, &mut bob, "b", talk).await, Some(true));
    assert_eq!(
        channel_gate(&state, &mut guest, "b", talk).await,
        Some(false)
    );
    track(&renamed("b", "c"), &mut bob);
    assert!(bob.viewable.is_empty());

    let conn = state.hub.next_conn();
    assert!(
        state
            .hub
            .voice_join("bob", conn, "a", talk)
            .await
            .is_empty()
    );
    evict_unviewable(&state, "a", None).await;
    assert_eq!(state.hub.rooms_in("a", None), vec![(talk, vec![s("bob")])]);
    crate::api::test_util::done(state, path).await;
}

#[test]
fn self_grants_are_recognized() {
    let author = message().author;
    let joined = WsEvent::MemberJoined {
        server: "vault".to_string(),
        member: Box::new(Member {
            user: author,
            is_admin: false,
            is_creator: false,
            online: false,
            perms: 0,
            role_ids: Vec::new(),
            joined_via: None,
            invited_by: None,
            timeout: None,
            profile: None,
        }),
    };
    assert_eq!(self_grant(&joined, Some("alice")), Some("vault"));
    assert_eq!(self_grant(&joined, Some("bob")), None);
    let created = |creator: Option<&str>| WsEvent::ServerCreated {
        server: ServerSummaryLite {
            seal: Default::default(),
            name: "vault".to_string(),
            display_name: "vault".to_string(),
            creator: creator.map(str::to_string),
            has_password: true,
            banner_color: None,
            name_color: None,
            public_read: None,
            guest_voice: false,
            guest_chat: false,
            members_visible: true,
            hide_members: false,
            join_mode: Default::default(),
            listed: true,
            profiles_mode: Default::default(),
            description: None,
            icon_kind: Default::default(),
            icon_image: None,
            joins_paused: None,
            mod_totp: false,
            features: Vec::new(),
        },
    };
    assert_eq!(
        self_grant(&created(Some("alice")), Some("alice")),
        Some("vault")
    );
    assert_eq!(self_grant(&created(None), None), None);
    assert_eq!(self_grant(&created(Some("alice")), None), None);
    let kicked = WsEvent::MemberKicked {
        server: "vault".to_string(),
        username: "alice".to_string(),
        banned: false,
    };
    assert_eq!(self_grant(&kicked, Some("alice")), None);
}

#[tokio::test]
async fn timeout_events_reach_only_the_member_and_moderators() {
    let (state, path) = crate::api::test_util::temp_state("timeout_events").await;
    let db = &state.db;
    for name in ["bob", "carol", "mo", "boss"] {
        add_user_row(db, name).await;
    }
    crate::api::test_util::add_member(db, "rchat", "bob", 0, 0, 0).await;
    crate::api::test_util::add_member(db, "rchat", "carol", 0, 0, 0).await;
    crate::api::test_util::add_member(db, "rchat", "mo", 0, 0, 0).await;
    crate::api::test_util::add_member(db, "rchat", "boss", 1, 0, 0).await;
    let role = insert_id(db, "INSERT INTO roles(server, name, color, perms) VALUES('rchat', 'mods', '#ffffff', 128) RETURNING id").await;
    sqlx::query("INSERT INTO user_roles(server, username, role_id) VALUES('rchat', 'mo', $1)")
        .bind(role)
        .execute(db)
        .await
        .expect("role");
    let ev = WsEvent::MemberTimeout {
        server: s("rchat"),
        username: s("bob"),
        until: Some(now() + 60),
        remaining: 60,
        reason: Some(s("spam")),
    };
    let conn = state.hub.next_conn();
    for (user, site_admin, member, expected) in [
        ("bob", false, true, true),
        ("bob", false, false, true),
        ("mo", false, true, true),
        ("boss", false, true, true),
        ("carol", false, true, false),
        ("root", true, false, false),
    ] {
        let servers = match member {
            true => set(&["rchat"]),
            false => set(&[]),
        };
        let mut access = Access::new(Some(s(user)), site_admin, servers);
        assert_eq!(
            on_event(&state, conn, &mut access, &ev).await,
            Some(expected),
            "{user}"
        );
    }
    let mut guest = Access::new(None, false, set(&[]));
    guest.subs = set(&["rchat"]);
    assert_eq!(on_event(&state, conn, &mut guest, &ev).await, Some(false));
    crate::api::test_util::done(state, path).await;
}

#[test]
fn server_ban_notice_goes_only_to_the_banned_user() {
    let ev = WsEvent::ServerBanned {
        server: s("open"),
        username: s("bob"),
    };
    let none = set(&[]);
    assert!(wants(&ev, Some("bob"), false, &none, &none));
    assert!(!wants(
        &ev,
        Some("carol"),
        false,
        &set(&["open"]),
        &set(&["open"])
    ));
    assert!(!wants(&ev, None, false, &none, &set(&["open"])));
}

fn scheduled_sample() -> crate::api::scheduled::ScheduledMessage {
    crate::api::scheduled::ScheduledMessage {
        id: 1,
        scope: s("c1"),
        channel_id: Some(1),
        dm_id: None,
        thread_root_id: None,
        reply_to: None,
        mention_reply: true,
        content: s("later"),
        media: None,
        poll: None,
        embeds: Vec::new(),
        at: 100,
        next_at: 100,
        status: crate::api::scheduled::ScheduledStatus::Waiting,
        error: None,
        place: None,
        created_at: 1,
        updated_at: 1,
    }
}

#[test]
fn a_notice_reaches_only_its_member() {
    let all = set(&["open"]);
    let ev = WsEvent::Notice {
        username: s("alice"),
        notice: Box::new(crate::api::notices::Notice {
            id: 1,
            server: Some(s("club")),
            channel_id: Some(1),
            kind: crate::api::notices::NoticeKind::Automation,
            text: s("Only you"),
            spans: Some(Vec::new()),
            jump: None,
            created_at: 1,
            seen: false,
        }),
    };
    assert_eq!(
        crate::fanout::route(&ev),
        crate::fanout::Route::To(vec![crate::fanout::Target::User("alice")])
    );
    assert!(wants(&ev, Some("alice"), false, &all, &all));
    for (me, staff) in [(Some("bob"), false), (Some("root"), true), (None, false)] {
        assert!(!wants(&ev, me, staff, &all, &all), "{me:?}");
    }
}

#[test]
fn a_ban_reaches_only_the_banned_account() {
    let all = set(&["open"]);
    let ev = WsEvent::Banned {
        username: s("alice"),
    };
    assert_eq!(
        crate::fanout::route(&ev),
        crate::fanout::Route::To(vec![crate::fanout::Target::User("alice")])
    );
    assert!(wants(&ev, Some("alice"), false, &all, &all));
    for (me, staff) in [(Some("bob"), false), (Some("root"), true), (None, false)] {
        assert!(!wants(&ev, me, staff, &all, &all), "{me:?}");
    }
}

#[test]
fn scheduled_events_reach_only_the_author() {
    let all = set(&["open"]);
    for ev in [
        WsEvent::ScheduledUpdated {
            username: s("alice"),
            scheduled: Box::new(scheduled_sample()),
        },
        WsEvent::ScheduledRemoved {
            username: s("alice"),
            id: 1,
            sent_message_id: None,
        },
    ] {
        assert_eq!(
            crate::fanout::route(&ev),
            crate::fanout::Route::To(vec![crate::fanout::Target::User("alice")])
        );
        assert!(wants(&ev, Some("alice"), false, &all, &all));
        for (me, staff) in [(Some("bob"), false), (Some("root"), true), (None, false)] {
            assert!(!wants(&ev, me, staff, &all, &all), "{me:?}");
        }
    }
}

#[test]
fn a_dm_storage_change_reaches_only_its_participants() {
    let ev = WsEvent::DmUpdated {
        dm_id: 1,
        dm_users: vec![s("alice"), s("bob")],
        seal: crate::api::seal::SealView {
            on: true,
            forced: false,
            own: true,
            server_forced: false,
        },
    };
    let none = set(&[]);
    for (who, site_admin, sees) in [
        (Some("alice"), false, true),
        (Some("bob"), false, true),
        (Some("carol"), false, false),
        (Some("root"), true, false),
        (None, false, false),
    ] {
        assert_eq!(wants(&ev, who, site_admin, &none, &none), sees, "{who:?}");
    }
}

#[tokio::test]
async fn reports_changed_reaches_only_holders() {
    let (state, path) = crate::api::test_util::temp_state("ws_reports_changed").await;
    let db = &state.db;
    for name in ["mo", "boss", "carol", "dave", "narrow"] {
        add_user(db, name).await;
    }
    add_user_row(db, "root").await;
    crate::api::test_util::add_member(db, "rchat", "mo", 0, 0, 0).await;
    crate::api::test_util::add_member(db, "rchat", "carol", 0, 0, 0).await;
    crate::api::test_util::add_member(db, "rchat", "boss", 1, 0, 0).await;
    crate::api::test_util::add_member(db, "rchat", "narrow", 1, 4, 0).await;
    crate::api::test_util::add_member(db, "rchat", "root", 0, 0, 0).await;
    let role = insert_id(db, "INSERT INTO roles(server, name, color, perms) VALUES('rchat', 'mods', '#ffffff', 512) RETURNING id").await;
    sqlx::query("INSERT INTO user_roles(server, username, role_id) VALUES('rchat', 'mo', $1)")
        .bind(role)
        .execute(db)
        .await
        .expect("role");
    let changed = |server: Option<&str>, about: Option<&str>, channel: Option<(i64, bool)>| {
        WsEvent::ReportsChanged {
            server: server.map(s),
            about: about.map(s),
            channel,
        }
    };
    let to_server = changed(Some("rchat"), Some("carol"), None);
    let to_instance = changed(None, Some("carol"), None);
    assert_eq!(
        serde_json::to_value(&to_server).expect("json"),
        serde_json::json!({"type": "reports_changed", "server": "rchat"})
    );
    assert_eq!(
        serde_json::to_value(&to_instance).expect("json"),
        serde_json::json!({"type": "reports_changed", "server": null})
    );
    let conn = state.hub.next_conn();
    for (user, site_admin, member, server, instance) in [
        ("mo", false, true, true, false),
        ("boss", false, true, true, false),
        ("narrow", false, true, false, false),
        ("carol", false, true, false, false),
        ("dave", false, false, false, false),
        ("root", true, true, false, true),
        ("root", true, false, false, true),
    ] {
        let servers = match member {
            true => set(&["rchat"]),
            false => set(&[]),
        };
        let mut access = Access::new(Some(s(user)), site_admin, servers);
        access.subs = set(&["rchat"]);
        assert_eq!(
            on_event(&state, conn, &mut access, &to_server).await,
            Some(server),
            "{user}, member {member}: a server report"
        );
        assert_eq!(
            on_event(&state, conn, &mut access, &to_instance).await,
            Some(instance),
            "{user}: an instance report"
        );
    }
    let mut guest = Access::new(None, false, set(&[]));
    guest.subs = set(&["rchat"]);
    for ev in [&to_server, &to_instance] {
        assert_eq!(on_event(&state, conn, &mut guest, ev).await, Some(false));
    }

    let member =
        |user: &str, site_admin: bool| Access::new(Some(s(user)), site_admin, set(&["rchat"]));
    for (about, mo, boss) in [("mo", false, true), ("boss", true, false)] {
        let ev = changed(Some("rchat"), Some(about), None);
        assert_eq!(
            on_event(&state, conn, &mut member("mo", false), &ev).await,
            Some(mo),
            "a report about {about}, for mo"
        );
        assert_eq!(
            on_event(&state, conn, &mut member("boss", false), &ev).await,
            Some(boss),
            "a report about {about}, for boss"
        );
    }
    let about_root = changed(None, Some("root"), None);
    assert_eq!(
        on_event(&state, conn, &mut member("root", true), &about_root).await,
        Some(false),
        "nor a report to the instance about the one who handles them"
    );

    let open = insert_id(
        db,
        "INSERT INTO channels(server, name, created_at) VALUES('rchat', 'lounge', 0) RETURNING id",
    )
    .await;
    let closed = insert_id(db, "INSERT INTO channels(server, name, restrict_view, created_at) VALUES('rchat', 'ops', 1, 0) RETURNING id").await;
    let gone = closed + 1000;
    for (channel, mo, boss, what) in [
        ((open, false), true, true, "an open channel"),
        ((closed, true), false, true, "a channel mo can't view"),
        ((gone, true), false, true, "a private channel that is gone"),
        ((gone, false), true, true, "an open channel that is gone"),
    ] {
        let ev = changed(Some("rchat"), Some("carol"), Some(channel));
        assert_eq!(
            on_event(&state, conn, &mut member("mo", false), &ev).await,
            Some(mo),
            "{what}, for mo"
        );
        assert_eq!(
            on_event(&state, conn, &mut member("boss", false), &ev).await,
            Some(boss),
            "{what}, for someone who manages channels"
        );
    }
    sqlx::query("INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history) VALUES($1, 'u:mo', 1, 1, 1)")
        .bind(closed)
        .execute(db)
        .await
        .expect("rule");
    let ev = changed(Some("rchat"), Some("carol"), Some((closed, true)));
    assert_eq!(
        on_event(&state, conn, &mut member("mo", false), &ev).await,
        Some(true),
        "once mo may view the channel"
    );
    crate::api::test_util::done(state, path).await;
}

#[tokio::test]
async fn automations_changed_reaches_only_members_who_manage_automations() {
    let (state, path) = crate::api::test_util::temp_state("ws_automations_changed").await;
    let db = &state.db;
    for name in ["builder", "boss", "plain", "held"] {
        add_user(db, name).await;
    }
    add_user_row(db, "root").await;
    for (name, admin) in [("builder", 0), ("boss", 1), ("plain", 0), ("held", 0)] {
        crate::api::test_util::add_member(db, "rchat", name, admin, 0, 0).await;
    }
    let role = insert_id(db, "INSERT INTO roles(server, name, color, perms) VALUES('rchat', 'builders', '#ffffff', 2048) RETURNING id").await;
    for name in ["builder", "held"] {
        sqlx::query("INSERT INTO user_roles(server, username, role_id) VALUES('rchat', $1, $2)")
            .bind(name)
            .bind(role)
            .execute(db)
            .await
            .expect("role");
    }
    sqlx::query("UPDATE members SET gate = 2 WHERE username = 'held'")
        .execute(db)
        .await
        .expect("held");
    let timers = insert_id(db, "INSERT INTO roles(server, name, color, perms) VALUES('rchat', 'timers', '#ffffff', 128) RETURNING id").await;
    for name in ["builder", "held"] {
        sqlx::query("INSERT INTO user_roles(server, username, role_id) VALUES('rchat', $1, $2)")
            .bind(name)
            .bind(timers)
            .execute(db)
            .await
            .expect("role");
    }
    for (name, sees) in [("builder", true), ("held", false), ("plain", false)] {
        let seen = crate::api::access::ws_sees_timeouts(
            crate::ws::Layer::for_tests(),
            db,
            "rchat",
            name,
            false,
        )
        .await
        .expect("timeouts audience");
        assert_eq!(seen, sees, "{name} and timeout events");
    }
    let ev = WsEvent::AutomationsChanged {
        server: s("rchat"),
        version: 3,
    };
    assert_eq!(
        serde_json::to_value(&ev).expect("json"),
        serde_json::json!({"type": "automations_changed", "server": "rchat", "version": 3})
    );
    let commands = WsEvent::CommandsChanged {
        server: s("rchat"),
        version: 3,
    };
    assert_eq!(
        serde_json::to_value(&commands).expect("json"),
        serde_json::json!({"type": "commands_changed", "server": "rchat", "version": 3})
    );
    let conn = state.hub.next_conn();
    for (user, site_admin, member, sees) in [
        ("builder", false, true, true),
        ("boss", false, true, true),
        ("plain", false, true, false),
        ("held", false, true, false),
        ("root", true, false, false),
    ] {
        let servers = match member {
            true => set(&["rchat"]),
            false => set(&[]),
        };
        let mut access = Access::new(Some(s(user)), site_admin, servers);
        assert_eq!(
            on_event(&state, conn, &mut access, &commands).await,
            Some(member),
            "{user}"
        );
        access.subs = set(&["rchat"]);
        assert_eq!(
            on_event(&state, conn, &mut access, &ev).await,
            Some(sees),
            "{user}"
        );
    }
    let mut guest = Access::new(None, false, set(&[]));
    guest.subs = set(&["rchat"]);
    assert_eq!(on_event(&state, conn, &mut guest, &ev).await, Some(false));
    assert_eq!(
        on_event(&state, conn, &mut guest, &commands).await,
        Some(false)
    );
    crate::api::test_util::done(state, path).await;
}

fn every_event() -> Vec<WsEvent> {
    let dm = || Some(vec![s("alice"), s("bob")]);
    let chan = Channel {
        id: 1,
        name: s("c"),
        kind: ChannelKind::Text,
        slowmode_seconds: 0,
        disappear_seconds: None,
        user_limit: 0,
        member_posts: true,
        announcement: false,
        auto_publish: false,
        follows_max: None,
        follows: None,
        followers: None,
        sensitive: false,
        text_only: false,
        restrict_view: false,
        restrict_send: false,
        topic: None,
        category_id: None,
        position: 0,
        features: Vec::new(),
        perm_sync: false,
        my_perms: None,
    };
    let mut evs = Vec::new();
    for server in [Some(s("a")), Some(s("b")), None] {
        let dm_users = match server {
            Some(_) => None,
            None => dm(),
        };
        evs.push(WsEvent::Message {
            at: crate::ws::At {
                server: server.clone(),
                channel_id: Some(1),
                dm_id: None,
                dm_users: dm_users.clone(),
            },
            message: Box::new(message()),
        });
        evs.push(WsEvent::MessageUpdated {
            server: server.clone(),
            channel_id: server.as_ref().map(|_| 1),
            update: Updated::full(message()),
            dm_users: dm_users.clone().unwrap_or_default(),
        });
        evs.push(WsEvent::PollUpdated {
            at: crate::ws::At {
                server: server.clone(),
                channel_id: server.as_ref().map(|_| 1),
                dm_id: None,
                dm_users: dm_users.clone(),
            },
            message_id: 1,
            thread_root_id: None,
            created_at: 1,
            poll: Box::new(crate::api::polls::sample_poll()),
        });
        evs.push(WsEvent::MessageDeleted {
            at: crate::ws::At {
                server: server.clone(),
                channel_id: Some(1),
                dm_id: None,
                dm_users: dm_users.clone(),
            },
            id: 1,
            thread_root_id: None,
            notice: Some(false),
        });
        evs.push(WsEvent::MessagesDeleted {
            at: crate::ws::At {
                server: server.clone(),
                channel_id: server.as_ref().map(|_| 1),
                dm_id: None,
                dm_users: dm_users.clone(),
            },
            thread_root_id: None,
            ids: vec![1, 2],
            created: vec![1, 2],
            notices: Some(Vec::new()),
        });
        evs.push(WsEvent::MediaRemoved {
            at: crate::ws::At {
                server: server.clone(),
                channel_id: Some(1),
                dm_id: None,
                dm_users: dm_users.clone(),
            },
            message_id: 1,
            removed_by_author: false,
        });
        evs.push(WsEvent::EmbedsResolved {
            at: crate::ws::At {
                server: server.clone(),
                channel_id: Some(1),
                dm_id: None,
                dm_users: dm_users.clone(),
            },
            message_id: 1,
            embeds: Vec::new(),
        });
        evs.push(WsEvent::EmbedsRemoved {
            at: crate::ws::At {
                server: server.clone(),
                channel_id: Some(1),
                dm_id: None,
                dm_users: dm_users.clone(),
            },
            message_id: 1,
            ord: 0,
            banner: false,
        });
        evs.push(WsEvent::VoiceEnded {
            at: crate::ws::At {
                server,
                channel_id: Some(1),
                dm_id: None,
                dm_users,
            },
            reason: s("r"),
        });
    }
    for server in ["a", "b", "z"] {
        for user in ["alice", "bob"] {
            evs.extend([
                joined(server, user),
                WsEvent::MemberLeft {
                    server: s(server),
                    username: s(user),
                },
                WsEvent::MemberKicked {
                    server: s(server),
                    username: s(user),
                    banned: true,
                },
                WsEvent::MembersPurged {
                    server: s(server),
                    usernames: crate::bounded::Bounded::cut(vec![s(user)]),
                },
                WsEvent::AdminChanged {
                    server: s(server),
                    username: s(user),
                    is_admin: true,
                    perms: 1,
                },
                WsEvent::MemberRolesChanged {
                    server: s(server),
                    username: s(user),
                    role_ids: vec![1, 2],
                },
                WsEvent::ServerCreated {
                    server: ServerSummaryLite {
                        creator: Some(s(user)),
                        ..lite(server)
                    },
                },
                WsEvent::PresenceMode {
                    username: s(user),
                    appear_offline: true,
                    seq: 0,
                },
                WsEvent::ReadUpdated {
                    username: s(user),
                    scope: s("c1"),
                    last_read: 1,
                    pings_until: 0,
                },
                WsEvent::TokensRevoked { username: s(user) },
                WsEvent::DmClosed {
                    username: s(user),
                    dm_id: 1,
                },
                WsEvent::DmReopened {
                    username: s(user),
                    dm_id: 1,
                },
                WsEvent::GroupPingsSeen {
                    username: s(user),
                    scope: s("c1"),
                    message_ids: vec![1],
                },
                WsEvent::UserBlocked {
                    username: s(user),
                    blocked: crate::api::blocks::BlockedUser {
                        user: crate::api::missing_user("x"),
                        blocked_at: 1,
                    },
                },
                WsEvent::UserUnblocked {
                    username: s(user),
                    blocked: s("x"),
                },
                WsEvent::PollVoted {
                    username: s(user),
                    message_id: 1,
                },
                WsEvent::BulkDeleteProgress {
                    username: s(user),
                    job: crate::api::bulk_delete::BulkJob {
                        id: 1,
                        scope: s("c1"),
                        status: crate::api::bulk_delete::JobStatus::Running,
                        deleted: 0,
                        skipped: 0,
                        estimate: 1,
                        created_at: 1,
                        finished_at: None,
                        error: None,
                    },
                },
                WsEvent::ScheduledUpdated {
                    username: s(user),
                    scheduled: Box::new(scheduled_sample()),
                },
                WsEvent::ScheduledRemoved {
                    username: s(user),
                    id: 1,
                    sent_message_id: Some(2),
                },
                WsEvent::FriendRequestAdded {
                    username: s(user),
                    request: crate::api::friends::FriendRequest {
                        user: crate::api::missing_user("x"),
                        created_at: 1,
                        incoming: true,
                    },
                },
                WsEvent::FriendRequestRemoved {
                    username: s(user),
                    other: s("x"),
                },
                WsEvent::FriendAdded {
                    username: s(user),
                    friend: crate::api::friends::Friend {
                        user: crate::api::missing_user("x"),
                        since: 1,
                        online: false,
                    },
                },
                WsEvent::FriendRemoved {
                    username: s(user),
                    friend: s("x"),
                },
                WsEvent::FriendPresence {
                    username: s(user),
                    friend: s("x"),
                    online: true,
                },
                WsEvent::PrivacyChanged {
                    username: s(user),
                    privacy: crate::api::friends::Privacy::default(),
                },
                WsEvent::RtcSignal {
                    to: s(user),
                    from: s("x"),
                    channel_id: None,
                    dm_id: Some(1),
                    payload: serde_json::Value::Null,
                },
                WsEvent::P2pAvailability {
                    hoster: s(user),
                    peer_id: None,
                    ids: crate::bounded::Bounded::cut(Vec::new()),
                    online: false,
                    scope_servers: vec![s(server)],
                    scope_users: vec![s("carol")],
                },
                WsEvent::Banned { username: s(user) },
                WsEvent::UserUpdated {
                    user: UserRef {
                        username: s(user),
                        ..message().author
                    },
                    scope: UserScope {
                        servers: vec![s(server)],
                        views: Vec::new(),
                        users: vec![s("carol")],
                    },
                },
                WsEvent::UserUpdated {
                    user: UserRef {
                        username: s(user),
                        ..message().author
                    },
                    scope: UserScope {
                        servers: Vec::new(),
                        views: vec![s(server)],
                        users: Vec::new(),
                    },
                },
            ]);
        }
        evs.extend([
            WsEvent::ChannelCreated {
                server: s(server),
                channel: chan.clone(),
            },
            WsEvent::ChannelRenamed {
                server: s(server),
                channel: chan.clone(),
            },
            WsEvent::ChannelDeleted {
                server: s(server),
                channel_id: 1,
                rules: None,
            },
            WsEvent::RolesChanged { server: s(server) },
            WsEvent::RoleUpdated {
                server: s(server),
                role: crate::api::Role {
                    requires_totp: false,
                    id: 1,
                    name: s("mods"),
                    color: s("#112233"),
                    perms: 0,
                    mentionable: false,
                    position: 1,
                    display_position: None,
                    hoist: true,
                    icon: None,
                    color_names: true,
                    disappear_seconds: None,
                },
            },
            WsEvent::RolesReordered {
                server: s(server),
                order: vec![2, 1],
                display: vec![None, Some(3)],
                version: 4,
            },
            WsEvent::ChannelPermsChanged {
                server: s(server),
                channel_id: 1,
            },
            WsEvent::ChannelsPermsChanged {
                server: s(server),
                channel_ids: vec![1, 2],
            },
            WsEvent::VoiceState {
                server: s(server),
                channel_id: 1,
                users: crate::bounded::Bounded::cut(Vec::new()),
                audio: None,
            },
            WsEvent::VoiceAudio {
                server: s(server),
                channel_id: 1,
                username: s("x"),
                muted: true,
                deafened: false,
                camera: false,
                screen: false,
            },
            WsEvent::ServerCreated {
                server: lite(server),
            },
            renamed(server, "q"),
            renamed("q", server),
            WsEvent::ServerDeleted { name: s(server) },
        ]);
    }
    evs.extend([
        WsEvent::CallState {
            dm_id: 1,
            dm_users: vec![s("alice"), s("bob")],
            state: CallPhase::Ringing,
            from: s("alice"),
            kind: CallKind::Rtc,
            video: false,
            call_id: None,
            answered_at: None,
            peers: Vec::new(),
            relays: Vec::new(),
        },
        WsEvent::CallState {
            dm_id: 1,
            dm_users: vec![s("alice"), s("bob")],
            state: CallPhase::Active,
            from: s("alice"),
            kind: CallKind::P2p,
            video: false,
            call_id: Some(s("c")),
            answered_at: Some(5),
            peers: vec![CallPeer {
                user: s("alice"),
                peer_id: s("pa"),
            }],
            relays: Vec::new(),
        },
        WsEvent::DmCreated {
            dm_id: 1,
            dm_users: vec![s("bob"), s("carol")],
        },
        WsEvent::DmUpdated {
            dm_id: 1,
            dm_users: vec![s("bob"), s("carol")],
            seal: crate::api::seal::SealView {
                on: true,
                forced: false,
                own: true,
                server_forced: false,
            },
        },
        WsEvent::UserUpdated {
            user: message().author,
            scope: UserScope::default(),
        },
        WsEvent::UserRegistered {
            user: message().author,
        },
        WsEvent::SettingsChanged {
            settings: crate::api::PublicSettings {
                encryption_required: false,
                encryption_ready: s("ready"),
                settings: Settings {
                    profanity_filter: false,
                    ..Settings::DENY
                },
                guest_servers: Vec::new(),
                e2ee_compliance_key: None,
            },
        },
        WsEvent::Error {
            request: None,
            message: s("e"),
            reason: None,
        },
        WsEvent::P2pHosted {
            live: crate::bounded::Bounded::cut(Vec::new()),
            checked: crate::bounded::Bounded::cut(Vec::new()),
            key: s("k"),
            peer_id: s("p"),
            now: 1,
        },
        WsEvent::P2pPeer {
            message_id: 1,
            peer_id: Some(s("p")),
            token: Some(s("t")),
            expires_at: Some(2),
            error: None,
            relays: Vec::new(),
        },
        WsEvent::UserShown {
            username: s("alice"),
            online: true,
        },
        WsEvent::Resync,
    ]);
    evs
}

#[test]
fn routing_reaches_everyone_who_wants_an_event() {
    let mut alice = Access::new(Some(s("alice")), false, set(&["a"]));
    alice.subs = set(&["b"]);
    alice.viewing = Some(s("a"));
    let mut admin = Access::new(Some(s("bob")), true, set(&["b"]));
    admin.viewing = Some(s("b"));
    let mut guest = Access::new(None, false, HashSet::new());
    guest.subs = set(&["a"]);
    let mut held = Access::new(Some(s("carol")), false, set(&["a"]));
    held.retry.at = Some(Instant::now());
    let lurker = Access::new(Some(s("dave")), false, set(&["a", "b"]));
    let mut checked = 0;
    for access in [&alice, &admin, &guest, &held, &lurker] {
        let topics = access.topics();
        for ev in every_event() {
            if !access.wants(&ev) {
                continue;
            }
            checked += 1;
            let routed = match crate::fanout::route(&ev) {
                crate::fanout::Route::Everyone => true,
                crate::fanout::Route::To(targets) => targets.iter().any(|t| reaches(t, &topics)),
            };
            let viewer_only = match &ev {
                WsEvent::PresenceChanged { .. } => true,
                WsEvent::UserUpdated { user, scope } => {
                    !scope.views.is_empty() && access.user.as_ref() != Some(&user.username)
                }
                _ => false,
            };
            assert!(
                routed || viewer_only,
                "{:?} misses {}",
                access.user,
                to_bus_json(&ev).unwrap()
            );
        }
    }
    assert!(checked > 100);
    let presence = |server: &str| WsEvent::PresenceChanged {
        server: s(server),
        username: s("x"),
        online: true,
        online_count: 1,
    };
    fn viewers(ev: &WsEvent) -> Vec<crate::fanout::Target<'_>> {
        match crate::fanout::route(ev) {
            crate::fanout::Route::To(targets) => targets,
            crate::fanout::Route::Everyone => panic!("presence is never global"),
        }
    }
    assert!(
        viewers(&presence("a"))
            .iter()
            .any(|t| reaches(t, &alice.topics()))
    );
    assert!(
        viewers(&presence("b"))
            .iter()
            .any(|t| reaches(t, &alice.topics()))
    );
    assert!(
        viewers(&presence("a"))
            .iter()
            .any(|t| reaches(t, &guest.topics()))
    );
    assert!(
        !viewers(&presence("a"))
            .iter()
            .any(|t| reaches(t, &lurker.topics()))
    );
    assert!(!lurker.wants(&WsEvent::UserRegistered {
        user: message().author
    }));
}

#[tokio::test]
async fn shared_channel_cache_follows_permission_events() {
    let (state, path) = crate::api::test_util::temp_state("ws_channel_cache").await;
    let db = &state.db;
    add_user(db, "bob").await;
    exec(
        db,
        "INSERT INTO members(server, username, joined_at) VALUES('rchat', 'bob', 1)",
    )
    .await;
    let text = general(db).await;
    let mut bob = Access::new(Some(s("bob")), false, set(&["rchat"]));
    let mut guest = Access::new(None, false, set(&[]));
    assert_eq!(
        channel_gate(&state, &mut bob, "rchat", text).await,
        Some(true)
    );
    assert_eq!(
        channel_gate(&state, &mut guest, "rchat", text).await,
        Some(true)
    );
    assert_eq!(state.hub.channels().len(), 1);
    sqlx::query("INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history) VALUES($1, 'r:999', 1, 1, 1)")
        .bind(text)
        .execute(db)
        .await
        .unwrap();
    crate::api::test_util::restrict_ruled(db).await;
    let mut late = Access::new(Some(s("bob")), false, set(&["rchat"]));
    assert_eq!(
        channel_gate(&state, &mut late, "rchat", text).await,
        Some(true)
    );
    state.hub.broadcast(WsEvent::ChannelPermsChanged {
        server: s("rchat"),
        channel_id: text,
    });
    let changed = WsEvent::ChannelPermsChanged {
        server: s("rchat"),
        channel_id: text,
    };
    track(&changed, &mut bob);
    track(&changed, &mut guest);
    assert_eq!(
        channel_gate(&state, &mut bob, "rchat", text).await,
        Some(false)
    );
    assert_eq!(
        channel_gate(&state, &mut guest, "rchat", text).await,
        Some(false)
    );
    let roles = WsEvent::RolesChanged { server: s("other") };
    track(&roles, &mut bob);
    assert_eq!(bob.viewable.len(), 1);
    track(
        &WsEvent::RolesReordered {
            server: s("rchat"),
            order: Vec::new(),
            display: Vec::new(),
            version: 1,
        },
        &mut bob,
    );
    assert_eq!(
        bob.viewable.len(),
        1,
        "a new role order changes no channel access"
    );
    let roles_of = |username: &str| WsEvent::MemberRolesChanged {
        server: s("rchat"),
        username: s(username),
        role_ids: vec![1],
    };
    track(&roles_of("carol"), &mut bob);
    assert_eq!(
        bob.viewable.len(),
        1,
        "another member's roles change nothing this connection can see"
    );
    track(&roles_of("bob"), &mut bob);
    assert!(bob.viewable.is_empty(), "its own roles do");
    assert_eq!(
        channel_gate(&state, &mut bob, "rchat", text).await,
        Some(false)
    );
    let copies = |ids: Vec<i64>| WsEvent::ChannelsPermsChanged {
        server: s("rchat"),
        channel_ids: ids,
    };
    track(&copies(vec![text + 1000]), &mut bob);
    assert_eq!(
        bob.viewable.len(),
        1,
        "other channels' rules change nothing here"
    );
    track(&copies(vec![text + 1000, text]), &mut bob);
    assert!(
        bob.viewable.is_empty(),
        "the listed channels are checked again"
    );
    assert_eq!(
        channel_gate(&state, &mut bob, "rchat", text).await,
        Some(false)
    );
    track(&WsEvent::RolesChanged { server: s("rchat") }, &mut bob);
    assert!(bob.viewable.is_empty());
    exec(db, "DELETE FROM channel_perms").await;
    for (sql, open) in [
        (
            "UPDATE channels SET restrict_view = 0, restrict_send = 1",
            true,
        ),
        (
            "UPDATE channels SET restrict_view = 1, restrict_send = 0",
            false,
        ),
        (
            "UPDATE channels SET restrict_view = 0, restrict_send = 0",
            true,
        ),
    ] {
        exec(db, sql).await;
        state.hub.broadcast(changed.clone());
        track(&changed, &mut bob);
        track(&changed, &mut guest);
        assert_eq!(
            channel_gate(&state, &mut bob, "rchat", text).await,
            Some(open),
            "{sql}"
        );
        assert_eq!(
            channel_gate(&state, &mut guest, "rchat", text).await,
            Some(open),
            "{sql}"
        );
    }
    crate::api::test_util::done(state, path).await;
}

async fn routed(inbox: &mut crate::fanout::Inbox, hub: &Hub, ev: WsEvent) -> Option<WsEvent> {
    hub.broadcast(ev);
    let wait = tokio::time::sleep(Duration::from_millis(300));
    tokio::pin!(wait);
    loop {
        tokio::select! {
            got = inbox.rx.recv() => match got.map(|f| f.ev.clone()) {
                Some(ev @ WsEvent::Message { .. }) => return Some(ev),
                Some(_) => {}
                None => return None,
            },
            _ = &mut wait => return None,
        }
    }
}

#[tokio::test]
async fn a_non_member_viewer_of_an_open_server_gets_its_live_events() {
    let (state, path, general, secret) = peek_world("ws_peek_live").await;
    let conn = state.hub.next_conn();
    let mut inbox = state
        .hub
        .open(conn, &HashSet::from([Topic::User(s("nora"))]));
    let mut nora = Access::new(Some(s("nora")), false, set(&["home"]));
    assert_eq!(
        look(&state, conn, &mut nora, Some(s("Open"))).await,
        Some(s("open"))
    );
    state.hub.reconcile(conn, &nora.topics(), 0);
    assert_eq!(nora.peek.as_deref(), Some("open"));
    assert_eq!(nora.viewing, None);
    let topics = state.hub.topics(conn);
    assert!(topics.contains(&Topic::Server(s("open"))) && topics.contains(&Topic::View(s("open"))));
    let got = routed(&mut inbox, &state.hub, post_in("open", general))
        .await
        .expect("routed");
    assert_eq!(on_event(&state, conn, &mut nora, &got).await, Some(true));
    let hidden = routed(&mut inbox, &state.hub, post_in("open", secret))
        .await
        .expect("routed");
    assert_eq!(
        on_event(&state, conn, &mut nora, &hidden).await,
        Some(false)
    );
    assert!(presence_snapshot(&state.hub, &nora, "open").is_some());

    let mut alice = Access::new(Some(s("alice")), false, set(&["open"]));
    look(&state, state.hub.next_conn(), &mut alice, Some(s("open"))).await;
    assert_eq!(alice.peek, None);
    assert!(alice.subs.is_empty());
    assert_eq!(alice.viewing.as_deref(), Some("open"));

    look(&state, conn, &mut nora, Some(s("vault"))).await;
    state.hub.reconcile(conn, &nora.topics(), u64::MAX);
    assert_eq!(nora.peek, None);
    assert!(nora.subs.is_empty());
    let topics = state.hub.topics(conn);
    assert!(
        !topics
            .iter()
            .any(|t| matches!(t, Topic::Server(v) | Topic::View(v) if v == "open" || v == "vault"))
    );
    assert!(
        routed(&mut inbox, &state.hub, post_in("open", general))
            .await
            .is_none()
    );
    assert_eq!(
        on_event(&state, conn, &mut nora, &post_in("open", general)).await,
        Some(false)
    );

    look(&state, conn, &mut nora, Some(s("open"))).await;
    assert_eq!(nora.peek.as_deref(), Some("open"));
    look(&state, conn, &mut nora, Some(s("home"))).await;
    assert_eq!(nora.peek, None);
    assert_eq!(nora.viewing.as_deref(), Some("home"));
    assert!(!nora.topics().contains(&Topic::Server(s("open"))));
    look(&state, conn, &mut nora, Some(s("open"))).await;
    look(&state, conn, &mut nora, None).await;
    assert_eq!(nora.peek, None);
    assert!(!nora.topics().contains(&Topic::Server(s("open"))));
    crate::api::test_util::done(state, path).await;
}

#[tokio::test]
async fn a_non_member_viewer_loses_live_events_with_access() {
    let (state, path, general, _) = peek_world("ws_peek_lost").await;
    let db = &state.db;
    let conn = state.hub.next_conn();
    let mut nora = Access::new(Some(s("nora")), false, set(&["home"]));
    nora.viewable = HashMap::from([(general, (s("open"), true, None))]);

    look(&state, conn, &mut nora, Some(s("open"))).await;
    exec(
        db,
        "UPDATE servers SET password_hash = 'hash' WHERE name = 'open'",
    )
    .await;
    let locked = WsEvent::ServerUpdated {
        server: ServerSummaryLite {
            has_password: true,
            banner_color: None,
            name_color: None,
            ..lite("open")
        },
    };
    assert_eq!(
        on_event(&state, conn, &mut nora, &locked).await,
        Some(false)
    );
    assert_eq!(nora.peek, None);
    assert!(!nora.topics().contains(&Topic::Server(s("open"))));
    assert_eq!(
        on_event(&state, conn, &mut nora, &post_in("open", general)).await,
        Some(false)
    );
    assert!(reauthorize(&state, &mut nora).await.unwrap());
    assert_eq!(nora.peek, None);
    exec(
        db,
        "UPDATE servers SET password_hash = NULL WHERE name = 'open'",
    )
    .await;

    look(&state, conn, &mut nora, Some(s("open"))).await;
    nora.viewable = HashMap::from([(general, (s("open"), true, None))]);
    assert_eq!(
        on_event(&state, conn, &mut nora, &post_in("open", general)).await,
        Some(true)
    );
    exec(db, "INSERT INTO server_bans(server, username, banned_by, created_at) VALUES('open', 'nora', 'alice', 2)").await;
    let banned = WsEvent::ServerBanned {
        server: s("open"),
        username: s("nora"),
    };
    assert_eq!(on_event(&state, conn, &mut nora, &banned).await, Some(true));
    assert_eq!((nora.peek.as_ref(), nora.looking.as_ref()), (None, None));
    assert!(!nora.topics().contains(&Topic::Server(s("open"))));
    assert_eq!(
        on_event(&state, conn, &mut nora, &post_in("open", general)).await,
        Some(false)
    );
    look(&state, conn, &mut nora, Some(s("open"))).await;
    assert_eq!(nora.peek, None);
    assert!(nora.subs.is_empty());
    assert!(reauthorize(&state, &mut nora).await.unwrap());
    assert_eq!(nora.peek, None);
    exec(db, "DELETE FROM server_bans").await;

    look(&state, conn, &mut nora, Some(s("open"))).await;
    let gone = WsEvent::ServerDeleted { name: s("open") };
    on_event(&state, conn, &mut nora, &gone).await;
    assert_eq!((nora.peek.as_ref(), nora.looking.as_ref()), (None, None));
    assert!(nora.subs.is_empty() && !nora.topics().contains(&Topic::Server(s("open"))));

    look(&state, conn, &mut nora, Some(s("open"))).await;
    assert!(nora.hold(sqlx::Error::PoolClosed, Instant::now()));
    assert!(!nora.wants(&post_in("open", general)));
    look(&state, conn, &mut nora, Some(s("open"))).await;
    assert_eq!(nora.peek, None);
    assert!(!nora.topics().contains(&Topic::Server(s("open"))));
    assert!(nora.refresh(&state, conn).await && !nora.retry.pending());
    assert_eq!(nora.peek.as_deref(), Some("open"));
    assert!(nora.wants(&post_in("open", general)));
    crate::api::test_util::done(state, path).await;
}

fn reaction_in(server: Option<&str>, cid: Option<i64>, dm: Option<i64>, added: bool) -> WsEvent {
    let (server, dm_users) = (server.map(s), dm.map(|_| vec![s("alice"), s("bob")]));
    let (message_id, thread_root_id, emoji, username) = (4, None, s("👍"), s("bob"));
    match added {
        true => WsEvent::ReactionAdded {
            at: crate::ws::At {
                server,
                channel_id: cid,
                dm_id: dm,
                dm_users,
            },
            message_id,
            thread_root_id,
            line: Some(crate::api::access::ReactionLine::posted(now())),
            emoji,
            username,
            count: 1,
        },
        false => WsEvent::ReactionRemoved {
            at: crate::ws::At {
                server,
                channel_id: cid,
                dm_id: dm,
                dm_users,
            },
            message_id,
            thread_root_id,
            line: Some(crate::api::access::ReactionLine::posted(now())),
            emoji,
            username,
            count: 0,
        },
    }
}

#[tokio::test]
async fn reactions_reach_only_those_who_can_see_the_channel() {
    let (state, path, general, secret) = peek_world("ws_reaction_routes").await;
    let conn = state.hub.next_conn();
    let mut alice = Access::new(Some(s("alice")), false, set(&["open"]));
    let mut nora = Access::new(Some(s("nora")), false, set(&["home"]));
    for added in [true, false] {
        let seen = reaction_in(Some("open"), Some(general), None, added);
        let hidden = reaction_in(Some("open"), Some(secret), None, added);
        assert_eq!(
            crate::fanout::route(&seen),
            crate::fanout::Route::To(vec![crate::fanout::Target::Server("open")])
        );
        assert_eq!(
            crate::ws::audience::of(&hidden).channel(),
            Some(("open", secret))
        );
        assert_eq!(on_event(&state, conn, &mut alice, &seen).await, Some(true));
        assert_eq!(
            on_event(&state, conn, &mut alice, &hidden).await,
            Some(false)
        );
        assert_eq!(on_event(&state, conn, &mut nora, &seen).await, Some(false));
        let dm = reaction_in(None, None, Some(7), added);
        assert_eq!(
            crate::fanout::route(&dm),
            crate::fanout::Route::To(vec![
                crate::fanout::Target::User("alice"),
                crate::fanout::Target::User("bob")
            ])
        );
        assert!(wants(
            &dm,
            Some("alice"),
            false,
            &HashSet::new(),
            &HashSet::new()
        ));
        assert!(!wants(
            &dm,
            Some("nora"),
            true,
            &set(&["open"]),
            &HashSet::new()
        ));
        let wire = serde_json::to_value(&seen).expect("json");
        assert_eq!(
            wire["type"],
            if added {
                "reaction_added"
            } else {
                "reaction_removed"
            }
        );
        assert_eq!(wire["emoji"], "👍");
        assert_eq!(wire["username"], "bob");
        assert!(wire.get("line").is_none());
        let mut expired = seen;
        match &mut expired {
            WsEvent::ReactionAdded {
                line: Some(line), ..
            }
            | WsEvent::ReactionRemoved {
                line: Some(line), ..
            } => line.expires_at = Some(state.clock.unix()),
            _ => panic!("missing reaction line"),
        }
        let bus = to_bus_json(&expired).unwrap();
        let delayed: WsEvent = serde_json::from_str(&bus).unwrap();
        assert_eq!(
            on_event(&state, conn, &mut alice, &delayed).await,
            Some(false)
        );
    }
    crate::api::test_util::done(state, path).await;
}

#[tokio::test]
async fn voice_audio_reaches_only_people_who_can_view_the_channel() {
    let (state, path, general, secret) = peek_world("ws_voice_audio_routes").await;
    let conn = state.hub.next_conn();
    let mut alice = Access::new(Some(s("alice")), false, set(&["open"]));
    let mut nora = Access::new(Some(s("nora")), false, set(&["home"]));
    let audio = |cid: i64| WsEvent::VoiceAudio {
        server: s("open"),
        channel_id: cid,
        username: s("bob"),
        muted: true,
        deafened: true,
        camera: false,
        screen: false,
    };
    let (seen, hidden) = (audio(general), audio(secret));
    assert_eq!(
        crate::fanout::route(&seen),
        crate::fanout::Route::To(vec![crate::fanout::Target::Server("open")])
    );
    assert_eq!(
        crate::ws::audience::of(&hidden).channel(),
        Some(("open", secret))
    );
    assert_eq!(on_event(&state, conn, &mut alice, &seen).await, Some(true));
    assert_eq!(
        on_event(&state, conn, &mut alice, &hidden).await,
        Some(false)
    );
    assert_eq!(on_event(&state, conn, &mut nora, &seen).await, Some(false));
    let wire = serde_json::to_value(&seen).expect("json");
    assert_eq!(
        wire,
        serde_json::json!({
            "type": "voice_audio",
            "server": "open",
            "channel_id": general,
            "username": "bob",
            "muted": true,
            "deafened": true,
            "camera": false,
            "screen": false,
        })
    );
    crate::api::test_util::done(state, path).await;
}

#[tokio::test]
async fn edits_reach_only_those_who_can_see_the_channel() {
    let (state, path, general, secret) = peek_world("ws_edit_routes").await;
    let conn = state.hub.next_conn();
    let mut alice = Access::new(Some(s("alice")), false, set(&["open"]));
    let mut nora = Access::new(Some(s("nora")), false, set(&["home"]));
    let edit = |server: Option<&str>, channel_id: Option<i64>, dm_users: &[&str]| {
        WsEvent::MessageUpdated {
            server: server.map(s),
            channel_id,
            update: Updated::full(message()),
            dm_users: dm_users.iter().map(|u| s(u)).collect(),
        }
    };
    let seen = edit(Some("open"), Some(general), &[]);
    let hidden = edit(Some("open"), Some(secret), &[]);
    assert_eq!(
        crate::fanout::route(&seen),
        crate::fanout::Route::To(vec![crate::fanout::Target::Server("open")])
    );
    assert_eq!(
        crate::ws::audience::of(&seen).channel(),
        Some(("open", general))
    );
    assert_eq!(
        crate::ws::audience::of(&hidden).channel(),
        Some(("open", secret))
    );
    assert_eq!(on_event(&state, conn, &mut alice, &seen).await, Some(true));
    assert_eq!(
        on_event(&state, conn, &mut alice, &hidden).await,
        Some(false)
    );
    assert_eq!(on_event(&state, conn, &mut nora, &seen).await, Some(false));
    let dm = edit(None, None, &["alice", "bob"]);
    assert_eq!(crate::ws::audience::of(&dm).channel(), None);
    assert_eq!(
        crate::fanout::route(&dm),
        crate::fanout::Route::To(vec![
            crate::fanout::Target::User("alice"),
            crate::fanout::Target::User("bob")
        ])
    );
    assert!(wants(
        &dm,
        Some("alice"),
        false,
        &HashSet::new(),
        &HashSet::new()
    ));
    assert!(!wants(
        &dm,
        Some("nora"),
        true,
        &set(&["open"]),
        &HashSet::new()
    ));
    let wire = serde_json::to_value(&seen).expect("json");
    assert_eq!(wire["type"], "message_updated");
    assert_eq!(wire["server"], "open");
    assert_eq!(wire["channel_id"], general);
    assert!(wire.get("dm_users").is_none());
    let bus = to_bus_json(&WsEvent::MessageUpdated {
        server: None,
        channel_id: None,
        update: Updated::full(message()),
        dm_users: vec![s("alice"), s("bob")],
    })
    .expect("bus");
    let stub = WsEvent::MessageUpdated {
        server: Some(s("open")),
        channel_id: Some(secret),
        update: Updated::stub(7, Some(3), Some(99)),
        dm_users: Vec::new(),
    };
    assert_eq!(
        crate::ws::audience::of(&stub).channel(),
        Some(("open", secret))
    );
    assert_eq!(on_event(&state, conn, &mut alice, &stub).await, Some(false));
    let wire = serde_json::to_value(&stub).expect("json");
    assert_eq!(
        wire,
        serde_json::json!({"type": "message_updated", "server": "open", "channel_id": secret, "id": 7, "thread_root_id": 3, "edited_at": 99, "stub": true})
    );
    let back: WsEvent =
        serde_json::from_str(&to_bus_json(&stub).expect("bus")).expect("stub parses");
    assert!(matches!(
        back,
        WsEvent::MessageUpdated {
            update: Updated::Stub(EditStub {
                id: 7,
                thread_root_id: Some(3),
                edited_at: Some(99),
                stub: true
            }),
            ..
        }
    ));
    let back: WsEvent =
        serde_json::from_str(&to_bus_json(&seen).expect("bus")).expect("full parses");
    assert!(matches!(
        back,
        WsEvent::MessageUpdated { update: Updated::Full { message }, .. } if message.id == 4
    ));
    let routing = ",\"server\":null,\"channel_id\":null";
    assert!(bus.contains(routing));
    let old: WsEvent = serde_json::from_str(&bus.replace(routing, ""))
        .expect("an event without server and channel_id still parses");
    assert!(matches!(
        old,
        WsEvent::MessageUpdated {
            server: None,
            channel_id: None,
            update: Updated::Full { message: _ },
            dm_users
        } if dm_users.len() == 2
    ));
    crate::api::test_util::done(state, path).await;
}

/// Every event about the thread reply `reply` under `root` in `rchat`'s channel `cid`.
fn reply_events(cid: i64, root: i64, reply: i64) -> Vec<WsEvent> {
    let at = now();
    let place = || (Some(s("rchat")), Some(cid));
    let (server, channel_id) = place();
    let reaction = |added: bool| {
        let (server, channel_id) = place();
        let (message_id, thread_root_id, emoji, username, count) =
            (reply, Some(root), s("x"), s("alice"), 1);
        match added {
            true => WsEvent::ReactionAdded {
                at: crate::ws::At {
                    server,
                    channel_id,
                    dm_id: None,
                    dm_users: None,
                },
                message_id,
                thread_root_id,
                line: Some(crate::api::access::ReactionLine::posted(at)),
                emoji,
                username,
                count,
            },
            false => WsEvent::ReactionRemoved {
                at: crate::ws::At {
                    server,
                    channel_id,
                    dm_id: None,
                    dm_users: None,
                },
                message_id,
                thread_root_id,
                line: Some(crate::api::access::ReactionLine::posted(at)),
                emoji,
                username,
                count,
            },
        }
    };
    vec![
        WsEvent::Message {
            at: crate::ws::At {
                server: server.clone(),
                channel_id,
                dm_id: None,
                dm_users: None,
            },
            message: Box::new(Message {
                id: reply,
                channel_id,
                dm_id: None,
                thread_root_id: Some(root),
                created_at: at,
                content: s("the reply"),
                ..message()
            }),
        },
        WsEvent::MessageUpdated {
            server: server.clone(),
            channel_id,
            update: crate::ws::event::Updated::stub(reply, Some(root), Some(at)),
            dm_users: Vec::new(),
        },
        WsEvent::MessageDeleted {
            at: crate::ws::At {
                server: server.clone(),
                channel_id,
                dm_id: None,
                dm_users: None,
            },
            id: reply,
            thread_root_id: Some(root),
            notice: Some(false),
        },
        WsEvent::MessagesDeleted {
            at: crate::ws::At {
                server: server.clone(),
                channel_id,
                dm_id: None,
                dm_users: None,
            },
            thread_root_id: Some(root),
            ids: vec![reply],
            created: vec![at],
            notices: Some(Vec::new()),
        },
        reaction(true),
        reaction(false),
        WsEvent::PollUpdated {
            at: crate::ws::At {
                server: server.clone(),
                channel_id,
                dm_id: None,
                dm_users: None,
            },
            message_id: reply,
            thread_root_id: Some(root),
            created_at: at,
            poll: Box::new(crate::api::polls::sample_poll()),
        },
        WsEvent::MediaRemoved {
            at: crate::ws::At {
                server: server.clone(),
                channel_id,
                dm_id: None,
                dm_users: None,
            },
            message_id: reply,
            removed_by_author: true,
        },
        WsEvent::EmbedsResolved {
            at: crate::ws::At {
                server: server.clone(),
                channel_id,
                dm_id: None,
                dm_users: None,
            },
            message_id: reply,
            embeds: Vec::new(),
        },
        WsEvent::EmbedsRemoved {
            at: crate::ws::At {
                server: server.clone(),
                channel_id,
                dm_id: None,
                dm_users: None,
            },
            message_id: reply,
            ord: 0,
            banner: false,
        },
        WsEvent::Typing {
            at: crate::ws::At {
                server,
                channel_id,
                dm_id: None,
                dm_users: None,
            },
            scope: format!("t{root}"),
            username: s("erin"),
            display_name: s("erin"),
            until: at + 5,
        },
    ]
}

#[tokio::test]
async fn thread_events_in_a_channel_with_full_history_share_one_check() {
    let (state, path) = crate::api::test_util::temp_state("ws_shared_history").await;
    let db = &state.db;
    for name in ["bob", "carol"] {
        add_user(db, name).await;
        crate::api::test_util::add_member(db, "rchat", name, 0, 0, 1000).await;
    }
    let cid = general(db).await;
    let root = insert_id(db, "INSERT INTO messages(channel_id, author, content, created_at) SELECT id, 'bob', 'root', 100 FROM channels WHERE server = 'rchat' RETURNING id").await;
    sqlx::query("INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history) VALUES($1, 'u:bob', 1, 0, 1)")
        .bind(cid).execute(db).await.unwrap();
    let conn = state.hub.next_conn();
    let mut bob = Access::new(Some(s("bob")), false, set(&["rchat"]));
    let mut carol = Access::new(Some(s("carol")), false, set(&["rchat"]));
    let events = reply_events(cid, root, root + 1);
    for ev in &events {
        assert_eq!(on_event(&state, conn, &mut bob, ev).await, Some(true));
    }
    assert!(bob.floors.is_empty(), "no member floor is looked up");

    let changed = WsEvent::ChannelPermsChanged {
        server: s("rchat"),
        channel_id: cid,
    };
    sqlx::query("UPDATE channel_perms SET can_read_history = 0 WHERE channel_id = $1")
        .bind(cid)
        .execute(db)
        .await
        .unwrap();
    state.hub.broadcast(changed.clone());
    track(&changed, &mut bob);
    assert_eq!(
        on_event(&state, conn, &mut bob, &events[0]).await,
        Some(false)
    );

    sqlx::query("DELETE FROM channel_perms WHERE channel_id = $1")
        .bind(cid)
        .execute(db)
        .await
        .unwrap();
    state.hub.broadcast(changed.clone());
    track(&changed, &mut bob);
    assert_eq!(
        on_event(&state, conn, &mut bob, &events[0]).await,
        Some(true)
    );
    state.read().close().await;
    for ev in &events {
        assert_eq!(
            on_event(&state, conn, &mut carol, ev).await,
            Some(true),
            "another connection delivers the event without a database read"
        );
    }
    crate::api::test_util::done(state, path).await;
}

#[tokio::test]
async fn thread_events_follow_the_read_history_of_their_root() {
    let (state, path) = crate::api::test_util::temp_state("ws_thread_floor").await;
    let db = &state.db;
    for name in ["alice", "carol", "dave"] {
        add_user(db, name).await;
    }
    exec(db, "INSERT INTO members(server, username, joined_at) VALUES('rchat', 'alice', 1), ('rchat', 'carol', 1000), ('rchat', 'dave', 1000)").await;
    let cid = general(db).await;
    sqlx::query("INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history) VALUES($1, 'u:carol', 1, 1, 0)")
        .bind(cid)
        .execute(db)
        .await
        .unwrap();
    let insert = |root: Option<i64>, at: i64| async move {
        sqlx::query("INSERT INTO messages(channel_id, thread_root_id, author, content, created_at) VALUES($1, $2, 'alice', 'm', $3) RETURNING id")
            .bind(cid)
            .bind(root)
            .bind(at)
            .fetch_one(db)
            .await
            .unwrap()
            .try_get::<i64, _>(0)
            .unwrap()
    };
    let old_root = insert(None, 500).await;
    let new_root = insert(None, now()).await;
    let old_reply = insert(Some(old_root), now()).await;
    let new_reply = insert(Some(new_root), now()).await;
    let old_top = insert(None, 600).await;
    let conn = state.hub.next_conn();
    let reader = |name: &str| Access::new(Some(s(name)), false, set(&["rchat"]));
    let (mut carol, mut dave, mut alice) = (reader("carol"), reader("dave"), reader("alice"));
    for ev in reply_events(cid, old_root, old_reply) {
        let kind = serde_json::to_value(&ev).unwrap()["type"].clone();
        assert_eq!(
            on_event(&state, conn, &mut carol, &ev).await,
            Some(false),
            "{kind}: carol may not read the root, sent before she joined"
        );
        for reader in [&mut dave, &mut alice] {
            assert_eq!(
                on_event(&state, conn, reader, &ev).await,
                Some(true),
                "{kind}"
            );
        }
    }
    for ev in reply_events(cid, new_root, new_reply) {
        let kind = serde_json::to_value(&ev).unwrap()["type"].clone();
        assert_eq!(
            on_event(&state, conn, &mut carol, &ev).await,
            Some(true),
            "{kind}"
        );
    }
    for ev in reply_events(cid, old_top, old_top) {
        if matches!(
            ev,
            WsEvent::MediaRemoved { .. }
                | WsEvent::EmbedsResolved { .. }
                | WsEvent::EmbedsRemoved { .. }
        ) {
            assert_eq!(
                on_event(&state, conn, &mut carol, &ev).await,
                Some(true),
                "events about a message outside any thread keep their rules"
            );
        }
    }
    let gone = old_reply + 1000;
    for ev in reply_events(cid, old_root, gone) {
        if let WsEvent::EmbedsResolved { .. } = ev {
            assert_eq!(on_event(&state, conn, &mut carol, &ev).await, Some(false));
            assert_eq!(on_event(&state, conn, &mut dave, &ev).await, Some(true));
        }
    }
    sqlx::query("INSERT INTO messages(id, channel_id, thread_root_id, author, content, created_at) VALUES($1, $2, $3, 'alice', 'm', $4)")
        .bind(gone)
        .bind(cid)
        .bind(new_root)
        .bind(now())
        .execute(db)
        .await
        .unwrap();
    for ev in reply_events(cid, new_root, gone) {
        if let WsEvent::EmbedsResolved { .. } = ev {
            assert_eq!(
                on_event(&state, conn, &mut carol, &ev).await,
                Some(true),
                "a message missing at first is found once it is there"
            );
        }
    }
    crate::api::test_util::done(state, path).await;
}

#[tokio::test]
async fn dm_thread_events_reach_only_the_two_participants() {
    let (state, path) = crate::api::test_util::temp_state("ws_dm_thread").await;
    let db = &state.db;
    for name in ["alice", "bob", "carol", "root"] {
        add_user(db, name).await;
    }
    exec(db, "INSERT INTO members(server, username, joined_at) VALUES('rchat', 'carol', 1), ('rchat', 'alice', 1)").await;
    exec(db, "INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob')").await;
    let dm: i64 = sqlx::query("SELECT id FROM dms")
        .fetch_one(db)
        .await
        .unwrap()
        .try_get(0)
        .unwrap();
    let root: i64 = sqlx::query("INSERT INTO messages(dm_id, author, content, created_at) VALUES($1, 'alice', 'root', $2) RETURNING id")
        .bind(dm)
        .bind(now())
        .fetch_one(db)
        .await
        .unwrap()
        .try_get(0)
        .unwrap();
    let mut rx = state.hub.subscribe();
    let _ = crate::api::messages::send_thread_message(
        axum::extract::State(state.clone()),
        axum::extract::Path(root),
        crate::api::Authed(crate::api::test_util::mem_user("bob", false)),
        axum::Json(serde_json::from_value(serde_json::json!({ "content": "reply" })).unwrap()),
    )
    .await
    .expect("reply");
    let ev = std::iter::from_fn(|| rx.try_recv().ok())
        .find(|ev| matches!(ev, WsEvent::Message { .. }))
        .expect("message event");
    let WsEvent::Message {
        at:
            crate::ws::At {
                server,
                channel_id,
                dm_id,
                ..
            },
        message,
        ..
    } = &ev
    else {
        unreachable!()
    };
    assert_eq!(
        (server, channel_id, dm_id, message.thread_root_id),
        (&None, &None, &Some(dm), Some(root))
    );
    let conn = state.hub.next_conn();
    for (user, site_admin, servers, expected) in [
        ("alice", false, set(&["rchat"]), true),
        ("bob", false, set(&[]), true),
        ("carol", false, set(&["rchat"]), false),
        ("root", true, set(&["rchat"]), false),
    ] {
        let mut access = Access::new(Some(s(user)), site_admin, servers);
        assert_eq!(
            on_event(&state, conn, &mut access, &ev).await,
            Some(expected),
            "{user}"
        );
    }
    let mut guest = Access::new(None, false, set(&[]));
    guest.subs = set(&["rchat"]);
    assert_eq!(on_event(&state, conn, &mut guest, &ev).await, Some(false));
    crate::api::test_util::done(state, path).await;
}

#[test]
fn encryption_events_reach_only_apps_that_announced_them() {
    let ev = |username: &str, peers: &[&str]| WsEvent::E2eeDevice {
        username: username.to_string(),
        device_id: "ab".repeat(16),
        state: "pending".to_string(),
        peers: peers.iter().map(|p| p.to_string()).collect(),
    };
    let low = WsEvent::E2eeKeypackagesLow {
        device_id: "ab".repeat(16),
        count: 3,
        username: "ann".to_string(),
    };
    let access = |name: &str, e2ee: bool| {
        let mut access = Access::new(Some(name.to_string()), false, HashSet::new());
        access.e2ee = e2ee;
        access
    };
    let (ann, old_ann, ben, cleo) = (
        access("ann", true),
        access("ann", false),
        access("ben", true),
        access("cleo", true),
    );
    assert!(ann.wants(&ev("ann", &[])) && ann.wants(&low));
    assert!(!old_ann.wants(&ev("ann", &[])) && !old_ann.wants(&low));
    assert!(ben.wants(&ev("ann", &["ben"])) && !ben.wants(&low));
    assert!(!cleo.wants(&ev("ann", &["ben"])));
    let client = serde_json::to_value(ev("ann", &["ben"])).expect("json");
    assert_eq!(
        client,
        serde_json::json!({"type": "e2ee_device", "username": "ann", "device_id": "ab".repeat(16), "state": "pending"})
    );
}
