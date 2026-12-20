use crate::api::SettingsExt as _;
use std::collections::HashMap;

use tokio::time::Instant;

use super::*;
use crate::api::Message;
use crate::api::access::servers_with_expired_passwords;
use crate::db::now;
use crate::fanout::Topic;
use crate::hub::Epoch;
use crate::ws::access::{Access, Pace, SUB_FRAME_COST, SubPace, channel_gate, reauthorize};
use crate::ws::conn::{look, subscribe};
use crate::ws::filter::{on_event, wants};
use crate::ws::rewrite::presence_snapshot;

#[tokio::test]
async fn reauthorize_drops_revoked_access() {
    let (state, path) = crate::api::test_util::temp_state("ws_reauthorize").await;
    crate::db::NewUser::plain("alice")
        .at(1)
        .add(&state.db)
        .await;
    exec(&state.db, "INSERT INTO servers(name, display_name, password_hash, created_at) VALUES('vault', 'vault', 'hash', 1)").await;
    exec(
        &state.db,
        "INSERT INTO servers(name, display_name, created_at) VALUES('open', 'open', 1)",
    )
    .await;
    exec(
        &state.db,
        "INSERT INTO members(server, username, joined_at) VALUES('vault', 'alice', 1)",
    )
    .await;
    let mut alice = Access::new(Some("alice".to_string()), false, HashSet::new());
    alice.subs = set(&["vault", "open", "gone"]);
    alice.viewing = Some("vault".to_string());
    alice.viewable = HashMap::from([(1, ("vault".to_string(), true, None))]);
    assert!(reauthorize(&state, &mut alice).await.unwrap());
    assert_eq!(alice.member_servers, set(&["vault"]));
    assert_eq!(alice.subs, set(&["vault", "open"]));
    assert_eq!(alice.viewing.as_deref(), Some("vault"));
    assert!(alice.viewable.is_empty());

    exec(&state.db, "DELETE FROM members WHERE server = 'vault'").await;
    assert!(reauthorize(&state, &mut alice).await.unwrap());
    assert!(alice.member_servers.is_empty());
    assert_eq!(alice.subs, set(&["open"]));
    assert_eq!(alice.viewing, None);

    exec(&state.db, "DELETE FROM users WHERE username = 'alice'").await;
    assert!(!reauthorize(&state, &mut alice).await.unwrap());

    let mut guest = Access::new(None, false, HashSet::new());
    guest.subs = set(&["vault", "open"]);
    guest.grants = HashMap::from([("vault".to_string(), "forged".to_string())]);
    assert!(reauthorize(&state, &mut guest).await.unwrap());
    assert_eq!(guest.subs, set(&["open"]));
    assert!(guest.grants.is_empty());
    exec(&state.db, "INSERT INTO settings(key, value) VALUES('guests_enabled', '0') ON CONFLICT(key) DO UPDATE SET value = excluded.value").await;
    assert!(!reauthorize(&state, &mut guest).await.unwrap());
    crate::api::test_util::done(state, path).await;
}

#[tokio::test]
async fn failed_reauthorization_holds_back_scoped_events() {
    let (state, path) = crate::api::test_util::temp_state("ws_reauth_fail").await;
    add_user(&state.db, "alice").await;
    let mut alice = Access::new(Some(s("alice")), true, set(&["vault"]));
    alice.subs = set(&["vault", "open"]);
    alice.grants = HashMap::from([(s("open"), s("g"))]);
    alice.viewing = Some(s("vault"));
    alice.viewable = HashMap::from([(1, (s("vault"), true, None))]);
    let presence = WsEvent::PresenceChanged {
        server: s("vault"),
        username: s("bob"),
        online: true,
        online_count: 1,
    };
    let created = WsEvent::ServerCreated {
        server: lite("elsewhere"),
    };
    let dm = WsEvent::Message {
        at: crate::ws::At {
            server: None,
            channel_id: None,
            dm_id: Some(2),
            dm_users: Some(vec![s("alice"), s("bob")]),
        },
        message: Box::new(message()),
    };
    let kicked = WsEvent::MemberKicked {
        server: s("vault"),
        username: s("alice"),
        banned: true,
    };
    assert!(alice.wants(&presence) && alice.wants(&created));
    crate::db::close(&state.db).await;
    let started = Instant::now();
    let res = reauthorize(&state, &mut alice).await;
    assert!(res.is_err());
    assert!(alice.settle(res, started));
    assert!(alice.retry.pending());
    assert_eq!(alice.member_servers, set(&["vault"]));
    assert_eq!(alice.subs, set(&["vault", "open"]));
    assert_eq!(alice.grants.len(), 1);
    assert_eq!(alice.viewing.as_deref(), Some("vault"));
    assert!(alice.viewable.is_empty());
    assert!(!alice.wants(&presence) && !alice.wants(&created));
    assert!(!alice.wants(&dm) && !alice.wants(&kicked));
    let conn = state.hub.next_conn();
    assert_eq!(
        on_event(&state, conn, &mut alice, &presence).await,
        Some(false)
    );
    assert_eq!(on_event(&state, conn, &mut alice, &dm).await, Some(false));
    assert_eq!(alice.retry.since, Some(started));
    let first = alice.retry.at.unwrap();
    assert!(first >= started + REAUTH_RETRY && first <= Instant::now() + REAUTH_RETRY * 3 / 2);
    let failed = || Err(sqlx::Error::PoolClosed);
    assert!(alice.settle(failed(), Instant::now()));
    assert_eq!(alice.retry.at, Some(first));
    assert_eq!(alice.retry.wait, REAUTH_RETRY * 2);
    for _ in 0..6 {
        alice.retry.at = None;
        assert!(alice.settle(failed(), Instant::now()));
        assert!(alice.retry.at.unwrap() <= started + REAUTH_GIVE_UP);
    }
    assert_eq!(alice.retry.since, Some(started));
    assert_eq!(alice.retry.at, Some(started + REAUTH_GIVE_UP));
    alice.retry.since = Instant::now().checked_sub(REAUTH_GIVE_UP);
    assert!(!alice.settle(failed(), Instant::now()));
    assert!(alice.settle(Ok(true), Instant::now()));
    assert!(!alice.retry.pending() && alice.retry.since.is_none());
    assert_eq!(alice.retry.wait, REAUTH_RETRY);
    assert!(alice.wants(&presence));
    let slow = Instant::now().checked_sub(REAUTH_GIVE_UP).unwrap();
    assert!(!alice.settle(failed(), slow));
    assert!(!Access::new(None, false, HashSet::new()).settle(Ok(false), Instant::now()));
    crate::api::test_util::done(state, path).await;
}

