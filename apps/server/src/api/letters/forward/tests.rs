use super::*;
use crate::{
    api::{
        letters::mixed as mixed_api,
        media,
        test_util::{done, temp_state},
    },
    db::User,
    instance::Instance,
};
use rchat_fed::pb::{LetterFile, SnapshotCore};

fn draft(body: &str) -> letters::SendInput {
    letters::SendInput {
        to: vec!["bob".into()],
        cc: vec![],
        bcc: vec!["blind".into()],
        subject: "Source".into(),
        body: body.into(),
        files: vec![],
    }
}

fn request(source: &CreatedLetter) -> ForwardReq {
    ForwardReq {
        carrier: None,
        salt: None,
        items: vec![ForwardItem {
            cid: source.cid.clone(),
            id: source.id.clone(),
        }],
        to: vec!["carol".into()],
        cc: vec![],
        bcc: vec!["dana".into()],
        subject: "New subject".into(),
        body: String::new(),
        files: false,
        history: false,
    }
}

async fn account(state: &AppState, name: &str) -> User {
    db::get_user(&state.db, name).await.unwrap().unwrap()
}

async fn setup(state: &AppState) {
    for name in ["alice", "bob", "carol", "dana", "blind", "newcomer"] {
        db::NewUser::plain(name).add(&state.db).await;
    }
    sqlx::query(
        "INSERT INTO privacy(username,letters) VALUES('carol','known')
        ON CONFLICT(username) DO UPDATE SET letters='known'",
    )
    .execute(&state.db)
    .await
    .unwrap();
}

async fn submit(state: &AppState, user: &User, req: ForwardReq) -> Result<CreatedLetter, ApiError> {
    let Json(created) = send(
        State(state.clone()),
        Authed(user.clone()),
        HeaderMap::new(),
        Json(req),
    )
    .await?;
    assert!(created.object.is_none() && created.snapshots.is_empty());
    Ok(CreatedLetter {
        cid: created.cid,
        id: created.id,
        local: created.local,
        remote: created.remote,
    })
}

#[test]
fn api_rejects_authored_content_and_defaults_to_no_history_or_files() {
    let mut raw = serde_json::json!({"items":[{"cid":"one","id":"two"}],"to":["bob"]});
    let req: ForwardReq = serde_json::from_value(raw.clone()).unwrap();
    assert!(!req.history && !req.files && req.bcc.is_empty());
    raw["items"][0]["body"] = "substituted".into();
    assert!(serde_json::from_value::<ForwardReq>(raw).is_err());
    assert!(qualify(vec!["p2p:contact".into()], "writer.example").is_err());
}

