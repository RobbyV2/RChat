use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use rchat_e2ee::envelope::{Aad, Row, frank, sig_input};
use serde_json::{Value, json};

use super::group_tests::gid_bytes;
use super::request_tests::switch;
use super::send_tests::{bearer, envelope, pair, post};
use super::tests::{Dev, b64, refused};
use crate::api::messages::{ForwardPlain, PlainTarget, edit, forward_plain};
use crate::api::test_util::{add_member, done, mem_user};
use crate::api::{ApiError, Authed, Message};
use crate::e2ee::content::PLACEHOLDER;
use crate::e2ee::frank::{FrankTarget, UNVERIFIED, frank_ok};
use crate::state::AppState;

/// What a sender's device made for one row: the signed plaintext and its commitment.
#[derive(Clone)]
pub(super) struct Said {
    inner: Vec<u8>,
    sig: Vec<u8>,
    fk: [u8; 32],
    frank: String,
}

impl Said {
    pub(super) fn revealed(&self) -> String {
        let len = u32::try_from(self.inner.len()).expect("len");
        b64(&[&len.to_be_bytes()[..], &self.inner, &self.sig].concat())
    }

    pub(super) fn fk(&self) -> String {
        b64(&self.fk)
    }
}

fn aad(gid: &str, dm: i64, leaf: u32, row: Row, target: i64) -> Vec<u8> {
    Aad {
        group_id: &gid_bytes(gid),
        epoch: 1,
        sender_leaf: leaf,
        timer: 0,
        window: 0,
        row,
        scope: &format!("d:{dm}"),
        thread_root: 0,
        target: u64::try_from(target).expect("target"),
    }
    .encode()
}

/// `signer` says `fields` as `from`, in the row `row` about `target`, at leaf `leaf`.
pub(super) fn say(
    signer: &Dev,
    (gid, dm, leaf): (&str, i64, u32),
    (row, target): (Row, i64),
    from: (&str, &str),
    fields: Value,
) -> Said {
    let fk = [u8::try_from(target % 200).expect("byte") + 7; 32];
    let kind = match row {
        Row::Message => "msg",
        Row::Edit => "edit",
        Row::React => "react",
        Row::Vote => "vote",
        Row::PollClose => "poll_close",
    };
    let mut inner = json!({"v": 1, "k": kind, "id": "00112233445566778899aabbccddeeff", "ts": 0, "from": {"u": from.0, "d": from.1}, "exp": 0, "fk": b64(&fk)});
    if let (Value::Object(inner), Value::Object(fields)) = (&mut inner, fields) {
        inner.extend(fields);
    }
    let inner = serde_json::to_vec(&inner).expect("inner");
    let aad = aad(gid, dm, leaf, row, target);
    Said {
        sig: signer.mls.sign(&sig_input(&aad, &inner)),
        frank: frank(&fk, &aad, &inner),
        inner,
        fk,
    }
}

pub(super) async fn send(
    state: &AppState,
    gid: &str,
    dm: i64,
    said: &Said,
    extra: Value,
) -> Message {
    let mut body =
        json!({"content": "", "e2ee": {"env": envelope(gid, 1, 0, 0, 0), "frank": said.frank}});
    if let (Value::Object(body), Value::Object(extra)) = (&mut body, extra) {
        body.extend(extra);
    }
    post(state, "alice", "ta", dm, body).await.expect("sent")
}

async fn revise(state: &AppState, gid: &str, id: i64, said: &Said) {
    let Json(_) = edit(
        State(state.clone()),
        Path(id),
        Authed(mem_user("alice", false)),
        bearer("ta"),
        Json(
            serde_json::from_value(
                json!({"e2ee": {"env": envelope(gid, 1, 0, 0, 0), "frank": said.frank}}),
            )
            .expect("edit"),
        ),
    )
    .await
    .expect("edited");
}

async fn check(
    state: &AppState,
    target: FrankTarget,
    said: &Said,
) -> Option<crate::e2ee::frank::FrankCheck> {
    frank_ok(&state.db, target, &said.revealed(), &said.fk())
        .await
        .expect("checked")
}

fn flags(c: Option<crate::e2ee::frank::FrankCheck>) -> Option<(bool, bool, bool)> {
    c.map(|c| (c.verified, c.author_mismatch, c.ping_mismatch))
}

