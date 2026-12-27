use super::*;
use crate::{
    api::{
        media,
        test_util::{done, temp_state},
    },
    instance::Instance,
};
use rchat_fed::pb::{LetterEntry, LetterFile, LetterKind, letter_entry::Who};

const HOST: &str = "writer.example";
const TOKEN: &str = "11111111111111111111111111111111";
const DATA: &[u8] = b"verified file";

fn template(author: &str, to: &str, now: i64) -> LetterCore {
    LetterCore {
        v: 1,
        kind: LetterKind::Message as i32,
        author: format!("{author}@{HOST}"),
        to: vec![LetterEntry {
            who: Some(Who::Acct(format!("{to}@{HOST}"))),
        }],
        ts: now,
        body: "hello".into(),
        ..Default::default()
    }
}
fn request(c: LetterCore, files: Vec<String>) -> MixedLetterReq {
    let object = LetterObject {
        core: c.encode_to_vec(),
        ..Default::default()
    };
    MixedLetterReq {
        object: B64.encode(object.encode_to_vec()),
        bcc: vec![],
        carrier: None,
        path: vec![],
        snapshots: vec![],
        files,
    }
}

#[tokio::test]
async fn plain_files_are_bound_to_the_upload_registration_and_accepted_path() {
    let (state, temp) = temp_state("mixed_letter_files").await;
    let state = state.with_instance(Instance::ephemeral_at("https://writer.example"));
    let now = state.clock.unix();
    for name in ["alice", "bob", "carol", "dana"] {
        db::NewUser::plain(name).add(&state.db).await;
    }
    let alice = db::get_user(&state.db, "alice").await.unwrap().unwrap();
    let bob = db::get_user(&state.db, "bob").await.unwrap().unwrap();
    let carol = db::get_user(&state.db, "carol").await.unwrap().unwrap();
    let dana = db::get_user(&state.db, "dana").await.unwrap().unwrap();
    sqlx::query("INSERT INTO privacy(username,letters) VALUES('carol','known') ON CONFLICT(username) DO UPDATE SET letters='known'")
        .execute(&state.db).await.unwrap();
    media::store_media(
        &state.db,
        TOKEN,
        "plans.txt",
        "text/plain",
        DATA.len() as i64,
        Some(DATA),
        "alice",
        now,
    )
    .await
    .unwrap();
    let digest = Sha256::digest(DATA);
    let root = rchat_p2p_proto::hashing::blob_root_of(DATA.len() as u64, &digest);
    let mut c = template("alice", "bob", now);
    c.salt = vec![9; 16];
    c.files.push(LetterFile {
        name: "plans.txt".into(),
        mime: "text/plain".into(),
        size: DATA.len() as u64,
        sha256: B64.decode(root).unwrap(),
    });
    let make = |c| request(c, vec![TOKEN.into()]);
    let send_as = |user, req| {
        send(
            State(state.clone()),
            Authed(user),
            HeaderMap::new(),
            Json(req),
        )
    };
    assert!(send_as(bob.clone(), make(c.clone())).await.is_err());
    let mut invalid = c.clone();
    invalid.files[0].sha256[0] ^= 1;
    assert!(send_as(alice.clone(), make(invalid)).await.is_err());
    let mut wrong_owner = c.clone();
    wrong_owner.author = format!("bob@{HOST}");
    assert!(send_as(bob.clone(), make(wrong_owner)).await.is_err());
    let mut req = make(c);
    req.bcc = vec![format!("dana@{HOST}")];
    let Json(sent) = send_as(alice, req).await.unwrap();
    let cid = &sent.created.cid;
    let wire = decode(&sent.path[0]).unwrap();
    assert_eq!(&wire.id, cid);
    assert!(!String::from_utf8_lossy(&wire.core).contains("dana"));
    assert_eq!(
        files::download(&state, &bob, cid, cid, 0).await.unwrap(),
        DATA
    );
    assert_eq!(
        files::download(&state, &dana, cid, cid, 0).await.unwrap(),
        DATA
    );
    assert!(files::download(&state, &bob, cid, cid, 1).await.is_err());
    assert!(files::download(&state, &carol, cid, cid, 0).await.is_err());
    let mut reply = template("bob", "carol", now);
    reply.cid = cid.clone();
    reply.parent = cid.clone();
    let Json(answer) = send_as(bob.clone(), request(reply, vec![])).await.unwrap();
    assert_eq!(answer.path[0], sent.path[0]);
    assert!(files::download(&state, &carol, cid, cid, 0).await.is_err());
    assert!(
        letters::accept_request(&state.db, "carol", cid)
            .await
            .unwrap()
    );
    assert_eq!(
        files::download(&state, &carol, cid, cid, 0).await.unwrap(),
        DATA
    );
    let view = letters::thread(&state.db, "carol", cid, now)
        .await
        .unwrap()
        .unwrap();
    assert!(view.messages.iter().all(|m| m.bcc.is_empty()));
    let mut stale = carol.clone();
    stale.uid += 1;
    assert!(files::download(&state, &stale, cid, cid, 0).await.is_err());
    sqlx::query("UPDATE letter_box SET mod_removed=1 WHERE username='carol' AND id=$1")
        .bind(&answer.created.id)
        .execute(&state.db)
        .await
        .unwrap();
    assert!(files::download(&state, &carol, cid, cid, 0).await.is_err());
    sqlx::query("UPDATE letter_box SET hidden=1 WHERE username='bob' AND id=$1")
        .bind(cid)
        .execute(&state.db)
        .await
        .unwrap();
    assert!(files::download(&state, &bob, cid, cid, 0).await.is_err());
    sqlx::query("UPDATE media SET ttl=1,uploaded_at=$1 WHERE id=$2")
        .bind(now - 2)
        .bind(TOKEN)
        .execute(&state.db)
        .await
        .unwrap();
    assert!(files::download(&state, &dana, cid, cid, 0).await.is_err());
    done(state, temp).await;
}