#[tokio::test]
async fn plain_forward_is_a_private_signed_root_and_requests_wait_for_acceptance() {
    let (state, temp) = temp_state("plain_forward_selection").await;
    let state = state.with_instance(Instance::ephemeral_at("https://writer.example"));
    setup(&state).await;
    let db = &state.db;
    let bob = account(&state, "bob").await;
    let first = letters::create(db, "alice", &draft("First"), None, 10)
        .await
        .unwrap();
    let second = letters::create(db, "alice", &draft("Selected"), Some(&first.id), 11)
        .await
        .unwrap();
    letters::create(db, "alice", &draft("Other branch"), Some(&first.id), 12)
        .await
        .unwrap();
    let single = submit(&state, &bob, request(&second)).await.unwrap();
    assert_eq!(single.id, single.cid);
    assert_ne!(single.cid, first.cid);
    let read = |who: &'static str| letters::thread(db, who, &single.cid, 20);
    assert!(read("alice").await.unwrap().is_none());
    assert!(read("blind").await.unwrap().is_none());
    assert!(
        letters::thread(db, "carol", &first.cid, 20)
            .await
            .unwrap()
            .is_none()
    );
    let view = read("bob").await.unwrap().unwrap();
    assert_eq!(view.messages[0].bcc, ["dana@writer.example"]);
    let pending = read("carol").await.unwrap().unwrap();
    assert!(pending.messages[0].request);
    assert!(pending.messages[0].snapshots.is_empty());
    let carol = account(&state, "carol").await;
    assert!(submit(&state, &carol, request(&single)).await.is_err());
    assert!(
        letters::accept_request(db, "carol", &single.cid)
            .await
            .unwrap()
    );
    for name in ["carol", "dana"] {
        let view = read(name).await.unwrap().unwrap();
        assert_eq!(view.messages.len(), 1);
        let card = &view.messages[0];
        assert_eq!(card.author, "bob@writer.example");
        assert!(card.parent.is_none() && card.bcc.is_empty());
        assert_eq!(card.snapshots.len(), 1);
        let snap = &card.snapshots[0];
        assert_eq!(snap.source, second.id);
        assert_eq!(snap.author, "alice@writer.example");
        assert_eq!(snap.forwarder, card.author);
        assert_eq!(snap.body, "Selected");
        assert!(!serde_json::to_string(card).unwrap().contains("blind@"));
    }
    // A reply shares the forward, never the selected sources as ancestors.
    let reply = LetterCore {
        v: 1,
        kind: LetterKind::Message as i32,
        author: "carol@writer.example".into(),
        cid: single.cid.clone(),
        parent: single.id.clone(),
        ts: state.clock.unix(),
        to: entries(vec!["newcomer@writer.example".into()]),
        body: "Reply to the forward".into(),
        ..Default::default()
    };
    let object = LetterObject {
        core: reply.encode_to_vec(),
        ..Default::default()
    };
    let Json(answer) = mixed_api::send(
        State(state.clone()),
        Authed(carol),
        HeaderMap::new(),
        Json(mixed_api::MixedLetterReq {
            snapshots: vec![],
            object: B64.encode(object.encode_to_vec()),
            files: vec![],
            carrier: None,
            bcc: vec![],
            path: vec![],
        }),
    )
    .await
    .unwrap();
    assert_eq!(answer.created.cid, single.cid);
    let added = read("newcomer").await.unwrap().unwrap();
    assert_eq!(added.messages.len(), 2);
    let shared = added.messages.iter().find(|m| m.id == single.id).unwrap();
    assert_eq!(shared.reasons, "chain");
    assert_eq!(shared.snapshots[0].body, "Selected");
    assert!(shared.bcc.is_empty());
    assert!(
        letters::thread(db, "newcomer", &first.cid, 20)
            .await
            .unwrap()
            .is_none()
    );
    let mut req = request(&second);
    req.history = true;
    req.items.push(request(&first).items.remove(0));
    let with_path = submit(&state, &bob, req).await.unwrap();
    let all = letters::thread(db, "bob", &with_path.cid, 21)
        .await
        .unwrap()
        .unwrap();
    let snaps = &all.messages[0].snapshots;
    assert_eq!(
        snaps.iter().map(|s| s.body.as_str()).collect::<Vec<_>>(),
        ["First", "Selected"]
    );
    let bytes: Vec<u8> =
        sqlx::query_scalar("SELECT core FROM letter_objects WHERE id=$1 AND kind='fwd'")
            .bind(&with_path.id)
            .fetch_one(db)
            .await
            .unwrap();
    let core = LetterCore::decode(bytes.as_slice()).unwrap();
    assert_eq!(core.share, [snaps[0].id.clone(), snaps[1].id.clone()]);
    assert!(!String::from_utf8_lossy(&bytes).contains("blind"));
    assert!(!String::from_utf8_lossy(&bytes).contains("dana"));
    // Deleting the original cannot change an existing snapshot or allow a
    // second forward from a holder who can no longer see the source.
    sqlx::query("UPDATE letter_box SET hidden=1 WHERE username='bob' AND id=$1")
        .bind(&second.id)
        .execute(db)
        .await
        .unwrap();
    assert!(submit(&state, &bob, request(&second)).await.is_err());
    let kept = read("carol").await.unwrap().unwrap();
    let snapshot = kept.messages.iter().find(|m| m.id == single.id).unwrap();
    assert_eq!(snapshot.snapshots[0].body, "Selected");
    done(state, temp).await;
}

