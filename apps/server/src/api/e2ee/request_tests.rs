use crate::api::SettingsExt as _;
use std::collections::HashSet;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;

use super::commit_tests::{issue_add, live, req, send};
use super::group_tests::{device, gid_bytes, world};
use super::spaces::{DmGroupReq, dm_group};
use super::tests::{Dev, refused, register, session};
use crate::api::Authed;
use crate::api::test_util::{done, mem_user};
use crate::clock::Clock;
use crate::e2ee::committer;
use crate::e2ee::store::group_row;
use crate::fanout::Topic;
use crate::state::AppState;
use crate::ws::WsEvent;

pub(super) async fn switch(state: &AppState, on: bool) {
    sqlx::query("INSERT INTO settings(key, value) VALUES('e2ee', $1) ON CONFLICT(key) DO UPDATE SET value = excluded.value")
        .bind(if on { "1" } else { "0" })
        .execute(&state.db)
        .await
        .expect("switch");
    crate::api::Settings::forget(&state.db);
}

fn online(state: &AppState, conn: u64, user: &str) -> crate::fanout::Inbox {
    state
        .hub
        .open(conn, &HashSet::from([Topic::User(user.to_string())]))
}

async fn ask(
    state: &AppState,
    who: &str,
    dev: &Dev,
    dm: i64,
    compliance_seen: bool,
) -> Result<(String, String), crate::api::ApiError> {
    dm_group(
        State(state.clone()),
        Authed(mem_user(who, false)),
        device(dev, who),
        Path(dm),
        Json(DmGroupReq { compliance_seen }),
    )
    .await
    .map(|Json(g)| (g.group.id, g.group.state))
}

fn requests(rx: &mut tokio::sync::broadcast::Receiver<WsEvent>) -> Vec<WsEvent> {
    std::iter::from_fn(|| rx.try_recv().ok())
        .filter(|e| {
            matches!(
                e,
                WsEvent::E2eeCreateRequest { .. } | WsEvent::E2eeCommitRequest { .. }
            )
        })
        .collect()
}

#[tokio::test]
async fn a_dm_group_is_reserved_once_and_its_creation_asked_of_this_device() {
    let (state, path, alice, _bob, _gid) = world("e2ee_dm_group").await;
    let dm: i64 = sqlx::query_scalar("SELECT id FROM dms WHERE user_a = 'alice'")
        .fetch_one(&state.db)
        .await
        .expect("dm");
    let missing = refused(ask(&state, "alice", &alice, dm, false).await);
    assert_eq!(
        missing,
        Some((StatusCode::NOT_FOUND, "Not found".to_string()))
    );
    switch(&state, true).await;
    sqlx::query("DELETE FROM e2ee_groups")
        .execute(&state.db)
        .await
        .expect("no group yet");
    sqlx::query("DELETE FROM e2ee_spaces")
        .execute(&state.db)
        .await
        .expect("no space yet");
    assert_eq!(
        refused(ask(&state, "alice", &alice, dm, true).await),
        Some((
            StatusCode::CONFLICT,
            "Settings changed. Try again.".to_string()
        ))
    );
    let _a = online(&state, 1, "alice");
    let _b = online(&state, 2, "bob");
    let mut rx = state.hub.subscribe();
    let (gid, group_state) = ask(&state, "alice", &alice, dm, false)
        .await
        .expect("group");
    assert_eq!(group_state, "creating");
    let row = group_row(&state.db, &gid)
        .await
        .expect("row")
        .expect("group");
    assert_eq!(
        (row.request_kind.as_deref(), row.request_device.as_deref()),
        (Some("create"), Some(alice.id.as_str()))
    );
    let sent = requests(&mut rx);
    assert!(matches!(sent.as_slice(),
        [WsEvent::E2eeCreateRequest { group, device_id, username, audience, .. }]
            if *group == gid && *device_id == alice.id && username == "alice" && audience == "dm"));
    let (again, _) = ask(&state, "alice", &alice, dm, false)
        .await
        .expect("the same");
    assert_eq!(again, gid);
    assert!(
        requests(&mut rx).is_empty(),
        "no second request while one is open"
    );
    let carol = Dev::new("carol", 3);
    let lonely: i64 =
        sqlx::query_scalar("INSERT INTO dms(user_a, user_b) VALUES('alice', 'carol') RETURNING id")
            .fetch_one(&state.db)
            .await
            .expect("dm");
    assert_eq!(
        refused(ask(&state, "alice", &alice, lonely, false).await),
        Some((
            StatusCode::BAD_REQUEST,
            "The other side hasn't set up encryption".to_string()
        ))
    );
    assert_eq!(
        refused(ask(&state, "carol", &carol, dm, false).await),
        missing,
        "a stranger gets the same 404"
    );
    done(state, path).await;
}

