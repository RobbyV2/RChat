use super::*;
use crate::{
    api::{
        Authed,
        reports::create_at,
        test_util::{done, each_db, mem_user, temp_state},
    },
    db::letters::{self, RemoteBundle},
    fed::{self, tests::introduce},
    instance::Instance,
};
use axum::{
    Json,
    body::{Body, to_bytes},
    extract::{Path, Query},
    http::Request,
};
use rchat_fed::call::{Call, Signer, sign_call};
use serde_json::{Value, json};
use tower::ServiceExt;

fn letter(id: &str, nonce: u8) -> ForwardRequest {
    ForwardRequest {
        kind: ReportKind::Letter as i32,
        subject: "bob@writer.example".into(),
        reason: ReportReason::Spam as i32,
        message_ids: vec![id.into()],
        r#ref: vec![nonce; 16],
        ..Default::default()
    }
}

async fn invoke(state: &AppState, signer: &Signer, body: &[u8]) -> Bytes {
    let signature = sign_call(
        signer,
        &Call {
            aud: "https://writer.example",
            method: METHOD,
            body,
            jti: rchat_crypto::random::array().unwrap(),
            stamp: &[],
            now: state.clock.unix(),
        },
    );
    let request = Request::post(format!("/fed{METHOD}"))
        .header(header::AUTHORIZATION, signature.authorization)
        .header(header::CONTENT_TYPE, "application/proto")
        .body(Body::from(body.to_vec()))
        .unwrap();
    let reply = fed::routes(state.clone()).oneshot(request).await.unwrap();
    assert_eq!(reply.status(), StatusCode::OK);
    to_bytes(reply.into_body(), 4096).await.unwrap()
}

async fn deliver(
    writer: &AppState,
    reader: &AppState,
    at: i64,
    parent: Option<&str>,
) -> RemoteBundle {
    let sent = letters::create(
        &writer.db,
        "bob",
        &letters::SendInput {
            to: vec!["alice@reader.example".into()],
            cc: vec![],
            bcc: vec![],
            subject: "Greeting".into(),
            body: "Held text".into(),
            files: vec![],
        },
        parent,
        at,
    )
    .await
    .unwrap();
    let raw: Vec<u8> = sqlx::query_scalar("SELECT body FROM letter_outbox WHERE msg=$1")
        .bind(&sent.id)
        .fetch_one(&writer.db)
        .await
        .unwrap();
    let bundle: RemoteBundle = serde_json::from_slice(&raw).unwrap();
    let req = fed::make_request(&bundle).unwrap();
    let origin = peers::origin("writer.example").unwrap();
    let reply = fed::deliver_objects(reader, &origin, &req).await;
    assert_eq!(reply.status(), StatusCode::OK);
    fed::record_delivery(writer, &bundle, at).await.unwrap();
    bundle
}

