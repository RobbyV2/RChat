use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rchat_e2ee::client::{CommitOut as Made, Device as MlsDevice, Incoming};
use serde_json::Value;

use super::group_tests::{binding, device, gid_bytes, put, world};
use super::groups::{CommitReq, LogQuery, Refused, commit, handshakes};
use super::tests::{Dev, refused};
use crate::api::test_util::done;
use crate::e2ee::log;
use crate::e2ee::store::{Views, group_row};
use crate::state::AppState;
use crate::ws::WsEvent;

/// A proposal the delivery service issued, as the driver logs it.
pub(super) struct Issued {
    pub(super) message: Vec<u8>,
    pub(super) r#ref: String,
    pub(super) id: i64,
}

/// The Add of `dev` for `epoch`: the one the driver issued for a registered device, else one
/// issued here.
pub(super) async fn issue_add(state: &AppState, gid: &str, epoch: i64, dev: &mut Dev) -> Issued {
    let issued = sqlx::query_as::<_, (String, i64, Vec<u8>)>("SELECT p.proposal_ref, h.id, h.data FROM e2ee_pending p JOIN e2ee_handshakes h ON h.group_id = p.group_id AND h.proposal_ref = p.proposal_ref WHERE p.group_id = $1 AND p.device_id = $2 AND p.epoch = $3")
        .bind(gid)
        .bind(&dev.id)
        .bind(epoch)
        .fetch_optional(&state.db)
        .await
        .expect("pending");
    if let Some((r#ref, id, message)) = issued {
        return Issued { message, r#ref, id };
    }
    let kp = URL_SAFE_NO_PAD
        .decode(dev.packages(1, false, state.clock.unix(), 56).remove(0))
        .expect("package");
    let keys = crate::e2ee::ds_keys(&state.db).await.expect("keys");
    let (_, view) = Views::shared().load(&state.db, gid).await.expect("view");
    let (proposed, kp_ref) = view.add_proposal(&kp, &keys.signer).expect("add");
    logged(
        state,
        gid,
        epoch,
        &dev.id,
        "add",
        proposed,
        Some(hex::encode(kp_ref)),
    )
    .await
}

async fn issue_remove(state: &AppState, gid: &str, epoch: i64, leaf: u32, device: &str) -> Issued {
    let keys = crate::e2ee::ds_keys(&state.db).await.expect("keys");
    let (_, view) = Views::shared().load(&state.db, gid).await.expect("view");
    let proposed = view.remove_proposal(leaf, &keys.signer).expect("remove");
    logged(state, gid, epoch, device, "remove", proposed, None).await
}

async fn logged(
    state: &AppState,
    gid: &str,
    epoch: i64,
    device: &str,
    op: &str,
    proposed: rchat_e2ee::ds::Proposed,
    kp_ref: Option<String>,
) -> Issued {
    let r#ref = hex::encode(&proposed.r#ref);
    let mut conn = state.db.acquire().await.expect("conn");
    let id = log::append(
        &mut conn,
        gid,
        epoch,
        "proposal",
        log::DS,
        Some(&r#ref),
        &proposed.message,
        state.clock.unix(),
    )
    .await
    .expect("logged");
    sqlx::query("INSERT INTO e2ee_pending(group_id, device_id, op, urgent, reason, epoch, proposal_ref, kp_ref, due_at, created_at) VALUES($1, $2, $3, 1, 'test', $4, $5, $6, 0, 0)")
        .bind(gid)
        .bind(device)
        .bind(op)
        .bind(epoch)
        .bind(&r#ref)
        .bind(kp_ref)
        .execute(&mut *conn)
        .await
        .expect("pending");
    Issued {
        message: proposed.message,
        r#ref,
        id,
    }
}

pub(super) fn req(epoch: i64, after: i64, refs: &[&Issued], made: &Made) -> CommitReq {
    CommitReq {
        epoch,
        after,
        refs: refs.iter().map(|i| i.r#ref.clone()).collect(),
        commit: URL_SAFE_NO_PAD.encode(&made.commit),
        group_info: URL_SAFE_NO_PAD.encode(&made.group_info),
        welcome: made.welcome.as_ref().map(|w| URL_SAFE_NO_PAD.encode(w)),
    }
}

pub(super) async fn send(
    state: &AppState,
    dev: &Dev,
    name: &str,
    gid: &str,
    r: CommitReq,
) -> Result<i64, Refused> {
    commit(
        State(state.clone()),
        device(dev, name),
        Path(gid.to_string()),
        Json(r),
    )
    .await
    .map(|Json(out)| out.epoch)
}

/// The body of a refused commit.
async fn body(r: Refused) -> (StatusCode, Value) {
    let res = r.into_response();
    let status = res.status();
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .expect("body");
    (status, serde_json::from_slice(&bytes).expect("json"))
}

/// A live DM group Alice's device made, the device holding it, and Bob's device.
pub(super) async fn live(tag: &str) -> (AppState, std::path::PathBuf, Dev, Dev, String, MlsDevice) {
    let (state, path, alice, bob, gid) = world(tag).await;
    let ds = crate::e2ee::ds_keys(&state.db)
        .await
        .expect("keys")
        .signer
        .public();
    let mut mls = MlsDevice::new(
        alice.mls.identity().clone(),
        Some(alice.mls.signer_secret()),
    )
    .expect("device");
    let made = mls
        .create_group(gid_bytes(&gid), &binding(), &ds)
        .expect("group");
    put(&state, device(&alice, "alice"), &gid, &made)
        .await
        .expect("live");
    (state, path, alice, bob, gid, mls)
}

pub(super) fn copy(mls: &MlsDevice, gid: &[u8; 16]) -> MlsDevice {
    let mut other =
        MlsDevice::new(mls.identity().clone(), Some(mls.signer_secret())).expect("device");
    other
        .import_group(&mls.export_group(gid).expect("export"))
        .expect("import");
    other
}

#[tokio::test]
async fn adds_need_a_welcome_and_land_once() {
    let (state, path, alice, mut bob, gid, mut mls) = live("e2ee_commit_add").await;
    let g = gid_bytes(&gid);
    let add = issue_add(&state, &gid, 0, &mut bob).await;
    assert_eq!(
        mls.stage(&g, &add.message).expect("staged"),
        Incoming::Proposal {
            r#ref: hex::decode(&add.r#ref).expect("ref")
        }
    );
    let made = mls
        .commit_refs(&g, &[hex::decode(&add.r#ref).expect("ref")], false)
        .expect("commit");
    let without = CommitReq {
        welcome: None,
        ..req(0, add.id, &[&add], &made)
    };
    assert_eq!(
        refused(
            send(&state, &alice, "alice", &gid, without)
                .await
                .map_err(|r| match r {
                    Refused::Error(e) => e,
                    _ => panic!("an error"),
                })
        ),
        Some((StatusCode::BAD_REQUEST, "Welcome incomplete".to_string()))
    );
    let unnamed = req(0, add.id, &[], &made);
    let (status, refusal) = body(
        send(&state, &alice, "alice", &gid, unnamed)
            .await
            .unwrap_err(),
    )
    .await;
    assert_eq!(
        (status, &refusal["error"]),
        (StatusCode::BAD_REQUEST, &Value::from("Invalid commit"))
    );
    let mut rx = state.hub.subscribe();
    let epoch = send(
        &state,
        &alice,
        "alice",
        &gid,
        req(0, add.id, &[&add], &made),
    )
    .await
    .map_err(|_| "refused")
    .expect("accepted");
    assert_eq!(epoch, 1);
    mls.confirm(&g).expect("confirmed");
    let row = group_row(&state.db, &gid)
        .await
        .expect("row")
        .expect("group");
    assert_eq!((row.epoch, row.leaves), (1, 2));
    let leaves: Vec<(i64, String)> =
        sqlx::query_as("SELECT leaf, device_id FROM e2ee_leaves WHERE group_id = $1 ORDER BY leaf")
            .bind(&gid)
            .fetch_all(&state.db)
            .await
            .expect("leaves");
    assert_eq!(leaves, [(0, alice.id.clone()), (1, bob.id.clone())]);
    let pending: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM e2ee_pending WHERE group_id = $1")
        .bind(&gid)
        .fetch_one(&state.db)
        .await
        .expect("pending");
    assert_eq!(pending, 0);
    let sent: Vec<WsEvent> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
    assert!(sent.iter().any(|e| matches!(e,
        WsEvent::E2eeHandshake { group, epoch: 0, kind, data: Some(_), users, .. }
            if *group == gid && kind == "commit" && users.contains(&"alice".to_string()) && users.contains(&"bob".to_string()))));
    let again = send(
        &state,
        &alice,
        "alice",
        &gid,
        req(0, add.id, &[&add], &made),
    )
    .await;
    let (status, stale) = body(again.unwrap_err()).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        (&stale["error"], &stale["epoch"]),
        (&Value::from("Stale epoch"), &Value::from(1))
    );
    done(state, path).await;
}

#[tokio::test]
async fn commits_race_and_the_first_wins() {
    let (state, path, alice, _bob, gid, mls) = live("e2ee_commit_race").await;
    let g = gid_bytes(&gid);
    let reqs: Vec<CommitReq> = (0..12)
        .map(|_| {
            let mut other = copy(&mls, &g);
            req(0, 0, &[], &other.self_update(&g, &[]).expect("update"))
        })
        .collect();
    let outcomes = futures_util::future::join_all(
        reqs.into_iter()
            .map(|r| send(&state, &alice, "alice", &gid, r)),
    )
    .await;
    let mut won = 0;
    for outcome in outcomes {
        match outcome {
            Ok(epoch) => {
                won += 1;
                assert_eq!(epoch, 1);
            }
            Err(r) => {
                let (status, refusal) = body(r).await;
                assert_eq!(
                    (status, &refusal["error"]),
                    (StatusCode::CONFLICT, &Value::from("Stale epoch"))
                );
            }
        }
    }
    assert_eq!(won, 1);
    done(state, path).await;
}

#[tokio::test]
async fn security_removals_must_be_covered() {
    let (state, path, alice, mut bob, gid, mut mls) = live("e2ee_commit_removes").await;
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
    mls.confirm(&g).expect("confirmed");

    let remove = issue_remove(&state, &gid, 1, 1, &bob.id).await;
    mls.stage(&g, &remove.message).expect("staged");
    let skipping = mls.self_update(&g, &[]).expect("update");
    mls.discard(&g);
    let (status, refusal) = body(
        send(
            &state,
            &alice,
            "alice",
            &gid,
            req(1, remove.id, &[], &skipping),
        )
        .await
        .unwrap_err(),
    )
    .await;
    assert_eq!(
        (status, &refusal["error"]),
        (StatusCode::BAD_REQUEST, &Value::from("Commit not allowed"))
    );
    let (status, changed) = body(
        send(
            &state,
            &alice,
            "alice",
            &gid,
            req(1, remove.id - 1, &[], &skipping),
        )
        .await
        .unwrap_err(),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        (&changed["error"], &changed["after"]),
        (&Value::from("Proposals changed"), &Value::from(remove.id))
    );
    let covering = mls
        .commit_refs(&g, &[hex::decode(&remove.r#ref).expect("ref")], true)
        .expect("commit");
    let epoch = send(
        &state,
        &alice,
        "alice",
        &gid,
        req(1, remove.id, &[&remove], &covering),
    )
    .await
    .map_err(|_| "refused")
    .expect("removed");
    assert_eq!(epoch, 2);
    let leaves: Vec<String> =
        sqlx::query_scalar("SELECT device_id FROM e2ee_leaves WHERE group_id = $1")
            .bind(&gid)
            .fetch_all(&state.db)
            .await
            .expect("leaves");
    assert_eq!(leaves, std::slice::from_ref(&alice.id));
    done(state, path).await;
}

#[tokio::test]
async fn the_log_pages_and_says_when_it_was_pruned() {
    let (state, path, alice, mut bob, gid, _mls) = live("e2ee_commit_log").await;
    let mut ids = vec![issue_add(&state, &gid, 0, &mut bob).await.id];
    for n in 10..12 {
        ids.push(issue_add(&state, &gid, 0, &mut Dev::new("bob", n)).await.id);
    }
    let read = |after: i64, limit: Option<usize>| {
        let state = state.clone();
        let gid = gid.clone();
        let who = device(&alice, "alice");
        async move {
            handshakes(
                State(state),
                who,
                Path(gid),
                Query(LogQuery { after, limit }),
            )
            .await
            .map(|p| (p.0.iter().map(|h| h.id).collect::<Vec<_>>(), p.1))
        }
    };
    let (first, next) = read(0, Some(2)).await.expect("page");
    assert_eq!((first, next), (ids[..2].to_vec(), Some(ids[1].to_string())));
    let (rest, next) = read(ids[1], None).await.expect("page");
    assert_eq!((rest, next), (ids[2..].to_vec(), None));
    sqlx::query("UPDATE e2ee_handshakes SET created_at = 1 WHERE id = $1")
        .bind(ids[0])
        .execute(&state.db)
        .await
        .expect("aged");
    assert_eq!(log::sweep(&state.db, 100).await.expect("swept"), 1);
    assert_eq!(
        refused(read(ids[0], None).await),
        Some((StatusCode::GONE, "Log pruned".to_string())),
        "the last entry read is older than the kept log"
    );
    let (kept, _) = read(ids[1], None).await.expect("page");
    assert_eq!(kept, ids[2..].to_vec());
    done(state, path).await;
}
