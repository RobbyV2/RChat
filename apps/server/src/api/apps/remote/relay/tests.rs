use super::*;
use crate::{api::test_util::each_db_one_connection, instance::Instance};

const HOST: &str = "https://home.example";
const INSTANCE: &str = "home-key";
const APP: i64 = 17;

fn peer() -> Origin {
    Origin::accept(HOST, &Ports::Any).unwrap()
}

fn description() -> Value {
    json!({"id":APP,"name":"Notes","revision":1,"roles":["Editor"]})
}

#[test]
fn browser_arguments_cannot_select_an_identity_or_send_a_callback() {
    let base = json!({"app":APP,"origin":HOST});
    let parsed: RemoteAppCall = serde_json::from_value(base.clone()).unwrap();
    assert_eq!(parsed.input, empty());
    for name in [
        "account", "uid", "member", "session", "instance", "lease", "token", "method",
    ] {
        let mut forged = base.clone();
        forged[name] = json!("forged");
        assert!(serde_json::from_value::<RemoteAppCall>(forged).is_err());
        for method in [
            "open",
            "page",
            "write",
            "run",
            "signal",
            "doc_state",
            "doc_edit",
            "subscribe",
        ] {
            let mut input = empty();
            input[name] = json!("forged");
            assert!(wire::method(method, &input).is_err());
        }
    }
    for name in ["push", "revoked", "Open", "subscribe/../push", ""] {
        assert!(wire::method(name, &empty()).is_err());
    }
    let session = "a".repeat(64);
    let request = wire::request("alice@member.example", APP, &session, None, empty()).unwrap();
    assert_eq!(
        request,
        json!({"member":"alice@member.example","session":session,"app":APP,"input":{}})
    );
    let reply = wire::response(Method::Open, APP, json!({"data":description()})).unwrap();
    let browser = serde_json::to_value(RemoteAppReply {
        data: reply.data,
        expires_at: 1000,
        pushes: vec![RemoteAppPush { reload: true }],
    })
    .unwrap();
    assert_eq!(
        browser,
        json!({"data":description(),"expires_at":1000,"pushes":[{"reload":true}]})
    );
    assert!(wire::response(Method::Open, APP + 1, json!({"data":description()})).is_err());
    assert!(wire::response(Method::Page, APP, json!({"data":{"session":session}})).is_err());
    assert!(
        wire::response(
            Method::Open,
            APP,
            json!({"data":description(),"lease":session})
        )
        .is_err()
    );
}

#[test]
fn only_the_selected_members_reply_crosses_the_relay() {
    let doc = json!({"version":1,"value":"notes","base":null,"state":"state",
        "vector":"vector","update":"update","reset":true});
    let token = "d".repeat(64);
    for (method, data) in [
        (Method::Open, description()),
        (
            Method::Page,
            json!({"records":[],"cursor":null,"more":false}),
        ),
        (Method::Write, json!({"ids":{},"records":[]})),
        (
            Method::Run,
            json!({"result":null,"writes":0,"revision":1,"confirmed":false}),
        ),
        (Method::Signal, json!({"ok":true})),
        (Method::DocState, doc.clone()),
        (Method::DocEdit, doc),
        (Method::Subscribe, json!({"signals":[]})),
    ] {
        let mut reply = json!({"data":data});
        if method == Method::Subscribe {
            assert!(wire::response(method, APP, reply.clone()).is_err());
            reply["lease"] = json!(token);
            reply["expires_at"] = json!(2000);
        }
        assert_eq!(
            wire::response(method, APP, reply.clone()).unwrap().data,
            data
        );
        reply["data"]["lease"] = json!(token);
        assert!(wire::response(method, APP, reply).is_err());
    }
    let mut malformed = description();
    malformed["roles"] = json!([{"private":true}]);
    assert!(wire::response(Method::Open, APP, json!({"data":malformed})).is_err());
}

