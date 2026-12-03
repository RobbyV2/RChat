use axum::extract::{Query, State};
use axum::http::StatusCode;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rchat_e2ee::client::Device as MlsDevice;
use rchat_e2ee::codec::{Audience, Kind, RChatGroup, cert_bytes, verify};
use rchat_e2ee::envelope::{Aad, Envelope, Row, content_key, frank, scope_secret, seal, sig_input};
use rchat_e2ee::notice::Pad;
use serde_json::{Value, json};
use sqlx::Row as _;

use super::commit_tests::send;
use super::compliance::{ExportQuery, export};
use super::group_tests::{device, gid_bytes, put};
use super::groups::CommitReq;
use super::send_tests::post;
use super::tests::{Dev, b64, register, session, state_of, user};
use crate::api::test_util::{done, mem_user};
use crate::api::{ApiError, Authed};
use crate::clock::Clock;
use crate::e2ee::compliance::{Archive, Paths, Service};
use crate::e2ee::store::reserve_group;
use crate::state::AppState;

const SPACE: &str = "6b6b6b6b6b6b6b6b6b6b6b6b6b6b6b6b";

fn paths(tag: &str) -> Paths {
    let dir = std::env::temp_dir().join(format!("rchat-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("dir");
    Paths {
        key_file: dir.join("compliance.json"),
        dir: dir.join("archive"),
    }
}

fn cleanup(paths: &Paths) {
    if let Some(dir) = paths.key_file.parent() {
        let _ = std::fs::remove_dir_all(dir);
    }
}

fn key(text: &str) -> [u8; 32] {
    URL_SAFE_NO_PAD
        .decode(text)
        .expect("b64")
        .try_into()
        .expect("32 bytes")
}

/// Alice and Bob with a device each, a DM between them, and a group of its space reserved with
/// or without the compliance member, which Alice's device is asked to create.
async fn dm(tag: &str, compliance: bool) -> (AppState, std::path::PathBuf, Dev, Dev, String, i64) {
    let (state, path) = state_of(tag).await;
    super::request_tests::switch(&state, true).await;
    let t = state.clock.unix();
    for name in ["alice", "bob"] {
        user(&state, name).await;
    }
    let dm: i64 =
        sqlx::query_scalar("INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob') RETURNING id")
            .fetch_one(&state.db)
            .await
            .expect("dm");
    sqlx::query("INSERT INTO e2ee_spaces(id, dm_id, generation, state, compliance, created_by, created_at, updated_at) VALUES($1, $2, 1, 'on', $3, 'alice', $4, $4)")
        .bind(SPACE)
        .bind(dm)
        .bind(i64::from(compliance))
        .bind(t)
        .execute(&state.db)
        .await
        .expect("space");
    let mut alice = Dev::new("alice", 1);
    let mut bob = Dev::new("bob", 2);
    register(
        &state,
        session(&state, "alice", "ta", 0),
        alice.body(t, None),
    )
    .await
    .expect("alice's device");
    register(&state, session(&state, "bob", "tb", 0), bob.body(t, None))
        .await
        .expect("bob's device");
    let gid = {
        let mut conn = state.db.acquire().await.expect("conn");
        reserve_group(&mut conn, SPACE, "dm", None, compliance, t)
            .await
            .expect("reserved")
    };
    sqlx::query("UPDATE e2ee_groups SET request_kind = 'create', request_device = $2, request_at = $3 WHERE id = $1")
        .bind(&gid)
        .bind(&alice.id)
        .bind(t)
        .execute(&state.db)
        .await
        .expect("asked");
    (state, path, alice, bob, gid, dm)
}

/// Alice's device makes the group with `key` as its compliance key (none when `None`).
async fn create(state: &AppState, alice: &Dev, gid: &str, key: Option<[u8; 32]>) -> MlsDevice {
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
    let ext = RChatGroup {
        instance: "localhost".to_string(),
        audience: Audience::Dm,
        space_id: [0x6b; 16],
        generation: 1,
        compliance: key.is_some(),
        public: false,
        compliance_key: key.map(Vec::from).unwrap_or_default(),
    };
    let made = mls.create_group(gid_bytes(gid), &ext, &ds).expect("group");
    put(state, device(alice, "alice"), gid, &made)
        .await
        .expect("live");
    crate::e2ee::driver::changed(state, crate::e2ee::driver::Change::Group { gid })
        .await
        .expect("driven");
    mls
}

/// The devices the service was asked to add at `epoch`.
async fn pending_adds(state: &AppState, gid: &str) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT device_id FROM e2ee_pending WHERE group_id = $1 AND op = 'add' ORDER BY device_id",
    )
    .bind(gid)
    .fetch_all(&state.db)
    .await
    .expect("pending")
}

