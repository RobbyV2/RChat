use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rchat_e2ee::client::Device as MlsDevice;

use super::commit_tests::{issue_add, live, req, send};
use super::external::{ExternalReq, external_commit};
use super::group_tests::{device, gid_bytes};
use super::groups::Refused;
use super::tests::{Dev, refused};
use super::welcomes::{GroupInfoQuery, WelcomesQuery, group_info, list_welcomes, tree};
use crate::api::ApiError;
use crate::api::test_util::done;
use crate::limits::Limits;
use crate::state::AppState;

fn error(r: Result<i64, Refused>) -> Option<(StatusCode, String)> {
    match r {
        Ok(_) => None,
        Err(Refused::Error(e)) => refused::<()>(Err(e)),
        Err(Refused::Stale { .. }) => Some((StatusCode::CONFLICT, "Stale epoch".to_string())),
        Err(Refused::Changed { .. }) => {
            Some((StatusCode::CONFLICT, "Proposals changed".to_string()))
        }
    }
}

async fn info(state: &AppState, dev: &Dev, name: &str, gid: &str) -> (i64, Vec<u8>, Vec<u8>) {
    let Json(out) = group_info(
        State(state.clone()),
        device(dev, name),
        Path(gid.to_string()),
        Query(GroupInfoQuery { resync: Some(1) }),
    )
    .await
    .expect("info");
    (
        out.epoch,
        URL_SAFE_NO_PAD.decode(out.group_info).expect("info"),
        URL_SAFE_NO_PAD.decode(out.tree).expect("tree"),
    )
}

async fn join(state: &AppState, dev: &Dev, name: &str, gid: &str) -> Result<i64, Refused> {
    let (epoch, gi, tree) = info(state, dev, name, gid).await;
    let mut fresh =
        MlsDevice::new(dev.mls.identity().clone(), Some(dev.mls.signer_secret())).expect("device");
    let out = fresh.external_join(&gi, &tree).expect("join");
    external_commit(
        State(state.clone()),
        device(dev, name),
        Path(gid.to_string()),
        Json(ExternalReq {
            epoch,
            commit: URL_SAFE_NO_PAD.encode(&out.commit),
            group_info: URL_SAFE_NO_PAD.encode(&out.group_info),
        }),
    )
    .await
    .map(|Json(o)| o.epoch)
}

/// Bob's device joined Alice's group from its Welcome.
async fn with_bob(tag: &str, limits: Limits) -> (AppState, std::path::PathBuf, Dev, Dev, String) {
    let (state, path, alice, mut bob, gid, mut mls) = live(tag).await;
    let state = state.with_limits(Arc::new(limits));
    let g = gid_bytes(&gid);
    let add = issue_add(&state, &gid, 0, &mut bob).await;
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
    .expect("added");
    let welcome = list_welcomes(
        State(state.clone()),
        device(&bob, "bob"),
        Query(WelcomesQuery { after: 0 }),
    )
    .await
    .expect("welcomes")
    .0
    .remove(0);
    let res = tree(
        State(state.clone()),
        device(&bob, "bob"),
        Path(gid.clone()),
        Query(super::welcomes::TreeQuery { epoch: 1 }),
    )
    .await
    .expect("tree");
    let t = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .expect("body");
    bob.mls
        .join_welcome(&URL_SAFE_NO_PAD.decode(&welcome.data).expect("part"), &t)
        .expect("joined");
    (state, path, alice, bob, gid)
}

#[tokio::test]
async fn a_device_that_lost_its_state_rejoins_once_a_pace() {
    let (state, path, _alice, bob, gid) = with_bob(
        "e2ee_resync",
        Limits {
            e2ee_resyncs_per_day: 1,
            e2ee_tree_fetches_per_hour: 1,
            ..Limits::default()
        },
    )
    .await;
    assert_eq!(error(join(&state, &bob, "bob", &gid).await), None);
    let leaves: Vec<(i64, String)> =
        sqlx::query_as("SELECT leaf, device_id FROM e2ee_leaves WHERE group_id = $1 ORDER BY leaf")
            .bind(&gid)
            .fetch_all(&state.db)
            .await
            .expect("leaves");
    assert_eq!(leaves.len(), 2, "the old leaf went: {leaves:?}");
    assert_eq!(
        leaves.iter().filter(|(_, d)| *d == bob.id).count(),
        1,
        "{leaves:?}"
    );
    let kinds: Vec<String> =
        sqlx::query_scalar("SELECT kind FROM e2ee_handshakes WHERE group_id = $1 ORDER BY id")
            .bind(&gid)
            .fetch_all(&state.db)
            .await
            .expect("log");
    assert_eq!(kinds.last().map(String::as_str), Some("external"));
    assert_eq!(
        error(join(&state, &bob, "bob", &gid).await),
        Some((
            StatusCode::TOO_MANY_REQUESTS,
            "Too many key updates. Try again later.".to_string()
        ))
    );
    done(state, path).await;
}

