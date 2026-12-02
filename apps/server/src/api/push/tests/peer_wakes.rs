use super::*;
use ed25519_dalek::{Signer as _, SigningKey};

fn identity(key: &SigningKey) -> String {
    B64.encode(key.verifying_key().to_bytes())
}

fn sign(key: &SigningKey, tag: &str, body: &Value) -> String {
    let value = crate::p2p_chain::canonical(body).expect("canonical wake");
    B64.encode(key.sign(format!("{tag}\0{value}").as_bytes()).to_bytes())
}

fn accept(keys: &SigningKey, site: &str, device: &str, now: i64, senders: Vec<String>) -> Value {
    accept_for("receiver", keys, site, device, now, senders)
}

fn accept_for(
    owner: &str,
    keys: &SigningKey,
    site: &str,
    device: &str,
    now: i64,
    senders: Vec<String>,
) -> Value {
    accept_page(owner, keys, site, device, now, senders, None)
}

fn accept_page(
    owner: &str,
    keys: &SigningKey,
    site: &str,
    device: &str,
    now: i64,
    mut senders: Vec<String>,
    previous: Option<i64>,
) -> Value {
    senders.sort();
    let mut value = json!({"v":1,"ik":identity(keys),"account":owner,"site":site,"device":device,"ts":now,"senders":senders});
    if let Some(previous) = previous {
        value["append_to"] = previous.into();
    }
    let proof = sign(keys, "rchat-push-accept1", &value);
    let object = value.as_object_mut().unwrap();
    object.remove("v");
    object.remove("device");
    object.insert("proof".into(), proof.into());
    value
}

fn wake(keys: &SigningKey, site: &str, target: &str, now: i64, nonce: u8) -> Value {
    let mut value = json!({"v":1,"site":site,"target":target,"sender":identity(keys),"ts":now,"nonce":B64.encode([nonce;16])});
    let proof = sign(keys, "rchat-push-wake1", &value);
    let object = value.as_object_mut().unwrap();
    object.remove("v");
    object.insert("proof".into(), proof.into());
    value
}