#[tokio::test]
async fn an_unanswered_request_moves_to_the_next_device() {
    let (state, path, alice, bob, gid) = world("e2ee_request_timeout").await;
    let clock = Clock::fixed(state.clock.unix());
    let state = state.with_clock(clock.clone());
    sqlx::query("UPDATE e2ee_groups SET request_device = NULL, request_at = NULL WHERE id = $1")
        .bind(&gid)
        .execute(&state.db)
        .await
        .expect("unasked");
    let _a = online(&state, 1, "alice");
    let _b = online(&state, 2, "bob");
    let mut rx = state.hub.subscribe();
    let first = committer::request(&state, &gid, None, Some(&alice.id))
        .await
        .expect("asked")
        .expect("a device");
    assert_eq!(first, alice.id);
    clock.advance(10);
    committer::check(&state).await.expect("checked");
    assert_eq!(
        group_row(&state.db, &gid)
            .await
            .expect("row")
            .and_then(|g| g.request_device),
        Some(alice.id.clone()),
        "still within its time"
    );
    clock.advance(10);
    committer::check(&state).await.expect("checked");
    assert_eq!(
        group_row(&state.db, &gid)
            .await
            .expect("row")
            .and_then(|g| g.request_device),
        Some(bob.id.clone())
    );
    let sent = requests(&mut rx);
    assert_eq!(sent.len(), 2);
    assert!(
        matches!(&sent[1], WsEvent::E2eeCreateRequest { device_id, username, .. }
        if *device_id == bob.id && username == "bob")
    );
    done(state, path).await;
}

