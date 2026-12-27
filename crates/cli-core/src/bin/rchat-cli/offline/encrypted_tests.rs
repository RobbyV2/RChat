use super::{
    super::{
        backup,
        tests::{attachment, dm, fixture, limits, message},
    },
    *,
};
use axum::{Json, Router, routing::get};
use serde_json::{Value, json};
use std::fs;

const DM: Scope = Scope::Dm(23);
const BODY: &str = "verified text from the approved device";
const DEVICE: &str = "local-device-id";

fn target(scope: Scope) -> Target {
    Target {
        scope,
        label: "@bea".into(),
    }
}

fn encrypted(id: i64) -> Value {
    let mut row = message(id);
    row["channel_id"] = Value::Null;
    row["dm_id"] = 23.into();
    row["author"]["username"] = "bea".into();
    row["content"] = "wire placeholder".into();
    row["e2ee"] = json!({
        "group":"group", "device":"sending-device", "epoch":1, "sender_leaf":1,
        "timer":0, "env":"ciphertext", "frank":"commitment"
    });
    row
}

fn page(rows: Vec<Value>) -> api::BulkPage {
    serde_json::from_value(json!({"scope":"d:23","messages":rows,"next":null})).unwrap()
}

fn candidate() -> Saved {
    let mut row = encrypted(1);
    row["e2ee"]["media"] = json!(attachment());
    row["reply_to"] = json!({
        "id":4, "content":"outside the copy", "has_media":false, "deleted":false, "mention":true
    });
    candidates(DM, page(vec![row]), &HashSet::new(), true)
        .unwrap()
        .pop()
        .unwrap()
}

#[test]
fn encrypted_history_is_limited_to_permanent_top_level_dm_text() {
    let blocked = HashSet::from(["blocked".to_owned()]);
    let mut rows: Vec<_> = (1..=16).map(encrypted).collect();
    rows[0]["expires_at"] = i64::MAX.into();
    rows[1]["e2ee"]["expires_at"] = i64::MAX.into();
    rows[2]["e2ee"]["timer"] = 300.into();
    rows[3]["e2ee"]["timer"] = (-1).into();
    rows[4]["author"]["username"] = "blocked".into();
    rows[5]["unreadable"] = true.into();
    rows[6]["thread_root_id"] = 1.into();
    rows[7]["annotations_more"] = true.into();
    rows[8]["annotations"] = json!([{
        "id":1,"kind":"edit","author":"bea","device":"d","group":"g","epoch":1,
        "sender_leaf":1,"env":"e","frank":"f","created_at":10
    }]);
    rows[9]["edited_at"] = 99.into();
    rows[10]["media"] = json!(attachment());
    rows[11]["e2ee"]["media"] = json!(attachment());
    rows[11]["e2ee"]["media"]["expires_at"] = i64::MAX.into();
    rows[12]["e2ee"]["media"] = json!(attachment());
    rows[12]["e2ee"]["media"]["removed"] = true.into();
    rows[13]["kind"] = "call".into();
    rows[14]["author"]["username"] = "@auto:17".into();
    let saved = candidates(DM, page(rows), &blocked, true).unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].message.id, 16);
    assert!(
        eligible(DM, page(vec![encrypted(1)]), &blocked)
            .unwrap()
            .is_empty()
    );
    let mut channel = encrypted(1);
    channel["channel_id"] = 23.into();
    channel["dm_id"] = Value::Null;
    let m = serde_json::from_value(channel).unwrap();
    assert!(!encrypted_dm(Scope::Channel(23), &m));
    assert!(!encrypted_dm(DM, &m));
}