/// Alice commits every proposal the service issued at epoch 0.
async fn commit_adds(state: &AppState, alice: &Dev, mls: &mut MlsDevice, gid: &str) {
    let g = gid_bytes(gid);
    let issued: Vec<(i64, String, Vec<u8>)> = sqlx::query_as("SELECT id, proposal_ref, data FROM e2ee_handshakes WHERE group_id = $1 AND epoch = 0 AND kind = 'proposal' ORDER BY id")
        .bind(gid)
        .fetch_all(&state.db)
        .await
        .expect("issued");
    let mut refs = Vec::new();
    for (_, _, data) in &issued {
        mls.stage(&g, data).expect("staged");
    }
    for (_, r, _) in &issued {
        refs.push(hex::decode(r).expect("ref"));
    }
    let made = mls.commit_refs(&g, &refs, false).expect("commit");
    let req = CommitReq {
        epoch: 0,
        after: issued.last().map_or(0, |i| i.0),
        refs: issued.iter().map(|i| i.1.clone()).collect(),
        commit: b64(&made.commit),
        group_info: b64(&made.group_info),
        welcome: made.welcome.as_ref().map(|w| b64(w)),
    };
    send(state, alice, "alice", gid, req)
        .await
        .map_err(|_| "refused")
        .expect("added");
    mls.confirm(&g).expect("merged");
}

/// Alice sends `text`, sealed under the group's current epoch.
async fn say(state: &AppState, alice: &Dev, mls: &MlsDevice, gid: &str, dm: i64, text: &str) {
    let g = gid_bytes(gid);
    let exports = mls.exports(&g).expect("exports");
    let scope = format!("d:{dm}");
    let leaf = mls.own_leaf(&g).expect("leaf");
    let aad = Aad {
        group_id: &g,
        epoch: exports.epoch,
        sender_leaf: leaf,
        timer: 0,
        window: 0,
        row: Row::Message,
        scope: &scope,
        thread_root: 0,
        target: 0,
    }
    .encode();
    let fk = [9u8; 32];
    let inner = serde_json::to_vec(&json!({
        "v": 1, "k": "msg", "id": "m1", "ts": 1, "from": {"u": "alice", "d": alice.id},
        "exp": 0, "fk": b64(&fk), "text": text,
    }))
    .expect("inner");
    let sig = mls.sign(&sig_input(&aad, &inner)).expect("signed");
    let key = content_key(
        &scope_secret(&exports.content, &scope).expect("scope"),
        leaf,
    );
    let nonce = [4u8; 12];
    let ciphertext = seal(&key, nonce, &aad, &inner, &sig, Pad::Standard).expect("sealed");
    let env = Envelope {
        group_id: g.to_vec(),
        epoch: exports.epoch,
        sender_leaf: leaf,
        timer: 0,
        window: 0,
        nonce,
        ciphertext,
    };
    post(
        state,
        "alice",
        "ta",
        dm,
        json!({"content": "", "e2ee": {"env": b64(&env.encode()), "frank": frank(&fk, &aad, &inner)}}),
    )
    .await
    .expect("sent");
}

fn archived(paths: &Paths) -> Vec<Value> {
    let mut lines = Vec::new();
    for entry in std::fs::read_dir(&paths.dir).expect("dir") {
        let text = std::fs::read_to_string(entry.expect("entry").path()).expect("file");
        lines.extend(text.lines().map(|l| serde_json::from_str(l).expect("line")));
    }
    lines
}