#[tokio::test]
async fn opt_in_conceals_reporter_survives_purge_and_supports_case_review() {
    let (a, ap) = temp_state("fed_reports_reader").await;
    let (b, bp) = temp_state("fed_reports_writer").await;
    let a = a.with_instance(Instance::ephemeral_at("https://reader.example"));
    let b = b.with_instance(Instance::ephemeral_at("https://writer.example"));
    for name in ["alice", "mallory"] {
        db::NewUser::plain(name).add(&a.db).await;
    }
    db::NewUser::plain("bob").add(&b.db).await;
    db::NewUser::plain("mod").add(&b.db).await;
    let signer = introduce(&a, &b).await;
    let now = a.clock.unix();
    let bundle = deliver(&b, &a, now, None).await;
    let target = json!({"kind":"letter","cid":bundle.cid,"message":bundle.id});
    let mut payload =
        json!({"to":"instance","target":target,"reason":"spam","note":"private note"});
    let alice = mem_user("alice", false);
    let mallory = mem_user("mallory", false);
    let parse = |v: &Value| serde_json::from_value(v.clone()).unwrap();
    assert!(create_at(&a, &mallory, parse(&payload), now).await.is_err());
    create_at(&a, &alice, parse(&payload), now - 8 * DAY)
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM fed_outbox")
            .fetch_one(&a.db)
            .await
            .unwrap(),
        0
    );
    payload["forward"] = json!(true);
    let created = create_at(&a, &alice, parse(&payload), now).await.unwrap();
    let body: Vec<u8> = sqlx::query_scalar("SELECT body FROM fed_outbox")
        .fetch_one(&a.db)
        .await
        .unwrap();
    let req = ForwardRequest::decode(body.as_slice()).unwrap();
    assert_eq!(req.message_ids, std::slice::from_ref(&bundle.id));
    assert_eq!(req.subject, "bob@writer.example");
    assert!(req.note.is_empty());
    assert_eq!(req.r#ref.len(), 16);
    for hidden in ["alice", "reader.example", "Held text", "private note"] {
        assert!(!body.windows(hidden.len()).any(|v| v == hidden.as_bytes()));
    }
    assert!(
        report_receipt(State(a.clone()), Authed(mallory), Path(created.id))
            .await
            .is_err()
    );
    let receipt = report_receipt(State(a.clone()), Authed(alice), Path(created.id))
        .await
        .unwrap()
        .0;
    assert_eq!(receipt.state, "queued");
    sqlx::query("DELETE FROM letter_objects WHERE id=$1")
        .bind(&bundle.id)
        .execute(&b.db)
        .await
        .unwrap();
    let answer = invoke(&b, &signer, &body).await;
    assert!(ForwardResponse::decode(answer.clone()).unwrap().received);
    assert_eq!(answer, invoke(&b, &signer, &body).await);
    let mut repeat = req.clone();
    repeat.r#ref = vec![4; 16];
    repeat.message_ids.push("bogus".into());
    assert_eq!(answer, invoke(&b, &signer, &repeat.encode_to_vec()).await);
    let admin = || Authed(mem_user("mod", true));
    let page = fed_reports(State(b.clone()), admin(), Query(Default::default()))
        .await
        .unwrap()
        .0;
    assert_eq!(page.items.len(), 1);
    let item = &page.items[0];
    assert_eq!(item.reference, receipt.reference);
    assert_eq!(item.evidence[0].state, "checked");
    assert!(item.evidence[0].content.is_none());
    let stored: Vec<u8> = sqlx::query_scalar("SELECT request FROM fed_reports_in WHERE id=$1")
        .bind(item.id)
        .fetch_one(&b.db)
        .await
        .unwrap();
    assert_eq!(stored, body);
    let id = item.id;
    for viewer in [mem_user("bob", true), mem_user("guest", false)] {
        assert!(
            fed_report(State(b.clone()), Authed(viewer), Path(id))
                .await
                .is_err()
        );
    }
    let case = fed_report(State(b.clone()), admin(), Path(id))
        .await
        .unwrap()
        .0;
    assert_eq!(
        case.evidence[0].content.as_deref(),
        Some("Greeting\nHeld text")
    );
    for status in ["resolved", "open", "dismissed"] {
        let patch = serde_json::from_value(json!({"status":status,"assignee":"mod"})).unwrap();
        let case = patch_fed_report(State(b.clone()), admin(), Path(id), Json(patch))
            .await
            .unwrap()
            .0;
        assert_eq!(case.status, status);
        assert_eq!(case.assignee.as_deref(), Some("mod"));
        assert_eq!(case.resolved_at.is_some(), status != "open");
    }
    sweep(&b.db, now + 31 * DAY).await.unwrap();
    let old = fed_report(State(b.clone()), admin(), Path(id))
        .await
        .unwrap()
        .0;
    assert!(old.evidence[0].content.is_none());
    done(a, ap).await;
    done(b, bp).await;
}

