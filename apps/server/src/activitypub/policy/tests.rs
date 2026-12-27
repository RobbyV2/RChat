use super::*;
use crate::{
    api::test_util::{done, temp_state},
    db::NewUser,
    instance::Instance,
};
use rchat_fed::health::{BlockDir, Blocked, KeyRec, Pause, PauseWhy, Support, fresh};

#[test]
fn host_keys_must_be_unambiguous_public_authorities() {
    for host in [
        "peer.example",
        "host.peer.example:8443",
        "xn--bcher-kva.example",
    ] {
        let url = authority(host).unwrap();
        assert_eq!(
            url.origin().ascii_serialization(),
            format!("https://{host}")
        );
    }
    for host in [
        "",
        "localhost",
        "peer",
        "peer.localhost",
        "peer.local",
        "peer.internal",
        "home.arpa",
        "peer.home.arpa",
        "hidden.onion",
        "127.0.0.1",
        "[::1]",
        "0x7f.1",
        "peer.example.",
        "PEER.example",
        "peer.example:443",
        "peer.example:08443",
        "peer.example:0",
        "peer.example:65536",
        "peer.example?x",
        "peer.example#x",
        "peer.example/",
        "https://peer.example",
        "name@peer.example",
        "peer%2eexample",
    ] {
        assert!(authority(host).is_none(), "{host}");
    }
}

// Simulate a change by another process before the settings notification.
async fn control(state: &AppState, key: &str, value: &str) {
    sqlx::query("INSERT INTO settings(key,value) VALUES($1,$2) ON CONFLICT(key) DO UPDATE SET value=excluded.value")
        .bind(key)
        .bind(value)
        .execute(&state.db)
        .await
        .unwrap();
}

async fn consent(state: &AppState, preferences: Value) {
    sqlx::query(
        "INSERT INTO social_preferences(username,uid,preferences,updated_at)
         SELECT username,uid,$1,0 FROM users WHERE username='alice'
         ON CONFLICT(username) DO UPDATE SET preferences=excluded.preferences",
    )
    .bind(preferences.to_string())
    .execute(&state.db)
    .await
    .unwrap();
}

#[tokio::test]
async fn publishing_requires_current_anonymous_visibility_and_author_consent() {
    let (state, path) = temp_state("ap-author-policy").await;
    let state = state.with_instance(Instance::ephemeral_at("https://home.example"));
    for (key, value) in [
        ("profile_visibility", "everyone"),
        ("profile_choices", "any"),
        ("guests_enabled", "1"),
        ("profile_posts", "1"),
        ("guest_posts", "1"),
        ("public_posts", "1"),
        ("fed", "0"),
        ("activitypub", "1"),
    ] {
        control(&state, key, value).await;
    }
    NewUser::plain("alice").hash("x").add(&state.db).await;
    assert!(enabled(&state).await.unwrap());
    assert!(!actor_allowed(&state, "alice").await.unwrap());
    consent(
        &state,
        json!({"activitypub": true, "activitypub_receive": true}),
    )
    .await;
    assert!(!actor_allowed(&state, "alice").await.unwrap());

    let publish = json!({"activitypub": true, "activitypub_publish": true});
    consent(&state, publish.clone()).await;
    assert!(actor_allowed(&state, "alice").await.unwrap());
    for key in [
        "activitypub",
        "profile_posts",
        "public_posts",
        "guest_posts",
        "guests_enabled",
    ] {
        control(&state, key, "0").await;
        assert!(!actor_allowed(&state, "alice").await.unwrap(), "{key}");
        control(&state, key, "1").await;
    }
    control(&state, "profile_visibility", "shared").await;
    assert!(!actor_allowed(&state, "alice").await.unwrap());
    control(&state, "profile_visibility", "everyone").await;
    assert!(actor_allowed(&state, "alice").await.unwrap());

    // The replica still reports a public profile after the writer hides it.
    let (replica, replica_path) = temp_state("ap-stale-profile").await;
    NewUser::plain("alice").hash("x").add(&replica.db).await;
    sqlx::query("INSERT INTO privacy(username,profile) VALUES('alice','friends')")
        .execute(&state.db)
        .await
        .unwrap();
    let lagged = state.clone().with_reader(replica.db.clone());
    assert!(!actor_allowed(&lagged, "alice").await.unwrap());
    drop(lagged);
    done(replica, replica_path).await;
    sqlx::query("DELETE FROM privacy WHERE username='alice'")
        .execute(&state.db)
        .await
        .unwrap();
    assert!(actor_allowed(&state, "alice").await.unwrap());
    for key in [
        "activitypub",
        "activitypub_publish",
        "guest_posts",
        "public_posts",
    ] {
        let mut revoked = publish.clone();
        revoked[key] = json!(false);
        consent(&state, revoked).await;
        assert!(!actor_allowed(&state, "alice").await.unwrap(), "{key}");
    }
    consent(&state, publish).await;
    sqlx::query(
        "INSERT INTO user_policy(uid,key,value,set_at)
         SELECT uid,'activitypub','false',1 FROM users WHERE username='alice'",
    )
    .execute(&state.db)
    .await
    .unwrap();
    assert!(!actor_allowed(&state, "alice").await.unwrap());
    sqlx::query("DELETE FROM user_policy WHERE key='activitypub' AND uid=(SELECT uid FROM users WHERE username='alice')")
        .execute(&state.db)
        .await
        .unwrap();
    assert!(actor_allowed(&state, "alice").await.unwrap());
    sqlx::query("UPDATE users SET suspended_at=1 WHERE username='alice'")
        .execute(&state.db)
        .await
        .unwrap();
    assert!(!actor_allowed(&state, "alice").await.unwrap());
    done(state, path).await;
}