#[tokio::test]
async fn signed_acceptance_controls_a_generic_device_wake_and_replay_and_revocation_are_quiet() {
    const DEVICE: &str = "wake-browser";
    const ENROLL: &str = "/me/push/wakes/wake-browser";
    const NUDGE: &str = "/push/peer_wake";
    let receiver = SigningKey::from_bytes(&[13; 32]);
    let sender = SigningKey::from_bytes(&[34; 32]);
    let stranger = SigningKey::from_bytes(&[36; 32]);
    for (mut state, temp) in each_db("signed_peer_wakes").await {
        let clock = crate::clock::Clock::fixed(crate::db::now());
        state = state.with_clock(clock.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, mut rx) = mpsc::channel::<Vec<u8>>(8);
        let relay = Router::new().route(
            "/device",
            post(move |body: axum::body::Bytes| {
                let tx = tx.clone();
                async move {
                    tx.send(body.to_vec()).await.unwrap();
                    StatusCode::CREATED
                }
            }),
        );
        let task = tokio::spawn(async move { axum::serve(listener, relay).await.unwrap() });
        state.push = Arc::new(Runtime {
            receiver: Some(crate::net_guard::AllowedHost::parse(&addr.to_string()).unwrap()),
            ..Default::default()
        });
        let token = ok(
            &state,
            "POST",
            "/auth/register",
            "",
            json!({"username":"receiver","password":"pw","avatar_kind":"identicon"}),
        )
        .await["token"]
            .as_str()
            .unwrap()
            .to_owned();
        let sibling = ok(
            &state,
            "POST",
            "/auth/login",
            "",
            json!({"username":"receiver","password":"pw"}),
        )
        .await["token"]
            .as_str()
            .unwrap()
            .to_owned();
        let browser = Subscription::new();
        let registration = browser.registration(&format!("http://{addr}/device"), DEVICE, true);
        ok(
            &state,
            "POST",
            "/me/push/subscriptions",
            &token,
            registration.clone(),
        )
        .await;
        let site = &state.instance.id;
        let cert = accept(
            &receiver,
            site,
            DEVICE,
            clock.unix_ms(),
            vec![identity(&sender)],
        );
        assert_eq!(
            request(&state, "PUT", ENROLL, &sibling, cert.clone())
                .await
                .0,
            StatusCode::NOT_FOUND
        );
        let put = ok(&state, "PUT", ENROLL, &token, cert).await;
        let target = put["target"].as_str().unwrap();
        let finish = format!("{ENROLL}/{target}");
        assert_eq!(
            request(&state, "DELETE", &finish, &sibling, Value::Null)
                .await
                .0,
            StatusCode::NOT_FOUND
        );
        let unknown = wake(&stranger, site, target, clock.unix(), 0);
        assert_eq!(
            request(&state, "POST", NUDGE, "", unknown).await.0,
            StatusCode::ACCEPTED
        );
        delivery::drain(&state).await.unwrap();
        assert!(rx.try_recv().is_err());
        let signed = wake(&sender, site, target, clock.unix(), 1);
        let mut wrong = signed.clone();
        wrong["site"] = "wrong".into();
        assert_eq!(
            request(&state, "POST", NUDGE, "", wrong).await.0,
            StatusCode::BAD_REQUEST
        );
        let mut replay = signed.clone();
        replay["nonce"] = B64.encode([2u8; 16]).into();
        assert_eq!(
            request(&state, "POST", NUDGE, "", replay).await.0,
            StatusCode::BAD_REQUEST
        );
        for _ in 0..2 {
            assert_eq!(
                request(&state, "POST", NUDGE, "", signed.clone()).await.0,
                StatusCode::ACCEPTED
            );
        }
        let queued: Vec<(String, String, String)> =
            sqlx::query_as("SELECT event_key,kind,reference FROM push_jobs")
                .fetch_all(&state.db)
                .await
                .unwrap();
        assert_eq!(queued.len(), 1);
        assert_eq!((&queued[0].1[..], &queued[0].2[..]), ("wake", "0"));
        assert!(!queued[0].0.contains(&identity(&sender)));
        delivery::drain(&state).await.unwrap();
        let payload = browser.open(&rx.try_recv().expect("registered receiver"));
        assert_eq!(
            payload,
            json!({"v":1,"title":"RChat","body":"New messages","tag":"peer-messages","path":"/","silent":true})
        );
        assert_eq!(
            request(&state, "POST", NUDGE, "", signed.clone()).await.0,
            StatusCode::ACCEPTED
        );
        delivery::drain(&state).await.unwrap();
        assert!(rx.try_recv().is_err());
        clock.advance(16);
        let fresh = wake(&sender, site, target, clock.unix(), 3);
        assert_eq!(
            request(&state, "POST", NUDGE, "", fresh).await.0,
            StatusCode::ACCEPTED
        );
        let previous = clock.unix_ms() - 16_000;
        let addition = accept_page(
            "receiver",
            &receiver,
            site,
            DEVICE,
            clock.unix_ms() - 2,
            vec![identity(&stranger)],
            Some(previous),
        );
        ok(&state, "PUT", ENROLL, &token, addition).await;
        let count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM push_wake_accept WHERE target=$1")
                .bind(target)
                .fetch_one(&state.db)
                .await
                .unwrap();
        assert_eq!(count, 2);
        let delayed = accept_page(
            "receiver",
            &receiver,
            site,
            DEVICE,
            clock.unix_ms() + 1,
            vec![identity(&sender)],
            Some(clock.unix_ms() - 2),
        );
        let removed = accept(&receiver, site, DEVICE, clock.unix_ms(), vec![]);
        ok(&state, "PUT", ENROLL, &token, removed).await;
        assert_eq!(
            request(&state, "PUT", ENROLL, &token, delayed).await.0,
            StatusCode::CONFLICT
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM push_wake_accept WHERE target=$1")
                .bind(target)
                .fetch_one(&state.db)
                .await
                .unwrap(),
            0
        );
        let stale = accept(
            &receiver,
            site,
            DEVICE,
            clock.unix_ms() - 1,
            vec![identity(&sender)],
        );
        assert_eq!(
            request(&state, "PUT", ENROLL, &token, stale).await.0,
            StatusCode::CONFLICT
        );
        delivery::drain(&state).await.unwrap();
        assert!(rx.try_recv().is_err());
        ok(
            &state,
            "DELETE",
            &format!("{ENROLL}/{target}"),
            &token,
            Value::Null,
        )
        .await;
        assert_eq!(
            request(
                &state,
                "POST",
                NUDGE,
                "",
                wake(&sender, site, target, clock.unix(), 4)
            )
            .await
            .0,
            StatusCode::ACCEPTED
        );
        // Even an identical endpoint under the same account and device handle is a new sign-in.
        clock.advance(1);
        let enroll = accept(
            &receiver,
            site,
            DEVICE,
            clock.unix_ms(),
            vec![identity(&sender)],
        );
        ok(&state, "PUT", ENROLL, &token, enroll).await;
        ok(
            &state,
            "POST",
            "/me/push/subscriptions",
            &sibling,
            registration,
        )
        .await;
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM push_wake_accept WHERE target=$1")
                .bind(target)
                .fetch_one(&state.db)
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            request(
                &state,
                "PUT",
                ENROLL,
                &token,
                accept(&receiver, site, DEVICE, clock.unix_ms() + 1, vec![])
            )
            .await
            .0,
            StatusCode::NOT_FOUND
        );
        clock.advance(250);
        assert_eq!(
            request(&state, "POST", NUDGE, "", signed).await.0,
            StatusCode::BAD_REQUEST
        );
        super::super::peer_wake::expire(&state.db, clock.unix())
            .await
            .unwrap();
        let leftovers: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM push_wake_nonces")
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert_eq!(leftovers, 0);
        task.abort();
        temp.done(state).await;
    }
}