#[tokio::test]
async fn compliance_device_registers_and_publishes_key() {
    let (state, path) = state_of("e2ee_compliance_register").await;
    let paths = paths("compliance-register");
    let service = Service::start(&state, paths.clone())
        .await
        .expect("started");
    let id = service.device_id().to_string();
    let row = sqlx::query("SELECT username, kind, state, signature_pub, history_pub, cert FROM e2ee_devices WHERE id = $1")
        .bind(&id)
        .fetch_one(&state.db)
        .await
        .expect("device");
    let (username, kind, live): (String, String, String) = (row.get(0), row.get(1), row.get(2));
    assert_eq!(
        (username.as_str(), kind.as_str(), live.as_str()),
        ("-", "compliance", "active")
    );
    let published = crate::e2ee::read_compliance_key(&state.db)
        .await
        .expect("key");
    let cert: Value = serde_json::from_str(&row.get::<String, _>(5)).expect("cert");
    let bytes = cert_bytes(
        Kind::Compliance,
        "-",
        &id,
        &key(&row.get::<String, _>(3)),
        &key(&row.get::<String, _>(4)),
        cert["issued_at"].as_u64().expect("issued"),
        1,
    )
    .expect("bytes");
    let sig: [u8; 64] = URL_SAFE_NO_PAD
        .decode(cert["sig"].as_str().expect("sig"))
        .expect("b64")
        .try_into()
        .expect("64 bytes");
    assert!(verify(&key(&published), &bytes, &sig));
    let stock: (i64, i64) = sqlx::query_as("SELECT COALESCE(SUM(1 - last_resort), 0), COALESCE(SUM(last_resort), 0) FROM e2ee_keypackages WHERE device_id = $1")
        .bind(&id)
        .fetch_one(&state.db)
        .await
        .expect("stock");
    assert_eq!(
        stock,
        (i64::from(state.limits.e2ee_keypackages_per_device), 1)
    );
    drop(service);
    let again = Service::start(&state, paths.clone())
        .await
        .expect("restarted");
    assert_eq!(again.device_id(), id);
    let stock_again: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM e2ee_keypackages WHERE device_id = $1")
            .bind(&id)
            .fetch_one(&state.db)
            .await
            .expect("stock");
    assert_eq!(stock_again, stock.0 + stock.1);
    std::fs::remove_file(&paths.key_file).expect("removed");
    let other = Service::start(&state, paths.clone())
        .await
        .expect("new keys");
    assert_ne!(other.device_id(), id);
    let old: (String, Option<String>) =
        sqlx::query_as("SELECT state, revoked_reason FROM e2ee_devices WHERE id = $1")
            .bind(&id)
            .fetch_one(&state.db)
            .await
            .expect("old");
    assert_eq!(old, ("revoked".to_string(), Some("replaced".to_string())));
    assert_ne!(
        crate::e2ee::read_compliance_key(&state.db).await,
        Some(published)
    );
    cleanup(&paths);
    done(state, path).await;
}

#[tokio::test]
async fn compliance_joins_only_declared_groups() {
    let (state, path, alice, bob, gid, _dm) = dm("e2ee_compliance_undeclared", false).await;
    let paths = paths("compliance-undeclared");
    let service = Service::start(&state, paths.clone())
        .await
        .expect("started");
    create(&state, &alice, &gid, None).await;
    let adds = pending_adds(&state, &gid).await;
    assert_eq!(adds, vec![bob.id.clone()]);
    assert!(!adds.contains(&service.device_id().to_string()));
    cleanup(&paths);
    done(state, path).await;
}

#[tokio::test]
async fn compliance_archives_messages_and_updates_weekly() {
    let (state, path, alice, bob, gid, dm) = dm("e2ee_compliance_archive", true).await;
    let paths = paths("compliance-archive");
    let mut service = Service::start(&state, paths.clone())
        .await
        .expect("started");
    let instance = key(&crate::e2ee::read_compliance_key(&state.db)
        .await
        .expect("key"));
    let mut mls = create(&state, &alice, &gid, Some(instance)).await;
    let mut want = vec![bob.id.clone(), service.device_id().to_string()];
    want.sort();
    assert_eq!(pending_adds(&state, &gid).await, want);
    commit_adds(&state, &alice, &mut mls, &gid).await;
    let audited: Vec<String> = sqlx::query_scalar(
        "SELECT detail FROM instance_audit WHERE action = 'e2ee_compliance_added' AND target = 'group' AND actor IS NULL",
    )
    .fetch_all(&state.db)
    .await
    .expect("audit");
    assert_eq!(audited.len(), 1);
    let detail: Value = serde_json::from_str(&audited[0]).expect("detail");
    assert_eq!(
        detail,
        json!({"space": SPACE, "generation": 1, "by": "system"})
    );
    service.tick(&state).await.expect("joined");
    say(&state, &alice, &mls, &gid, dm, "for the record").await;
    service.tick(&state).await.expect("read");
    let lines = archived(&paths);
    assert_eq!(lines.len(), 1, "{lines:?}");
    let line = &lines[0];
    assert_eq!(line["kind"], "msg");
    assert_eq!(line["author"], "alice");
    assert_eq!(line["device"], alice.id);
    assert_eq!(line["dm"], dm);
    assert_eq!(line["inner"]["text"], "for the record");
    assert!(line.get("server").is_none());
    service.tick(&state).await.expect("again");
    assert_eq!(archived(&paths).len(), 1);
    let epoch = |state: AppState, gid: String| async move {
        crate::e2ee::store::group_row(&state.db, &gid)
            .await
            .expect("row")
            .expect("group")
            .epoch
    };
    assert_eq!(epoch(state.clone(), gid.clone()).await, 1);
    let later = state
        .clone()
        .with_clock(Clock::fixed(state.clock.unix() + 8 * 86_400));
    service.tick(&later).await.expect("rotated");
    assert_eq!(epoch(state.clone(), gid.clone()).await, 2);
    let committer: String = sqlx::query_scalar(
        "SELECT sender FROM e2ee_handshakes WHERE group_id = $1 AND kind = 'commit' ORDER BY id DESC LIMIT 1",
    )
    .bind(&gid)
    .fetch_one(&state.db)
    .await
    .expect("commit");
    assert_eq!(committer, service.device_id());
    service.tick(&later).await.expect("quiet");
    assert_eq!(epoch(state.clone(), gid.clone()).await, 2);
    cleanup(&paths);
    done(state, path).await;
}

