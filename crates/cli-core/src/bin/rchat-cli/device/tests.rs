use super::*;
use crate::messages::test_support::client;
use axum::{Json, Router, extract::Query, http::StatusCode, routing::get};
use clap::Parser;
use std::collections::HashMap;

const ID: &str = "000102030405060708090a0b0c0d0e0f";

#[test]
fn only_explicit_enrollment_can_reveal_a_request() {
    let parse = |args: &[&str]| {
        super::super::Options::try_parse_from(
            ["rchat-cli", "device"]
                .into_iter()
                .chain(args.iter().copied()),
        )
    };
    for args in [
        &["list"][..],
        &["status"],
        &["backup-check"],
        &["backup"],
        &["restore"],
        &["rotate-dm", "dm:42"],
        &["resync-dm", "42"],
        &["approve"],
        &["approve", "--qr-image", "request.png"],
        &["enroll", "--show-secret", "--label", "Home office"],
        &["rename", ID, "Home office"],
        &["revoke", ID, "--reason", "retired"],
    ] {
        assert!(parse(args).is_ok(), "{args:?}");
    }
    for args in [
        &["list", "someone-else"][..],
        &["status", "--show-secret"],
        &["backup-check", "--show-secret"],
        &["backup-check", "--phrase", "private"],
        &["backup", "--phrase", "private"],
        &["backup", "--yes"],
        &["restore", "--show-secret"],
        &["restore", "--code", "private"],
        &["restore", "private"],
        &["rotate-dm", "channel:42"],
        &["rotate-dm", "42", "--yes"],
        &["rotate-dm", "dm:0"],
        &["resync-dm", "@someone"],
        &["resync-dm", "dm:-1"],
        &["resync-dm", "9223372036854775808"],
        &["approve", "rchat-approve:private"],
        &["approve", "--yes"],
        &["approve", "--code", "private"],
        &["enroll", "--password", "private"],
        &["enroll", "--label", "name\u{202e}"],
        &["revoke", "short"],
        &["revoke", ID, "--yes"],
        &["revoke", ID, "--reason", "signout"],
        &["rename", ID, "   "],
    ] {
        assert!(parse(args).is_err(), "{args:?}");
    }
}

#[tokio::test]
async fn guests_are_refused_before_selecting_an_account() {
    for action in [
        Action::Enroll {
            label: "rchat-cli".into(),
            show_secret: false,
        },
        Action::RotateDm { dm: 42 },
        Action::ResyncDm { dm: 42 },
        Action::BackupCheck,
        Action::Backup,
        Action::Restore,
    ] {
        assert_eq!(
            run(Args { action }, None, None, None, true).await,
            Err(Exit::Refused)
        );
    }
}

#[test]
fn only_restore_can_confirm_approval_of_this_pending_device() {
    use backup::Operation::{Restore, Save};
    let mut device = api::DeviceState {
        id: ID.to_owned(),
        state: "pending".into(),
        keypackages: 0,
        last_resort_at: None,
    };
    assert_eq!(
        backup::confirm(&device, Save, |_| panic!("unexpected prompt")),
        Err(Exit::Refused)
    );
    backup::confirm(&device, Restore, |prompt| {
        assert!(prompt.contains(ID) && prompt.contains("approve"));
        Ok(ID.into())
    })
    .unwrap();
    device.state = "active".into();
    for operation in [Save, Restore] {
        assert_eq!(
            backup::confirm(&device, operation, |_| Ok("yes".into())),
            Err(Exit::Cancelled)
        );
        backup::confirm(&device, operation, |prompt| {
            assert!(prompt.contains(ID) && !prompt.contains("approve"));
            Ok(ID.into())
        })
        .unwrap();
    }
    device.state = "revoked".into();
    assert_eq!(
        backup::confirm(&device, Restore, |_| panic!("unexpected prompt")),
        Err(Exit::Refused)
    );
}

#[tokio::test]
async fn dm_changes_review_only_the_exact_open_dm_and_require_its_full_id() {
    let app = Router::new().route(
        "/api/v1/dms",
        get(|Query(query): Query<HashMap<String, i64>>| async move {
            let id = query["ids"];
            let dm = json!({
                "id": if id == 41 { 42 } else { id }, "closed":id == 43,
                "friend":false, "is_self":false, "seal":{"on":true,"forced":false},
                "other":{"username":"bob","display_name":"untrusted","avatar_kind":"identicon"}
            });
            Json(match id {
                40 => vec![],
                44 => vec![dm.clone(), dm],
                _ => vec![dm],
            })
        }),
    );
    let client = client(app).await;
    for change in [dm::Change::Rotate, dm::Change::Resync] {
        for id in [40, 41, 43, 44] {
            assert!(
                dm::confirm(&client, id, change, |_| panic!("unexpected prompt"))
                    .await
                    .is_err()
            );
        }
        for answer in ["", "yes", "bob", "4", "41"] {
            assert_eq!(
                dm::confirm(&client, 42, change, |_| Ok(answer.into())).await,
                Err(Exit::Cancelled)
            );
        }
        dm::confirm(&client, 42, change, |prompt| {
            assert!(prompt.contains("42") && prompt.contains("@bob"));
            assert!(!prompt.contains("untrusted"));
            Ok("42".into())
        })
        .await
        .unwrap();
    }
}