#[tokio::test]
async fn reused_name_is_rechecked() {
    let (state, path) = crate::api::test_util::temp_state("ws_reuse").await;
    let db = &state.db;
    for name in ["alice", "frank", "gina"] {
        add_user(db, name).await;
    }
    exec(
        db,
        "INSERT INTO servers(name, display_name, created_at) VALUES('b', 'b', 1)",
    )
    .await;
    exec(
        db,
        "INSERT INTO servers(name, display_name, creator, created_at) VALUES('a', 'a', 'frank', 2)",
    )
    .await;
    exec(
        db,
        "INSERT INTO members(server, username, joined_at) VALUES('b', 'alice', 1)",
    )
    .await;
    exec(
        db,
        "INSERT INTO members(server, username, joined_at) VALUES('a', 'frank', 2)",
    )
    .await;
    let fresh = insert_id(
        db,
        "INSERT INTO channels(server, name, created_at) VALUES('a', 'general', 2) RETURNING id",
    )
    .await;
    let conn = state.hub.next_conn();
    state.hub.set_online("alice", conn, &["a"]);
    let mut alice = Access::new(Some(s("alice")), false, set(&["a"]));
    alice.viewing = Some(s("a"));
    let created = WsEvent::ServerCreated {
        server: ServerSummaryLite {
            creator: Some(s("frank")),
            ..lite("a")
        },
    };
    assert_eq!(
        on_event(&state, conn, &mut alice, &created).await,
        Some(false)
    );
    assert_eq!(alice.member_servers, set(&["b"]));
    assert_eq!(alice.viewing, None);
    assert!(!alice.retry.pending());
    assert!(!state.hub.is_online("a", "alice"));
    assert_eq!(
        on_event(&state, conn, &mut alice, &joined("a", "gina")).await,
        Some(false)
    );
    assert_eq!(
        on_event(&state, conn, &mut alice, &joined("b", "gina")).await,
        Some(true)
    );
    let secret = WsEvent::Message {
        at: crate::ws::At {
            server: Some(s("a")),
            channel_id: Some(fresh),
            dm_id: None,
            dm_users: None,
        },
        message: Box::new(message()),
    };
    assert_eq!(
        on_event(&state, conn, &mut alice, &secret).await,
        Some(false)
    );

    exec(db, "INSERT INTO servers(name, display_name, creator, password_hash, created_at) VALUES('vault', 'vault', 'frank', 'hash', 3)").await;
    let mut guest = Access::new(None, false, HashSet::new());
    guest.subs = set(&["vault", "b"]);
    guest.grants = HashMap::from([(s("vault"), s("for-the-old-vault"))]);
    let made = WsEvent::ServerCreated {
        server: ServerSummaryLite {
            creator: Some(s("frank")),
            has_password: true,
            banner_color: None,
            name_color: None,
            ..lite("vault")
        },
    };
    assert_eq!(
        on_event(&state, state.hub.next_conn(), &mut guest, &made).await,
        Some(false)
    );
    assert_eq!(guest.subs, set(&["b"]));
    assert!(guest.grants.is_empty());
    crate::api::test_util::done(state, path).await;
}

#[tokio::test]
async fn rename_recheck_survives_races_and_errors() {
    let (state, path) = crate::api::test_util::temp_state("ws_rename").await;
    let db = &state.db;
    add_user(db, "alice").await;
    add_user(db, "bob").await;
    exec(db, "INSERT INTO servers(name, display_name, password_hash, created_at) VALUES('c', 'c', 'hash', 1)").await;
    exec(
        db,
        "INSERT INTO members(server, username, joined_at) VALUES('c', 'alice', 1)",
    )
    .await;
    let conn = state.hub.next_conn();
    let mut alice = Access::new(Some(s("alice")), false, set(&["a", "rchat"]));
    alice.viewing = Some(s("a"));
    assert_eq!(
        on_event(&state, conn, &mut alice, &renamed("a", "b")).await,
        Some(true)
    );
    assert_eq!(alice.member_servers, set(&["b", "rchat"]));
    assert_eq!(
        on_event(&state, conn, &mut alice, &renamed("b", "c")).await,
        Some(true)
    );
    assert_eq!(alice.member_servers, set(&["c", "rchat"]));
    assert_eq!(alice.viewing.as_deref(), Some("c"));
    assert!(!alice.retry.pending());

    let mut bob = Access::new(Some(s("bob")), false, set(&["x"]));
    bob.viewing = Some(s("x"));
    assert_eq!(
        on_event(&state, conn, &mut bob, &renamed("x", "c")).await,
        Some(false)
    );
    assert!(bob.member_servers.is_empty());
    assert_eq!(bob.viewing, None);

    let mut carol = Access::new(Some(s("carol")), false, set(&["d", "rchat"]));
    carol.viewable = HashMap::from([(1, (s("rchat"), true, None))]);
    assert_eq!(
        on_event(&state, conn, &mut carol, &renamed("x", "y")).await,
        Some(false)
    );
    assert_eq!(carol.viewable.len(), 1);
    crate::db::close(&state.db).await;
    assert_eq!(
        on_event(&state, conn, &mut carol, &renamed("d", "e")).await,
        Some(false)
    );
    assert_eq!(carol.member_servers, set(&["e", "rchat"]));
    assert!(carol.retry.pending());
    crate::api::test_util::done(state, path).await;
}

#[test]
fn database_failures_are_logged_in_summary() {
    static SUMMED: AtomicU64 = AtomicU64::new(0);
    static GATE: LogGate = LogGate::new(LOG_EVERY, |n| {
        SUMMED.fetch_add(n, Ordering::SeqCst);
    });
    let secs = Duration::from_secs;
    let t0 = Instant::now();
    assert!(GATE.admit(t0));
    for i in 1..=4 {
        assert!(!GATE.admit(t0 + secs(i)));
    }
    GATE.flush(t0 + LOG_EVERY);
    assert_eq!(SUMMED.load(Ordering::SeqCst), 4);
    assert!(!GATE.admit(t0 + LOG_EVERY + secs(1)));
    GATE.flush(t0 + LOG_EVERY * 2);
    assert_eq!(SUMMED.load(Ordering::SeqCst), 5);
    GATE.flush(t0 + LOG_EVERY * 3);
    assert_eq!(SUMMED.load(Ordering::SeqCst), 5);
    assert!(GATE.admit(t0 + LOG_EVERY * 5));
}