async fn exported(state: &AppState, admin: bool, from: &str, to: &str) -> Result<String, ApiError> {
    let res = export(
        State(state.clone()),
        Authed(mem_user("root", admin)),
        Query(ExportQuery {
            from: from.to_string(),
            to: to.to_string(),
        }),
    )
    .await?;
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .expect("body");
    Ok(String::from_utf8(bytes.to_vec()).expect("text"))
}

#[tokio::test]
async fn compliance_export_by_date_range() {
    let (state, path) = state_of("e2ee_compliance_export").await;
    let paths = paths("compliance-export");
    std::fs::create_dir_all(&paths.dir).expect("dir");
    let archive = Archive::new(paths.dir.clone());
    let day = 86_400;
    let base = 19_700 * day;
    archive
        .append(&[
            (base + 10, json!({"n": 1})),
            (base + day + 10, json!({"n": 2})),
            (base + 3 * day, json!({"n": 3})),
        ])
        .expect("written");
    let not_found = Some(StatusCode::NOT_FOUND);
    assert_eq!(
        exported(&state, true, "2023-12-08", "2023-12-09")
            .await
            .err()
            .map(|e| e.status()),
        not_found
    );
    let state = state.with_compliance(std::sync::Arc::new(archive));
    assert_eq!(
        exported(&state, false, "2023-12-08", "2023-12-09")
            .await
            .err()
            .map(|e| e.status()),
        not_found
    );
    let first = chrono::DateTime::from_timestamp(base, 0)
        .expect("day")
        .date_naive();
    let name = |d: i64| (first + chrono::Days::new(d as u64)).to_string();
    let two = exported(&state, true, &name(0), &name(1))
        .await
        .expect("export");
    assert_eq!(two, "{\"n\":1}\n{\"n\":2}\n");
    let last = exported(&state, true, &name(2), &name(3))
        .await
        .expect("export");
    assert_eq!(last, "{\"n\":3}\n");
    let refused =
        |r: Result<String, ApiError>| r.err().map(|e| (e.status(), e.error().to_string()));
    assert_eq!(
        refused(exported(&state, true, &name(3), &name(0)).await),
        Some((
            StatusCode::BAD_REQUEST,
            "Pick a range of at most 366 days".to_string()
        ))
    );
    assert_eq!(
        refused(exported(&state, true, &name(0), &name(400)).await),
        Some((
            StatusCode::BAD_REQUEST,
            "Pick a range of at most 366 days".to_string()
        ))
    );
    assert_eq!(
        refused(exported(&state, true, "yesterday", &name(0)).await),
        Some((StatusCode::BAD_REQUEST, "Days are YYYY-MM-DD".to_string()))
    );
    let audited: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM instance_audit WHERE action = 'e2ee_compliance_export' AND actor = 'root'",
    )
    .fetch_one(&state.db)
    .await
    .expect("audit");
    assert_eq!(audited, 2);
    cleanup(&paths);
    done(state, path).await;
}
