use super::*;
use crate::api::reauth::Session;
use crate::api::test_util::{each_db, each_db_one_connection, mem_user};
use crate::clock::Clock;
use crate::crypt::secrets::{self, OnUse};
use crate::infrastructure::domains::Domains;
use crate::instance::{Instance, InstanceConfig};
use axum::http::StatusCode;
use rchat_fed::call::{Origin, Ports};
use rchat_netcard::{Book, raw_cid};

const SITE: &str = "https://chat.example";

fn settings() -> Config {
    Config::parse(true, 7, false, None)
        .unwrap()
        .with_client_cid(Some(&raw_cid(b"web client")))
        .unwrap()
}

#[tokio::test]
async fn a_missed_domain_change_and_a_cold_restart_use_the_persisted_routes() {
    for (mut state, temp) in each_db_one_connection("card_routes").await {
        let config = InstanceConfig {
            public_url: Some(SITE.into()),
            ..Default::default()
        };
        state.instance = Instance::load(&state.db, &config).await.unwrap();
        state.domains = Domains::load(&state, Some("one.example,two.example:8443"))
            .await
            .unwrap();
        state.cards = settings();
        let live = publish::get(&state, false, None).await.unwrap();
        let anchor = publish::get(&state, true, None).await.unwrap();
        let routes = |card: &publish::Published| {
            verify::local(SITE, &card.bytes, card.info.issued)
                .unwrap()
                .0
                .routes
                .into_iter()
                .map(|r| r.address)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            routes(&live),
            [SITE, "https://one.example", "https://two.example:8443"]
        );
        assert_eq!(routes(&anchor), [SITE]);

        // Simulate a write made by another copy with no bus notification.
        sqlx::query("UPDATE site_domains SET listed=0 WHERE host='one.example'")
            .execute(&state.db)
            .await
            .unwrap();
        sqlx::query("UPDATE site_domains SET state='disabled' WHERE host='two.example'")
            .execute(&state.db)
            .await
            .unwrap();
        let changed = publish::get(&state, false, None).await.unwrap();
        assert_eq!(changed.info.seq, live.info.seq + 1);
        assert_eq!(routes(&changed), [SITE]);
        assert_eq!(
            publish::get(&state, true, None).await.unwrap().bytes,
            anchor.bytes
        );

        let mut fresh = crate::infrastructure::tests::reopen_keyed(state, &temp, &config).await;
        fresh.cards = settings();
        assert_eq!(
            publish::get(&fresh, false, None).await.unwrap().bytes,
            changed.bytes
        );
        assert_eq!(
            publish::get(&fresh, true, None).await.unwrap().bytes,
            anchor.bytes
        );
        temp.done(fresh).await;
    }
}