async fn peer(state: &AppState, host: &Host, allowed: bool) {
    let record =
        json!({"health":host, "allowed":allowed, "negotiated":false, "public":{}, "calls":[]});
    sqlx::query(
        "INSERT INTO fed_hosts(host,record,updated_at) VALUES ($1,$2,0)
         ON CONFLICT(host) DO UPDATE SET record=excluded.record",
    )
    .bind(&host.host)
    .bind(record.to_string())
    .execute(&state.db)
    .await
    .unwrap();
}

#[tokio::test]
async fn enabled_site_requires_a_public_origin_and_current_host_permissions() {
    let (state, path) = temp_state("ap-host-policy").await;
    control(&state, "activitypub", "1").await;
    assert!(!enabled(&state).await.unwrap());
    for url in [
        "http://home.example",
        "https://home.example/path",
        "https://home.example/?path",
        "https://home.example/#fragment",
        "https://user@home.example",
        "https://127.0.0.1",
        "https://private.internal",
    ] {
        let invalid = state.clone().with_instance(Instance::ephemeral_at(url));
        assert!(!enabled(&invalid).await.unwrap(), "{url}");
    }
    let state = state.with_instance(Instance::ephemeral_at("https://home.example"));
    control(&state, "fed", "0").await;
    control(&state, "fed_allowlist", "0").await;
    assert!(!host_allowed(&state, "home.example", true).await.unwrap());
    let host = "peer.example";
    assert!(host_allowed(&state, host, true).await.unwrap());
    assert!(host_allowed(&state, host, false).await.unwrap());
    let _ = Settings::load(&state.db).await;
    control(&state, "fed_allowlist", "1").await;
    assert!(!host_allowed(&state, host, true).await.unwrap());

    let mut row = fresh(host, None);
    row.support = Support::NotRchat;
    peer(&state, &row, false).await;
    assert!(!host_allowed(&state, host, false).await.unwrap());
    peer(&state, &row, true).await;
    assert!(host_allowed(&state, host, true).await.unwrap());
    assert!(
        !host_allowed(&state, "peer.example:8443", true)
            .await
            .unwrap()
    );

    row.blocked = Some(Blocked {
        since: 1,
        dir: BlockDir::In,
    });
    peer(&state, &row, true).await;
    assert!(!host_allowed(&state, host, true).await.unwrap());
    assert!(host_allowed(&state, host, false).await.unwrap());
    row.blocked = Some(Blocked {
        since: 1,
        dir: BlockDir::Both,
    });
    peer(&state, &row, true).await;
    assert!(!host_allowed(&state, host, false).await.unwrap());
    row.blocked = None;
    let now = state.clock.unix();
    row.pauses.push((
        (Service::Core, Dir::Out),
        Pause {
            since: now,
            until: now + 100,
            why: PauseWhy::Abuse,
        },
    ));
    peer(&state, &row, true).await;
    assert!(!host_allowed(&state, host, false).await.unwrap());
    assert!(host_allowed(&state, host, true).await.unwrap());
    assert!(permits(&row, Dir::Out, now + 100));
    control(&state, "activitypub", "0").await;
    assert!(!host_allowed(&state, host, true).await.unwrap());
    done(state, path).await;
}

#[tokio::test]
async fn only_proven_live_siblings_share_blocks_and_malformed_records_fail_closed() {
    let (state, path) = temp_state("ap-host-siblings").await;
    let state = state.with_instance(Instance::ephemeral_at("https://home.example"));
    control(&state, "activitypub", "1").await;
    let mut a = fresh("a.example", None);
    let mut b = fresh("b.example", None);
    b.blocked = Some(Blocked {
        since: 1,
        dir: BlockDir::Both,
    });
    for row in [&mut a, &mut b] {
        row.keys.insert(
            "shared".into(),
            KeyRec {
                first: 1,
                call: true,
                retired: false,
                proven: true,
                seal_only: false,
                omitted_since: None,
            },
        );
        peer(&state, row, true).await;
        sqlx::query("INSERT INTO fed_call_proofs(host,kid) VALUES($1,'shared')")
            .bind(&row.host)
            .execute(&state.db)
            .await
            .unwrap();
    }
    assert!(!host_allowed(&state, &a.host, true).await.unwrap());
    b.keys.get_mut("shared").unwrap().proven = false;
    peer(&state, &b, true).await;
    assert!(host_allowed(&state, &a.host, true).await.unwrap());
    b.keys.get_mut("shared").unwrap().proven = true;
    b.keys.get_mut("shared").unwrap().retired = true;
    peer(&state, &b, true).await;
    assert!(host_allowed(&state, &a.host, true).await.unwrap());
    sqlx::query("UPDATE fed_hosts SET record=(SELECT record FROM fed_hosts WHERE host='b.example') WHERE host='a.example'")
        .execute(&state.db).await.unwrap();
    assert!(host_allowed(&state, &a.host, true).await.is_err());
    done(state, path).await;
}
