use axum::{Router, http::StatusCode};
use rchat_placement::{Tiers, shipped_site};
use serde_json::{Value, json};

use super::*;
use crate::api::controls::ControlSeeds;
use crate::api::test_util::{
    add_member, done, each_db_one_connection,
    identity::{call, ok_body},
    temp_state_env,
};
use crate::state::AppState;

const ADMIN: &str = "/admin/infrastructure";
const TOKEN: &str = "tier-policy-session";

async fn app(state: &AppState) -> Router {
    db::NewUser::plain("owner").admin(true).add(&state.db).await;
    sqlx::query(
        "INSERT INTO tokens(token,username,created_at,last_used_at) VALUES($1,'owner',$2,$2)",
    )
    .bind(db::secret_key(TOKEN))
    .bind(state.clock.unix())
    .execute(&state.db)
    .await
    .unwrap();
    Router::new()
        .nest("/api/v1", crate::infrastructure::admin_routes())
        .with_state(state.clone())
}

#[test]
fn tier_limits_are_private_and_match_the_registry() {
    let seeds = ControlSeeds::of(&[
        ("FILECOIN", "off"),
        ("FILECOIN_MIN_MIB", "1024"),
        ("FILECOIN_SPEND_CAP_MONTH", "1000000000"),
    ])
    .unwrap();
    assert_eq!(seeds.value("filecoin"), Some("0"));
    assert_eq!(seeds.value("filecoin_min_mib"), Some("1024"));
    assert_eq!(seeds.value("filecoin_spend_cap_month"), Some("1000000000"));
    for key in KEYS {
        assert!(!Control::find(key).unwrap().public);
    }
    for (name, invalid) in [
        ("FILECOIN", "sometimes"),
        ("FILECOIN_MIN_MIB", "-1"),
        ("FILECOIN_MIN_MIB", "1025"),
        ("FILECOIN_SPEND_CAP_MONTH", "1.5"),
        ("FILECOIN_SPEND_CAP_MONTH", "1000000001"),
    ] {
        assert!(ControlSeeds::of(&[(name, invalid)]).is_err());
    }
}

#[test]
fn only_explicit_ipfs_schedules_have_unread_cutoffs() {
    let mut site = shipped_site(100);
    let now = 1_800_000_000;
    assert!(schedules(&site, now).is_empty());
    let row = site
        .rows
        .iter_mut()
        .find(|r| r.0 == Class::Attachment)
        .unwrap();
    row.1.tiers = Some(Tiers {
        warm_after_days: 0,
        cold_after_days: Some(u16::MAX),
    });
    let windows = schedules(&site, now);
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0].class, Class::Attachment);
    assert_eq!(windows[0].warm_read_by, now);
    assert_eq!(windows[0].cold_read_by, Some(now - 65_535 * 86_400_i64));
    for (_, row) in &mut site.rows {
        row.allowed.remove(&Store::Ipfs);
    }
    assert!(schedules(&site, now).is_empty());
}