#[tokio::test]
async fn a_rejoin_between_reading_the_group_and_loading_its_view_reports_the_new_epoch() {
    let (state, path, _alice, bob, gid) = with_bob("e2ee_rejoin_race", Limits::default()).await;
    let previous = crate::e2ee::store::group_row(&state.db, &gid)
        .await
        .unwrap()
        .unwrap();
    let current = join(&state, &bob, "bob", &gid)
        .await
        .ok()
        .expect("rejoined");
    let result = super::groups::commit_view(&state.db, &gid, previous.epoch).await;
    assert!(
        matches!(result, Err(Refused::Stale { epoch, after }) if epoch == current && after > 0)
    );
    let loaded = super::groups::commit_view(&state.db, &gid, current).await;
    assert!(matches!(loaded, Ok(view) if view.epoch() == current as u64));
    done(state, path).await;
}

#[tokio::test]
async fn a_pending_removal_lands_before_a_rejoin() {
    let (state, path, _alice, bob, gid) = with_bob("e2ee_resync_waits", Limits::default()).await;
    sqlx::query("INSERT INTO e2ee_pending(group_id, device_id, op, urgent, reason, epoch, proposal_ref, due_at, created_at) VALUES($1, 'x', 'remove', 1, 'kick', 1, 'ab', 0, 0)")
        .bind(&gid)
        .execute(&state.db)
        .await
        .expect("pending");
    assert_eq!(
        error(join(&state, &bob, "bob", &gid).await),
        Some((StatusCode::CONFLICT, "Try again".to_string()))
    );
    sqlx::query("DELETE FROM e2ee_pending WHERE group_id = $1")
        .bind(&gid)
        .execute(&state.db)
        .await
        .expect("landed");
    assert_eq!(error(join(&state, &bob, "bob", &gid).await), None);
    done(state, path).await;
}

#[tokio::test]
async fn a_late_add_joins_a_small_group_by_itself() {
    for (small, joins) in [(1, true), (0, false)] {
        let (state, path, _alice, bob, gid, _mls) = live("e2ee_late_add").await;
        let state = state.with_limits(Arc::new(Limits {
            e2ee_small_group_leaves: small,
            ..Limits::default()
        }));
        let t = state.clock.unix();
        sqlx::query("UPDATE e2ee_pending SET created_at = $3 WHERE group_id = $1 AND device_id = $2 AND op = 'add'")
            .bind(&gid)
            .bind(&bob.id)
            .bind(t)
            .execute(&state.db)
            .await
            .expect("the driver's Add, just made");
        assert_eq!(
            error(join(&state, &bob, "bob", &gid).await),
            Some((StatusCode::BAD_REQUEST, "Commit not allowed".to_string())),
            "an Add still in time"
        );
        sqlx::query("UPDATE e2ee_pending SET created_at = $2 WHERE group_id = $1")
            .bind(&gid)
            .bind(t - 60)
            .execute(&state.db)
            .await
            .expect("late");
        let outcome = error(join(&state, &bob, "bob", &gid).await);
        match joins {
            true => {
                assert_eq!(outcome, None);
                let pending: i64 =
                    sqlx::query_scalar("SELECT COUNT(*) FROM e2ee_pending WHERE group_id = $1")
                        .bind(&gid)
                        .fetch_one(&state.db)
                        .await
                        .expect("count");
                assert_eq!(pending, 0);
            }
            false => assert_eq!(
                outcome,
                Some((StatusCode::BAD_REQUEST, "Commit not allowed".to_string()))
            ),
        }
        done(state, path).await;
    }
}

#[tokio::test]
async fn resync_fetches_skip_the_tree_pace_up_to_their_own_cap() {
    let (state, path, alice, _bob, gid, _mls) = live("e2ee_resync_fetches").await;
    let state = state.with_limits(Arc::new(Limits {
        e2ee_resyncs_per_day: 1,
        e2ee_tree_fetches_per_hour: 1,
        ..Limits::default()
    }));
    let fetch = |resync: Option<u8>| {
        let state = state.clone();
        let who = device(&alice, "alice");
        let gid = gid.clone();
        async move {
            group_info(
                State(state),
                who,
                Path(gid),
                Query(GroupInfoQuery { resync }),
            )
            .await
            .map(|_| ())
        }
    };
    for _ in 0..2 {
        fetch(Some(1)).await.expect("a resync fetch");
    }
    fetch(Some(1)).await.expect("past the cap, the tree pace");
    let past: Result<(), ApiError> = fetch(None).await;
    assert_eq!(
        refused(past).map(|r| r.0),
        Some(StatusCode::TOO_MANY_REQUESTS)
    );
    assert!(crate::e2ee::holds::Holds::shared().held(&gid, tokio::time::Instant::now()));
    done(state, path).await;
}