#[tokio::test]
async fn earlier_means_only_visible_messages_from_that_author_in_that_letter() {
    let (a, ap) = temp_state("fed_scope_reader").await;
    let (b, bp) = temp_state("fed_scope_writer").await;
    let a = a.with_instance(Instance::ephemeral_at("https://reader.example"));
    let b = b.with_instance(Instance::ephemeral_at("https://writer.example"));
    db::NewUser::plain("alice").add(&a.db).await;
    db::NewUser::plain("bob").add(&b.db).await;
    introduce(&a, &b).await;
    let now = a.clock.unix();
    let first = deliver(&b, &a, now - 11, None).await;
    // While a remote request is pending, only its first message is held.
    // A successful transport response for a reply does not imply visibility.
    deliver(&b, &a, now - 10, Some(&first.id)).await;
    let pending = letters::thread(&a.db, "alice", &first.cid, now)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pending.folder, "requests");
    assert_eq!(pending.messages.len(), 1);
    assert_eq!(pending.messages[0].id, first.id);
    assert!(
        letters::accept_request(&a.db, "alice", &first.cid)
            .await
            .unwrap()
    );
    let private = deliver(&b, &a, now - 9, Some(&first.id)).await;
    let selected = deliver(&b, &a, now - 8, Some(&private.id)).await;
    deliver(&b, &a, now - 7, Some(&selected.id)).await;
    deliver(&b, &a, now - 9, None).await;
    let hidden = sqlx::query("UPDATE letter_box SET hidden=1 WHERE username='alice' AND id=$1")
        .bind(&private.id)
        .execute(&a.db)
        .await
        .unwrap()
        .rows_affected();
    assert_eq!(
        hidden, 1,
        "the hidden reply must be present before filtering"
    );
    let req = json!({"to":"instance", "target":{"kind":"letter","cid":first.cid,"message":selected.id},
        "forward":true,"scope":"earlier","include_note":true,"note":"please check","reason":"harassment"});
    create_at(
        &a,
        &mem_user("alice", false),
        serde_json::from_value(req).unwrap(),
        now,
    )
    .await
    .unwrap();
    let body: Vec<u8> = sqlx::query_scalar("SELECT body FROM fed_outbox")
        .fetch_one(&a.db)
        .await
        .unwrap();
    let req = ForwardRequest::decode(body.as_slice()).unwrap();
    assert_eq!(req.note, "please check");
    assert_eq!(req.reason(), ReportReason::Harassment);
    assert_eq!(req.message_ids, [selected.id, first.id]);
    done(a, ap).await;
    done(b, bp).await;
}

async fn store(state: &AppState, host: &str, req: &ForwardRequest) -> Taken {
    intake::store(state, host, "bob", req, &req.encode_to_vec())
        .await
        .unwrap()
}

#[tokio::test]
async fn unchecked_is_separate_and_failed_admission_does_not_reserve_ids() {
    for (state, temp) in each_db("fed_report_caps").await {
        let mut state = state.with_instance(Instance::ephemeral_at("https://writer.example"));
        std::sync::Arc::make_mut(&mut state.limits).fed_reports_per_subject_day = 1;
        let now = state.clock.unix();
        let raw = br#"{"author":"bob","cid":"","body":"body","subject":"subject","ts":10}"#;
        let id = letters::content_id(raw);
        sqlx::query("INSERT INTO fed_report_hold(id,author,core,seal,until) VALUES($1,'bob@writer.example',$2,$3,$4)")
            .bind(&id).bind(raw.as_slice()).bind(Vec::<u8>::new()).bind(now+DAY).execute(&state.db).await.unwrap();
        for n in 0..6 {
            let taken = store(&state, "a.example", &letter(&id, n)).await;
            assert_eq!(taken, if n < 5 { Taken::Stored } else { Taken::Dropped });
        }
        let check: String = sqlx::query_scalar("SELECT checked FROM fed_reports_in LIMIT 1")
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert!(check.contains("not_delivered_to_you"));
        for host in ["a.example", "b.example"] {
            sqlx::query("INSERT INTO fed_report_hold_hosts(id,host,delivered_at) VALUES($1,$2,$3)")
                .bind(&id)
                .bind(host)
                .bind(now)
                .execute(&state.db)
                .await
                .unwrap();
        }
        let req = letter(&id, 5);
        assert_eq!(store(&state, "a.example", &req).await, Taken::Stored);
        assert_eq!(
            store(&state, "a.example", &letter(&id, 6)).await,
            Taken::Duplicate
        );
        assert_eq!(store(&state, "b.example", &req).await, Taken::Dropped);
        std::sync::Arc::make_mut(&mut state.limits).fed_reports_per_subject_day = 2;
        assert_eq!(store(&state, "b.example", &req).await, Taken::Stored);
        temp.done(state).await;
    }
}