#[tokio::test]
async fn only_live_temporary_pins_are_counted_and_none_are_promoted() {
    for (state, temp) in each_db_one_connection("tier_temporary").await {
        let db = &state.db;
        let router = app(&state).await;
        let now = state.clock.unix();
        add_member(db, "rchat", "owner", 0, 0, 1).await;
        crate::api::media::store_media(
            db,
            "sample",
            "file.txt",
            "text/plain",
            1,
            Some(b"x"),
            "owner",
            now,
        )
        .await
        .unwrap();
        let message: i64 = sqlx::query_scalar(
            "INSERT INTO messages(channel_id,author,content,media_id,created_at)
             SELECT id,'owner','','sample',$1 FROM channels
             WHERE server='rchat' AND kind='text' ORDER BY id LIMIT 1 RETURNING id",
        )
        .bind(now)
        .fetch_one(db)
        .await
        .unwrap();
        let mut conn = db.acquire().await.unwrap();
        sqlx::query("INSERT INTO media_ipfs_blocks(cid,target,node,retry_at) VALUES('block','local','node',0)")
            .execute(&mut *conn).await.unwrap();
        sqlx::query(
            "INSERT INTO media_ipfs_pins(pin,cid,media_id,message_id,session_key,server,username,
                                         uid,receipt_hash,padded_size,expires_at)
             SELECT 'pin','block','sample',$1,$2,'rchat',username,uid,$3,1,$4
             FROM users WHERE username='owner'",
        )
        .bind(message)
        .bind(db::secret_key(TOKEN))
        .bind(vec![0u8; 32])
        .bind(now + 1)
        .execute(&mut *conn)
        .await
        .unwrap();
        let mut site = shipped_site(1);
        for (class, row) in &mut site.rows {
            if matches!(class, Class::Attachment | Class::VoiceMessage) {
                row.tiers = Some(Tiers {
                    warm_after_days: 0,
                    cold_after_days: None,
                });
            }
        }
        let excluded = |state: &FilecoinStatus, class| {
            state
                .schedules
                .iter()
                .find(|s| s.class == class)
                .unwrap()
                .excluded_temporary_pins
        };
        let pending = status(&mut conn, &state.filecoin, &site, now)
            .await
            .unwrap();
        assert_eq!(excluded(&pending, Class::Attachment), 0);
        sqlx::query("UPDATE media_ipfs_pins SET active=1 WHERE pin='pin'")
            .execute(&mut *conn)
            .await
            .unwrap();
        let active = status(&mut conn, &state.filecoin, &site, now)
            .await
            .unwrap();
        assert_eq!(excluded(&active, Class::Attachment), 1);
        assert_eq!(excluded(&active, Class::VoiceMessage), 0);
        sqlx::query(
            "INSERT INTO media_placement(media_id,class) VALUES ('sample','voice_message')",
        )
        .execute(&mut *conn)
        .await
        .unwrap();
        let voice = status(&mut conn, &state.filecoin, &site, now)
            .await
            .unwrap();
        assert_eq!(excluded(&voice, Class::Attachment), 0);
        assert_eq!(excluded(&voice, Class::VoiceMessage), 1);
        let expired = status(&mut conn, &state.filecoin, &site, now + 1)
            .await
            .unwrap();
        assert_eq!(excluded(&expired, Class::VoiceMessage), 0);
        let pins: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM media_ipfs_pins WHERE active=1")
            .fetch_one(&mut *conn)
            .await
            .unwrap();
        assert_eq!(pins, 1);
        sqlx::query("DELETE FROM tokens WHERE username='owner'")
            .execute(&mut *conn)
            .await
            .unwrap();
        let revoked = status(&mut conn, &state.filecoin, &site, now)
            .await
            .unwrap();
        assert_eq!(excluded(&revoked, Class::VoiceMessage), 0);
        drop(conn);
        drop(router);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn saving_a_schedule_never_enables_a_service_or_a_destination() {
    for (state, temp) in each_db_one_connection("tier_policy").await {
        let router = app(&state).await;
        let before = ok_body(&router, "GET", ADMIN, TOKEN, Value::Null).await;
        let initial = &before["storage"]["filecoin"];
        assert_eq!(initial["enabled"], true);
        assert_eq!(initial["min_mib"], 4);
        assert_eq!(initial["spend_cap_month"], 0);
        assert_eq!(initial["schedules"], json!([]));
        let mut table = before["storage"]["placement"].clone();
        let row = table["rows"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|r| r["class"] == "attachment")
            .unwrap();
        row["tiers"] = json!({"warm_after_days":30,"cold_after_days":180});
        let edit = json!({
            "filecoin_min_mib": 0, "filecoin_spend_cap_month": 90,
            "storage_placement": table.to_string()
        });
        let saved = ok_body(&router, "PATCH", ADMIN, TOKEN, edit).await;
        let storage = &saved["storage"];
        assert_eq!(storage["ready"], before["storage"]["ready"]);
        assert_eq!(storage["placement"], table);
        let live = &storage["filecoin"];
        assert_eq!(live["min_mib"], 0);
        assert_eq!(live["spend_cap_month"], 90);
        assert_eq!(live["committed_month"], Value::Null);
        assert_eq!(live["warm"], "wallet_required");
        assert_eq!(live["cold"], "unavailable");
        let entries = live["schedules"].as_array().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["class"], "attachment");
        assert_eq!(
            entries[0]["warm_read_by"].as_i64().unwrap()
                - entries[0]["cold_read_by"].as_i64().unwrap(),
            150 * 86_400
        );
        let off = ok_body(&router, "PATCH", ADMIN, TOKEN, json!({"filecoin":false})).await;
        let disabled = &off["storage"]["filecoin"];
        assert_eq!(disabled["enabled"], false);
        assert_eq!(disabled["warm"], "off");
        assert_eq!(disabled["cold"], "off");
        assert_eq!(disabled["schedules"], json!([]));
        assert_eq!(off["storage"]["placement"], table);
        drop(router);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn pinned_cap_refuses_the_whole_change_and_bad_limits_fail_closed() {
    let (state, path) = temp_state_env(
        "tier_pins",
        &[
            ("FILECOIN_SPEND_CAP_MONTH", "0"),
            ("SETTINGS_PINNED", "FILECOIN_SPEND_CAP_MONTH"),
        ],
    )
    .await;
    let router = app(&state).await;
    let edit = json!({"filecoin_min_mib":0,"filecoin_spend_cap_month":1});
    let (code, _) = call(&router, "PATCH", ADMIN, TOKEN, edit).await;
    assert_eq!(code, StatusCode::BAD_REQUEST);
    let after = ok_body(&router, "GET", ADMIN, TOKEN, Value::Null).await;
    assert!(
        after["locked"]
            .as_array()
            .unwrap()
            .contains(&json!("filecoin_spend_cap_month"))
    );
    assert_eq!(after["storage"]["filecoin"]["min_mib"], 4);
    let mut conn = state.db.acquire().await.unwrap();
    for (max, exceeds) in [(4_194_303, true), (4_194_304, false)] {
        let live = status(&mut conn, &state.filecoin, &shipped_site(max), 0)
            .await
            .unwrap();
        assert_eq!(live.minimum_exceeds_upload_limit, exceeds);
    }
    sqlx::query(
        "INSERT INTO settings(key,value) VALUES('filecoin_min_mib','bad')
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
    )
    .execute(&mut *conn)
    .await
    .unwrap();
    let error = status(&mut conn, &state.filecoin, &shipped_site(0), 0)
        .await
        .err()
        .unwrap();
    assert_eq!(error.status(), StatusCode::SERVICE_UNAVAILABLE);
    drop(conn);
    drop(router);
    done(state, path).await;
}