#[tokio::test]
async fn frank_ok_accepts_true_and_rejects_forged() {
    let (state, path, alice, bob, gid, dm) = pair("e2ee_frank").await;
    switch(&state, true).await;
    let at = (gid.as_str(), dm, 0);
    let said = say(
        &alice,
        at,
        (Row::Message, 0),
        ("alice", &alice.id),
        json!({"text": "hello"}),
    );
    let id = send(&state, &gid, dm, &said, json!({})).await.id;
    let ok = check(&state, FrankTarget::Message(id), &said)
        .await
        .expect("encrypted");
    assert_eq!(
        (
            ok.verified,
            ok.author_mismatch,
            ok.ping_mismatch,
            ok.message_id,
            ok.author.as_str()
        ),
        (true, false, false, id, "alice")
    );
    assert_eq!(
        ok.inner.and_then(|i| i.get("text").cloned()),
        Some(json!("hello"))
    );
    let other_key = frank_ok(
        &state.db,
        FrankTarget::Message(id),
        &said.revealed(),
        &b64(&[9; 32]),
    )
    .await
    .expect("checked");
    assert_eq!(flags(other_key), Some((false, false, false)), "another key");
    let mut changed = said.clone();
    let at_text = changed.inner.len() - 3;
    changed.inner[at_text] ^= 1;
    assert_eq!(
        flags(check(&state, FrankTarget::Message(id), &changed).await),
        Some((false, false, false)),
        "a changed byte"
    );
    let theirs = Said {
        sig: bob
            .mls
            .sign(&sig_input(&aad(&gid, dm, 0, Row::Message, 0), &said.inner)),
        ..said.clone()
    };
    assert_eq!(
        flags(check(&state, FrankTarget::Message(id), &theirs).await),
        Some((false, false, false)),
        "another device's signature"
    );
    let posing = say(
        &alice,
        at,
        (Row::Message, 0),
        ("carol", &alice.id),
        json!({"text": "as carol"}),
    );
    let posed = send(&state, &gid, dm, &posing, json!({})).await.id;
    assert_eq!(
        flags(check(&state, FrankTarget::Message(posed), &posing).await),
        Some((true, true, false)),
        "it names another account"
    );
    let replying = say(
        &alice,
        at,
        (Row::Message, 0),
        ("alice", &alice.id),
        json!({"text": "re"}),
    );
    let replied = send(&state, &gid, dm, &replying, json!({"reply_to": id}))
        .await
        .id;
    assert_eq!(
        flags(check(&state, FrankTarget::Message(replied), &replying).await),
        Some((true, false, true)),
        "the clear reply pings someone the plaintext doesn't name"
    );
    let plain = post(&state, "bob", "tb", dm, json!({"content": "plain"}))
        .await
        .expect("plain")
        .id;
    assert!(
        check(&state, FrankTarget::Message(plain), &said)
            .await
            .is_none()
    );
    // A stored message keeps its original commitment, even when its device already signed hybrid.
    let aad = aad(&gid, dm, 0, Row::Message, 0);
    let legacy = rchat_e2ee::codec::hex(&rchat_crypto::hash::hmac(
        rchat_crypto::hash::Hash::Sha256,
        &said.fk,
        &[b"\x00\x0erchat frank v1", &aad, &said.inner],
    ));
    let attempted = post(
        &state,
        "alice",
        "ta",
        dm,
        json!({
            "content": "", "e2ee": {"env": envelope(&gid, 1, 0, 0, 0), "frank": legacy}
        }),
    )
    .await;
    assert_eq!(
        refused(attempted).map(|e| e.0),
        Some(StatusCode::BAD_REQUEST)
    );
    sqlx::query("UPDATE e2ee_bodies SET frank = $1 WHERE message_id = $2")
        .bind(legacy)
        .bind(id)
        .execute(&state.db)
        .await
        .expect("retained commitment");
    assert_eq!(
        flags(check(&state, FrankTarget::Message(id), &said).await),
        Some((true, false, false))
    );
    done(state, path).await;
}

#[tokio::test]
async fn frank_ok_on_superseded_edit() {
    let (state, path, alice, _bob, gid, dm) = pair("e2ee_frank_trail").await;
    switch(&state, true).await;
    let at = (gid.as_str(), dm, 0);
    let me = ("alice", alice.id.as_str());
    let first = say(&alice, at, (Row::Message, 0), me, json!({"text": "draft"}));
    let id = send(&state, &gid, dm, &first, json!({})).await.id;
    let edits: Vec<Said> = (1..=3)
        .map(|n| {
            say(
                &alice,
                at,
                (Row::Edit, id),
                me,
                json!({"text": format!("v{n}"), "mentions": []}),
            )
        })
        .collect();
    for said in &edits {
        revise(&state, &gid, id, said).await;
    }
    let trail: Vec<i64> = sqlx::query_scalar(
        "SELECT annotation_id FROM e2ee_edit_trail WHERE message_id = $1 ORDER BY annotation_id",
    )
    .bind(id)
    .fetch_all(&state.db)
    .await
    .expect("trail");
    assert_eq!(trail.len(), 2);
    let oldest = check(&state, FrankTarget::Trail(trail[0]), &edits[0])
        .await
        .expect("kept");
    assert_eq!(
        (
            oldest.verified,
            oldest.message_id,
            oldest.inner.and_then(|i| i.get("text").cloned())
        ),
        (true, id, Some(json!("v1")))
    );
    assert_eq!(
        flags(check(&state, FrankTarget::Trail(trail[0]), &edits[1]).await),
        Some((false, false, false)),
        "another edit's plaintext"
    );
    let current: i64 = sqlx::query_scalar(
        "SELECT id FROM e2ee_annotations WHERE message_id = $1 AND kind = 'edit'",
    )
    .bind(id)
    .fetch_one(&state.db)
    .await
    .expect("current");
    assert_eq!(
        flags(check(&state, FrankTarget::Annotation(current), &edits[2]).await),
        Some((true, false, false))
    );
    done(state, path).await;
}