fn push(session: &str, lease: &str, seq: i64) -> Value {
    json!({"member":"alice@member.example","app":APP,"session":session,
        "lease":lease,"seq":seq,"data":{"reload":true}})
}

#[test]
fn only_opaque_invalidations_are_accepted() {
    let session = "f".repeat(64);
    let lease = "1".repeat(64);
    let input = push(&session, &lease, 1);
    assert!(wire::notice(Method::Push, input.clone()).is_ok());
    for method in [Method::Open, Method::Page, Method::Revoked] {
        assert!(wire::notice(method, input.clone()).is_err());
    }
    for (field, value) in [
        ("seq", json!(0)),
        ("lease", json!("x".repeat(64))),
        ("session", json!("../login")),
        ("data", json!({"reload":true,"record":"secret"})),
        ("data", json!({"reload":false})),
        ("account", json!("bob")),
    ] {
        let mut changed = input.clone();
        changed[field] = value;
        assert!(wire::notice(Method::Push, changed).is_err());
    }
}

async fn login(state: &AppState, id: &str) -> Login {
    let key = db::secret_key(id);
    let born = state.clock.unix();
    sqlx::query("INSERT INTO tokens(token,username,created_at) VALUES($1,'alice',$2)")
        .bind(&key)
        .bind(born)
        .execute(&state.db)
        .await
        .unwrap();
    let user = db::get_user(&state.db, "alice").await.unwrap().unwrap();
    Login {
        uid: user.uid,
        key,
        born,
    }
}

async fn enable(state: &AppState) {
    for key in ["workspace_apps", "fed", "apps_remote"] {
        sqlx::query("INSERT INTO settings(key,value) VALUES($1,'1') ON CONFLICT(key) DO UPDATE SET value='1'")
            .bind(key).execute(&state.db).await.unwrap();
    }
    Settings::forget(&state.db);
}

async fn fixture(state: AppState) -> AppState {
    let state = state.with_instance(Instance::ephemeral_at("https://member.example"));
    db::NewUser::plain("alice").add(&state.db).await;
    enable(&state).await;
    let mut health = rchat_fed::health::fresh(peer().authority(), None);
    health.id = Some(INSTANCE.to_owned());
    let record = json!({"health":health,"allowed":true,"negotiated":true,"public":{},"calls":[]});
    sqlx::query("INSERT INTO fed_hosts(host,record,updated_at) VALUES($1,$2,1)")
        .bind(peer().authority())
        .bind(record.to_string())
        .execute(&state.db)
        .await
        .unwrap();
    state
}

fn renewal(token: &str, expires: i64) -> wire::Response {
    wire::response(
        Method::Subscribe,
        APP,
        json!({"data":{"signals":[]},"lease":token,"expires_at":expires}),
    )
    .unwrap()
}

async fn start(
    state: &AppState,
    login: &Login,
    session: &str,
    token: &str,
) -> (Route, store::Lease) {
    let pepper = db::pepper(&state.db).await.unwrap();
    let (route, mut tx) = login.authorize(state, &peer(), APP).await.unwrap();
    let now = state.clock.unix_ms();
    let pending = route.reserve(&mut tx, session.into(), now).await.unwrap();
    assert!(route.current(&mut tx, now).await.is_err());
    let lease = pending
        .rotate(&pepper, &route, &renewal(token, now + 300_000), now)
        .unwrap();
    assert!(!route.replace(&mut tx, &pending, &lease, now).await.unwrap());
    tx.commit().await.unwrap();
    (route, lease)
}

