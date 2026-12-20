use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::json;

use super::commit_tests::{issue_add, live, req, send};
use super::group_tests::gid_bytes;
use super::tests::{Dev, register, session};
use crate::api::test_util::done;
use crate::e2ee::driver;
use crate::limits::Limits;
use crate::state::AppState;

/// The pending row of `device` in `gid`: its op, whether it is a security one, and whether a
/// proposal was issued for it.
async fn pending(state: &AppState, gid: &str, device: &str) -> Option<(String, i64, bool)> {
    sqlx::query_as::<_, (String, i64, Option<String>)>(
        "SELECT op, urgent, proposal_ref FROM e2ee_pending WHERE group_id = $1 AND device_id = $2",
    )
    .bind(gid)
    .bind(device)
    .fetch_optional(&state.db)
    .await
    .expect("pending")
    .map(|(op, urgent, r)| (op, urgent, r.is_some()))
}

async fn stock(state: &AppState, device: &str) -> (i64, i64) {
    sqlx::query_as(
        "SELECT COALESCE(SUM(1 - last_resort), 0), COALESCE(SUM(last_resort), 0) FROM e2ee_keypackages WHERE device_id = $1",
    )
    .bind(device)
    .fetch_one(&state.db)
    .await
    .expect("stock")
}

#[tokio::test]
async fn registered_devices_are_added_and_their_keypackage_used_once() {
    let (state, path, alice, mut bob, gid, mut mls) = live("e2ee_driver_adds").await;
    let g = gid_bytes(&gid);
    assert_eq!(
        pending(&state, &gid, &bob.id).await,
        Some(("add".to_string(), 1, true))
    );
    assert_eq!(pending(&state, &gid, &alice.id).await, None);
    assert_eq!(
        stock(&state, &bob.id).await,
        (2, 1),
        "held until the commit"
    );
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
    assert_eq!(stock(&state, &bob.id).await, (1, 1));
    assert_eq!(pending(&state, &gid, &bob.id).await, None);
    let mut second = Dev::new("bob", 7);
    register(
        &state,
        session(&state, "bob", "tb7", 0),
        second.body(state.clock.unix(), None),
    )
    .await
    .expect("another device");
    assert_eq!(
        pending(&state, &gid, &second.id).await,
        Some(("add".to_string(), 1, true))
    );
    done(state, path).await;
}

#[tokio::test]
async fn approved_only_accounts_skip_their_pending_devices() {
    let (state, path, _alice, _bob, gid, _mls) = live("e2ee_driver_approved_only").await;
    sqlx::query("INSERT INTO e2ee_accounts(username, identity_pub, approved_only, account_sig, account_at, created_at) VALUES('bob', 'k', 1, 's', 1, 1)")
        .execute(&state.db)
        .await
        .expect("record");
    let mut late = Dev::new("bob", 8);
    register(
        &state,
        session(&state, "bob", "tb8", 0),
        late.body(state.clock.unix(), None),
    )
    .await
    .expect("pending device");
    assert_eq!(pending(&state, &gid, &late.id).await, None);
    done(state, path).await;
}

#[tokio::test]
async fn a_replaced_device_goes_with_the_next_housekeeping_batch() {
    let (state, path, alice, mut bob, gid, mut mls) = live("e2ee_driver_replaced").await;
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
    let t = state.clock.unix();
    sqlx::query("UPDATE e2ee_groups SET last_housekeeping_at = $2 WHERE id = $1")
        .bind(&gid)
        .bind(t)
        .execute(&state.db)
        .await
        .expect("a batch just ran");
    let mut next = Dev::new("bob", 9);
    let mut body = next.body(t, None);
    let sig = bob
        .mls
        .sign(&rchat_e2ee::codec::replace_bytes("bob", &bob.id, &next.id).expect("bytes"));
    body["replaces"] = json!({"device_id": bob.id, "sig": URL_SAFE_NO_PAD.encode(sig)});
    register(&state, session(&state, "bob", "tb", 0), body)
        .await
        .expect("replaced");
    assert_eq!(
        pending(&state, &gid, &bob.id).await,
        Some(("remove".to_string(), 0, false)),
        "due with the next batch"
    );
    let due: i64 = sqlx::query_scalar(
        "SELECT due_at FROM e2ee_pending WHERE group_id = $1 AND device_id = $2",
    )
    .bind(&gid)
    .bind(&bob.id)
    .fetch_one(&state.db)
    .await
    .expect("due");
    assert_eq!(due, t + 3_600);
    assert_eq!(
        pending(&state, &gid, &next.id).await,
        Some(("add".to_string(), 1, true))
    );
    done(state, path).await;
}

