use super::*;
use aws_lc_rs::{rsa::KeySize, signature::KeyPair};
use axum::http::{HeaderValue, Request};
use std::sync::LazyLock;

static PAIR: LazyLock<RsaKeyPair> =
    LazyLock::new(|| RsaKeyPair::generate(KeySize::Rsa2048).unwrap());
const NOW: i64 = 784111777;
const DATE: &str = "Sun, 06 Nov 1994 08:49:37 GMT";
const TARGET: &str = "/ap/users/zo%C3%AB/inbox?a=1&a=%2F";
const HOST: &str = "destination.example:8443";
const BODY: &[u8] = b"{ \"type\": \"Follow\" }\n";
const HASH: &str = "MI6e7e10Hf54XHkZFk9mRrMsy3H7waaEF1Z32yPQOn0=";

fn remote() -> RemoteActor {
    let id = "https://sender.example/users/alice".to_owned();
    RemoteActor {
        host: "sender.example".into(),
        username: "alice".into(),
        name: "Alice".into(),
        inbox: format!("{id}/inbox"),
        key_id: format!("{id}#main-key"),
        public_key: keys::pem(PAIR.public_key()).unwrap(),
        id,
    }
}

fn destination() -> Url {
    Url::parse(&format!("https://{HOST}{TARGET}")).unwrap()
}

fn request() -> HeaderMap {
    signed(
        &PAIR,
        &remote().key_id,
        &Method::POST,
        &destination(),
        BODY,
        NOW,
    )
    .unwrap()
}

#[test]
fn outbound_matches_the_wire_bytes_and_preserves_escaped_paths_and_repeated_query() {
    let headers = request();
    assert_eq!(headers["host"], HOST);
    assert_eq!(headers["date"], DATE);
    assert_eq!(headers["digest"], format!("SHA-256={HASH}"));
    assert_eq!(key_id(&headers).unwrap(), remote().key_id);
    let raw = headers["signature"].to_str().unwrap();
    let encoded = raw.strip_prefix(
        r#"keyId="https://sender.example/users/alice#main-key",algorithm="rsa-sha256",headers="(request-target) host date digest",signature=""#,
    ).unwrap().strip_suffix('"').unwrap();
    let base = format!(
        "(request-target): post {TARGET}\nhost: {HOST}\ndate: {DATE}\ndigest: SHA-256={HASH}"
    );
    UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, PAIR.public_key().as_ref())
        .verify(base.as_bytes(), &STANDARD.decode(encoded).unwrap())
        .unwrap();
}

#[test]
fn independent_sender_order_extra_fields_and_lowercase_digest_are_verified() {
    let mut peer = remote();
    peer.id.push_str(",q=1");
    peer.key_id = format!("{}#another-key", peer.id);
    let base = format!(
        "date: {DATE}\n(request-target): post {TARGET}\ncontent-type: application/activity+json\ndigest: sha-256={HASH}\nhost: {HOST}"
    );
    let mut signature = vec![0; PAIR.public_modulus_len()];
    PAIR.sign(
        &RSA_PKCS1_SHA256,
        &SystemRandom::new(),
        base.as_bytes(),
        &mut signature,
    )
    .unwrap();
    let value = format!(
        r#"Signature headers="date (request-target) content-type digest host", keyId="{}", signature="{}""#,
        peer.key_id,
        STANDARD.encode(signature),
    );
    let mut req = Request::post(TARGET)
        .header("Host", HOST)
        .header("Content-Type", "application/activity+json")
        .header("Date", DATE)
        .header("Digest", format!("sha-256={HASH}"))
        .header("Authorization", value)
        .body(BODY)
        .unwrap();
    assert_eq!(key_id(req.headers()).unwrap(), peer.key_id);
    verify(
        req.method(),
        req.uri(),
        req.headers(),
        req.body(),
        &peer,
        NOW,
    )
    .unwrap();
    req.headers_mut().insert(
        "content-type",
        HeaderValue::from_static("application/ld+json"),
    );
    assert!(
        verify(
            req.method(),
            req.uri(),
            req.headers(),
            req.body(),
            &peer,
            NOW
        )
        .is_err()
    );
}