#[tokio::test]
async fn leases_rotate_atomically_and_signed_pushes_are_isolated_by_login() {
    for (state, temp) in each_db_one_connection("apps_relay_rotate").await {
        let state = fixture(state).await;
        let first = login(&state, "first").await;
        let second = login(&state, "second").await;
        let pepper = db::pepper(&state.db).await.unwrap();
        let session = "a".repeat(64);
        let token = "1".repeat(64);
        let (route, lease) = start(&state, &first, &session, &token).await;
        let (other, other_lease) = start(&state, &second, &"b".repeat(64), &"2".repeat(64)).await;
        assert_eq!(route.member, "alice@member.example");
        assert_eq!(lease.token(&pepper, &route).unwrap(), token);
        assert!(lease.token(&pepper, &other).is_err());
        let original = push(&session, &token, 1);
        for (key, value) in [
            ("member", json!("bob@member.example")),
            ("app", json!(APP + 1)),
            ("lease", json!("2".repeat(64))),
            ("session", json!(other_lease.session)),
        ] {
            let mut changed = original.clone();
            changed[key] = value;
            assert!(
                incoming(&state, &peer(), INSTANCE, Method::Push, changed)
                    .await
                    .is_err()
            );
        }
        assert!(
            incoming(
                &state,
                &peer(),
                "replacement",
                Method::Push,
                original.clone()
            )
            .await
            .is_err()
        );
        assert_eq!(
            incoming(&state, &peer(), INSTANCE, Method::Push, original.clone())
                .await
                .unwrap(),
            json!({"ok":true})
        );
        assert!(
            incoming(&state, &peer(), INSTANCE, Method::Push, original.clone())
                .await
                .is_err()
        );
        incoming(
            &state,
            &peer(),
            INSTANCE,
            Method::Push,
            push(&session, &token, 3),
        )
        .await
        .unwrap();
        assert!(
            incoming(
                &state,
                &peer(),
                INSTANCE,
                Method::Push,
                push(&session, &token, 2)
            )
            .await
            .is_err()
        );
        let now = state.clock.unix_ms();
        let next_token = "3".repeat(64);
        let next = lease
            .rotate(&pepper, &route, &renewal(&next_token, now + 300_000), now)
            .unwrap();
        assert!(
            lease
                .rotate(&pepper, &route, &renewal(&token, now + 100), now)
                .is_err()
        );
        assert!(
            lease
                .rotate(&pepper, &route, &renewal(&next_token, now), now)
                .is_err()
        );
        let mut tx = route.recheck(&state).await.unwrap();
        assert!(route.replace(&mut tx, &lease, &next, now).await.unwrap());
        assert!(route.replace(&mut tx, &lease, &next, now).await.is_err());
        let other_next = other_lease
            .rotate(
                &pepper,
                &other,
                &renewal(&"4".repeat(64), now + 300_000),
                now,
            )
            .unwrap();
        assert!(
            !other
                .replace(&mut tx, &other_lease, &other_next, now)
                .await
                .unwrap()
        );
        assert!(route.current(&mut tx, next.expires_at).await.is_err());
        tx.commit().await.unwrap();
        assert!(
            incoming(&state, &peer(), INSTANCE, Method::Push, original)
                .await
                .is_err()
        );
        incoming(
            &state,
            &peer(),
            INSTANCE,
            Method::Push,
            push(&session, &next_token, 1),
        )
        .await
        .unwrap();
        temp.done(state).await;
    }
}