fn header() -> Value {
    json!({
        "version":2, "bytes":4, "updated_at":123, "header":"hidden-header",
        "phrase_pub":"hidden-pub","aek_sig":"hidden-aek","pubs_sig":"hidden-sig"
    })
}

#[tokio::test]
async fn a_removed_header_is_not_an_available_backup() {
    let site = client(Router::new().route(
        "/api/v1/e2ee/backup",
        get(|| async { StatusCode::NOT_FOUND }),
    ))
    .await;
    assert!(backup::live(&site).await.unwrap().is_none());
    let site = client(Router::new().route(
        "/api/v1/e2ee/backup",
        get(|| async { StatusCode::FORBIDDEN }),
    ))
    .await;
    assert!(matches!(backup::live(&site).await, Err(Exit::Refused)));
}

#[tokio::test]
async fn inventory_follows_pages_and_returns_only_counts_and_sizes() {
    let app = Router::new()
        .route("/api/v1/e2ee/backup", get(|| async { Json(header()) }))
        .route(
            "/api/v1/e2ee/backup/items",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                use axum::response::IntoResponse;
                if let Some(cursor) = q.get("cursor") {
                    assert_eq!(cursor, "epochs/hidden:1");
                    Json(json!([{
                        "kind":"trust","item":"trust","version":2,"data":"ZA","updated_at":200
                    }]))
                    .into_response()
                } else {
                    ([("x-next-cursor","epochs/hidden:1")], Json(json!([{
                        "kind":"epochs","item":"hidden:1","version":1,"data":"YWJj","updated_at":100
                    }]))).into_response()
                }
            }),
        );
    let client = client(app).await;
    let state = backup::live(&client).await.unwrap().unwrap();
    assert!(!serde_json::to_string(&state).unwrap().contains("hidden"));
    let inventory = backup::check(&client, &state).await.unwrap();
    assert_eq!(
        inventory,
        json!({"version":2,"bytes":4,"epoch_items":1,"trust_items":1})
    );
}

#[tokio::test]
async fn inventory_rejects_missing_duplicate_malformed_or_future_items() {
    let item = json!({"kind":"epochs","item":"g:1","version":2,"data":"YWI","updated_at":100});
    let mut malformed = item.clone();
    malformed["data"] = json!("bad!");
    let mut future = item.clone();
    future["version"] = json!(3);
    future["data"] = json!("YWJjZA");
    for rows in [
        vec![item.clone()],
        vec![item.clone(), item],
        vec![malformed],
        vec![future],
    ] {
        let site = client(
            Router::new()
                .route("/api/v1/e2ee/backup", get(|| async { Json(header()) }))
                .route(
                    "/api/v1/e2ee/backup/items",
                    get(move || async move { Json(rows) }),
                ),
        )
        .await;
        let state = backup::live(&site).await.unwrap().unwrap();
        assert_eq!(backup::check(&site, &state).await, Err(Exit::Conflict));
    }
}

#[tokio::test]
async fn inventory_refuses_a_new_header_even_with_the_same_total() {
    let site = client(
        Router::new()
            .route("/api/v1/e2ee/backup", get(|| async { Json(header()) }))
            .route(
                "/api/v1/e2ee/backup/items",
                get(|| async {
                    Json(json!([{
                        "kind":"epochs","item":"g:1","version":1,"data":"YWJjZA","updated_at":100
                    }]))
                }),
            ),
    )
    .await;
    let previous = api::BackupState {
        version: 1,
        updated_at: 123,
        bytes: 4,
    };
    assert_eq!(backup::check(&site, &previous).await, Err(Exit::Conflict));
}

fn personal() -> api::Device {
    serde_json::from_value(json!({
        "id": ID, "username":"alice", "kind":"device", "state":"pending",
        "label":"Home", "created_at":100, "signature_pub":"hidden-signature",
        "history_pub":"hidden-history", "chat_list":null, "cert":null
    }))
    .unwrap()
}

#[test]
fn directory_is_account_scoped_and_excludes_key_material() {
    assert!(matches!(
        Entry::read(personal(), "bob", None),
        Err(Exit::Refused)
    ));
    let mut other = personal();
    other.kind = "compliance".into();
    assert!(Entry::read(other, "alice", None).is_err());
    let mut row = personal();
    row.label = Some(Some("home\n\u{1b}[2J\u{202e}".into()));
    let entry = Entry::read(row, "alice", Some(ID)).unwrap();
    assert!(entry.current);
    assert!(!entry.application);
    let output = Fields::default()
        .render(&serde_json::to_vec(&entry).unwrap(), Reveal::Withhold)
        .unwrap();
    let line = output.public_json().unwrap();
    assert!(line.contains(ID));
    assert!(!line.contains(['\n', '\u{1b}', '\u{202e}']));
    assert!(!line.contains("hidden"));
}