#[tokio::test]
async fn sealed_text_is_projected_only_for_local_reads_and_never_for_backups() {
    // Exercise the persistence boundary with a known body. No decryption is
    // simulated or substituted for the SDK in the downloader.
    let (_root, local, vault) = fixture();
    let open = || Store::open(&local, vault.as_ref()).unwrap();
    let mut store = open();
    let mut pending = store.start(target(DM)).unwrap();
    assert_eq!(
        store.append(&mut pending, &[candidate()], 0),
        Err(Exit::Refused)
    );
    let mut saved = candidate().opened(DEVICE, BODY.into()).unwrap();
    assert_eq!(
        store.attach(&mut pending, &mut saved, b"abc"),
        Err(Exit::Refused)
    );
    store.append(&mut pending, &[saved], 0).unwrap();
    let copy = store.commit(pending).unwrap();
    assert_eq!(copy.device_id.as_deref(), Some(DEVICE));
    assert!(!copy.describe().to_string().contains(DEVICE));
    drop(store);

    let dir = store::folder(&local).unwrap().0;
    for file in fs::read_dir(dir).unwrap() {
        let bytes = fs::read(file.unwrap().path()).unwrap();
        let contents = String::from_utf8_lossy(&bytes);
        assert!(!contents.contains(BODY));
        assert!(!contents.contains(DEVICE));
    }
    let mut store = open();
    let raw = store
        .pages::<Saved>(&copy)
        .unwrap()
        .next()
        .unwrap()
        .unwrap();
    assert!(raw[0].message.content.is_empty());
    let view = store.read(&copy, None, None, 10).unwrap();
    assert_eq!(view[0].message.content, BODY);
    let rendered = serde_json::to_value(&view[0]).unwrap();
    assert_eq!(rendered["encrypted"], true);
    for field in ["e2ee", "opened_dm", "reply_to", "media", "offline_file"] {
        assert!(rendered[field].is_null());
    }
    for value in [
        DEVICE,
        "ciphertext",
        "wire placeholder",
        "outside the copy",
        "notes.txt",
    ] {
        assert!(!rendered.to_string().contains(value));
    }
    let mut pending = store.start(target(DM)).unwrap();
    assert_eq!(store.append(&mut pending, &view, 0), Err(Exit::Refused));
    drop(pending);
    let out = local.data_dir.join("should-not-exist.zip");
    assert_eq!(
        backup::run(
            backup::Command::Export {
                out: out.clone(),
                yes: true
            },
            &local,
            &mut store,
            vault.clone(),
        )
        .await,
        Err(Exit::Missing)
    );
    assert!(!out.exists());

    store
        .update(|copy| {
            copy.edits.insert(1);
        })
        .unwrap();
    assert!(
        store
            .read(&store.copies[0], None, None, 10)
            .unwrap()
            .is_empty()
    );
    let mut stale = store.start(target(DM)).unwrap();
    let mut rows = vec![candidate()];
    reconcile(&store.copies[0], &mut stale.info, &mut rows);
    assert!(rows.is_empty());
    assert!(stale.info.edits.contains(&1));
}

#[test]
fn encrypted_editions_are_bound_to_one_account_and_one_approved_device() {
    let (_root, local, vault) = fixture();
    let mut store = Store::open(&local, vault.as_ref()).unwrap();
    let client = Client::builder(&local.origin)
        .data_dir(&local.data_dir)
        .storage_vault(vault.clone())
        .build()
        .unwrap();
    assert!(store.owns_device(&client, "ann"));
    assert!(!store.owns_device(&client, "bea"));
    let other = Client::builder("other.test")
        .data_dir(&local.data_dir)
        .storage_vault(vault.clone())
        .build()
        .unwrap();
    assert!(!store.owns_device(&other, "ann"));

    let mut manual = store.start(target(DM)).unwrap();
    let mut first = candidate().opened(DEVICE, BODY.into()).unwrap();
    first.message.id = 2;
    store.append(&mut manual, &[first], 0).unwrap();
    let foreign = candidate().opened("another-device", BODY.into()).unwrap();
    assert_eq!(store.append(&mut manual, &[foreign], 0), Err(Exit::Refused));
    let original = store.commit(manual).unwrap();
    let mut rolling = store.start(target(Scope::Dm(24))).unwrap();
    rolling.info.automatic_since = Some(store::now().unwrap());
    let mut row = candidate().opened(DEVICE, BODY.into()).unwrap();
    row.message.dm_id = Some(24);
    store.append(&mut rolling, &[row], 0).unwrap();
    store.commit(rolling).unwrap();
    let plain = store.start(target(Scope::Dm(25))).unwrap();
    store.commit(plain).unwrap();

    store.deny_other_devices(Some(DEVICE)).unwrap();
    assert_eq!(store.read(&original, None, None, 1).unwrap().len(), 1);
    store.deny_other_devices(Some("another-device")).unwrap();
    assert!(matches!(
        store.read(&original, None, None, 1),
        Err(Exit::Refused)
    ));
    assert!(store.copies[0].denied);
    assert_eq!(store.copies.len(), 2);
    assert_eq!(store.copies[1].target().scope, Scope::Dm(25));
    assert!(!store.copies[1].denied);
}