#[tokio::test]
async fn legacy_parent_preserves_thread_consent_and_private_envelope() {
    let (state, temp) = temp_state("letter_mixed_legacy_parent").await;
    let state = state.with_instance(Instance::ephemeral_at("https://writer.example"));
    let now = state.clock.unix();
    for name in ["alice", "bob", "carol", "dana", "eve"] {
        db::NewUser::plain(name).add(&state.db).await;
    }
    let bob = db::get_user(&state.db, "bob").await.unwrap().unwrap();
    let alice = db::get_user(&state.db, "alice").await.unwrap().unwrap();
    sqlx::query("INSERT INTO privacy(username,letters) VALUES('carol','known') ON CONFLICT(username) DO UPDATE SET letters='known'")
        .execute(&state.db).await.unwrap();
    let old = letters::SendInput {
        to: vec!["bob".into()],
        cc: vec![],
        bcc: vec!["dana".into()],
        body: "the selected earlier message".into(),
        subject: "Plans".into(),
        files: vec!["private-upload-token".into()],
    };
    let root = letters::create(&state.db, "alice", &old, None, now - 4)
        .await
        .unwrap();
    let mut sibling = old.clone();
    sibling.body = "private sibling".into();
    let other = letters::create(&state.db, "alice", &sibling, Some(&root.id), now - 3)
        .await
        .unwrap();
    media::store_media(
        &state.db,
        TOKEN,
        "plans.txt",
        "text/plain",
        DATA.len() as i64,
        Some(DATA),
        "bob",
        now,
    )
    .await
    .unwrap();
    let digest = Sha256::digest(DATA);
    let hash = rchat_p2p_proto::hashing::blob_root_of(DATA.len() as u64, &digest);
    let mut c = template("bob", "carol", now);
    c.cid = root.cid.clone();
    c.parent = root.id.clone();
    c.files = vec![LetterFile {
        name: "plans.txt".into(),
        mime: "text/plain".into(),
        size: DATA.len() as u64,
        sha256: B64.decode(hash).unwrap(),
    }];
    let send_as = |user, req| {
        send(
            State(state.clone()),
            Authed(user),
            HeaderMap::new(),
            Json(req),
        )
    };
    let mut wrong = c.clone();
    wrong.cid = other.id.clone();
    assert!(
        send_as(bob.clone(), request(wrong, vec![TOKEN.into()]))
            .await
            .is_err()
    );
    let mut input = request(c.clone(), vec![TOKEN.into()]);
    input.bcc.push(format!("eve@{HOST}"));
    let Json(result) = send_as(bob.clone(), input).await.unwrap();
    assert_eq!(result.created.cid, root.cid);
    assert_eq!(result.path.len(), 1);
    let reply = decode(&result.path[0]).unwrap();
    let signed = LetterCore::decode(reply.core.as_slice()).unwrap();
    assert_eq!(signed.share, vec![root.id.clone()]);
    assert_eq!(signed.parent, root.id);
    for value in [
        "private-upload-token",
        "private sibling",
        "dana",
        "eve",
        TOKEN,
    ] {
        assert!(!String::from_utf8_lossy(&reply.core).contains(value));
    }
    let request_view = letters::thread(&state.db, "carol", &root.cid, now)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(request_view.messages.len(), 1);
    assert!(request_view.messages[0].request && request_view.messages[0].mixed_files.is_empty());
    assert!(
        letters::accept_request(&state.db, "carol", &root.cid)
            .await
            .unwrap()
    );
    let received = letters::thread(&state.db, "carol", &root.cid, now)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(received.messages.len(), 2);
    assert!(
        received
            .messages
            .iter()
            .all(|m| m.bcc.is_empty() && m.id != other.id)
    );
    assert_eq!(received.messages[0].id, root.id);
    assert_eq!(received.messages[1].mixed_files.len(), 1);
    assert!(
        files::download(&state, &alice, &root.cid, &reply.id, 0)
            .await
            .is_err()
    );
    sqlx::query("UPDATE letter_box SET mod_removed=1 WHERE username='bob' AND id=$1")
        .bind(&root.id)
        .execute(&state.db)
        .await
        .unwrap();
    c.files.clear();
    assert!(
        send_as(bob.clone(), request(c.clone(), vec![]))
            .await
            .is_err()
    );
    c.parent = reply.id.clone();
    c.to[0].who = Some(Who::Acct(format!("alice@{HOST}")));
    let Json(follow) = send_as(bob, request(c, vec![])).await.unwrap();
    assert_eq!(follow.path.len(), 2);
    for encoded in &follow.path {
        let w = decode(encoded).unwrap();
        assert_ne!(w.id, root.id);
        assert!(!String::from_utf8_lossy(&w.core).contains("the selected earlier message"));
    }
    done(state, temp).await;
}