#[tokio::test]
async fn revocation_beats_a_late_renewal_and_logout_removes_cached_state() {
    for (state, temp) in each_db_one_connection("apps_relay_revoke").await {
        let state = fixture(state).await;
        let owner = login(&state, "one").await;
        let pepper = db::pepper(&state.db).await.unwrap();
        let session = "a".repeat(64);
        let token = "b".repeat(64);
        let (route, lease) = start(&state, &owner, &session, &token).await;
        let now = state.clock.unix_ms();
        let next = lease
            .rotate(
                &pepper,
                &route,
                &renewal(&"c".repeat(64), now + 300_000),
                now,
            )
            .unwrap();
        let revoke = json!({"app":APP,"member":route.member,"session":session});
        for _ in 0..2 {
            assert_eq!(
                incoming(&state, &peer(), INSTANCE, Method::Revoked, revoke.clone())
                    .await
                    .unwrap(),
                json!({"ok":true})
            );
        }
        let mut tx = route.recheck(&state).await.unwrap();
        assert!(route.replace(&mut tx, &lease, &next, now).await.is_err());
        tx.commit().await.unwrap();
        assert!(
            incoming(
                &state,
                &peer(),
                INSTANCE,
                Method::Push,
                push(&session, &token, 1)
            )
            .await
            .is_err()
        );
        let (_, fresh) = start(&state, &owner, &"d".repeat(64), &token).await;
        incoming(&state, &peer(), INSTANCE, Method::Revoked, revoke)
            .await
            .unwrap();
        let notice = push(&fresh.session, &token, 1);
        incoming(&state, &peer(), INSTANCE, Method::Push, notice.clone())
            .await
            .unwrap();
        sqlx::query("UPDATE users SET suspended_at=1 WHERE username='alice'")
            .execute(&state.db)
            .await
            .unwrap();
        assert!(
            incoming(
                &state,
                &peer(),
                INSTANCE,
                Method::Push,
                push(&fresh.session, &token, 2)
            )
            .await
            .is_err()
        );
        sqlx::query("DELETE FROM tokens WHERE token=$1")
            .bind(&owner.key)
            .execute(&state.db)
            .await
            .unwrap();
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM app_remote_relays")
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert_eq!(count, 0);
        assert!(
            incoming(&state, &peer(), INSTANCE, Method::Push, notice)
                .await
                .is_err()
        );
        temp.done(state).await;
    }
}

#[tokio::test]
async fn login_policy_and_trust_are_rechecked_before_using_remote_data() {
    for (state, temp) in each_db_one_connection("apps_relay_policy").await {
        let state = fixture(state).await;
        let owner = login(&state, "owner").await;
        let (route, lease) = start(&state, &owner, &"1".repeat(64), &"2".repeat(64)).await;
        let mut stale = owner.clone();
        stale.uid += 1;
        assert!(stale.user(&state).await.is_err());
        stale = owner.clone();
        stale.born -= 1;
        assert!(stale.user(&state).await.is_err());
        for key in ["workspace_apps", "fed", "apps_remote"] {
            sqlx::query("UPDATE settings SET value='0' WHERE key=$1")
                .bind(key)
                .execute(&state.db)
                .await
                .unwrap();
            Settings::forget(&state.db);
            assert!(route.recheck(&state).await.is_err());
            sqlx::query("UPDATE settings SET value='1' WHERE key=$1")
                .bind(key)
                .execute(&state.db)
                .await
                .unwrap();
            Settings::forget(&state.db);
        }
        route
            .recheck(&state)
            .await
            .unwrap()
            .rollback()
            .await
            .unwrap();
        let pepper = db::pepper(&state.db).await.unwrap();
        let mut changed = route.clone();
        changed.app += 1;
        assert!(lease.token(&pepper, &changed).is_err());
        changed = route.clone();
        changed.instance = "changed-key".into();
        assert!(lease.token(&pepper, &changed).is_err());
        let mut health = rchat_fed::health::fresh(peer().authority(), None);
        health.id = Some(changed.instance);
        let record =
            json!({"health":health,"allowed":true,"negotiated":true,"public":{},"calls":[]});
        sqlx::query("UPDATE fed_hosts SET record=$1 WHERE host=$2")
            .bind(record.to_string())
            .bind(peer().authority())
            .execute(&state.db)
            .await
            .unwrap();
        assert!(route.recheck(&state).await.is_err());
        assert!(
            incoming(
                &state,
                &peer(),
                INSTANCE,
                Method::Push,
                push(&lease.session, &"2".repeat(64), 1)
            )
            .await
            .is_err()
        );
        temp.done(state).await;
    }
}