#[test]
fn verified_requests_are_bound_to_actor_method_host_target_body_and_date() {
    let mut peer = remote();
    let headers = request();
    let uri = TARGET.parse::<Uri>().unwrap();
    for now in [NOW - 300, NOW, NOW + 300] {
        verify(&Method::POST, &uri, &headers, BODY, &peer, now).unwrap();
    }
    for now in [NOW - 301, NOW + 301, i64::MIN, i64::MAX] {
        assert!(verify(&Method::POST, &uri, &headers, BODY, &peer, now).is_err());
    }
    for target in [
        "/ap/users/zo%C3%AB/inbox",
        "/ap/users/zo%C3%AB/inbox?a=1&a=%2f",
        "/ap/users/zo%C3%AB/inbox?a=%2F&a=1",
        "/ap/users/bob/inbox?a=1&a=%2F",
        "https://wrong.example/ap/users/zo%C3%AB/inbox?a=1&a=%2F",
    ] {
        assert!(
            verify(
                &Method::POST,
                &target.parse().unwrap(),
                &headers,
                BODY,
                &peer,
                NOW
            )
            .is_err()
        );
    }
    assert!(verify(&Method::GET, &uri, &headers, &[], &peer, NOW).is_err());
    assert!(verify(&Method::POST, &uri, &headers, BODY.trim_ascii(), &peer, NOW).is_err());
    for (field, value) in [
        ("host", "destination.example"),
        ("date", "Sun, 06 Nov 1994 08:49:38 GMT"),
        ("digest", "SHA-256=wrong"),
        ("digest", "SHA-512=unsupported"),
    ] {
        let mut h = headers.clone();
        h.insert(field, HeaderValue::from_static(value));
        assert!(verify(&Method::POST, &uri, &h, BODY, &peer, NOW).is_err());
    }
    peer.key_id.push_str("-other");
    assert!(verify(&Method::POST, &uri, &headers, BODY, &peer, NOW).is_err());
    peer = remote();
    peer.id.push_str("-other");
    assert!(verify(&Method::POST, &uri, &headers, BODY, &peer, NOW).is_err());
    peer = remote();
    peer.public_key =
        keys::pem(RsaKeyPair::generate(KeySize::Rsa2048).unwrap().public_key()).unwrap();
    assert!(verify(&Method::POST, &uri, &headers, BODY, &peer, NOW).is_err());
}

