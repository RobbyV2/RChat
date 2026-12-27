use super::*;
use documents::{Handle, endpoint, parse_actor};
use std::sync::LazyLock;

const ID: &str = "https://remote.example:8443/users/alice";

fn profile() -> Value {
    use aws_lc_rs::{
        encoding::{AsDer, PublicKeyX509Der},
        rsa::{KeyPair, KeySize},
        signature::KeyPair as _,
    };
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    static PUBLIC_KEY: LazyLock<String> = LazyLock::new(|| {
        let pair = KeyPair::generate(KeySize::Rsa2048).unwrap();
        let der: PublicKeyX509Der = pair.public_key().as_der().unwrap();
        format!(
            "-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----\n",
            STANDARD.encode(der.as_ref())
        )
    });
    json!({
        "id":ID, "type":"Person", "name":"Alice\u{202e}", "preferredUsername":"alice",
        "inbox":format!("{ID}/inbox"),
        "publicKey":{"id":format!("{ID}#main-key"),"owner":ID,"publicKeyPem":&*PUBLIC_KEY},
        "icon":{"url":"https://other.example/img"}
    })
}

#[test]
fn webfinger_binds_the_requested_handle_and_authority() {
    let who = Handle::parse("@alice@REMOTE.example:8443").unwrap();
    let url = who.webfinger().unwrap();
    assert_eq!(
        url.as_str(),
        "https://remote.example:8443/.well-known/webfinger?resource=acct%3Aalice%40remote.example%3A8443"
    );
    let mut resource = json!({
        "subject":"acct:alice@remote.example:8443",
        "links":[{"rel":"self","type":"application/activity+json","href":ID}]
    });
    let lookup = |doc: &Value| who.actor_url(&serde_json::to_vec(doc).unwrap());
    assert_eq!(lookup(&resource).unwrap().as_str(), ID);
    resource["links"][0]["type"] =
        json!(r#"application/ld+json; profile="https://www.w3.org/ns/activitystreams""#);
    assert_eq!(lookup(&resource).unwrap().as_str(), ID);
    resource["links"]
        .as_array_mut()
        .unwrap()
        .push(json!({"rel":"self","type":"application/activity+json","href":format!("{ID}2")}));
    assert!(lookup(&resource).is_err());
    resource["links"].as_array_mut().unwrap().pop();
    resource["links"][0]["href"] = json!("https://remote.example/users/alice");
    assert!(lookup(&resource).is_err());
    resource["links"][0]["href"] = json!(ID);
    resource["subject"] = json!("acct:alice@elsewhere.example");
    assert!(lookup(&resource).is_err());
}

#[test]
fn malformed_or_ambiguous_addresses_are_rejected_without_dialing() {
    for bad in [
        "alice",
        "alice@localhost",
        "alice@127.0.0.1",
        "alice@remote.example/@x",
        "alice@remote.example:0",
        "alice@a@remote.example",
        "alice@remote.example?x",
        "bob\u{202e}@remote.example",
        "https://remote.example/users/alice",
    ] {
        assert!(Handle::parse(bad).is_err(), "{bad}");
    }
    for bad in [
        "http://remote.example/alice",
        "https://remote.example./alice",
        "https://a@remote.example/alice",
        "https://remote.example/alice#key",
        "https://remote.example/alice%0a",
        "https://127.0.0.1/alice",
        "https://[::1]/alice",
        "https://remote.example/a/../alice",
        "https://remote.example:443/alice",
        "https://remote.example\\@local.example/alice",
    ] {
        assert!(endpoint(bad).is_err(), "{bad}");
    }
}

#[test]
fn actor_key_and_destination_belong_to_the_exact_requested_actor() {
    let url = endpoint(ID).unwrap();
    let parse = |doc: &Value| parse_actor(&url, &serde_json::to_vec(doc).unwrap());
    let person = profile();
    let peer = parse(&person).unwrap();
    assert_eq!(peer.host, "remote.example:8443");
    assert_eq!(peer.name, "Alice");
    for (path, replacement) in [
        ("/id", json!(format!("{ID}2"))),
        ("/publicKey/owner", json!(format!("{ID}2"))),
        ("/publicKey/id", json!(format!("{ID}2#main-key"))),
        ("/publicKey/publicKeyPem", json!("invalid")),
        ("/inbox", json!("https://remote.example/inbox")),
        ("/inbox", json!("https://other.example:8443/inbox")),
        ("/preferredUsername", json!("alice@elsewhere.example")),
        ("/type", json!("Note")),
    ] {
        let mut doc = person.clone();
        *doc.pointer_mut(path).unwrap() = replacement;
        assert!(parse(&doc).is_err(), "{path}");
    }
    let mut multiple = person.clone();
    multiple["publicKey"] = json!([person["publicKey"], person["publicKey"]]);
    assert!(parse(&multiple).is_err());
}

#[test]
fn withdrawals_cannot_sign_new_content_or_a_different_actor() {
    for kind in [
        "Undo", "Delete", "Create", "Follow", "Update", "Like", "Announce", "Accept",
    ] {
        let bytes = serde_json::to_vec(&json!({
            "type":kind, "actor":ID, "id":format!("{ID}/activities/1"), "object":format!("{ID}/1")
        }))
        .unwrap();
        let revoke = matches!(kind, "Undo" | "Delete");
        assert!(documents::outgoing(&bytes, ID, revoke).is_ok());
        assert!(documents::outgoing(&bytes, ID, !revoke).is_err());
        assert!(documents::outgoing(&bytes, "https://other.example/actor", revoke).is_err());
    }
}

#[tokio::test]
async fn cache_is_time_and_policy_bound_and_never_moves_a_handle_to_another_id() {
    use crate::api::test_util::{done, temp_state};
    let (mut state, path) = temp_state("ap-actor-cache").await;
    state.clock = crate::clock::Clock::fixed(1_800_000_000);
    let mut peer = parse_actor(
        &endpoint(ID).unwrap(),
        &serde_json::to_vec(&profile()).unwrap(),
    )
    .unwrap();
    cache::store(&state, &peer).await.unwrap();
    let saved = cache::fresh(&state, ID).await.unwrap().unwrap();
    assert_eq!(saved.key_id, peer.key_id);
    // An existing cache entry cannot override a disabled instance. This
    // test state has no public origin and may never initiate an HTTP call.
    assert!(actor_by_id(&state, ID, false).await.is_err());
    assert!(actor_by_id_as(&state, ID, true, "nobody", 1).await.is_err());
    peer.id.push('2');
    peer.key_id = format!("{}#main-key", peer.id);
    assert!(cache::store(&state, &peer).await.is_err());
    assert!(cache::fresh(&state, &peer.id).await.unwrap().is_none());
    state.clock.advance(-1);
    assert!(cache::fresh(&state, ID).await.unwrap().is_none());
    state
        .clock
        .advance(i64::from(state.limits.fed_profile_ttl_secs));
    assert!(cache::fresh(&state, ID).await.unwrap().is_some());
    state.clock.advance(1);
    assert!(cache::fresh(&state, ID).await.unwrap().is_none());
    done(state, path).await;
}

#[tokio::test]
async fn signing_requires_the_original_account_and_current_consent() {
    use crate::api::test_util::{done, temp_state};
    let (state, path) = temp_state("ap-signer-uid").await;
    let state = state.with_instance(crate::instance::Instance::ephemeral_at(
        "https://home.example",
    ));
    for (key, value) in [
        ("profile_visibility", "everyone"),
        ("profile_choices", "any"),
        ("guests_enabled", "1"),
        ("profile_posts", "1"),
        ("guest_posts", "1"),
        ("public_posts", "1"),
        ("activitypub", "1"),
    ] {
        sqlx::query(
            "INSERT INTO settings(key,value) VALUES($1,$2)
                     ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        )
        .bind(key)
        .bind(value)
        .execute(&state.db)
        .await
        .unwrap();
    }
    db::NewUser::plain("alice").hash("x").add(&state.db).await;
    sqlx::query(
        "INSERT INTO social_preferences(username,uid,preferences,updated_at)
                 SELECT username,uid,$1,0 FROM users WHERE username='alice'
                 ON CONFLICT(username) DO UPDATE SET preferences=excluded.preferences",
    )
    .bind(
        json!({"activitypub":true,"activitypub_receive":true,"activitypub_publish":true})
            .to_string(),
    )
    .execute(&state.db)
    .await
    .unwrap();
    let uid = account(&state, "alice").await.unwrap();
    let other = if uid == 1 { 2 } else { 1 };
    for purpose in [Purpose::Discover, Purpose::Publish, Purpose::Withdraw] {
        assert!(Signer::current(&state, "alice", uid, purpose).await.is_ok());
        assert!(
            Signer::current(&state, "alice", other, purpose)
                .await
                .is_err()
        );
    }
    let previously_allowed = Signer::current(&state, "alice", uid, Purpose::Discover)
        .await
        .unwrap();
    sqlx::query("DELETE FROM social_preferences WHERE username='alice'")
        .execute(&state.db)
        .await
        .unwrap();
    assert!(previously_allowed.check(&state).await.is_err());
    assert!(
        Signer::current(&state, "alice", uid, Purpose::Withdraw)
            .await
            .is_ok()
    );
    done(state, path).await;
}

#[tokio::test]
async fn pruning_preserves_live_follows_and_delivery_foreign_keys() {
    use crate::api::test_util::{done, temp_state};
    let (state, path) = temp_state("ap-actor-prune").await;
    db::NewUser::plain("owner").hash("x").add(&state.db).await;
    let peer = parse_actor(
        &endpoint(ID).unwrap(),
        &serde_json::to_vec(&profile()).unwrap(),
    )
    .unwrap();
    cache::store(&state, &peer).await.unwrap();
    let mut tx = db::begin_write(&state.db).await.unwrap();
    let now = state.clock.unix() + 600;
    sqlx::query(
        "INSERT INTO ap_follows(local_uid,remote,direction,state,activity,created_at)
        VALUES(1,$1,'out','accepted','https://home.example/follow',1)",
    )
    .bind(ID)
    .execute(&mut *tx)
    .await
    .unwrap();
    assert!(cache::make_room(&mut tx, &peer.host, now).await.is_err());
    sqlx::query("DELETE FROM ap_follows WHERE remote=$1")
        .bind(ID)
        .execute(&mut *tx)
        .await
        .unwrap();
    sqlx::query("INSERT INTO ap_deliveries(local_uid,username,remote,host,activity,kind,payload,next_at,expires_at)
        SELECT uid,username,$1,$2,'https://home.example/send','Follow',$3,0,$4 FROM users WHERE username='owner'")
        .bind(ID).bind(&peer.host).bind(b"{}".to_vec()).bind(now+30).execute(&mut *tx).await.unwrap();
    assert!(cache::make_room(&mut tx, "", now).await.is_err());
    assert_eq!(
        sqlx::query("DELETE FROM ap_deliveries WHERE remote=$1")
            .bind(ID)
            .execute(&mut *tx)
            .await
            .unwrap()
            .rows_affected(),
        1
    );
    cache::make_room(&mut tx, &peer.host, now).await.unwrap();
    tx.commit().await.unwrap();
    assert!(!cache::known_host(&state, &peer.host).await.unwrap());
    done(state, path).await;
}

#[tokio::test]
async fn an_occupied_host_does_not_consume_another_hosts_slots() {
    use crate::api::test_util::{done, temp_state};
    let (mut state, path) = temp_state("ap-host-slots").await;
    let limits = std::sync::Arc::make_mut(&mut state.limits);
    limits.fed_out_conns = 2;
    limits.fed_out_conns_per_host = 1;
    let first = endpoint(ID).unwrap();
    let second = endpoint("https://elsewhere.example/actor").unwrap();
    let occupied = budget::enter(&state, &first, budget::Kind::Delivery)
        .await
        .unwrap();
    assert!(
        budget::enter(&state, &first, budget::Kind::Actor)
            .await
            .is_err()
    );
    let _other = budget::enter(&state, &second, budget::Kind::Actor)
        .await
        .unwrap();
    drop(occupied);
    assert!(
        budget::enter(&state, &first, budget::Kind::WebFinger)
            .await
            .is_ok()
    );
    done(state, path).await;
}
