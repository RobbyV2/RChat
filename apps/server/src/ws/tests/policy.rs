use super::*;
use crate::api::access_profiles::events;
use crate::fanout::{Fanned, Route, Target, route};
use crate::ws::filter::on_event;
use crate::ws::rewrite::client_frame;
use serde_json::{Value, json};

fn viewer(name: &str, uid: i64, profile: Option<i64>, admin: bool) -> Access {
    let mut access = Access::new(Some(s(name)), admin, set(&["rchat"]));
    access.uid = Some(uid);
    access.profile_id = profile;
    access
}

#[test]
fn policy_events_recheck_the_local_admin_even_without_a_bus_echo() {
    let (hub, _bus) = Hub::replicated();
    let mut target = hub.open(1, &HashSet::from([Topic::User(s("alice"))]));
    let mut other = hub.open(2, &HashSet::from([Topic::User(s("bob"))]));
    hub.broadcast(events::admin(1, "alice", false));
    assert!(matches!(
        &target.rx.try_recv().unwrap().ev,
        WsEvent::SiteAdminChanged { admin: false, .. }
    ));
    assert!(other.rx.try_recv().is_err());
}

#[test]
fn policy_events_strip_private_routing_and_require_the_right_socket() {
    let alice = viewer("alice", 1, Some(8), false);
    let bob = viewer("bob", 2, Some(8), false);
    let admin = viewer("pat", 3, None, true);
    let reused = viewer("alice", 4, None, false);
    let guest = Access::new(None, false, set(&[]));
    let change = events::account(1, "alice");
    assert_eq!(route(&change), Route::To(vec![Target::User("alice")]));
    let bus = to_bus_json(&change).unwrap();
    let received: WsEvent = serde_json::from_str(&bus).unwrap();
    assert!(alice.wants(&received));
    assert!(!bob.wants(&received));
    assert!(!reused.wants(&received));
    assert!(!admin.wants(&received));
    assert_eq!(
        json!(received),
        json!({"type":"policy_changed","scope":"account"})
    );
    let shared = events::profile(8, false);
    assert!(alice.wants(&shared) && bob.wants(&shared));
    assert!(!admin.wants(&shared));
    assert_eq!(
        json!(shared),
        json!({"type":"policy_changed","scope":"profile"})
    );
    let default = events::profile(9, true);
    assert!(alice.wants(&default) && admin.wants(&default));
    assert!(!guest.wants(&default));
    let role = events::admin(1, "alice", true);
    assert!(admin.wants(&role) && alice.wants(&role));
    assert!(!reused.wants(&role) && !bob.wants(&role) && !guest.wants(&role));
    let fanned = Fanned::new(role, 1);
    let frame = |name| {
        let bytes = client_frame(&fanned, Some(name)).unwrap();
        serde_json::from_str::<Value>(bytes.as_str()).unwrap()
    };
    assert_eq!(
        frame("pat"),
        json!({"type":"site_admin_changed","admin":true,"username":"alice"})
    );
    assert_eq!(
        frame("alice"),
        json!({"type":"site_admin_changed","admin":true})
    );
}

#[test]
fn policy_events_only_refresh_open_visible_rosters() {
    let ev = WsEvent::MembersChanged {
        server: s("rchat"),
        joined: vec![s("bob")].try_into().unwrap(),
        left: vec![s("pat")].try_into().unwrap(),
    };
    assert_eq!(route(&ev), Route::To(vec![Target::View("rchat")]));
    assert_eq!(
        json!(ev),
        json!({"type":"members_changed","server":"rchat"})
    );
    let mut alice = viewer("alice", 1, None, false);
    assert!(!alice.wants(&ev));
    alice.viewing = Some(s("rchat"));
    assert!(alice.wants(&ev));
    alice.rosterless.insert(s("rchat"));
    assert!(!alice.wants(&ev));
    let mut bus: Value = serde_json::from_str(&to_bus_json(&ev).unwrap()).unwrap();
    assert_eq!(bus["left"], json!(["pat"]));
    bus["joined"] = json!(vec!["alice"; 201]);
    assert!(serde_json::from_value::<WsEvent>(bus).is_err());
}

#[tokio::test]
async fn policy_events_recheck_admin_only_feeds_after_a_missed_revoke() {
    let (state, path) = crate::api::test_util::temp_state("ws_admin_policy").await;
    let db = &state.db;
    crate::db::NewUser::plain("alice").admin(true).add(db).await;
    sqlx::query("INSERT INTO tokens(token,username,created_at) VALUES($1,'alice',$2)")
        .bind(crate::db::secret_key("laptop"))
        .bind(state.clock.unix())
        .execute(db)
        .await
        .unwrap();
    let mut access = Access::new(Some(s("alice")), true, set(&[]));
    access.token = Some(s("laptop"));
    assert!(access.token_live(db, &state.limits).await.unwrap());
    let registered = WsEvent::UserRegistered {
        user: message().author,
    };
    let conn = state.hub.next_conn();
    assert_eq!(
        on_event(&state, conn, &mut access, &registered).await,
        Some(true)
    );
    exec(
        db,
        "UPDATE users SET is_site_admin=0 WHERE username='alice'",
    )
    .await;
    access.admin_checked = tokio::time::Instant::now() - Duration::from_secs(6);
    assert_eq!(on_event(&state, conn, &mut access, &registered).await, None);
    crate::api::test_util::done(state, path).await;
}

#[tokio::test]
async fn policy_events_refresh_a_connected_socket_on_the_primary() {
    let (state, path) = crate::api::test_util::temp_state("ws_account_policy").await;
    let db = &state.db;
    add_user(db, "alice").await;
    sqlx::query("INSERT INTO tokens(token,username,created_at) VALUES($1,'alice',$2)")
        .bind(crate::db::secret_key("laptop"))
        .bind(state.clock.unix())
        .execute(db)
        .await
        .unwrap();
    let mut access = Access::new(Some(s("alice")), false, set(&[]));
    access.token = Some(s("laptop"));
    assert!(access.token_live(db, &state.limits).await.unwrap());
    let id = sqlx::query_scalar::<_, i64>(
        "INSERT INTO profiles(name,name_key,created_at,updated_at) VALUES('Lab','lab',1,1) RETURNING id",
    )
    .fetch_one(db)
    .await
    .unwrap();
    let change = events::profile(id, false);
    assert!(!access.wants(&change));
    sqlx::query("UPDATE users SET profile_id=$1,policy_rev=policy_rev+1 WHERE username='alice'")
        .bind(id)
        .execute(db)
        .await
        .unwrap();
    exec(
        db,
        "INSERT INTO members(server,username,joined_at) VALUES('rchat','alice',1)",
    )
    .await;
    let changed = events::account(access.uid.unwrap(), "alice");
    let conn = state.hub.next_conn();
    assert_eq!(
        on_event(&state, conn, &mut access, &changed).await,
        Some(true)
    );
    assert!(access.wants(&change));
    assert!(access.member_servers.contains("rchat"));
    // A profile notification in flight when an account left it is suppressed.
    exec(
        db,
        "UPDATE users SET profile_id=NULL WHERE username='alice'",
    )
    .await;
    assert_eq!(
        on_event(&state, conn, &mut access, &change).await,
        Some(false)
    );
    assert!(!access.wants(&change));
    crate::api::test_util::done(state, path).await;
}