#[tokio::test]
async fn plain_forward_rechecks_registration_content_and_visibility_on_every_item() {
    let (state, temp) = temp_state("plain_forward_refusals").await;
    let state = state.with_instance(Instance::ephemeral_at("https://writer.example"));
    setup(&state).await;
    let db = &state.db;
    let bob = account(&state, "bob").await;
    let first = letters::create(db, "alice", &draft("Root"), None, 1)
        .await
        .unwrap();
    let second = letters::create(db, "alice", &draft("Leaf"), Some(&first.id), 2)
        .await
        .unwrap();
    let mut stale = bob.clone();
    stale.uid += 10;
    assert!(submit(&state, &stale, request(&first)).await.is_err());
    let mut wrong = request(&first);
    wrong.items[0].cid = second.id.clone();
    assert!(submit(&state, &bob, wrong).await.is_err());
    sqlx::query("UPDATE letter_box SET mod_removed=1 WHERE username='bob' AND id=$1")
        .bind(&first.id)
        .execute(db)
        .await
        .unwrap();
    let mut req = request(&second);
    req.history = true;
    assert!(submit(&state, &bob, req).await.is_err());
    assert!(submit(&state, &bob, request(&first)).await.is_err());
    sqlx::query("UPDATE letter_objects SET body='forged' WHERE id=$1")
        .bind(&second.id)
        .execute(db)
        .await
        .unwrap();
    assert!(submit(&state, &bob, request(&second)).await.is_err());
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM letter_forward_snapshots")
        .fetch_one(db)
        .await
        .unwrap();
    assert_eq!(count, 0);
    done(state, temp).await;
}

#[tokio::test]
async fn plain_forward_files_are_opt_in_and_bound_to_the_new_holding() {
    const DATA: &[u8] = b"source bytes";
    const TOKEN: &str = "11111111111111111111111111111111";
    let (state, temp) = temp_state("plain_forward_files").await;
    let state = state.with_instance(Instance::ephemeral_at("https://writer.example"));
    setup(&state).await;
    let db = &state.db;
    let now = state.clock.unix();
    let bob = account(&state, "bob").await;
    let carol = account(&state, "carol").await;
    media::store_media(
        db,
        TOKEN,
        "copied.txt",
        "text/plain",
        DATA.len() as i64,
        Some(DATA),
        "alice",
        now,
    )
    .await
    .unwrap();
    let hash = rchat_p2p_proto::hashing::blob_root_of(DATA.len() as u64, &Sha256::digest(DATA));
    let core = LetterCore {
        v: 1,
        kind: LetterKind::Message as i32,
        author: "alice@writer.example".into(),
        to: entries(vec!["bob@writer.example".into()]),
        body: "Attachment".into(),
        salt: vec![7; 16],
        ts: now,
        files: vec![LetterFile {
            name: "copied.txt".into(),
            mime: "text/plain".into(),
            size: DATA.len() as u64,
            sha256: B64.decode(&hash).unwrap(),
        }],
        ..Default::default()
    };
    let raw = LetterObject {
        core: core.encode_to_vec(),
        ..Default::default()
    };
    let Json(result) = mixed_api::send(
        State(state.clone()),
        Authed(account(&state, "alice").await),
        HeaderMap::new(),
        Json(mixed_api::MixedLetterReq {
            snapshots: vec![],
            object: B64.encode(raw.encode_to_vec()),
            files: vec![TOKEN.into()],
            carrier: None,
            path: vec![],
            bcc: vec![],
        }),
    )
    .await
    .unwrap();
    let src = result.created;
    let no_files = submit(&state, &bob, request(&src)).await.unwrap();
    let view = letters::thread(db, "bob", &no_files.cid, now)
        .await
        .unwrap()
        .unwrap();
    assert!(view.messages[0].snapshots[0].files.is_empty());
    let mut req = request(&src);
    req.files = true;
    let copied = submit(&state, &bob, req).await.unwrap();
    let download = || mixed_api::files::download(&state, &carol, &copied.cid, &copied.id, 0);
    assert!(download().await.is_err());
    letters::accept_request(db, "carol", &copied.cid)
        .await
        .unwrap();
    let view = letters::thread(db, "carol", &copied.cid, now)
        .await
        .unwrap()
        .unwrap();
    let snap = &view.messages[0].snapshots[0];
    assert_eq!(snap.file_start, 0);
    assert_eq!(snap.files[0].root, hash);
    assert_eq!(download().await.unwrap(), DATA);
    let bytes: Vec<u8> =
        sqlx::query_scalar("SELECT snapshot FROM letter_forward_snapshots WHERE id=$1")
            .bind(&copied.id)
            .fetch_one(db)
            .await
            .unwrap();
    let snap = Snapshot::decode(bytes.as_slice()).unwrap();
    assert_eq!(
        SnapshotCore::decode(snap.core.as_slice()).unwrap().source,
        src.id
    );
    assert!(!String::from_utf8_lossy(&snap.core).contains(TOKEN));
    sqlx::query("UPDATE letter_box SET files=0 WHERE username='carol' AND id=$1")
        .bind(&copied.id)
        .execute(db)
        .await
        .unwrap();
    assert!(download().await.is_err());
    assert!(
        letters::thread(db, "carol", &copied.cid, now)
            .await
            .unwrap()
            .unwrap()
            .messages[0]
            .snapshots[0]
            .files
            .is_empty()
    );
    done(state, temp).await;
}