#[tokio::test]
async fn keypackages_that_end_too_soon_are_skipped_for_the_last_resort() {
    let (state, path, alice, _bob, gid, mut mls) = live("e2ee_driver_short").await;
    let g = gid_bytes(&gid);
    let t = state.clock.unix();
    let mut short = Dev::new("bob", 6);
    let mut body = short.body(t, None);
    body["keypackages"] = json!(short.packages(2, false, t, 36));
    register(&state, session(&state, "bob", "tb6", 0), body)
        .await
        .expect("device");
    let add = issue_add(&state, &gid, 0, &mut short).await;
    mls.stage(&g, &add.message).expect("staged");
    let others: Vec<String> = sqlx::query_scalar(
        "SELECT proposal_ref FROM e2ee_pending WHERE group_id = $1 AND device_id <> $2 AND proposal_ref IS NOT NULL",
    )
    .bind(&gid)
    .bind(&short.id)
    .fetch_all(&state.db)
    .await
    .expect("others");
    let mut refs = vec![hex::decode(&add.r#ref).expect("ref")];
    let mut issued = vec![add];
    for r in others {
        let (id, message): (i64, Vec<u8>) = sqlx::query_as(
            "SELECT id, data FROM e2ee_handshakes WHERE group_id = $1 AND proposal_ref = $2",
        )
        .bind(&gid)
        .bind(&r)
        .fetch_one(&state.db)
        .await
        .expect("proposal");
        mls.stage(&g, &message).expect("staged");
        refs.push(hex::decode(&r).expect("ref"));
        issued.push(super::commit_tests::Issued {
            message,
            r#ref: r,
            id,
        });
    }
    let after = issued.iter().map(|i| i.id).max().expect("ids");
    let made = mls.commit_refs(&g, &refs, false).expect("commit");
    let refs: Vec<&super::commit_tests::Issued> = issued.iter().collect();
    send(&state, &alice, "alice", &gid, req(0, after, &refs, &made))
        .await
        .map_err(|_| "refused")
        .expect("added");
    assert_eq!(
        stock(&state, &short.id).await,
        (2, 1),
        "the last resort stays"
    );
    done(state, path).await;
}

#[tokio::test]
async fn copies_issue_once_and_the_sweep_issues_what_was_missed() {
    let (state, path, _alice, bob, gid, _mls) = live("e2ee_driver_once").await;
    sqlx::query("DELETE FROM e2ee_handshakes WHERE group_id = $1")
        .bind(&gid)
        .execute(&state.db)
        .await
        .expect("log");
    sqlx::query("UPDATE e2ee_pending SET proposal_ref = NULL, kp_ref = NULL, epoch = NULL WHERE group_id = $1")
        .bind(&gid)
        .execute(&state.db)
        .await
        .expect("voided");
    let t = state.clock.unix();
    let (a, b) = tokio::join!(
        driver::issue(&state, &gid, t),
        driver::issue(&state, &gid, t)
    );
    assert_eq!(
        a.expect("first").len() + b.expect("second").len(),
        1,
        "one proposal for one row"
    );
    sqlx::query("DELETE FROM e2ee_pending WHERE group_id = $1")
        .bind(&gid)
        .execute(&state.db)
        .await
        .expect("lost");
    assert_eq!(driver::sweep(&state, "").await.expect("swept"), None);
    assert_eq!(
        pending(&state, &gid, &bob.id).await,
        Some(("add".to_string(), 1, true))
    );
    done(state, path).await;
}

#[tokio::test]
async fn a_full_group_takes_no_adds() {
    let (state, path, _alice, bob, gid, _mls) = live("e2ee_driver_full").await;
    let state = state.with_limits(Arc::new(Limits {
        e2ee_max_group_leaves: 2,
        ..Limits::default()
    }));
    sqlx::query("UPDATE e2ee_groups SET leaves = 2 WHERE id = $1")
        .bind(&gid)
        .execute(&state.db)
        .await
        .expect("full");
    sqlx::query("UPDATE e2ee_pending SET proposal_ref = NULL, kp_ref = NULL, epoch = NULL WHERE group_id = $1")
        .bind(&gid)
        .execute(&state.db)
        .await
        .expect("voided");
    driver::changed(&state, driver::Change::Group { gid: &gid })
        .await
        .expect("driven");
    assert_eq!(
        pending(&state, &gid, &bob.id).await,
        Some(("add".to_string(), 1, false)),
        "the row waits"
    );
    done(state, path).await;
}

#[tokio::test]
async fn applications_wait_for_all_members_and_leave_urgently_when_the_grant_ends() {
    use super::devices::{DeviceLabel, rename};
    use crate::api::reauth::AuthedSession;
    use axum::Json;
    use axum::extract::{Path, State};
    use axum::http::StatusCode;
    let (state, path, alice, bob, gid, _mls) = live("application_versions").await;
    let t = state.clock.unix();
    crate::api::test_util::site_sets(
        &state,
        json!({"e2ee":true, "application_encrypted_access":true}),
    )
    .await;
    let db = &state.db;
    let mut board = Dev::new("alice", 7);
    let public = board.body(t, None);
    sqlx::query("INSERT INTO applications(id,kind,name,subject_group,subject_key_v,created_at,updated_at) VALUES('board','oauth','Board','board',1,1,1)")
        .execute(db).await.unwrap();
    let grant:i64=sqlx::query_scalar("INSERT INTO grants(uid,app_id,kind,scopes,e2ee_device_id,created_at,updated_at) SELECT uid,'board','application','encrypted.read',$1,$2,$2 FROM users WHERE username='alice' RETURNING id")
        .bind(&board.id).bind(t).fetch_one(db).await.unwrap();
    sqlx::query("INSERT INTO e2ee_devices(id,username,signature_pub,history_pub,cert,state,created_at,last_seen_at,app_grant,app_id,cert_version,cert_versions) VALUES($1,'alice',$2,$3,'{}','active',1,1,$4,'board',2,2)")
        .bind(&board.id).bind(public["signature_pub"].as_str().unwrap()).bind(public["history_pub"].as_str().unwrap()).bind(grant).execute(db).await.unwrap();
    sqlx::query("INSERT INTO e2ee_app_chats(device_id,grant_id,seq,list,sig,at,updated_at) VALUES($1,$2,1,$3,'sig',1,1)")
        .bind(&board.id).bind(grant).bind(vec![1u8]).execute(db).await.unwrap();
    sqlx::query("INSERT INTO e2ee_app_device_groups(device_id,group_id,added_at) VALUES($1,$2,1)")
        .bind(&board.id)
        .bind(&gid)
        .execute(db)
        .await
        .unwrap();
    let update = |name: &str, token: &str, id: &str, version: u8| {
        rename(
            State(state.clone()),
            super::E2eeOn(()),
            AuthedSession(session(&state, name, token, 0)),
            Path(id.to_owned()),
            Json(DeviceLabel {
                label: None,
                cert_versions: Some(version),
            }),
        )
    };
    assert_eq!(
        super::tests::refused(update("alice", "ta", &alice.id, 3).await)
            .unwrap()
            .0,
        StatusCode::BAD_REQUEST
    );
    for (token, id) in [("another", &alice.id), ("ta", &board.id)] {
        assert_eq!(
            super::tests::refused(update("alice", token, id, 2).await)
                .unwrap()
                .0,
            StatusCode::NOT_FOUND
        );
    }
    let _ = update("alice", "ta", &alice.id, 2).await.unwrap();
    assert!(pending(&state, &gid, &board.id).await.is_none());
    let _ = update("bob", "tb", &bob.id, 2).await.unwrap();
    assert_eq!(
        pending(&state, &gid, &board.id).await,
        Some(("add".into(), 1, false))
    );
    let _ = update("bob", "tb", &bob.id, 1).await.unwrap();
    assert!(pending(&state, &gid, &board.id).await.is_none());
    let _ = update("bob", "tb", &bob.id, 2).await.unwrap();
    crate::e2ee::sessions::settle(&state).await.unwrap();
    let active: String = sqlx::query_scalar("SELECT state FROM e2ee_devices WHERE id=$1")
        .bind(&board.id)
        .fetch_one(db)
        .await
        .unwrap();
    assert_eq!(active, "active");
    sqlx::query("UPDATE grants SET revoked_at=$1 WHERE id=$2")
        .bind(t)
        .bind(grant)
        .execute(db)
        .await
        .unwrap();
    crate::e2ee::sessions::settle(&state).await.unwrap();
    assert!(pending(&state, &gid, &board.id).await.is_none());
    let reason: String = sqlx::query_scalar(
        "SELECT revoked_reason FROM e2ee_devices WHERE id=$1 AND state='revoked'",
    )
    .bind(&board.id)
    .fetch_one(db)
    .await
    .unwrap();
    assert_eq!(reason, "retired");
    done(state, path).await;
}