#[tokio::test]
async fn frank_ok_after_account_deletion() {
    let (state, path, alice, _bob, gid, dm) = pair("e2ee_frank_gone").await;
    switch(&state, true).await;
    let said = say(
        &alice,
        (gid.as_str(), dm, 0),
        (Row::Message, 0),
        ("alice", &alice.id),
        json!({"text": "still mine"}),
    );
    let id = send(&state, &gid, dm, &said, json!({})).await.id;
    sqlx::query("UPDATE e2ee_devices SET state = 'revoked', revoked_reason = 'deleted', revoked_at = 1 WHERE id = $1")
        .bind(&alice.id)
        .execute(&state.db)
        .await
        .expect("tombstone");
    assert_eq!(
        flags(check(&state, FrankTarget::Message(id), &said).await),
        Some((true, false, false))
    );
    done(state, path).await;
}

async fn forward(
    state: &AppState,
    id: i64,
    target: PlainTarget,
    said: &Said,
) -> Result<Message, ApiError> {
    forward_plain(
        State(state.clone()),
        Path(id),
        Authed(mem_user("bob", false)),
        Json(ForwardPlain {
            target,
            inner: said.revealed(),
            fk: said.fk(),
            media_id: None,
        }),
    )
    .await
    .map(|Json(m)| m)
}

fn to_dm(dm: i64) -> PlainTarget {
    PlainTarget {
        channel_id: None,
        dm_id: Some(dm),
    }
}

#[tokio::test]
async fn forward_plain_verifies_frank() {
    let (state, path, alice, _bob, gid, dm) = pair("e2ee_forward_plain").await;
    switch(&state, true).await;
    let said = say(
        &alice,
        (gid.as_str(), dm, 0),
        (Row::Message, 0),
        ("alice", &alice.id),
        json!({"text": "pass it on"}),
    );
    let id = send(&state, &gid, dm, &said, json!({})).await.id;
    let mut tampered = said.clone();
    let at_text = tampered.inner.len() - 3;
    tampered.inner[at_text] ^= 1;
    assert_eq!(
        refused(forward(&state, id, to_dm(dm), &tampered).await),
        Some((StatusCode::BAD_REQUEST, UNVERIFIED.to_string()))
    );
    tampered.inner[at_text] ^= 1;
    let copy = forward(&state, id, to_dm(dm), &tampered)
        .await
        .expect("forwarded");
    let shown = copy.forward.as_ref().expect("a forward");
    assert_eq!(
        (
            copy.content.as_str(),
            copy.author.username.as_str(),
            copy.e2ee.is_none(),
            shown.author.as_ref().map(|a| a.username.as_str()),
            shown.source_id,
        ),
        ("pass it on", "bob", true, Some("alice"), id)
    );
    let plain = post(&state, "alice", "ta", dm, json!({"content": "clear"}))
        .await
        .expect("plain")
        .id;
    assert_eq!(
        refused(forward(&state, plain, to_dm(dm), &tampered).await),
        Some((
            StatusCode::BAD_REQUEST,
            "That message isn't end-to-end encrypted".to_string()
        ))
    );
    switch(&state, false).await;
    assert_eq!(
        refused(forward(&state, id, to_dm(dm), &tampered).await).map(|r| r.0),
        Some(StatusCode::NOT_FOUND)
    );
    done(state, path).await;
}