#[tokio::test]
async fn the_creator_is_asked_to_commit_and_nothing_new_is_issued_meanwhile() {
    let (state, path, alice, mut bob, gid, mut mls) = live("e2ee_commit_request").await;
    let _a = online(&state, 1, "alice");
    let mut rx = state.hub.subscribe();
    crate::e2ee::driver::changed(&state, crate::e2ee::driver::Change::Group { gid: &gid })
        .await
        .expect("driven");
    let add = issue_add(&state, &gid, 0, &mut bob).await;
    let sent = requests(&mut rx);
    assert!(
        matches!(sent.as_slice(),
        [WsEvent::E2eeCommitRequest { group, epoch: 0, refs, reason, device_id, .. }]
            if *group == gid && *refs == vec![add.r#ref.clone()] && reason == "add" && *device_id == alice.id),
        "{}",
        sent.len()
    );
    let mut late = Dev::new("bob", 4);
    register(
        &state,
        session(&state, "bob", "tb4", 0),
        late.body(state.clock.unix(), None),
    )
    .await
    .expect("another device");
    let held: Option<Option<String>> = sqlx::query_scalar(
        "SELECT proposal_ref FROM e2ee_pending WHERE group_id = $1 AND device_id = $2",
    )
    .bind(&gid)
    .bind(&late.id)
    .fetch_optional(&state.db)
    .await
    .expect("pending");
    assert_eq!(held, Some(None), "waits while the request is open");
    let g = gid_bytes(&gid);
    mls.stage(&g, &add.message).expect("staged");
    let made = mls
        .commit_refs(&g, &[hex::decode(&add.r#ref).expect("ref")], false)
        .expect("commit");
    send(
        &state,
        &alice,
        "alice",
        &gid,
        req(0, add.id, &[&add], &made),
    )
    .await
    .map_err(|_| "refused")
    .expect("committed");
    let issued: Option<Option<String>> = sqlx::query_scalar(
        "SELECT proposal_ref FROM e2ee_pending WHERE group_id = $1 AND device_id = $2",
    )
    .bind(&gid)
    .bind(&late.id)
    .fetch_optional(&state.db)
    .await
    .expect("pending");
    assert!(issued.flatten().is_some(), "issued at the next epoch");
    let sent = requests(&mut rx);
    assert!(matches!(
        sent.last(),
        Some(WsEvent::E2eeCommitRequest { epoch: 1, .. })
    ));
    done(state, path).await;
}

#[tokio::test]
async fn a_group_of_the_older_suite_closes_and_its_dm_starts_another() {
    let (state, path, alice, _bob, gid) = world("e2ee_older_group").await;
    switch(&state, true).await;
    let dm: i64 = sqlx::query_scalar("SELECT id FROM dms WHERE user_a = 'alice'")
        .fetch_one(&state.db)
        .await
        .expect("dm");
    sqlx::query("UPDATE e2ee_groups SET state = 'live', public_state = $2, request_kind = NULL, request_device = NULL WHERE id = $1")
        .bind(&gid)
        .bind(rchat_e2ee::fixtures::bare_group(gid_bytes(&gid)))
        .execute(&state.db)
        .await
        .expect("an older group");
    let loaded = crate::e2ee::store::Views::shared()
        .load(&state.db, &gid)
        .await
        .map(|_| ());
    assert_eq!(
        refused(loaded),
        Some((StatusCode::NOT_FOUND, "Not found".to_string()))
    );
    let closed = group_row(&state.db, &gid)
        .await
        .expect("row")
        .expect("kept");
    assert_eq!(closed.state, "closed");
    let (next, next_state) = ask(&state, "alice", &alice, dm, false)
        .await
        .expect("another group");
    assert_ne!(next, gid);
    assert_eq!(next_state, "creating");
    done(state, path).await;
}

#[tokio::test]
async fn the_dm_group_asked_for_is_checked_for_its_suite() {
    let (state, path, alice, _bob, gid) = world("e2ee_older_group_asked").await;
    switch(&state, true).await;
    let dm: i64 = sqlx::query_scalar("SELECT id FROM dms WHERE user_a = 'alice'")
        .fetch_one(&state.db)
        .await
        .expect("dm");
    sqlx::query("UPDATE e2ee_groups SET state = 'live', public_state = $2, request_kind = NULL, request_device = NULL WHERE id = $1")
        .bind(&gid)
        .bind(rchat_e2ee::fixtures::bare_group(gid_bytes(&gid)))
        .execute(&state.db)
        .await
        .expect("an older group");
    let (next, _) = ask(&state, "alice", &alice, dm, false)
        .await
        .expect("another group");
    assert_ne!(next, gid);
    let states: Vec<(String, String)> =
        sqlx::query_as("SELECT id, state FROM e2ee_groups ORDER BY created_at, id")
            .fetch_all(&state.db)
            .await
            .expect("groups");
    assert!(
        states.contains(&(gid.clone(), "closed".to_string())),
        "{states:?}"
    );
    assert!(
        states.contains(&(next, "creating".to_string())),
        "{states:?}"
    );
    done(state, path).await;
}

#[tokio::test]
async fn a_device_change_closes_a_group_of_the_older_suite_and_goes_through() {
    let (state, path, _alice, _bob, gid) = world("e2ee_older_group_driven").await;
    switch(&state, true).await;
    sqlx::query("UPDATE e2ee_groups SET state = 'live', public_state = $2, request_kind = NULL, request_device = NULL WHERE id = $1")
        .bind(&gid)
        .bind(rchat_e2ee::fixtures::bare_group(gid_bytes(&gid)))
        .execute(&state.db)
        .await
        .expect("an older group");
    sqlx::query("INSERT INTO e2ee_pending(group_id, device_id, op, urgent, reason, due_at, created_at) SELECT $1, id, 'add', 1, 'roster', 0, 0 FROM e2ee_devices WHERE username = 'bob'")
        .bind(&gid)
        .execute(&state.db)
        .await
        .expect("a due add");
    crate::e2ee::driver::changed(&state, crate::e2ee::driver::Change::Device { user: "bob" })
        .await
        .expect("the change goes through");
    let issued = crate::e2ee::driver::issue(&state, &gid, state.clock.unix())
        .await
        .expect("nothing to issue");
    assert!(issued.is_empty());
    let row = group_row(&state.db, &gid)
        .await
        .expect("row")
        .expect("kept");
    assert_eq!(row.state, "closed");
    done(state, path).await;
}