#[test]
fn only_a_live_personal_device_is_a_management_target() {
    let mut entry = Entry::read(personal(), "alice", None).unwrap();
    assert!(target(std::slice::from_ref(&entry), ID, Change::Approve).is_ok());
    entry.state = "active".into();
    assert!(target(std::slice::from_ref(&entry), ID, Change::Approve).is_err());
    assert!(target(std::slice::from_ref(&entry), ID, Change::Revoke).is_ok());
    entry.current = true;
    assert!(target(std::slice::from_ref(&entry), ID, Change::Revoke).is_err());
    assert!(target(std::slice::from_ref(&entry), ID, Change::Rename).is_ok());
    entry.state = "revoked".into();
    assert!(matches!(
        target(&[entry], ID, Change::Rename),
        Err(Exit::Conflict)
    ));
    let mut app = personal();
    app.cert = Some(Some(
        serde_json::from_value(json!({
            "app":{"id":"board","name":"Board"}, "v":2, "identity_seq":1,
            "issued_at":100, "sig":"hidden-cert"
        }))
        .unwrap(),
    ));
    let entry = Entry::read(app, "alice", None).unwrap();
    assert!(entry.application);
    assert_eq!(entry.application_id.as_deref(), Some("board"));
    assert!(!serde_json::to_string(&entry).unwrap().contains("hidden"));
    assert!(matches!(
        target(&[entry], ID, Change::Approve),
        Err(Exit::Refused)
    ));
    assert!(matches!(
        target(&[], ID, Change::Revoke),
        Err(Exit::Missing)
    ));
}

#[test]
fn confirmation_requires_the_displayed_device_id() {
    let entry = Entry::read(personal(), "alice", None).unwrap();
    for verb in ["approve", "revoke"] {
        for wrong in [
            "",
            "yes",
            "Home",
            "00010203",
            "111102030405060708090a0b0c0d0e0f",
        ] {
            assert_eq!(
                confirm(verb, &entry, |_| Ok(wrong.into())),
                Err(Exit::Cancelled)
            );
        }
        confirm(verb, &entry, |prompt| {
            assert!(prompt.contains(verb) && prompt.contains(ID));
            Ok(ID.into())
        })
        .unwrap();
    }
}

#[test]
fn approval_review_is_bound_to_the_account_and_full_device_id() {
    let qr = format!(
        "rchat-approve:2:alice:{ID}:{}:{}",
        "k".repeat(43),
        "c".repeat(22)
    );
    let request = Secret::new(qr.clone());
    assert_eq!(approval_id(&request, "alice").unwrap(), ID);
    assert!(approval_id(&request, "bob").is_err());
    for bad in [
        ID.into(),
        qr.replace(ID, "short"),
        qr.replace(":2:", ":1:"),
        format!("{qr}:extra"),
        qr[..qr.len() - 1].into(),
    ] {
        assert!(approval_id(&Secret::new(bad), "alice").is_err());
    }
}

#[test]
fn status_has_no_account_signature_or_public_key() {
    let me = serde_json::from_value(json!({
        "account":{"identity_pub":"hidden-key","identity_seq":3,"approved_only":true,
                   "account_at":100,"account_sig":"hidden-signature"},
        "device":{"id":ID,"state":"pending","keypackages":5},
        "backup":{"version":2,"updated_at":200,"bytes":1024}
    }))
    .unwrap();
    let value = status(me);
    assert_eq!(value["device"]["keypackages"], 5);
    assert_eq!(value["approved_only"], true);
    assert_eq!(value["backup"]["version"], 2);
    assert!(!value.to_string().contains("hidden"));
}

#[test]
fn step_up_preserves_password_or_words_and_the_correct_second_proof() {
    let password = Secret::new("test password".into());
    let code = Secret::new("123456".into());
    let pwd = proof(false, &password, Some(&code)).unwrap();
    assert!(pwd.password.is_some() && pwd.words.is_none());
    assert!(pwd.code.is_some() && pwd.recovery_code.is_none());
    assert!(pwd.fresh_session.is_none());
    let words = Secret::new("one two three four five six seven".into());
    let recovery = Secret::new("23456-789ab".into());
    let ordered = proof(true, &words, Some(&recovery)).unwrap();
    assert!(ordered.password.is_none());
    assert_eq!(ordered.words.flatten().unwrap().len(), 7);
    assert!(ordered.code.is_none() && ordered.recovery_code.is_some());
    assert!(proof(true, &password, None).is_err());
    assert!(proof(false, &password, Some(&password)).is_err());
}