#[tokio::test]
async fn bulk_never_uses_wire_text_when_the_sdk_refuses_the_device() {
    let app = Router::new()
        .route("/api/v1/blocks", get(|| async { Json(json!([])) }))
        .route(
            "/api/v1/dms",
            get(|| async { Json(json!([dm(23, "bea", false)])) }),
        )
        .route(
            "/api/v1/bulk/{scope}/messages",
            get(|| async { Json(page(vec![encrypted(1)])) }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_root, mut local, vault) = fixture();
    local.origin.clone_from(&origin);
    let client = Client::builder(origin)
        .token(rchat_client::Secret::new("personal-token".to_owned()))
        .data_dir(&local.data_dir)
        .storage_vault(vault.clone())
        .build()
        .unwrap();
    let mut store = Store::open(&local, vault.as_ref()).unwrap();
    let mut pending = store.start(target(DM)).unwrap();
    store
        .append(
            &mut pending,
            &[candidate().opened(DEVICE, BODY.into()).unwrap()],
            0,
        )
        .unwrap();
    let old = store.commit(pending).unwrap();
    let result = download(
        &client,
        &mut store,
        Action::Set(Download::Dms(Progress::default())),
        Some(limits()),
    )
    .await;
    server.abort();
    assert!(matches!(result, Err(Exit::Refused)));
    assert!(matches!(
        store.read(&old, None, None, 1),
        Err(Exit::Refused)
    ));
    assert_eq!(store.copies.len(), 1);
    assert!(store.copies[0].denied);
}

#[tokio::test]
async fn a_new_block_or_closed_dm_withdraws_the_old_edition_before_commit() {
    for blocked_now in [true, false] {
        let app = Router::new()
            .route(
                "/api/v1/blocks",
                get(move || async move {
                    Json(if blocked_now {
                        json!([{"user":dm(23, "bea", false)["other"], "blocked_at":10}])
                    } else {
                        json!([])
                    })
                }),
            )
            .route(
                "/api/v1/dms",
                get(move || async move { Json(json!([dm(23, "bea", !blocked_now)])) }),
            );
        let client = crate::messages::test_support::client(app).await;
        let (_root, local, vault) = fixture();
        let mut store = Store::open(&local, vault.as_ref()).unwrap();
        let mut pending = store.start(target(DM)).unwrap();
        let saved = candidate().opened(DEVICE, BODY.into()).unwrap();
        store.append(&mut pending, &[saved], 0).unwrap();
        let old = store.commit(pending).unwrap();
        let mut reader = Downloader::new(&client, Some(limits()), HashSet::new(), false).unwrap();
        assert_eq!(
            reader.recheck_dm(&mut store, &target(DM)).await,
            Err(Exit::Refused)
        );
        assert!(store.copies[0].denied);
        assert!(matches!(
            store.read(&old, None, None, 1),
            Err(Exit::Refused)
        ));
    }
}