#[test]
fn refuses_cross_kind_payloads_and_direct_messages() {
    let mut req = letter("id", 1);
    assert!(intake::valid(&req));
    req.kind = ReportKind::Profile as i32;
    assert!(!intake::valid(&req));
    req.kind = ReportKind::P2pBadge as i32;
    req.binding = "badge".into();
    assert!(!intake::valid(&req));
    assert!(
        evidence::server_event(br#"{"wire":{"ev":{"t":"dm","a":"a"}},"proof":{}}"#, "a").is_none()
    );
}

#[tokio::test]
async fn sealed_key_is_checked_against_our_own_signed_core_before_showing_text() {
    use rchat_crypto::{
        aead::{self, Aead},
        hash::{self, Hash},
        kdf,
    };
    let (state, path) = temp_state("fed_report_sealed").await;
    let state = state.with_instance(Instance::ephemeral_at("https://writer.example"));
    let key = [4; 32];
    let enc = kdf::hkdf(Hash::Sha512, &key, &[], b"rchat-letter-enc1", 32).unwrap();
    let content = pb::SealedContent {
        body: "Only in the signed object".into(),
        ..Default::default()
    };
    let nonce = [3; 12];
    let ciphertext = aead::seal(
        Aead::Aes256Gcm,
        enc.as_slice().try_into().unwrap(),
        &nonce,
        &[],
        &content.encode_to_vec(),
    )
    .unwrap();
    let core = pb::LetterCore {
        author: "bob@writer.example".into(),
        uid: "42".into(),
        kc: hash::hmac(Hash::Sha512, &key, &[b"rchat-letter-kc1"])[..32].to_vec(),
        sealed: [nonce.as_slice(), &ciphertext].concat(),
        ..Default::default()
    }
    .encode_to_vec();
    let id = letters::content_id(&core);
    let body = pb::SealBody {
        typ: "msg".into(),
        iss: "https://writer.example".into(),
        sub: "bob@writer.example".into(),
        uid: "42".into(),
        id: id.clone(),
    }
    .encode_to_vec();
    let signer = state.instance.keys.active();
    let seal = pb::Seal {
        kid: signer.kid.clone(),
        sig: signer
            .federation_signing_key()
            .sign(&[b"rchat-letter-seal2\0".as_slice(), &body].concat())
            .encode(),
        body,
    }
    .encode_to_vec();
    let bundle = RemoteBundle {
        version: 2,
        host: "reader.example".into(),
        sender: "bob".into(),
        recipient: "alice@reader.example".into(),
        recipients: vec!["alice@reader.example".into()],
        id: id.clone(),
        cid: id.clone(),
        to: vec![],
        cc: vec![],
        bcc: false,
        core: pb::DeliverRequest {
            objects: vec![pb::LetterObject {
                id: id.clone(),
                core,
                seal,
                ..Default::default()
            }],
            ..Default::default()
        }
        .encode_to_vec(),
    };
    let now = state.clock.unix();
    hold(&state, &bundle, now).await.unwrap();
    let mut req = letter(&id, 1);
    req.sealed_keys.push(pb::SealedKey {
        message_id: id.clone(),
        key: vec![0; 32],
    });
    let mut conn = state.db.acquire().await.unwrap();
    let items = evidence::check(&state, &mut conn, "reader.example", &req, now)
        .await
        .unwrap();
    assert_eq!(items[0].state, "not_found");
    assert!(items[0].content.is_none());
    req.sealed_keys[0].key = key.to_vec();
    let items = evidence::check(&state, &mut conn, "reader.example", &req, now)
        .await
        .unwrap();
    assert_eq!(items[0].state, "checked");
    assert!(
        items[0]
            .content
            .as_ref()
            .unwrap()
            .contains("Only in the signed object")
    );
    sqlx::query("UPDATE fed_report_hold SET seal=$1 WHERE id=$2")
        .bind(vec![0u8; 10])
        .bind(&id)
        .execute(&mut *conn)
        .await
        .unwrap();
    let items = evidence::check(&state, &mut conn, "reader.example", &req, now)
        .await
        .unwrap();
    assert_eq!(items[0].state, "not_found");
    drop(conn);
    done(state, path).await;
}