#[tokio::test]
async fn passive_discovery_and_status_never_make_a_key_or_a_card() {
    for (mut state, temp) in each_db("card_off").await {
        state.instance = Instance::ephemeral_at(SITE);
        state.cards = Config::default();
        assert!(discovery(&state).is_none());
        let error = address_card(State(state.clone()), Ok(Query(CardQuery::default())))
            .await
            .unwrap_err();
        assert_eq!(error.status(), StatusCode::NOT_FOUND);
        state.cards = settings();
        assert_eq!(
            discovery(&state).as_deref(),
            Some("https://chat.example/.well-known/rchat-card")
        );
        assert!(status(&state).await.unwrap().is_none());
        let user = mem_user("member", false);
        let refused = renew(
            State(state.clone()),
            AuthedSession(Session {
                user,
                token: String::new(),
                created_at: 0,
            }),
            Ok(Query(CardQuery::default())),
        )
        .await
        .unwrap_err();
        assert_eq!(refused.status(), StatusCode::NOT_FOUND);
        assert!(
            secrets::made(&state.db, OnUse::WakuKem)
                .await
                .unwrap()
                .is_none()
        );
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM net_cards")
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert_eq!(count, 0);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn copies_publish_one_signature_and_renew_independent_sequences() {
    for (mut state, temp) in each_db("card_publish").await {
        state.instance = Instance::ephemeral_at(SITE);
        state.cards = settings();
        state.clock = Clock::fixed(100_000);
        let mut other = state.clone();
        other.cards = settings();
        let (a, b) = tokio::join!(
            publish::get(&state, false, None),
            publish::get(&other, false, None)
        );
        let live = a.unwrap();
        assert_eq!(live.bytes, b.unwrap().bytes);
        let anchor = publish::get(&state, true, None).await.unwrap();
        assert_eq!((live.info.seq, anchor.info.seq), (1, 1));
        assert_eq!(anchor.info.cid, raw_cid(&anchor.bytes));
        let now = state.clock.unix();
        let origin = Origin::accept(SITE, &Ports::Any).unwrap();
        let first = Book::from_primary(&origin, &live.bytes, now).unwrap();
        assert_eq!(first.current(now).unwrap().instance_id(), state.instance.id);
        assert_eq!(
            first.current(now).unwrap().signer(),
            state.instance.keys.active().kid
        );
        // The client's real off-line card reader sees exactly the same signed
        // identity, and accepts neither a live card nor an unrelated pin.
        let read = |pin: &str, data: &[u8]| {
            rchat_network_wasm::address_card::address_anchor(pin, data, now as f64)
        };
        let summary: serde_json::Value = serde_json::from_str(
            &read(&anchor.info.cid, &anchor.bytes).expect("client accepted the published anchor"),
        )
        .unwrap();
        assert_eq!(summary["primary"], SITE);
        assert_eq!(summary["instance"], state.instance.id.as_str());
        assert_eq!(summary["signer"], anchor.info.kid.as_str());
        assert!(read(&live.info.cid, &live.bytes).is_none());
        assert!(read(&live.info.cid, &anchor.bytes).is_none());
        let mut book = Book::from_anchor_cid(&anchor.info.cid, &anchor.bytes, now).unwrap();
        assert!(book.update(&live.bytes, now).unwrap());
        let response = address_card(
            State(state.clone()),
            Ok(Query(CardQuery { anchor: Some(1) })),
        )
        .await
        .unwrap();
        assert_eq!(response.headers()[header::CONTENT_TYPE], MEDIA_TYPE);
        assert_eq!(
            axum::body::to_bytes(response.into_body(), rchat_netcard::CARD_MAX)
                .await
                .unwrap(),
            anchor.bytes
        );
        state.clock.advance(7 * 86400);
        assert_eq!(
            status(&state).await.unwrap().unwrap().seq,
            1,
            "status is passive even when due"
        );
        let next = publish::get(&other, false, None).await.unwrap();
        assert_eq!(next.info.seq, 2);
        assert!(book.update(&next.bytes, state.clock.unix()).unwrap());
        assert_eq!(
            publish::get(&state, false, None).await.unwrap().bytes,
            next.bytes
        );
        assert_eq!(
            publish::get(&other, true, None).await.unwrap().bytes,
            anchor.bytes
        );
        sqlx::query("UPDATE net_cards SET bytes = $1 WHERE anchor=0")
            .bind(vec![0u8; 5])
            .execute(&state.db)
            .await
            .unwrap();
        assert!(status(&state).await.unwrap().is_none());
        let repaired = publish::get(&state, false, None).await.unwrap();
        assert_eq!(repaired.info.seq, 3);
        assert!(book.update(&repaired.bytes, state.clock.unix()).unwrap());
        drop(other);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn a_first_anchor_accepts_a_promoted_key_via_the_signed_transition() {
    use crate::identity::Keyring;
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use std::sync::Arc;

    for (mut state, temp) in each_db("card_rotate").await {
        state.instance = Instance::ephemeral_at(SITE);
        state.cards = settings();
        let old = URL_SAFE_NO_PAD.encode([4; 32]);
        let new = URL_SAFE_NO_PAD.encode([6; 32]);
        Arc::get_mut(&mut state.instance).unwrap().keys = Keyring::parse(&old).unwrap();
        let anchor = publish::get(&state, true, None).await.unwrap();
        let mut book =
            Book::from_anchor_cid(&anchor.info.cid, &anchor.bytes, state.clock.unix()).unwrap();
        let first_live = publish::get(&state, false, None).await.unwrap();
        Arc::get_mut(&mut state.instance).unwrap().keys =
            Keyring::parse(&format!("{new},{old}")).unwrap();
        let promoted = publish::get(&state, false, None).await.unwrap();
        assert_eq!(promoted.info.seq, first_live.info.seq + 1);
        assert_ne!(first_live.info.kid, promoted.info.kid);
        assert!(book.update(&promoted.bytes, state.clock.unix()).unwrap());
        assert_eq!(
            book.current(state.clock.unix()).unwrap().signer(),
            promoted.info.kid
        );
        temp.done(state).await;
    }
}

#[tokio::test]
async fn explicit_renewal_rechecks_the_admin_session_and_audits_the_committed_card() {
    use crate::db;
    for (mut state, temp) in each_db("card_admin").await {
        state.instance = Instance::ephemeral_at(SITE);
        state.cards = settings();
        db::NewUser::plain("owner").admin(true).add(&state.db).await;
        let session = Session {
            user: db::get_user(&state.db, "owner").await.unwrap().unwrap(),
            token: "card-session".into(),
            created_at: state.clock.unix(),
        };
        sqlx::query("INSERT INTO tokens(token,username,created_at) VALUES($1,'owner',$2)")
            .bind(db::secret_key(&session.token))
            .bind(session.created_at)
            .execute(&state.db)
            .await
            .unwrap();
        let request = || {
            renew(
                State(state.clone()),
                AuthedSession(session.clone()),
                Ok(Query(CardQuery::default())),
            )
        };
        let initial = publish::get(&state, false, None).await.unwrap();
        let Json(renewed) = request().await.unwrap();
        assert_eq!(renewed.seq, initial.info.seq + 1);
        assert_ne!(renewed.cid, initial.info.cid);
        sqlx::query("DELETE FROM tokens WHERE username='owner'")
            .execute(&state.db)
            .await
            .unwrap();
        assert_eq!(request().await.unwrap_err().status(), StatusCode::NOT_FOUND);
        assert_eq!(status(&state).await.unwrap().unwrap().cid, renewed.cid);
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM instance_audit WHERE actor='owner' AND action='net.card.renew'",
        )
        .fetch_one(&state.db)
        .await
        .unwrap();
        assert_eq!(count, 1);
        temp.done(state).await;
    }
}