#[tokio::test(start_paused = true)]
async fn hidden_failures_are_summarized_later() {
    const EVERY: Duration = Duration::from_millis(200);
    static SUMMED: AtomicU64 = AtomicU64::new(0);
    static GATE: LogGate = LogGate::new(EVERY, |n| {
        SUMMED.fetch_add(n, Ordering::SeqCst);
    });
    assert!(GATE.admit(Instant::now()));
    assert!(!GATE.admit(Instant::now()) && !GATE.admit(Instant::now()));
    tokio::time::sleep(EVERY / 4).await;
    assert_eq!(SUMMED.load(Ordering::SeqCst), 0);
    tokio::time::sleep(EVERY * 2).await;
    assert_eq!(SUMMED.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn lagged_guest_recheck_drops_revoked_subs() {
    let (state, path) = crate::api::test_util::temp_state("guest_recheck").await;
    let db = &state.db;
    for (name, hash) in [("open", None), ("locked", Some("h")), ("kept", Some("h"))] {
        sqlx::query("INSERT INTO servers(name, display_name, password_hash, created_at) VALUES($1, $1, $2, 0)")
            .bind(name)
            .bind(hash)
            .execute(db)
            .await
            .unwrap();
    }
    exec(
        db,
        "INSERT INTO guest_grants(\"grant\", server, created_at, last_used_at) VALUES('h:4d2f4b668cfc48e6059d36e91326bf87de39ba819f35450477bc1ce614a63bbd', 'kept', 0, 4000000000)",
    )
    .await;
    let mut guest = Access::new(None, false, HashSet::new());
    guest.subs = set(&["open", "locked", "kept", "gone"]);
    guest.grants = HashMap::from([(s("locked"), s("g1")), (s("kept"), s("g2"))]);
    assert!(guest.refresh(&state, 1).await);
    assert_eq!(guest.subs, set(&["kept", "open"]));
    assert_eq!(guest.grants.keys().collect::<Vec<_>>(), ["kept"]);
    crate::api::test_util::done(state, path).await;
}

#[tokio::test]
async fn guests_of_an_expiring_password_are_cut_at_its_expiry() {
    let (state, path) = crate::api::test_util::temp_state("guest_deadline").await;
    let db = &state.db;
    for name in ["tmp", "kept"] {
        sqlx::query("INSERT INTO servers(name, display_name, password_hash, created_at) VALUES($1, $1, 'h', 0)")
            .bind(name)
            .execute(db)
            .await
            .unwrap();
    }
    let at = now() + 3600;
    let id: i64 = sqlx::query("INSERT INTO server_passwords(server, hash, lookup, created_by, created_at, expires_at) VALUES('tmp', 'h', 'l', 'alice', 0, $1) RETURNING id")
        .bind(at)
        .fetch_one(db)
        .await
        .unwrap()
        .try_get(0)
        .unwrap();
    sqlx::query("INSERT INTO guest_grants(\"grant\", server, created_at, last_used_at, password_id) VALUES('h:711430f6164e93803d93428bc1fab80f41e213bb197689307de8606d437c3038', 'tmp', 0, 4000000000, $1)")
        .bind(id)
        .execute(db)
        .await
        .unwrap();
    exec(
        db,
        "INSERT INTO guest_grants(\"grant\", server, created_at, last_used_at) VALUES('h:4d2f4b668cfc48e6059d36e91326bf87de39ba819f35450477bc1ce614a63bbd', 'kept', 0, 4000000000)",
    )
    .await;
    let mut guest = Access::new(None, false, HashSet::new());
    guest.subs = set(&["tmp", "kept"]);
    guest.grants = HashMap::from([(s("tmp"), s("g1")), (s("kept"), s("g2"))]);
    assert!(guest.refresh(&state, 1).await);
    assert_eq!(guest.subs, set(&["tmp", "kept"]));
    assert_eq!(guest.deadlines, HashMap::from([(s("tmp"), at)]));
    assert_eq!(
        servers_with_expired_passwords(db, at - 10, at - 1)
            .await
            .unwrap(),
        Vec::<String>::new()
    );
    assert_eq!(
        servers_with_expired_passwords(db, at - 1, at)
            .await
            .unwrap(),
        vec![s("tmp")]
    );
    // The clock reaches the expiry: move the expiry (and the deadline read from it) to
    // the past instead of waiting for the wall clock.
    let at = now() - 1;
    sqlx::query("UPDATE server_passwords SET expires_at = $1 WHERE id = $2")
        .bind(at)
        .bind(id)
        .execute(db)
        .await
        .unwrap();
    guest.deadlines.insert(s("tmp"), at);
    let ev = WsEvent::PresenceChanged {
        server: s("tmp"),
        username: s("bob"),
        online: true,
        online_count: 1,
    };
    let conn = state.hub.next_conn();
    assert_eq!(on_event(&state, conn, &mut guest, &ev).await, Some(false));
    assert_eq!(guest.subs, set(&["kept"]));
    assert!(guest.deadlines.is_empty());
    assert_eq!(guest.grants.keys().collect::<Vec<_>>(), ["kept"]);
    crate::api::test_util::done(state, path).await;
}

#[tokio::test]
async fn a_ban_drops_live_subscriptions() {
    let (state, path) = crate::api::test_util::temp_state("ws_ban_drops_subs").await;
    let conn = state.hub.next_conn();
    let post = |server: &str| WsEvent::Message {
        at: crate::ws::At {
            server: Some(s(server)),
            channel_id: Some(7),
            dm_id: None,
            dm_users: None,
        },
        message: Box::new(Message {
            created_at: now(),
            ..message()
        }),
    };
    let presence = WsEvent::PresenceChanged {
        server: s("open"),
        username: s("bob"),
        online: true,
        online_count: 1,
    };
    let mut carol = Access::new(Some(s("carol")), false, set(&["rchat"]));
    carol.subs = set(&["open", "other"]);
    carol.viewing = Some(s("open"));
    carol.viewable = HashMap::from([(7, (s("open"), true, None))]);
    assert_eq!(
        on_event(&state, conn, &mut carol, &post("open")).await,
        Some(true)
    );
    let banned = WsEvent::ServerBanned {
        server: s("open"),
        username: s("carol"),
    };
    let elsewhere = WsEvent::ServerBanned {
        server: s("open"),
        username: s("dave"),
    };
    assert_eq!(
        on_event(&state, conn, &mut carol, &elsewhere).await,
        Some(false)
    );
    assert_eq!(carol.subs, set(&["open", "other"]));
    assert_eq!(
        on_event(&state, conn, &mut carol, &banned).await,
        Some(true)
    );
    assert_eq!(carol.subs, set(&["other"]));
    assert_eq!(carol.viewing, None);
    assert!(carol.topics_dirty);
    let topics = carol.topics();
    assert!(!topics.contains(&Topic::Server(s("open"))));
    assert!(!topics.contains(&Topic::View(s("open"))));
    assert_eq!(
        on_event(&state, conn, &mut carol, &post("open")).await,
        Some(false)
    );
    assert_eq!(
        on_event(&state, conn, &mut carol, &presence).await,
        Some(false)
    );
    let mut bert = Access::new(Some(s("bert")), false, set(&["open"]));
    bert.subs = set(&["open"]);
    bert.viewable = HashMap::from([(7, (s("open"), true, None))]);
    let kicked = WsEvent::MemberKicked {
        server: s("open"),
        username: s("bert"),
        banned: true,
    };
    assert_eq!(on_event(&state, conn, &mut bert, &kicked).await, Some(true));
    assert!(bert.subs.is_empty() && bert.member_servers.is_empty());
    assert_eq!(
        on_event(&state, conn, &mut bert, &post("open")).await,
        Some(false)
    );
    let mut gail = Access::new(Some(s("gail")), false, set(&["open"]));
    gail.subs = set(&["open"]);
    let left = WsEvent::MemberKicked {
        server: s("open"),
        username: s("gail"),
        banned: false,
    };
    on_event(&state, conn, &mut gail, &left).await;
    assert_eq!(gail.subs, set(&["open"]));
    crate::api::test_util::done(state, path).await;
}

#[tokio::test]
async fn channel_gate_holds_on_database_errors() {
    let (state, path) = crate::api::test_util::temp_state("ws_gate_error").await;
    let mut bob = Access::new(Some(s("bob")), false, set(&["rchat"]));
    crate::db::close(&state.db).await;
    assert_eq!(
        channel_gate(&state, &mut bob, "rchat", 1).await,
        Some(false)
    );
    assert!(bob.retry.pending() && bob.missed);
    assert!(bob.viewable.is_empty());
    bob.retry.since = Instant::now().checked_sub(REAUTH_GIVE_UP);
    assert_eq!(channel_gate(&state, &mut bob, "rchat", 1).await, None);
    crate::api::test_util::done(state, path).await;
}

#[tokio::test]
async fn a_staff_view_is_cached_until_it_closes_and_reopens_on_its_event() {
    let (state, path) = crate::api::test_util::temp_state("ws_staff_view").await;
    let db = &state.db;
    crate::db::NewUser::plain("alice").add(db).await;
    crate::db::NewUser::plain("root").admin(true).add(db).await;
    exec(
        db,
        "INSERT INTO servers(name, display_name, created_at) VALUES('club', 'Club', 1)",
    )
    .await;
    exec(db, "INSERT INTO members(server, username, joined_at) VALUES('club', 'alice', 1), ('club', 'root', 1)").await;
    let hidden: i64 = sqlx::query("INSERT INTO channels(server, name, restrict_view, created_at) VALUES('club', 'hidden', 1, 1) RETURNING id")
        .fetch_one(db)
        .await
        .expect("channel")
        .try_get(0)
        .expect("id");
    sqlx::query("INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history) VALUES($1, 'u:alice', 1, 1, 1)")
        .bind(hidden)
        .execute(db)
        .await
        .expect("perm");
    let mut root = Access::new(Some(s("root")), true, set(&["club"]));
    assert_eq!(
        channel_gate(&state, &mut root, "club", hidden).await,
        Some(false)
    );
    assert_eq!(root.viewable.get(&hidden), Some(&(s("club"), false, None)));
    crate::api::staff_audit::tests::confirmed(db, "root", "club", hidden).await;
    assert_eq!(
        channel_gate(&state, &mut root, "club", hidden).await,
        Some(false),
        "a closed channel is answered from the cache"
    );
    let other = WsEvent::StaffViewOpened {
        username: s("sage"),
        channel_id: hidden,
    };
    on_event(&state, 1, &mut root, &other).await;
    assert!(root.viewable.contains_key(&hidden));
    let opened = WsEvent::StaffViewOpened {
        username: s("root"),
        channel_id: hidden,
    };
    assert_eq!(on_event(&state, 1, &mut root, &opened).await, Some(true));
    assert!(!root.viewable.contains_key(&hidden));
    assert_eq!(
        channel_gate(&state, &mut root, "club", hidden).await,
        Some(true)
    );
    let until = match root.viewable.get(&hidden) {
        Some((owner, true, Some(until))) if owner == "club" => *until,
        other => panic!("{other:?}"),
    };
    let open = crate::api::staff_audit::CHANNEL_OPEN_SECS;
    assert!((now() + open - 5..=now() + open).contains(&until));
    sqlx::query("UPDATE instance_audit SET at = at - $1")
        .bind(open + 1)
        .execute(db)
        .await
        .expect("age");
    assert_eq!(
        channel_gate(&state, &mut root, "club", hidden).await,
        Some(true),
        "open until its end"
    );
    root.viewable.insert(hidden, (s("club"), true, Some(now())));
    assert_eq!(
        channel_gate(&state, &mut root, "club", hidden).await,
        Some(false)
    );
    assert_eq!(root.viewable.get(&hidden), Some(&(s("club"), false, None)));
    crate::api::test_util::done(state, path).await;
}

#[tokio::test]
async fn token_live_follows_the_tokens_table() {
    let (state, path) = crate::api::test_util::temp_state("token_live").await;
    let db = &state.db;
    add_user(db, "tia").await;
    exec(
        db,
        "INSERT INTO tokens(token, username, created_at) VALUES('h:628b49d96dcde97a430dd4f597705899e09a968f793491e4b704cae33a40dc02', 'tia', 0)",
    )
    .await;
    let mut access = Access::new(Some(s("tia")), false, Default::default());
    let limits = crate::limits::Limits::default();
    access.token = Some(s("t1"));
    assert!(access.token_live(db, &limits).await.unwrap());
    access.token = Some(s("t2"));
    assert!(!access.token_live(db, &limits).await.unwrap());
    access.token = None;
    assert!(!access.token_live(db, &limits).await.unwrap());
    exec(db, "DELETE FROM tokens WHERE token = 'h:628b49d96dcde97a430dd4f597705899e09a968f793491e4b704cae33a40dc02'").await;
    access.token = Some(s("t1"));
    assert!(!access.token_live(db, &limits).await.unwrap());
    crate::db::close(&state.db).await;
    access.token = Some(s("t1"));
    assert!(access.token_live(db, &limits).await.is_err());
    crate::api::test_util::done(state, path).await;
}

#[tokio::test]
async fn token_recheck_fails_closed() {
    let (state, path) = crate::api::test_util::temp_state("ws_token_recheck").await;
    let db = &state.db;
    add_user(db, "tia").await;
    exec(
        db,
        "INSERT INTO tokens(token, username, created_at) VALUES('h:628b49d96dcde97a430dd4f597705899e09a968f793491e4b704cae33a40dc02', 'tia', 0), ('h:c44474038d459e40e4714afefa7bf8dae9f9834b22f5e8ec1dd434ecb62b512e', 'tia', 0)",
    )
    .await;
    let session = |token: &str| {
        let mut access = Access::new(Some(s("tia")), false, set(&["vault"]));
        access.token = Some(s(token));
        access.subs = set(&["open"]);
        access
    };
    let (mut tia, mut gone) = (session("t1"), session("t2"));
    exec(db, "DELETE FROM tokens WHERE token = 'h:c44474038d459e40e4714afefa7bf8dae9f9834b22f5e8ec1dd434ecb62b512e'").await;
    assert!(tia.check_token(db, &crate::limits::Limits::default()).await && !tia.retry.pending());
    assert!(
        !gone
            .check_token(db, &crate::limits::Limits::default())
            .await
    );
    let dm = WsEvent::Message {
        at: crate::ws::At {
            server: None,
            channel_id: None,
            dm_id: Some(2),
            dm_users: Some(vec![s("tia"), s("bob")]),
        },
        message: Box::new(message()),
    };
    let scoped = [
        dm.clone(),
        WsEvent::MemberKicked {
            server: s("vault"),
            username: s("tia"),
            banned: false,
        },
        WsEvent::PresenceMode {
            username: s("tia"),
            appear_offline: true,
            seq: 0,
        },
        WsEvent::PresenceChanged {
            server: s("open"),
            username: s("bob"),
            online: true,
            online_count: 1,
        },
        WsEvent::ServerCreated {
            server: lite("seeded"),
        },
        WsEvent::RtcSignal {
            to: s("tia"),
            from: s("bob"),
            channel_id: None,
            dm_id: Some(2),
            payload: serde_json::Value::Null,
        },
    ];
    assert!(scoped.iter().take(4).all(|ev| tia.wants(ev)));
    crate::db::close(&state.db).await;
    let started = Instant::now();
    assert!(tia.check_token(db, &crate::limits::Limits::default()).await);
    assert!(tia.retry.pending() && tia.missed && tia.retry.since >= Some(started));
    assert!(scoped.iter().all(|ev| !tia.wants(ev)));
    let conn = state.hub.next_conn();
    assert_eq!(on_event(&state, conn, &mut tia, &dm).await, Some(false));
    assert!(tia.refresh(&state, conn).await && tia.retry.pending());
    assert!(tia.retry.at.unwrap() <= started + REAUTH_GIVE_UP);
    tia.retry.since = Instant::now().checked_sub(REAUTH_GIVE_UP);
    assert!(!tia.refresh(&state, conn).await);
    crate::api::test_util::done(state, path).await;
}

#[test]
fn lag_reauthorizes_at_most_every_interval() {
    let mut lag = Pace::new(LAG_REAUTH_EVERY);
    let start = Instant::now();
    assert!(lag.hit(start));
    assert!(!lag.hit(start + Duration::from_millis(100)));
    assert_eq!(lag.due, Some(start + LAG_REAUTH_EVERY));
    assert!(!lag.hit(start + Duration::from_millis(500)));
    lag.fire(start + LAG_REAUTH_EVERY);
    assert!(lag.due.is_none());
    assert!(lag.hit(start + LAG_REAUTH_EVERY * 2));
}

#[test]
fn only_lossy_epochs_owe_a_resync() {
    let mut access = Access::new(Some(s("tia")), false, HashSet::new());
    let mut seen = 0;
    access.note_epoch(&mut seen, Epoch { count: 1, lossy: 0 });
    access.note_epoch(&mut seen, Epoch { count: 2, lossy: 0 });
    assert!(!access.missed);
    access.note_epoch(&mut seen, Epoch { count: 3, lossy: 1 });
    assert!(std::mem::take(&mut access.missed) && seen == 1);
    access.note_epoch(&mut seen, Epoch { count: 4, lossy: 1 });
    assert!(!access.missed);
}

#[tokio::test]
async fn reauthorization_ends_revoked_sessions() {
    let (state, path) = crate::api::test_util::temp_state("ws_revoked").await;
    let db = &state.db;
    add_user(db, "tia").await;
    exec(
        db,
        "INSERT INTO tokens(token, username, created_at) VALUES('h:628b49d96dcde97a430dd4f597705899e09a968f793491e4b704cae33a40dc02', 'tia', 0), ('h:c44474038d459e40e4714afefa7bf8dae9f9834b22f5e8ec1dd434ecb62b512e', 'tia', 0)",
    )
    .await;
    let session = |token: &str| {
        let mut access = Access::new(Some(s("tia")), false, HashSet::new());
        access.token = Some(s(token));
        access
    };
    let (mut kept, mut gone) = (session("t1"), session("t2"));
    exec(db, "DELETE FROM tokens WHERE token = 'h:c44474038d459e40e4714afefa7bf8dae9f9834b22f5e8ec1dd434ecb62b512e'").await;
    assert!(kept.refresh(&state, 1).await);
    assert!(!gone.refresh(&state, 2).await);
    assert!(!wants(
        &WsEvent::TokensRevoked { username: s("tia") },
        Some("tia"),
        true,
        &HashSet::new(),
        &HashSet::new()
    ));
    crate::api::test_util::done(state, path).await;
}

#[test]
fn subscribe_checks_are_paced_and_the_last_list_wins() {
    let now = Instant::now();
    let names: Vec<String> = (0..200).map(|i| format!("Srv{i}")).collect();
    let mut guest = SubPace::new(false);
    let mut applied = 0;
    for _ in 0..200 {
        guest.want(names.clone(), HashMap::new());
        if guest.take(|servers, _| servers.len(), now).is_some() {
            applied += 1;
        }
    }
    assert_eq!(
        applied, 1,
        "one flood of unknown names runs its checks once"
    );
    let (waiting, _) = guest.wanted.clone().expect("the last list waits");
    assert_eq!(waiting.len(), GUEST_SUBSCRIBE_CAP);
    assert_eq!(waiting[0], "srv0");
    let due = guest.due.expect("due");
    assert!(due >= now + Duration::from_secs(3));
    assert!(guest.take(|servers, _| servers.len(), due).is_some());
    let mut user = SubPace::new(true);
    let mut applied = 0;
    for _ in 0..200 {
        user.want(vec![s("RChat"), s("rchat")], HashMap::new());
        if let Some((servers, _)) = user.take(|_, _| 0, now) {
            assert_eq!(servers, vec![s("rchat")]);
            applied += 1;
        }
    }
    assert_eq!(applied, (SUB_CHECKS_BURST / SUB_FRAME_COST) as usize);
    let mut tab = SubPace::new(true);
    tab.want(vec![s("rchat")], HashMap::new());
    assert!(
        tab.take(|servers, _| servers.len(), now).is_some(),
        "a normal client subscribes at once"
    );
}

#[tokio::test]
async fn a_joining_change_drops_subscriptions_to_servers_it_closed() {
    use crate::api::Settings;
    use crate::api::policy::ServerJoining;
    let (state, path) = crate::api::test_util::temp_state("ws_joining_change").await;
    for name in ["bob", "carol"] {
        add_user(&state.db, name).await;
    }
    exec(
        &state.db,
        "INSERT INTO servers(name, display_name, created_at) VALUES('open', 'open', 1)",
    )
    .await;
    exec(
        &state.db,
        "INSERT INTO members(server, username, joined_at) VALUES('open', 'bob', 1)",
    )
    .await;
    let mut carol = Access::new(Some("carol".to_string()), false, HashSet::new());
    let mut guest = Access::new(None, false, HashSet::new());
    let mut bob = Access::new(Some("bob".to_string()), false, set(&["open"]));
    for access in [&mut carol, &mut guest] {
        subscribe(&state, 1, access, vec![s("open")], HashMap::new()).await;
        assert_eq!(access.subs, set(&["open"]), "open to anyone by name");
    }
    carol.peek = Some(s("open"));
    let same = Settings::cached(&state.db).await;
    for access in [&mut carol, &mut guest, &mut bob] {
        access.reading = Some((same.server_joining, same.public_reading));
        access.topics_dirty = false;
        assert!(access.settings_changed(&state, 1, &same).await);
        assert!(!access.topics_dirty, "nothing about reading changed");
    }
    assert_eq!(carol.subs, set(&["open"]));

    for mode in [ServerJoining::Invites, ServerJoining::Nobody] {
        for access in [&mut carol, &mut guest] {
            access.subs = set(&["open"]);
        }
        exec(
            &state.db,
            "DELETE FROM settings WHERE key = 'server_joining'",
        )
        .await;
        sqlx::query("INSERT INTO settings(key, value) VALUES('server_joining', $1)")
            .bind(mode.as_str())
            .execute(&state.db)
            .await
            .expect("set");
        let changed = Settings {
            server_joining: mode,
            ..same
        };
        for access in [&mut carol, &mut guest, &mut bob] {
            assert!(
                access.settings_changed(&state, 1, &changed).await,
                "the connection stays open"
            );
        }
        assert_eq!(
            Settings::cached(&state.db).await.server_joining,
            mode,
            "the event's settings are the current ones, without waiting for a reload"
        );
        assert!(
            carol.subs.is_empty(),
            "{mode:?}: a non-member stops following"
        );
        assert_eq!(carol.peek, None);
        assert!(guest.subs.is_empty(), "{mode:?}: a guest stops following");
        assert_eq!(bob.member_servers, set(&["open"]), "{mode:?}: members stay");
        for access in [&mut carol, &mut guest] {
            subscribe(&state, 1, access, vec![s("open")], HashMap::new()).await;
            assert!(access.subs.is_empty(), "{mode:?}: and can't follow again");
        }
    }
    let off = Settings {
        guests_enabled: false,
        ..same
    };
    assert!(!guest.settings_changed(&state, 1, &off).await, "guests off");
    assert!(carol.settings_changed(&state, 1, &off).await);
    crate::api::test_util::done(state, path).await;
}

/// A message of `kind` by `username` in a channel of `server`, as it is broadcast.
fn posted(server: &str, kind: &str, username: &str) -> WsEvent {
    WsEvent::Message {
        at: crate::ws::At {
            server: Some(s(server)),
            channel_id: Some(1),
            dm_id: None,
            dm_users: None,
        },
        message: Box::new(Message {
            channel_id: Some(1),
            dm_id: None,
            kind: s(kind),
            author: UserRef {
                username: s(username),
                ..message().author
            },
            ..message()
        }),
    }
}

#[tokio::test]
async fn a_server_that_keeps_its_members_sends_outsiders_none_of_them() {
    let (state, path) = crate::api::test_util::temp_state("ws_member_privacy").await;
    outsiders_get_none_of_the_members(state.clone()).await;
    crate::api::test_util::done(state, path).await;
    if let Some((state, pg)) = crate::api::test_util::pg_state("ws_member_privacy").await {
        outsiders_get_none_of_the_members(state.clone()).await;
        crate::api::test_util::pg_done(state, pg).await;
    }
}

async fn outsiders_get_none_of_the_members(state: AppState) {
    for name in ["bob", "carol"] {
        add_user(&state.db, name).await;
    }
    exec(
        &state.db,
        "INSERT INTO servers(name, display_name, password_hash, public_read, members_visible, created_at) VALUES('vault', 'vault', 'hash', 1, 0, 1)",
    )
    .await;
    exec(
        &state.db,
        "INSERT INTO members(server, username, joined_at) VALUES('vault', 'bob', 1)",
    )
    .await;
    let mut carol = Access::new(Some(s("carol")), false, HashSet::new());
    let mut guest = Access::new(None, false, HashSet::new());
    let mut root = Access::new(Some(s("root")), true, HashSet::new());
    let mut bob = Access::new(Some(s("bob")), false, set(&["vault"]));
    for access in [&mut carol, &mut guest, &mut root] {
        subscribe(&state, 1, access, vec![s("vault")], HashMap::new()).await;
        assert_eq!(access.subs, set(&["vault"]), "it reads vault");
    }
    let listing = [
        WsEvent::PresenceChanged {
            server: s("vault"),
            username: s("bob"),
            online: true,
            online_count: 1,
        },
        joined("vault", "dave"),
        WsEvent::MemberLeft {
            server: s("vault"),
            username: s("bob"),
        },
        WsEvent::MemberKicked {
            server: s("vault"),
            username: s("bob"),
            banned: false,
        },
        WsEvent::MembersPurged {
            server: s("vault"),
            usernames: crate::bounded::Bounded::cut(vec![s("bob")]),
        },
        WsEvent::AdminChanged {
            server: s("vault"),
            username: s("bob"),
            is_admin: true,
            perms: 0,
        },
        WsEvent::MemberRolesChanged {
            server: s("vault"),
            username: s("bob"),
            role_ids: vec![1],
        },
        WsEvent::UserUpdated {
            user: UserRef {
                username: s("bob"),
                ..message().author
            },
            scope: UserScope {
                servers: vec![s("vault")],
                views: Vec::new(),
                users: Vec::new(),
            },
        },
        posted("vault", "join", "dave"),
        posted("vault", "leave", "bob"),
    ];
    let shown = |access: &Access| {
        let mut out: Vec<bool> = listing.iter().map(|ev| access.wants(ev)).collect();
        out.push(presence_snapshot(&state.hub, access, "vault").is_some());
        out
    };
    let all = vec![true; listing.len() + 1];
    let none = vec![false; listing.len() + 1];
    assert_eq!(shown(&carol), none, "carol reads vault from outside");
    assert_eq!(shown(&guest), none, "so does a guest");
    assert_eq!(shown(&root), all, "the site admin sees the members");
    assert!(
        carol.wants(&joined("vault", "carol")),
        "her own join still arrives"
    );
    for access in [&carol, &guest] {
        assert!(
            access.wants(&posted("vault", "user", "bob")),
            "what a member writes still arrives"
        );
    }
    assert!(
        !carol.wants(&posted("vault", "leave", "carol")),
        "the leave message of someone who left is as hidden as in the history"
    );
    let shared = WsEvent::UserUpdated {
        user: UserRef {
            username: s("bob"),
            ..message().author
        },
        scope: UserScope {
            servers: vec![s("vault"), s("rchat")],
            views: Vec::new(),
            users: Vec::new(),
        },
    };
    carol.member_servers.insert(s("rchat"));
    assert!(
        carol.wants(&shared),
        "bob's name through a server they share"
    );
    carol.member_servers.remove("rchat");
    let flip = |visible: bool| WsEvent::ServerUpdated {
        server: ServerSummaryLite {
            has_password: true,
            public_read: Some(true),
            members_visible: visible,
            hide_members: false,
            join_mode: Default::default(),
            listed: true,
            ..lite("vault")
        },
    };
    exec(&state.db, "UPDATE servers SET members_visible = 1").await;
    for access in [&mut carol, &mut guest, &mut bob] {
        assert!(on_event(&state, 1, access, &flip(true)).await.is_some());
    }
    assert_eq!(shown(&carol), all, "vault shows its members again");
    assert_eq!(shown(&guest), all);
    exec(&state.db, "UPDATE servers SET members_visible = 0").await;
    for access in [&mut carol, &mut guest, &mut bob] {
        assert!(on_event(&state, 1, access, &flip(false)).await.is_some());
    }
    assert_eq!(shown(&carol), none, "and keeps them to itself");
    assert_eq!(shown(&guest), none);
    assert!(
        listing.iter().all(|ev| bob.wants(ev)),
        "members see each other"
    );
    let mut dora = Access::new(Some(s("carol")), false, HashSet::new());
    let conn = state.hub.next_conn();
    assert_eq!(
        look(&state, conn, &mut dora, Some(s("vault"))).await,
        Some(s("vault"))
    );
    assert_eq!(dora.peek.as_deref(), Some("vault"));
    assert_eq!(shown(&dora), none, "a look from outside, too");
}

#[tokio::test]
async fn a_server_that_stops_being_readable_drops_its_followers() {
    let (state, path) = crate::api::test_util::temp_state("ws_public_read").await;
    for name in ["bob", "carol"] {
        add_user(&state.db, name).await;
    }
    exec(
        &state.db,
        "INSERT INTO servers(name, display_name, password_hash, public_read, created_at) VALUES('vault', 'vault', 'hash', 1, 1)",
    )
    .await;
    exec(
        &state.db,
        "INSERT INTO members(server, username, joined_at) VALUES('vault', 'bob', 1)",
    )
    .await;
    let mut carol = Access::new(Some("carol".to_string()), false, HashSet::new());
    let mut guest = Access::new(None, false, HashSet::new());
    let mut bob = Access::new(Some("bob".to_string()), false, set(&["vault"]));
    for access in [&mut carol, &mut guest] {
        subscribe(&state, 1, access, vec![s("vault")], HashMap::new()).await;
        assert_eq!(
            access.subs,
            set(&["vault"]),
            "its owner made it readable, password or not"
        );
    }
    exec(
        &state.db,
        "UPDATE servers SET public_read = 0 WHERE name = 'vault'",
    )
    .await;
    let updated = WsEvent::ServerUpdated {
        server: ServerSummaryLite {
            has_password: true,
            public_read: Some(false),
            guest_voice: false,
            guest_chat: false,
            ..lite("vault")
        },
    };
    for access in [&mut carol, &mut guest, &mut bob] {
        assert!(on_event(&state, 1, access, &updated).await.is_some());
    }
    assert!(carol.subs.is_empty(), "a non-member stops following");
    assert!(guest.subs.is_empty(), "a guest stops following");
    assert_eq!(bob.member_servers, set(&["vault"]), "members stay");
    crate::api::test_util::done(state, path).await;
}

#[tokio::test]
async fn reactions_to_membership_lines_follow_the_roster_and_the_history_floor() {
    use crate::api::Authed;
    use crate::api::reactions::{add_reaction, remove_reaction};
    use crate::api::test_util::{add_member, done, mem_user, temp_state};
    use axum::extract::{Path, State};
    let (state, path) = temp_state("ws_membership_reaction").await;
    let db = &state.db;
    let cid = general(db).await;
    for name in ["alice", "bob", "erin", "carol"] {
        add_user(db, name).await;
    }
    for (name, joined) in [("alice", 1), ("bob", 1), ("erin", 100)] {
        add_member(db, "rchat", name, 0, 0, joined).await;
    }
    exec(
        db,
        "UPDATE servers SET public_read = 1, members_visible = 0 WHERE name = 'rchat'",
    )
    .await;
    sqlx::query("INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history) VALUES($1, 'u:erin', 1, 1, 0)")
        .bind(cid)
        .execute(db)
        .await
        .unwrap();
    let mut bob = Access::new(Some(s("bob")), false, set(&["rchat"]));
    let mut erin = Access::new(Some(s("erin")), false, set(&["rchat"]));
    let mut carol = Access::new(Some(s("carol")), false, HashSet::new());
    let mut guest = Access::new(None, false, HashSet::new());
    for access in [&mut carol, &mut guest] {
        subscribe(&state, 1, access, vec![s("rchat")], HashMap::new()).await;
        assert_eq!(access.subs, set(&["rchat"]));
    }
    for (kind, at, outside) in [("join", 5, false), ("leave", 101, false), ("pin", 5, true)] {
        let id = sqlx::query("INSERT INTO messages(channel_id, author, content, kind, created_at) VALUES($1, 'bob', '', $2, $3) RETURNING id")
            .bind(cid)
            .bind(kind)
            .bind(at as i64)
            .fetch_one(db)
            .await
            .unwrap()
            .try_get::<i64, _>(0)
            .unwrap();
        let mut rx = state.hub.subscribe();
        for add in [true, false] {
            let path = Path((id, "👍".to_string()));
            let me = Authed(mem_user("alice", false));
            let _ = if add {
                add_reaction(State(state.clone()), path, me).await
            } else {
                remove_reaction(State(state.clone()), path, me).await
            }
            .unwrap();
            let ev = rx.try_recv().expect("reaction");
            let wire = serde_json::to_value(&ev).unwrap();
            assert!(wire.get("line").is_none());
            assert_eq!(wire["message_id"], id);
            let bus = to_bus_json(&ev).unwrap();
            let replay = crate::ws::repost::current(&state, serde_json::from_str(&bus).unwrap())
                .await
                .expect("current reaction");
            for (access, expected) in [
                (&mut bob, true),
                (&mut erin, at >= 100),
                (&mut carol, outside),
                (&mut guest, outside),
            ] {
                for event in [&ev, &replay] {
                    assert_eq!(
                        on_event(&state, 1, access, event).await,
                        Some(expected),
                        "{kind}"
                    );
                }
            }
            let unknown = serde_json::from_value(wire).unwrap();
            assert_eq!(on_event(&state, 1, &mut carol, &unknown).await, Some(false));
            assert_eq!(on_event(&state, 1, &mut erin, &unknown).await, Some(false));
        }
    }
    done(state, path).await;
}

#[tokio::test]
async fn deleted_notices_of_a_server_that_keeps_its_members_skip_outsiders() {
    let (state, path) = crate::api::test_util::temp_state("ws_deleted_notices").await;
    deleted_notices_skip_outsiders(state.clone()).await;
    crate::api::test_util::done(state, path).await;
    if let Some((state, pg)) = crate::api::test_util::pg_state("ws_deleted_notices").await {
        deleted_notices_skip_outsiders(state.clone()).await;
        crate::api::test_util::pg_done(state, pg).await;
    }
}

async fn deleted_notices_skip_outsiders(state: AppState) {
    use crate::api::Authed;
    use crate::api::bulk_delete::bulk_delete;
    use crate::api::messages::delete_message;
    use axum::Json;
    use axum::extract::{Path, State};
    let db = &state.db;
    for name in ["alice", "bob", "carol"] {
        add_user(db, name).await;
    }
    crate::db::NewUser::plain("root")
        .admin(true)
        .at(1)
        .add(db)
        .await;
    exec(db, "INSERT INTO servers(name, display_name, creator, public_read, members_visible, created_at) VALUES('club', 'club', 'alice', 1, 0, 1)").await;
    let cid = insert_id(
        db,
        "INSERT INTO channels(server, name, created_at) VALUES('club', 'general', 1) RETURNING id",
    )
    .await;
    crate::api::test_util::add_member(db, "club", "alice", 1, 0, 1).await;
    crate::api::test_util::add_member(db, "club", "bob", 0, 0, 1).await;
    let post = |kind: &'static str, author: &'static str| async move {
        sqlx::query("INSERT INTO messages(channel_id, author, content, kind, created_at) VALUES($1, $2, '', $3, $4) RETURNING id")
            .bind(cid)
            .bind(author)
            .bind(kind)
            .bind(now())
            .fetch_one(db)
            .await
            .unwrap()
            .try_get::<i64, _>(0)
            .unwrap()
    };
    let (joined, said, left, again) = (
        post("join", "fay").await,
        post("user", "alice").await,
        post("leave", "fay").await,
        post("join", "fay").await,
    );
    let mut carol = Access::new(Some(s("carol")), false, HashSet::new());
    let mut guest = Access::new(None, false, HashSet::new());
    let mut root = Access::new(Some(s("root")), true, HashSet::new());
    let mut bob = Access::new(Some(s("bob")), false, set(&["club"]));
    for access in [&mut carol, &mut guest, &mut root] {
        subscribe(&state, 1, access, vec![s("club")], HashMap::new()).await;
        assert_eq!(access.subs, set(&["club"]), "it reads club");
    }
    let alice = || Authed(crate::api::test_util::mem_user("alice", false));
    let mut rx = state.hub.subscribe();
    let mut next = move |bulk: bool| loop {
        match rx.try_recv() {
            Ok(ev @ WsEvent::MessageDeleted { .. }) if !bulk => break ev,
            Ok(ev @ WsEvent::MessagesDeleted { .. }) if bulk => break ev,
            Ok(_) => {}
            Err(e) => panic!("no deletion event ({e:?})"),
        }
    };
    let _ = delete_message(State(state.clone()), Path(joined), alice())
        .await
        .expect("delete");
    let ev = next(false);
    let wire = serde_json::to_string(&ev).unwrap();
    assert!(!wire.contains("notice"), "{wire}");
    for (access, shown) in [
        (&mut carol, false),
        (&mut guest, false),
        (&mut root, true),
        (&mut bob, true),
    ] {
        assert_eq!(
            on_event(&state, 1, access, &ev).await,
            Some(shown),
            "{:?} and the deleted join message",
            access.user
        );
    }
    let bulk = |ids: Vec<i64>| {
        let state = state.clone();
        async move {
            let _ = bulk_delete(
                State(state),
                alice(),
                Json(
                    serde_json::from_value(
                        serde_json::json!({ "scope": format!("c{cid}"), "ids": ids }),
                    )
                    .unwrap(),
                ),
            )
            .await
            .expect("bulk delete");
        }
    };
    bulk(vec![said, left]).await;
    let ev = next(true);
    let wire = serde_json::to_string(&ev).unwrap();
    assert!(!wire.contains("notices"), "{wire}");
    for access in [&mut carol, &mut guest] {
        assert_eq!(bulk_ids(&state, 1, access, &ev).await, Some(vec![said]));
    }
    for access in [&mut root, &mut bob] {
        let ids = bulk_ids(&state, 1, access, &ev)
            .await
            .expect("both deletions");
        let WsEvent::MessagesDeleted { ids: all, .. } = &ev else {
            unreachable!()
        };
        assert_eq!(&ids, all);
    }
    bulk(vec![again]).await;
    let ev = next(true);
    for (access, shown) in [(&mut carol, false), (&mut guest, false), (&mut bob, true)] {
        assert_eq!(
            bulk_ids(&state, 1, access, &ev).await,
            shown.then(|| vec![again])
        );
    }
}

#[test]
fn server_looks_stay_inside_a_server_that_keeps_its_members() {
    let look = |username: &str| WsEvent::MemberProfile {
        server: s("club"),
        username: s(username),
        profile: None,
        bio: false,
        view_only: false,
    };
    let mut reader = Access::new(Some(s("dave")), false, HashSet::new());
    reader.subs = set(&["club"]);
    assert!(reader.wants(&look("bob")));
    reader.note_option("club", false);
    assert!(!reader.wants(&look("bob")));
    assert!(reader.wants(&look("dave")));
    let member = Access::new(Some(s("carol")), false, set(&["club"]));
    assert!(member.wants(&look("bob")));
    let elsewhere = Access::new(Some(s("erin")), false, HashSet::new());
    assert!(!elsewhere.wants(&look("bob")));
    assert!(elsewhere.wants(&look("erin")));
}

#[tokio::test]
async fn a_hidden_member_list_sends_its_members_to_moderators_only() {
    let (state, path) = crate::api::test_util::temp_state("ws_member_lists").await;
    rosters_follow_the_member_list_rule(state.clone()).await;
    crate::api::test_util::done(state, path).await;
    if let Some((state, pg)) = crate::api::test_util::pg_state("ws_member_lists").await {
        rosters_follow_the_member_list_rule(state.clone()).await;
        crate::api::test_util::pg_done(state, pg).await;
    }
}

async fn rosters_follow_the_member_list_rule(state: AppState) {
    let db = &state.db;
    for name in ["alice", "bob", "carol", "root"] {
        add_user(db, name).await;
    }
    exec(db, "INSERT INTO servers(name, display_name, creator, created_at) VALUES('club', 'club', 'alice', 1)").await;
    exec(db, "INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES('club', 'alice', 1, 0, 1)").await;
    exec(
        db,
        "INSERT INTO members(server, username, joined_at) VALUES('club', 'bob', 1)",
    )
    .await;
    exec(
        db,
        "INSERT INTO members(server, username, joined_at) VALUES('club', 'carol', 1)",
    )
    .await;
    let mods: i64 = sqlx::query("INSERT INTO roles(server, name, color, perms) VALUES('club', 'mods', '#ffffff', 4) RETURNING id")
        .fetch_one(db)
        .await
        .expect("role")
        .try_get(0)
        .expect("id");
    sqlx::query("INSERT INTO user_roles(server, username, role_id) VALUES('club', 'carol', $1)")
        .bind(mods)
        .execute(db)
        .await
        .expect("role holder");
    let mut bob = Access::new(Some(s("bob")), false, set(&["club"]));
    let mut carol = Access::new(Some(s("carol")), false, set(&["club"]));
    let mut root = Access::new(Some(s("root")), true, HashSet::new());
    subscribe(&state, 1, &mut root, vec![s("club")], HashMap::new()).await;
    for access in [&mut bob, &mut carol] {
        access.note_closed(db).await;
    }
    let roster = [
        WsEvent::PresenceChanged {
            server: s("club"),
            username: s("alice"),
            online: true,
            online_count: 1,
        },
        joined("club", "dave"),
        WsEvent::MemberLeft {
            server: s("club"),
            username: s("alice"),
        },
        WsEvent::AdminChanged {
            server: s("club"),
            username: s("alice"),
            is_admin: true,
            perms: 0,
        },
        WsEvent::MemberRolesChanged {
            server: s("club"),
            username: s("alice"),
            role_ids: vec![mods],
        },
    ];
    let shown = |access: &Access| {
        let mut out: Vec<bool> = roster.iter().map(|ev| access.wants(ev)).collect();
        out.push(presence_snapshot(&state.hub, access, "club").is_some());
        out
    };
    let all = vec![true; roster.len() + 1];
    let none = vec![false; roster.len() + 1];
    for access in [&bob, &carol, &root] {
        assert_eq!(shown(access), all, "everyone holds View members");
    }
    exec(
        db,
        "UPDATE servers SET hide_members = 1 WHERE name = 'club'",
    )
    .await;
    let hidden = WsEvent::ServerUpdated {
        server: ServerSummaryLite {
            hide_members: true,
            ..lite("club")
        },
    };
    for access in [&mut bob, &mut carol, &mut root] {
        assert!(on_event(&state, 1, access, &hidden).await.is_some());
    }
    assert_eq!(shown(&bob), none, "bob is no moderator");
    assert_eq!(shown(&carol), all, "Kick and ban sees the list");
    assert_eq!(shown(&root), all, "the site admin always does");
    assert!(
        bob.wants(&WsEvent::MemberRolesChanged {
            server: s("club"),
            username: s("bob"),
            role_ids: vec![70],
        }),
        "his own roles still arrive"
    );
    assert!(
        bob.wants(&posted("club", "user", "alice")),
        "messages still arrive"
    );
    exec(
        db,
        "UPDATE servers SET hide_members = 0 WHERE name = 'club'",
    )
    .await;
    sqlx::query("UPDATE servers SET everyone_perms = $1 WHERE name = 'club'")
        .bind((rchat_perms::masks::BASE & !rchat_perms::masks::VIEW_MEMBERS) as i64)
        .execute(db)
        .await
        .expect("everyone");
    let changed = WsEvent::RolesChanged { server: s("club") };
    for access in [&mut bob, &mut carol] {
        assert!(on_event(&state, 1, access, &changed).await.is_some());
    }
    assert_eq!(shown(&bob), none, "@everyone lost View members");
    assert_eq!(shown(&carol), all);
    exec(
        db,
        "UPDATE servers SET everyone_perms = NULL WHERE name = 'club'",
    )
    .await;
    exec(db, "INSERT INTO settings(key, value) VALUES('member_lists', '0') ON CONFLICT(key) DO UPDATE SET value = excluded.value").await;
    let settings = crate::api::Settings::load(db).await;
    for access in [&mut bob, &mut carol, &mut root] {
        assert!(access.settings_changed(&state, 1, &settings).await);
        access.note_closed(db).await;
    }
    assert_eq!(shown(&bob), none, "the site turned member lists off");
    assert_eq!(shown(&carol), none, "for moderators too");
    assert_eq!(shown(&root), all, "but not for the site admin");
    exec(
        db,
        "UPDATE settings SET value = '1' WHERE key = 'member_lists'",
    )
    .await;
    let settings = crate::api::Settings::load(db).await;
    assert!(bob.settings_changed(&state, 1, &settings).await);
    assert!(bob.roster_dirty, "the switch changed");
    bob.note_closed(db).await;
    assert_eq!(shown(&bob), all);
}

#[tokio::test]
async fn a_socket_wakes_at_the_first_protection_deadline_and_closes_for_setup() {
    use crate::api::test_util::{done, temp_state};
    use crate::clock::Clock;
    let (state, path) = temp_state("ws_setup_deadline").await;
    let clock = Clock::fixed(90_000);
    let state = state.with_clock(clock.clone());
    let db = &state.db;
    add_user(db, "tia").await;
    sqlx::query("INSERT INTO tokens(token, username, created_at) VALUES($1, 'tia', 90000)")
        .bind(crate::db::secret_key("laptop"))
        .execute(db)
        .await
        .expect("token");
    let mut socket = Access::new(Some(s("tia")), false, Default::default());
    socket.token = Some(s("laptop"));
    socket.clock = clock.clone();
    let limits = crate::limits::Limits::default();
    assert!(socket.token_live(db, &limits).await.unwrap());
    assert_eq!(socket.setup_deadline, None);
    let mut rules = crate::api::Settings::cached(db).await;
    rules.protection_totp = crate::api::policy::ProtectionScope::Everyone;
    rules.protection_totp_grace_hours = 2;
    rules.protection_backup_phrase = crate::api::policy::ProtectionScope::Everyone;
    rules.protection_backup_phrase_grace_hours = 1;
    assert!(socket.settings_changed(&state, 1, &rules).await);
    assert_eq!(socket.setup_deadline, Some(93_600));
    clock.advance(3599);
    assert!(socket.token_live(db, &limits).await.unwrap());
    clock.advance(1);
    assert!(!socket.token_live(db, &limits).await.unwrap());
    assert_eq!(
        crate::ws::protocol::setup_close(socket.restricted.expect("limited")),
        (4403, "setup")
    );
    done(state, path).await;
}