#[tokio::test]
async fn device_forward_binds_snapshots_files_and_reply_path_without_a_carrier_box() {
    use crate::identity::{BINDING_AUD, BindingClaims};
    use rchat_p2p_proto::{bytes::b64u, keys};
    use serde_json::json;
    let (state, temp) = temp_state("mixed_device_forward").await;
    let state = state.with_instance(Instance::ephemeral_at("https://writer.example"));
    let now = state.clock.unix();
    for name in ["alice", "bob", "carol", "hidden"] {
        db::NewUser::plain(name).add(&state.db).await;
    }
    sqlx::query("INSERT INTO settings(key,value) VALUES('p2p','1') ON CONFLICT(key) DO UPDATE SET value='1'")
        .execute(&state.db).await.unwrap();
    let alice = db::get_user(&state.db, "alice").await.unwrap().unwrap();
    let bob = db::get_user(&state.db, "bob").await.unwrap().unwrap();
    let carol = db::get_user(&state.db, "carol").await.unwrap().unwrap();
    media::store_media(
        &state.db,
        TOKEN,
        "plans.txt",
        "text/plain",
        DATA.len() as i64,
        Some(DATA),
        "alice",
        now,
    )
    .await
    .unwrap();
    let identity = keys::KeyPair::from_seed([13; 32]);
    let device = keys::KeyPair::from_seed([19; 32]);
    let binding = state
        .instance
        .keys
        .sign(&BindingClaims {
            iss: "https://writer.example".into(),
            sub: format!("alice@{HOST}"),
            aud: BINDING_AUD.into(),
            ik: identity.id(),
            iat: now - 1,
            exp: now + 300,
            head: None,
        })
        .unwrap();
    let certs = serde_json::to_vec(&json!({
        "cert":keys::sign_cert(&identity,&device.pk,now,"test").unwrap(),
        "up": b64u(&keys::upgrade_statement(&identity.sk)),
        "hcert":keys::sign_hcert(&identity,&device),
    }))
    .unwrap();
    let forwarder = format!("p2p:{}", identity.id());
    let sign = |bytes: &[u8]| {
        keys::hybrid_sign(
            &device.sk,
            &[b"rchat-letter-p2p-sig1\0".as_slice(), bytes].concat(),
        )
    };
    let digest = rchat_p2p_proto::hashing::blob_root_of(DATA.len() as u64, &Sha256::digest(DATA));
    let body = pb::SnapshotCore {
        v: 1,
        source: letters::content_id(b"not an ancestor"),
        author: format!("source@{HOST}"),
        ts: now - 1,
        body: "selected text".into(),
        forwarder: forwarder.clone(),
        files: vec![LetterFile {
            name: "plans.txt".into(),
            mime: "text/plain".into(),
            size: DATA.len() as u64,
            sha256: B64.decode(digest).unwrap(),
        }],
        ..Default::default()
    }
    .encode_to_vec();
    let mut snapshot = pb::Snapshot {
        id: letters::forward::snapshot_id(&body),
        seal: sign(&body),
        core: body,
    };
    let bytes = LetterCore {
        v: 1,
        kind: LetterKind::Forward as i32,
        author: forwarder,
        ts: now,
        salt: vec![17; 16],
        to: vec![LetterEntry {
            who: Some(Who::Acct(format!("bob@{HOST}"))),
        }],
        share: vec![snapshot.id.clone()],
        ..Default::default()
    }
    .encode_to_vec();
    let object = LetterObject {
        id: letters::content_id(&bytes),
        seal: sign(&bytes),
        core: bytes,
        binding,
        certs,
    };
    let request_for = |snap: &pb::Snapshot| MixedLetterReq {
        object: B64.encode(object.encode_to_vec()),
        path: vec![],
        bcc: vec![format!("hidden@{HOST}")],
        carrier: None,
        files: vec![TOKEN.into()],
        snapshots: vec![B64.encode(snap.encode_to_vec())],
    };
    let submit = |user, input| {
        send(
            State(state.clone()),
            Authed(user),
            HeaderMap::new(),
            Json(input),
        )
    };
    assert!(submit(bob.clone(), request_for(&snapshot)).await.is_err());
    let mut req = request_for(&snapshot);
    req.files.clear();
    assert!(submit(alice.clone(), req).await.is_err());
    snapshot.seal[0] ^= 1;
    assert!(submit(alice.clone(), request_for(&snapshot)).await.is_err());
    snapshot.seal[0] ^= 1;
    let input = request_for(&snapshot);
    let expected = input.snapshots.clone();
    let Json(sent) = submit(alice.clone(), input).await.unwrap();
    assert_eq!(sent.snapshots, expected);
    assert_eq!(sent.path, vec![B64.encode(object.encode_to_vec())]);
    let cid = &sent.created.cid;
    assert!(
        letters::thread(&state.db, "alice", cid, now)
            .await
            .unwrap()
            .is_none()
    );
    assert!(files::download(&state, &alice, cid, cid, 0).await.is_err());
    assert_eq!(
        files::download(&state, &bob, cid, cid, 0).await.unwrap(),
        DATA
    );
    let held = letters::thread(&state.db, "bob", cid, now)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(held.messages.len(), 1);
    assert!(held.messages[0].bcc.is_empty());
    assert_eq!(held.messages[0].snapshots[0].body, "selected text");
    let mut reply = template("bob", "carol", now);
    reply.cid = cid.clone();
    reply.parent = cid.clone();
    let Json(answer) = submit(bob, request(reply, vec![])).await.unwrap();
    assert_eq!(answer.path[0], sent.path[0]);
    assert_eq!(
        files::download(&state, &carol, cid, cid, 0).await.unwrap(),
        DATA
    );
    done(state, temp).await;
}