fn peer_badge(state: &AppState, username: &str, ik: String) -> String {
    let now = state.clock.unix();
    state
        .instance
        .keys
        .sign(&crate::identity::BindingClaims {
            iss: "https://writer.example".into(),
            sub: format!("{username}@writer.example"),
            aud: crate::identity::BINDING_AUD.into(),
            ik,
            iat: now - 1,
            exp: now + 300,
            head: None,
        })
        .unwrap()
}

#[tokio::test]
async fn plain_forward_exposes_only_blinds_to_the_badge_bound_carrier() {
    use rchat_p2p_proto::keys::KeyPair;
    let (state, temp) = temp_state("plain_forward_to_peers").await;
    let state = state.with_instance(Instance::ephemeral_at("https://writer.example"));
    setup(&state).await;
    let bob = account(&state, "bob").await;
    let src = letters::create(&state.db, "alice", &draft("Shared words"), None, 10)
        .await
        .unwrap();
    let identity = KeyPair::from_seed([14; 32]);
    let mut req = request(&src);
    let blind = "AaZzxxYYbbCC00__--0123";
    req.to = vec![format!("p2p~{blind}")];
    req.bcc = vec!["p2p~bBcCdDeEfF0123456789XY".into()];
    req.salt = Some(B64.encode([6; 16]));
    let submit_as = |req| {
        send(
            State(state.clone()),
            Authed(bob.clone()),
            HeaderMap::new(),
            Json(req),
        )
    };
    let mut no_badge = request(&src);
    no_badge.to = req.to.clone();
    no_badge.salt = req.salt.clone();
    assert!(submit_as(no_badge).await.is_err());
    let mut other = request(&src);
    other.to = req.to.clone();
    other.salt = req.salt.clone();
    other.carrier = Some(peer_badge(&state, "alice", identity.id()));
    assert!(submit_as(other).await.is_err());
    req.carrier = Some(peer_badge(&state, "bob", identity.id()));
    let Json(result) = submit_as(req).await.unwrap();
    assert_eq!(result.snapshots.len(), 1);
    let bytes = B64.decode(result.object.unwrap()).unwrap();
    let object = LetterObject::decode(bytes.as_slice()).unwrap();
    let c = LetterCore::decode(object.core.as_slice()).unwrap();
    assert_eq!(c.author, "bob@writer.example");
    assert_eq!(c.salt, vec![6; 16]);
    assert!(matches!(&c.to[0].who,Some(Who::P2p(peer)) if peer.blind==blind));
    let visible = String::from_utf8_lossy(&bytes);
    assert!(!visible.contains("bBcCdDeEfF0123456789XY"));
    assert!(!visible.contains(&identity.id()));
    assert!(!visible.contains("Shared words"));
    done(state, temp).await;
}