#[test]
fn published_client_signatures_match_the_server_for_enrollment_and_wake() {
    let sample: Value = serde_json::from_str(include_str!(
        "../../../../../../assets/peer_wake_vectors.json"
    ))
    .unwrap();
    for (name, tag, field) in [
        ("enrollment", "rchat-push-accept1", "ik"),
        ("route", "rchat-push-route1", "ik"),
        ("wake", "rchat-push-wake1", "sender"),
    ] {
        let sample = &sample[name];
        assert!(super::super::peer_wake::signed(
            sample["body"][field].as_str().unwrap(),
            tag,
            &sample["body"],
            sample["proof"].as_str().unwrap()
        ));
    }
}

#[tokio::test]
async fn accepted_senders_share_the_recipient_budget_and_each_sender_has_one_budget_across_accounts()
 {
    const DEVICE: &str = "wake-account";
    let sender = SigningKey::from_bytes(&[28; 32]);
    let other = SigningKey::from_bytes(&[29; 32]);
    let third = SigningKey::from_bytes(&[30; 32]);
    for (mut state, temp) in each_db("peer_wake_budgets").await {
        let minute = crate::db::now().div_euclid(60) * 60;
        let clock = crate::clock::Clock::fixed(minute);
        state = state.with_clock(clock.clone());
        state.push = Arc::new(Runtime {
            receiver: crate::net_guard::AllowedHost::parse("127.0.0.1:9"),
            ..Default::default()
        });
        for (key, limit) in [
            ("push_per_peer_minute", "1"),
            ("push_per_account_minute", "2"),
        ] {
            sqlx::query("INSERT INTO settings(key,value) VALUES($1,$2) ON CONFLICT(key) DO UPDATE SET value=excluded.value").bind(key).bind(limit).execute(&state.db).await.unwrap();
        }
        let site = &state.instance.id;
        let mut targets = Vec::new();
        for (name, seed) in [("receiver_a", 47), ("receiver_b", 48)] {
            let user = ok(
                &state,
                "POST",
                "/auth/register",
                "",
                json!({"username":name,"password":"pw","avatar_kind":"identicon"}),
            )
            .await;
            let token = user["token"].as_str().unwrap();
            ok(
                &state,
                "POST",
                "/me/push/subscriptions",
                token,
                Subscription::new().registration(
                    &format!("http://127.0.0.1:9/{name}"),
                    DEVICE,
                    false,
                ),
            )
            .await;
            let receiver = SigningKey::from_bytes(&[seed; 32]);
            let cert = accept_for(
                name,
                &receiver,
                site,
                DEVICE,
                clock.unix_ms(),
                vec![identity(&sender), identity(&other), identity(&third)],
            );
            let cfg = ok(
                &state,
                "PUT",
                &format!("/me/push/wakes/{DEVICE}"),
                token,
                cert,
            )
            .await;
            targets.push(cfg["target"].as_str().unwrap().to_owned());
        }
        async fn queued(db: &crate::db::Db, user: &str) -> i64 {
            sqlx::query_scalar("SELECT COUNT(*) FROM push_jobs j JOIN push_subscriptions s ON s.id=j.subscription WHERE s.username=$1 AND j.kind='wake'").bind(user).fetch_one(db).await.unwrap()
        }
        let post = |from: &SigningKey, target: usize, id: u8| {
            let body = wake(from, site, &targets[target], clock.unix(), id);
            request(&state, "POST", "/push/peer_wake", "", body)
        };
        assert_eq!(post(&sender, 0, 1).await.0, StatusCode::ACCEPTED);
        let limited = wake(&sender, site, &targets[1], clock.unix(), 2);
        assert_eq!(
            request(&state, "POST", "/push/peer_wake", "", limited.clone())
                .await
                .0,
            StatusCode::ACCEPTED
        );
        assert_eq!(queued(&state.db, "receiver_a").await, 1);
        assert_eq!(queued(&state.db, "receiver_b").await, 0);
        clock.advance(16);
        assert_eq!(post(&other, 0, 3).await.0, StatusCode::ACCEPTED);
        clock.advance(16);
        assert_eq!(post(&third, 0, 4).await.0, StatusCode::ACCEPTED);
        assert_eq!(queued(&state.db, "receiver_a").await, 2);
        // A full recipient does not use another recipient's allowance.
        assert_eq!(post(&third, 1, 5).await.0, StatusCode::ACCEPTED);
        assert_eq!(queued(&state.db, "receiver_b").await, 1);
        clock.advance(60);
        assert_eq!(
            request(&state, "POST", "/push/peer_wake", "", limited)
                .await
                .0,
            StatusCode::ACCEPTED
        );
        assert_eq!(queued(&state.db, "receiver_b").await, 1);
        assert_eq!(post(&sender, 1, 6).await.0, StatusCode::ACCEPTED);
        assert_eq!(queued(&state.db, "receiver_b").await, 2);
        temp.done(state).await;
    }
}