#[tokio::test]
async fn bearer_route_and_signed_push_and_revocation_use_distinct_channels() {
    use crate::api::test_util::{done, temp_state};
    use axum::{
        Router,
        body::Body,
        http::{Request, StatusCode, header},
        routing::post,
    };
    use rchat_fed::{
        call::{Call, sign_call},
        negotiate::Payload,
    };
    use tower::ServiceExt;

    const LOCAL: &str = "https://member.example";
    let (member, mp) = temp_state("relay_member").await;
    let (home, hp) = temp_state("relay_home").await;
    let member = member.with_instance(Instance::ephemeral_at(LOCAL));
    let home = home.with_instance(Instance::ephemeral_at(HOST));
    enable(&member).await;
    enable(&home).await;
    db::NewUser::plain("alice").add(&member.db).await;
    let owner = login(&member, "first").await;
    // Exchange the local test keys directly without DNS or network access.
    let signer = crate::fed::apps::introduce_for_link_test(&home, &member).await;
    let router = Router::new()
        .route("/apps/remote/{method}", post(remote_app_call))
        .with_state(member.clone());
    for (method, origin, bearer, status) in [
        ("page", HOST, false, StatusCode::UNAUTHORIZED),
        ("push", HOST, true, StatusCode::NOT_FOUND),
        ("open", "http://home.example", true, StatusCode::NOT_FOUND),
        ("open", LOCAL, true, StatusCode::NOT_FOUND),
        ("page", HOST, true, StatusCode::NOT_FOUND), // no lease yet
    ] {
        let mut request = Request::post(format!("/apps/remote/{method}"))
            .header(header::COOKIE, "session=first")
            .header(header::CONTENT_TYPE, "application/json");
        if bearer {
            request = request.header(header::AUTHORIZATION, "Bearer first");
        }
        let body = json!({"origin":origin, "app":APP, "input":{}}).to_string();
        let response = router
            .clone()
            .oneshot(request.body(Body::from(body)).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), status, "{method} {origin}");
    }
    drop(router);

    let session = "5".repeat(64);
    let token = "6".repeat(64);
    let (route, _) = start(&member, &owner, &session, &token).await;
    let hint = push(&session, &token, 1);
    let revoke = json!({"member":route.member,"app":APP,"session":session});
    for (operation, format, notice, expected) in [
        (
            Method::Push,
            Payload::Protobuf,
            hint.clone(),
            StatusCode::OK,
        ),
        (
            Method::Push,
            Payload::Json,
            hint.clone(),
            StatusCode::NOT_FOUND,
        ),
        (
            Method::Revoked,
            Payload::Protobuf,
            revoke.clone(),
            StatusCode::OK,
        ),
        (Method::Revoked, Payload::Json, revoke, StatusCode::OK),
        (Method::Push, Payload::Protobuf, hint, StatusCode::NOT_FOUND),
    ] {
        let method = operation.path();
        let nonce = rchat_crypto::random::array::<16>().unwrap();
        let body = operation.encode(nonce, format, &notice).unwrap();
        let signed = sign_call(
            &signer,
            &Call {
                aud: LOCAL,
                method,
                body: &body,
                now: member.clock.unix(),
                jti: rchat_crypto::random::array().unwrap(),
                stamp: &[],
            },
        );
        let request = Request::post(format!("/fed{method}"))
            .header(header::AUTHORIZATION, signed.authorization)
            .header(header::CONTENT_TYPE, "application/proto")
            .header("connect-protocol-version", "1")
            .body(Body::from(body))
            .unwrap();
        let response = Box::pin(crate::fed::routes(member.clone()).oneshot(request))
            .await
            .unwrap();
        assert_eq!(response.status(), expected, "{operation:?}");
        if expected == StatusCode::OK {
            let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
                .await
                .unwrap();
            let (_, payload) = operation.unpack(&bytes).unwrap();
            assert_eq!(Payload::detect(&payload), format);
            assert_eq!(operation.read_reply(&payload), Some(json!({"ok":true})));
        }
    }
    done(member, mp).await;
    done(home, hp).await;
}