#[tokio::test]
async fn peer_forward_requires_the_same_device_on_every_snapshot_and_root() {
    use rchat_p2p_proto::{bytes::b64u, keys};
    let (state, temp) = temp_state("peer_plain_forward").await;
    let state = state.with_instance(Instance::ephemeral_at("https://writer.example"));
    setup(&state).await;
    let now = state.clock.unix();
    let user = account(&state, "bob").await;
    let identity = keys::KeyPair::from_seed([13; 32]);
    let device = keys::KeyPair::from_seed([19; 32]);
    let other = keys::KeyPair::from_seed([23; 32]);
    let author = format!("p2p:{}", identity.id());
    let tag = b"rchat-letter-p2p-sig1\0".as_slice();
    let payload = SnapshotCore {
        v: 1,
        source: letters::content_id(b"source"),
        ts: now - 2,
        forwarder: author.clone(),
        author: "writer@other.example".into(),
        body: "Selected text".into(),
        ..Default::default()
    }
    .encode_to_vec();
    let mut snap = Snapshot {
        id: forward::snapshot_id(&payload),
        core: payload,
        seal: vec![],
    };
    let core = LetterCore {
        v: 1,
        kind: LetterKind::Forward as i32,
        ts: now,
        author: author.clone(),
        salt: vec![3; 16],
        to: entries(vec!["alice@writer.example".into()]),
        share: vec![snap.id.clone()],
        ..Default::default()
    }
    .encode_to_vec();
    let object = LetterObject {
        id: letters::content_id(&core),
        seal: keys::hybrid_sign(&device.sk, &[tag, &core].concat()),
        certs: serde_json::to_vec(&serde_json::json!({
            "cert":keys::sign_cert(&identity,&device.pk,now,"forward").unwrap(),
            "up":b64u(&keys::upgrade_statement(&identity.sk)),
            "hcert":keys::sign_hcert(&identity,&device),
        }))
        .unwrap(),
        binding: peer_badge(&state, "bob", identity.id()),
        core,
    };
    let deliver = |snapshots: Vec<String>| {
        mixed_api::send(
            State(state.clone()),
            Authed(user.clone()),
            HeaderMap::new(),
            Json(mixed_api::MixedLetterReq {
                object: B64.encode(object.encode_to_vec()),
                carrier: None,
                path: vec![],
                bcc: vec![],
                files: vec![],
                snapshots,
            }),
        )
    };
    assert!(deliver(vec![]).await.is_err());
    snap.seal = keys::hybrid_sign(&other.sk, &[tag, &snap.core].concat());
    assert!(
        deliver(vec![B64.encode(snap.encode_to_vec())])
            .await
            .is_err()
    );
    snap.seal = keys::hybrid_sign(&device.sk, &[tag, &snap.core].concat());
    let expected = B64.encode(snap.encode_to_vec());
    let Json(result) = deliver(vec![expected.clone()]).await.unwrap();
    assert_eq!(result.snapshots, vec![expected]);
    let view = letters::thread(&state.db, "alice", &result.created.cid, now)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(view.messages[0].snapshots[0].body, "Selected text");
    assert_eq!(view.messages[0].snapshots[0].forwarder, author);
    assert!(
        letters::thread(&state.db, "bob", &result.created.cid, now)
            .await
            .unwrap()
            .is_none()
    );
    done(state, temp).await;
}