#[tokio::test]
async fn forward_plain_refuses_encrypted_targets() {
    let (state, path, alice, _bob, gid, dm) = pair("e2ee_forward_target").await;
    switch(&state, true).await;
    let said = say(
        &alice,
        (gid.as_str(), dm, 0),
        (Row::Message, 0),
        ("alice", &alice.id),
        json!({"text": "to the club"}),
    );
    let id = send(&state, &gid, dm, &said, json!({})).await.id;
    let db = &state.db;
    sqlx::query("INSERT INTO servers(name, display_name, creator, created_at) VALUES('club', 'Club', 'bob', 0)")
        .execute(db)
        .await
        .expect("server");
    let channel: i64 = sqlx::query_scalar(
        "INSERT INTO channels(server, name, created_at) VALUES('club', 'lobby', 0) RETURNING id",
    )
    .fetch_one(db)
    .await
    .expect("channel");
    add_member(db, "club", "bob", 1, 0, 0).await;
    sqlx::query("INSERT INTO e2ee_spaces(id, server, generation, state, created_by, created_at, updated_at) VALUES('c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1c1', 'club', 1, 'on', 'bob', 0, 0)")
        .execute(db)
        .await
        .expect("space");
    let into = || PlainTarget {
        channel_id: Some(channel),
        dm_id: None,
    };
    assert_eq!(
        refused(forward(&state, id, into(), &said).await),
        Some((
            StatusCode::BAD_REQUEST,
            "Forward it encrypted here".to_string()
        ))
    );
    sqlx::query("UPDATE e2ee_spaces SET state = 'off' WHERE server = 'club'")
        .execute(db)
        .await
        .expect("off");
    let copy = forward(&state, id, into(), &said).await.expect("forwarded");
    assert_eq!(
        (copy.channel_id, copy.content.as_str()),
        (Some(channel), "to the club")
    );
    assert_eq!(
        refused(
            forward(
                &state,
                id,
                PlainTarget {
                    channel_id: Some(channel),
                    dm_id: Some(dm),
                },
                &said
            )
            .await
        )
        .map(|r| r.0),
        Some(StatusCode::BAD_REQUEST)
    );
    done(state, path).await;
}

#[tokio::test]
async fn report_with_evidence_is_franked() {
    let (state, path, alice, _bob, gid, dm) = pair("e2ee_frank_report").await;
    switch(&state, true).await;
    let at = (gid.as_str(), dm, 0);
    let me = ("alice", alice.id.as_str());
    let before = say(&alice, at, (Row::Message, 0), me, json!({"text": "first"}));
    let earlier = send(&state, &gid, dm, &before, json!({})).await.id;
    let said = say(
        &alice,
        at,
        (Row::Message, 0),
        me,
        json!({"text": "reported"}),
    );
    let id = send(&state, &gid, dm, &said, json!({})).await.id;
    let mut forged = before.clone();
    let at_text = forged.inner.len() - 3;
    forged.inner[at_text] ^= 1;
    let st = &state;
    let report = |body: Value| async move {
        crate::api::reports::create_report(
            State(st.clone()),
            Authed(mem_user("bob", false)),
            Json(serde_json::from_value(body).expect("report")),
        )
        .await
        .map(|Json(c)| c.id)
    };
    let franked = report(json!({"to": "instance", "target": {"kind": "message", "id": id}, "reason": "spam", "context": 1, "evidence": {"message_id": id, "inner": said.revealed(), "fk": said.fk(), "context": [{"message_id": earlier, "inner": forged.revealed(), "fk": forged.fk()}]}}))
        .await
        .expect("reported");
    let detail = |rid: i64| async move {
        crate::api::reports::get_report(
            State(st.clone()),
            Authed(mem_user("carol", true)),
            Path(rid),
        )
        .await
        .map(|Json(d)| d)
        .expect("detail")
    };
    let shown = detail(franked).await;
    let message = shown.snapshot.message.as_ref().expect("message");
    let context = shown.snapshot.context.first().expect("context");
    assert_eq!(
        (
            shown.franked,
            message.content.as_str(),
            message
                .franked
                .as_ref()
                .map(|f| (f.verified, f.author_mismatch)),
            context.content.as_str(),
            context.franked.as_ref().map(|f| f.verified),
        ),
        (
            true,
            "reported",
            Some((true, false)),
            PLACEHOLDER,
            Some(false)
        )
    );
    let proof: Option<String> = sqlx::query_scalar("SELECT franking FROM reports WHERE id = $1")
        .bind(franked)
        .fetch_one(&state.db)
        .await
        .expect("proof");
    assert!(proof.is_some_and(|p| p.contains(&said.fk())));
    sqlx::query("DELETE FROM reports")
        .execute(&state.db)
        .await
        .expect("cleared");
    let bare = report(
        json!({"to": "instance", "target": {"kind": "message", "id": earlier}, "reason": "spam"}),
    )
    .await
    .expect("reported");
    let mismatched = report(json!({"to": "instance", "target": {"kind": "message", "id": id}, "reason": "harassment", "evidence": {"message_id": earlier, "inner": said.revealed(), "fk": said.fk()}}))
        .await;
    assert_eq!(
        refused(mismatched).map(|r| r.0),
        Some(StatusCode::BAD_REQUEST)
    );
    let plain = detail(bare).await;
    assert_eq!(
        (
            plain.franked,
            plain.snapshot.message.as_ref().map(|m| m.content.as_str()),
        ),
        (false, Some(PLACEHOLDER))
    );
    done(state, path).await;
}