#[test]
fn missing_or_ambiguous_headers_and_unsupported_algorithms_fail_closed() {
    let headers = request();
    let uri = TARGET.parse::<Uri>().unwrap();
    let refused = |h: &HeaderMap| verify(&Method::POST, &uri, h, BODY, &remote(), NOW).is_err();
    for field in ["host", "date", "digest", "signature"] {
        let mut h = headers.clone();
        h.append(field, headers[field].clone());
        assert!(refused(&h));
        h.remove(field);
        assert!(refused(&h));
    }
    let raw = headers["signature"].to_str().unwrap();
    for forged in [
        raw.replace("rsa-sha256", "rsa-sha1"),
        raw.replace("host date digest", "host date"),
        raw.replace("host date digest", "host date digest date"),
        raw.replace("host date digest", "date digest"),
        raw.replace("(request-target)", "(created)"),
        raw.replace("https://", "http://"),
        format!(r#"{raw},KeyId="{}""#, remote().key_id),
        format!(r#"{raw},algorithm="rsa-sha256""#),
        format!("{raw},"),
    ] {
        let mut h = headers.clone();
        h.insert("signature", forged.parse().unwrap());
        assert!(refused(&h));
    }
    let mut h = headers.clone();
    h.insert("authorization", format!("Signature {raw}").parse().unwrap());
    assert!(refused(&h));
}

#[test]
fn signed_get_can_use_http2_authority_but_cannot_carry_unsigned_bytes() {
    let peer = remote();
    let url = destination();
    let mut h = signed(&PAIR, &peer.key_id, &Method::GET, &url, &[], NOW).unwrap();
    assert!(!h.contains_key("digest"));
    h.remove("host");
    let uri = url.as_str().parse().unwrap();
    verify(&Method::GET, &uri, &h, &[], &peer, NOW).unwrap();
    assert!(verify(&Method::GET, &uri, &h, BODY, &peer, NOW).is_err());
    assert!(signed(&PAIR, &peer.key_id, &Method::GET, &url, BODY, NOW).is_err());
    for bad in [
        "http://destination.example/",
        "https://user@destination.example/",
        "https://destination.example/#f",
    ] {
        assert!(
            signed(
                &PAIR,
                &peer.key_id,
                &Method::GET,
                &bad.parse().unwrap(),
                &[],
                NOW
            )
            .is_err()
        );
    }
}

#[test]
fn actor_keys_are_single_rsa_public_documents_with_the_declared_encoding() {
    let pem = remote().public_key;
    assert!(pem.starts_with("-----BEGIN PUBLIC KEY-----\nMIIB"));
    validate_key(&pem.replace('\n', "\r\n")).unwrap();
    let pkcs1 = format!(
        "-----BEGIN RSA PUBLIC KEY-----\n{}\n-----END RSA PUBLIC KEY-----\n",
        STANDARD.encode(PAIR.public_key().as_ref())
    );
    validate_key(&pkcs1).unwrap();
    for bad in [
        format!("{pem}{pem}"),
        pem.replace("PUBLIC", "PRIVATE"),
        pem.replace("PUBLIC", "RSA PUBLIC"),
        pkcs1.replace("RSA PUBLIC", "PUBLIC"),
        "-----BEGIN PUBLIC KEY-----\nYWJj\n-----END PUBLIC KEY-----".to_owned(),
        "x".repeat(4097),
    ] {
        assert!(validate_key(&bad).is_err());
    }
}

#[test]
fn opted_out_accounts_can_sign_only_retractions_for_their_own_actor() {
    let base = "https://home.example";
    let local = actor(base, "alice");
    let mut undo = json!({
        "id":format!("{local}/activities/undo"), "actor":local, "type":"Undo",
        "object":{"id":format!("{local}/activities/follow"),"type":"Follow","actor":local,"object":remote().id}
    });
    let allowed = |v: &Value| withdrawal(&serde_json::to_vec(v).unwrap(), base, &local).is_ok();
    assert!(allowed(&undo));
    undo["object"]["actor"] = remote().id.into();
    assert!(!allowed(&undo));
    undo["object"] = format!("{local}/activities/follow").into();
    assert!(allowed(&undo));
    undo["type"] = "Create".into();
    assert!(!allowed(&undo));
    undo["type"] = "Delete".into();
    undo["object"] = json!({"type":"Tombstone","id":object(base,7)});
    assert!(allowed(&undo));
    undo["content"] = json!("must not be published");
    assert!(!allowed(&undo));
    undo.as_object_mut().unwrap().remove("content");
    undo["object"]["id"] = format!("{local}/activities/../inbox").into();
    assert!(!allowed(&undo));
    undo["object"]["id"] = remote().id.into();
    assert!(!allowed(&undo));
    undo["actor"] = remote().id.into();
    assert!(!allowed(&undo));
}

#[tokio::test]
async fn withdrawal_needs_an_existing_key_the_original_uid_and_an_allowed_destination() {
    use crate::{
        api::test_util::{done, temp_state},
        instance::Instance,
    };
    let (state, path) = temp_state("ap_sign_withdraw").await;
    let home = "https://home.example";
    let state = state.with_instance(Instance::ephemeral_at(home));
    let db = &state.db;
    db::NewUser::plain("alice").hash("x").add(db).await;
    for (key, value) in [
        ("activitypub", "1"),
        ("profile_posts", "1"),
        ("fed_allowlist", "0"),
    ] {
        sqlx::query("INSERT INTO settings(key,value) VALUES($1,$2) ON CONFLICT(key) DO UPDATE SET value=excluded.value")
            .bind(key).bind(value).execute(db).await.unwrap();
    }
    let uid = db::get_user(db, "alice").await.unwrap().unwrap().uid;
    let owner = actor(home, "alice");
    let body = serde_json::to_vec(&json!({
        "@context":"https://www.w3.org/ns/activitystreams", "actor":owner,
        "type":"Undo", "id":format!("{owner}/activities/undo"),
        "to":["https://peer.example/actor"], "object":format!("{owner}/activities/follow")
    }))
    .unwrap();
    let inbox = Url::parse("https://peer.example/inbox").unwrap();
    let post = Method::POST;
    let retract = |uid| withdraw(&state, "alice", uid, &post, &inbox, &body);
    assert!(retract(uid).await.is_err());
    assert!(keys::existing(db, "alice", uid).await.is_err());
    sqlx::query(
        "INSERT INTO social_preferences(username,uid,preferences,updated_at)
        VALUES('alice',$1,$2,0)",
    )
    .bind(uid)
    .bind(json!({"activitypub":true,"activitypub_receive":true}).to_string())
    .execute(db)
    .await
    .unwrap();
    let public = public_key(&state, "alice").await.unwrap();
    let get = sign(&state, "alice", &Method::GET, &inbox, &[])
        .await
        .unwrap();
    assert_eq!(key_id(&get).unwrap(), format!("{owner}#main-key"));
    sqlx::query("DELETE FROM social_preferences WHERE uid=$1")
        .bind(uid)
        .execute(db)
        .await
        .unwrap();
    assert!(
        sign(&state, "alice", &Method::GET, &inbox, &[])
            .await
            .is_err()
    );
    assert!(retract(uid + 1).await.is_err());
    let h = retract(uid).await.unwrap();
    let peer = RemoteActor {
        host: "home.example".into(),
        key_id: format!("{owner}#main-key"),
        inbox: format!("{owner}/inbox"),
        id: owner,
        public_key: public,
        username: "alice".into(),
        name: "Alice".into(),
    };
    verify(
        &Method::POST,
        &"/inbox".parse().unwrap(),
        &h,
        &body,
        &peer,
        state.clock.unix(),
    )
    .unwrap();
    sqlx::query("UPDATE settings SET value='1' WHERE key='fed_allowlist'")
        .execute(db)
        .await
        .unwrap();
    assert!(retract(uid).await.is_err());
    done(state, path).await;
}

#[tokio::test]
async fn one_sealed_key_per_active_account_survives_rotation_and_rejects_substitution() {
    use crate::{
        api::{
            seal::rotate,
            test_util::{done, temp_state},
        },
        crypt::{Purpose, header},
    };
    let (state, path) = temp_state("activitypub_actor_key").await;
    let db = &state.db;
    db::NewUser::plain("alice").add(db).await;
    db::NewUser::plain("bob").add(db).await;
    let uid = db::get_user(db, "alice").await.unwrap().unwrap().uid;
    let bob = db::get_user(db, "bob").await.unwrap().unwrap().uid;
    assert!(keys::existing(db, "alice", uid).await.is_err());
    let (first, second) = tokio::join!(
        keys::obtain(db, "alice", uid),
        keys::obtain(db, "alice", uid)
    );
    let pem = first.unwrap();
    assert_eq!(second.unwrap(), pem);
    let record = || {
        sqlx::query_scalar::<_, Vec<u8>>("SELECT secret FROM ap_keys WHERE username='alice'")
            .fetch_one(db)
    };
    let old = header(&record().await.unwrap()).unwrap().key_id;
    let before = rotate::names(db, old, Purpose::Secrets).await.unwrap();
    let other = keys::obtain(db, "bob", bob).await.unwrap();
    assert_ne!(pem, other);
    assert_eq!(
        rotate::names(db, old, Purpose::Secrets).await.unwrap(),
        before + 1
    );
    assert!(keys::existing(db, "alice", bob).await.is_err());
    rotate::begin(&state, &[Purpose::Secrets]).await.unwrap();
    assert!(rotate::run(&state).await.unwrap());
    let sealed = record().await.unwrap();
    assert_ne!(old, header(&sealed).unwrap().key_id);
    let pair = keys::existing(db, "alice", uid).await.unwrap();
    assert_eq!(keys::pem(pair.public_key()).unwrap(), pem);

    // Even copying the matching public PEM cannot transplant a private key.
    sqlx::query("UPDATE ap_keys SET public_key=$1,secret=$2 WHERE username='bob'")
        .bind(&pem)
        .bind(sealed)
        .execute(db)
        .await
        .unwrap();
    assert!(keys::existing(db, "bob", bob).await.is_err());
    sqlx::query("UPDATE users SET suspended_at=1 WHERE username='alice'")
        .execute(db)
        .await
        .unwrap();
    assert!(keys::existing(db, "alice", uid).await.is_err());
    assert!(keys::obtain(db, "alice", uid).await.is_err());
    done(state, path).await;
}
