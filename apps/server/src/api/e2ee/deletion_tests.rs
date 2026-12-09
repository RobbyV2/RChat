use rchat_e2ee::envelope::Row;
use serde_json::json;

use super::frank_tests::{say, send};
use super::request_tests::switch;
use super::send_tests::pair;
use crate::api::admin::{PurgeKind, hide_user_in, resume_purges};
use crate::api::test_util::done;
use crate::e2ee::frank::{FrankTarget, frank_ok};
use crate::state::AppState;

async fn count(state: &AppState, sql: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.to_string()))
        .fetch_one(&state.db)
        .await
        .unwrap_or_else(|e| panic!("{sql}: {e}"))
}

const OWN_ROWS: [&str; 6] = [
    "SELECT COUNT(*) FROM e2ee_accounts WHERE username = 'alice'",
    "SELECT COUNT(*) FROM e2ee_backups WHERE username = 'alice'",
    "SELECT COUNT(*) FROM e2ee_backup_items WHERE username = 'alice'",
    "SELECT COUNT(*) FROM e2ee_identity_rotations WHERE username = 'alice'",
    "SELECT COUNT(*) FROM e2ee_keypackages k JOIN e2ee_devices d ON d.id = k.device_id WHERE d.username = 'alice'",
    "SELECT COUNT(*) FROM e2ee_challenges c JOIN e2ee_devices d ON d.id = c.device_id WHERE d.username = 'alice'",
];

#[tokio::test]
async fn account_deletion_keeps_tombstones() {
    let (state, path, alice, _bob, gid, dm) = pair("e2ee_deletion").await;
    switch(&state, true).await;
    let said = say(
        &alice,
        (gid.as_str(), dm, 0),
        (Row::Message, 0),
        ("alice", &alice.id),
        json!({"text": "on the record"}),
    );
    let id = send(&state, &gid, dm, &said, json!({})).await.id;
    let db = &state.db;
    for sql in [
        "INSERT INTO e2ee_accounts(username, identity_pub, account_sig, account_at, created_at) VALUES('alice', 'k', 's', 0, 0)",
        "INSERT INTO e2ee_identity_rotations(username, seq, old_pub, new_pub, sig, at) VALUES('alice', 2, 'a', 'b', 's', 0)",
        "INSERT INTO e2ee_backups(username, version, phrase_pub, pubs_sig, aek_sig, header, bytes, updated_at) VALUES('alice', 1, 'p', 's', 'a', 'h', 1, 0)",
        "INSERT INTO e2ee_backup_items(username, kind, item, version, data, size, updated_at) VALUES('alice', 'trust', 'trust', 1, 'd', 1, 0)",
    ] {
        sqlx::query(sql)
            .execute(db)
            .await
            .unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
    sqlx::query("INSERT INTO e2ee_challenges(nonce, device_id, expires_at) VALUES('n', $1, 0)")
        .bind(&alice.id)
        .execute(db)
        .await
        .expect("challenge");
    let mut tx = db.begin().await.expect("begin");
    let hidden = hide_user_in(&mut tx, "alice", PurgeKind::User, state.clock.unix())
        .await
        .expect("hide");
    tx.commit().await.expect("commit");
    let tombstones = "SELECT COUNT(*) FROM e2ee_devices WHERE username = 'alice' AND state = 'revoked' AND revoked_reason = 'deleted' AND signature_pub <> '' AND session IS NULL AND label IS NULL";
    assert_eq!(count(&state, tombstones).await, 1);
    let check = frank_ok(db, FrankTarget::Message(id), &said.revealed(), &said.fk())
        .await
        .expect("checked")
        .expect("encrypted");
    assert!(
        check.verified,
        "a tombstoned device still vouches for what it sent"
    );
    hidden.devices_gone(&state).await;
    state.clock.advance(400);
    assert_eq!(resume_purges(&state).await.expect("purge"), 1);
    for sql in OWN_ROWS {
        assert_eq!(count(&state, sql).await, 0, "{sql}");
    }
    assert_eq!(count(&state, tombstones).await, 1);
    done(state, path).await;
}

#[tokio::test]
async fn driver_account_deletion_removes_every_leaf() {
    let (state, path, alice, bob, gid, _dm) = pair("e2ee_deletion_leaves").await;
    let db = &state.db;
    let mut tx = db.begin().await.expect("begin");
    let hidden = hide_user_in(&mut tx, "bob", PurgeKind::User, state.clock.unix())
        .await
        .expect("hide");
    tx.commit().await.expect("commit");
    hidden.devices_gone(&state).await;
    let removals: Vec<(String, i64, String)> = sqlx::query_as(
        "SELECT device_id, urgent, reason FROM e2ee_pending WHERE group_id = $1 AND op = 'remove'",
    )
    .bind(&gid)
    .fetch_all(db)
    .await
    .expect("pending");
    assert_eq!(removals, [(bob.id.clone(), 1, "deleted".to_string())]);
    let kept: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM e2ee_pending WHERE group_id = $1 AND device_id = $2",
    )
    .bind(&gid)
    .bind(&alice.id)
    .fetch_one(db)
    .await
    .expect("alice");
    assert_eq!(kept, 0);
    done(state, path).await;
}
