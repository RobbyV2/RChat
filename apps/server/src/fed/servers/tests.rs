use super::*;
use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use rchat_fed::{
    call::{Call, Signer, sign_call},
    pb::{CallRequest, CallResponse, Person},
};
use serde_json::{Value, json};
use tower::ServiceExt;

use crate::{
    api::test_util::{add_member, done, mem_user, site_sets, temp_state},
    instance::Instance,
};

async fn bounded<T>(step: &str, work: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(20), work)
        .await
        .unwrap_or_else(|_| panic!("Timed out during {step}"))
}

pub(super) async fn server(state: &AppState) -> i64 {
    let db = &state.db;
    db::NewUser::plain("owner").add(db).await;
    sqlx::query("INSERT INTO servers(name,display_name,creator,created_at) VALUES('club@home','Club@Home','owner',0)")
        .execute(db).await.unwrap();
    add_member(db, "club@home", "owner", 1, 0, 0).await;
    sqlx::query_scalar(
        "INSERT INTO channels(server,name,created_at) VALUES('club@home','chat',0) RETURNING id",
    )
    .fetch_one(db)
    .await
    .unwrap()
}

pub(super) fn request(username: &str) -> JoinRequest {
    JoinRequest {
        server: "club@home".into(),
        username: username.into(),
        person: Some(Person {
            username: username.into(),
            display_name: "Remote member".into(),
            ..Default::default()
        }),
        how: Some(How::Open(true)),
        document: false,
    }
}

pub(super) async fn settings(state: &AppState, mode: &str) {
    let Json(view) = management::update_server_federation(
        State(state.clone()),
        Authed(mem_user("owner", false)),
        Path("club@home".into()),
        Json(serde_json::from_value(json!({"members_in":mode})).unwrap()),
    )
    .await
    .unwrap();
    assert_eq!(view.members_in, mode);
}

pub(super) fn signed(
    signer: &Signer,
    state: &AppState,
    method: &str,
    body: &[u8],
) -> Request<Body> {
    let audience = state
        .instance
        .public_url
        .as_ref()
        .unwrap()
        .origin()
        .ascii_serialization();
    let signed = sign_call(
        signer,
        &Call {
            aud: &audience,
            method,
            body,
            now: state.clock.unix(),
            jti: rchat_crypto::random::array().unwrap(),
            stamp: &[],
        },
    );
    Request::post(format!("/fed{method}"))
        .header(header::AUTHORIZATION, signed.authorization)
        .header(header::CONTENT_TYPE, "application/proto")
        .body(Body::from(body.to_vec()))
        .unwrap()
}

pub(super) async fn invoke(signer: &Signer, state: &AppState, method: &str, body: &[u8]) -> Bytes {
    let app = crate::fed::routes(state.clone());
    bounded(method, async {
        let res = app
            .oneshot(signed(signer, state, method, body))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        to_bytes(res.into_body(), BODY).await.unwrap()
    })
    .await
}

pub(super) async fn call(signer: &Signer, state: &AppState, request: &CallRequest) -> CallResponse {
    let response = invoke(signer, state, CALL, &request.encode_to_vec()).await;
    pb::decode_ranged(&response, BODY).unwrap()
}

#[tokio::test]
async fn signed_join_qualifies_the_actor_and_relay_rechecks_every_request() {
    let (a, ap) = temp_state("fed_server_origin").await;
    let (h, hp) = temp_state("fed_server_holder").await;
    let a = a.with_instance(Instance::ephemeral_at("https://member.example:8443"));
    let h = h.with_instance(Instance::ephemeral_at("https://holder.example"));
    let id = server(&h).await;
    let signer = crate::fed::tests::introduce(&a, &h).await;
    let mut join = request("alice");
    join.document = true;
    let wire = join.encode_to_vec();
    let reply = invoke(&signer, &h, JOIN, &wire).await;
    let refused: JoinResponse = pb::decode_ranged(&reply, BODY).unwrap();
    assert_eq!(refused.reason, "server_closed");
    settings(&h, "any").await;
    let reply = invoke(&signer, &h, JOIN, &wire).await;
    let joined: JoinResponse = pb::decode_ranged(&reply, BODY).unwrap();
    assert_eq!(joined.outcome(), JoinOutcome::Joined);
    assert!(joined.document);
    let name = "alice@member.example:8443";
    assert!(known_member(&h.db, "club@home", name).await.unwrap());
    assert!(db::get_user(&h.db, name).await.unwrap().is_none());
    assert_eq!(
        api::user_ref(&h.db, name).await.display_name,
        "Remote member"
    );
    let detail: Value = serde_json::from_slice(&joined.into_json_server(true).unwrap()).unwrap();
    assert_eq!(detail["name"], "club@home");
    assert!(detail["membership_tag"].is_string());
    let mut req = CallRequest {
        operation: "send_channel_message".into(),
        username: "alice".into(),
        path: [("id".to_owned(), id.to_string())].into(),
        body: br#"{"content":"hello"}"#.to_vec(),
        once: vec![7; 16],
        ..Default::default()
    };
    let legacy = req.clone();
    req.prefer_document();
    assert!(req.document);
    let first = call(&signer, &h, &req).await;
    assert_eq!(first.status, 200);
    assert_eq!(first.headers["content-type"], pb::api::MEDIA_TYPE);
    let posted: Value =
        serde_json::from_slice(&first.clone().into_json_body(true).unwrap()).unwrap();
    assert_eq!(posted["content"], "hello");
    let again = call(&signer, &h, &req).await;
    assert_eq!(again.body, first.body);
    // The same logical write encoded differently cannot reuse the signed key.
    assert_eq!(call(&signer, &h, &legacy).await.status, 404);
    let mut changed = req.clone();
    changed.body = pb::api::encode(br#"{"content":"other"}"#, BODY).unwrap();
    assert_eq!(call(&signer, &h, &changed).await.status, 404);
    changed.once.clear();
    assert_eq!(call(&signer, &h, &changed).await.status, 404);
    changed.once = vec![8; 16];
    changed.body = legacy.body;
    let malformed = call(&signer, &h, &changed).await;
    assert_eq!(malformed.status, 400);
    assert_eq!(malformed.headers["content-type"], pb::api::MEDIA_TYPE);
    // The preceding join may also have authored a system notice.
    let posted: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM messages WHERE author=$1 AND channel_id=$2 AND kind='user'",
    )
    .bind(name)
    .bind(id)
    .fetch_one(&h.db)
    .await
    .unwrap();
    assert_eq!(posted, 1);
    req.operation = "channel_messages".into();
    req.body.clear();
    req.once.clear();
    let history = call(&signer, &h, &req).await;
    assert_eq!(history.status, 200);
    assert_eq!(history.headers["content-type"], pb::api::MEDIA_TYPE);
    let mut old = req.clone();
    old.document = false;
    let json = call(&signer, &h, &old).await;
    assert_eq!(json.headers["content-type"], "application/json");
    assert_eq!(
        serde_json::from_slice::<Value>(&history.into_json_body(true).unwrap()).unwrap(),
        serde_json::from_slice::<Value>(&json.body).unwrap()
    );
    let mut forbidden = req.clone();
    forbidden.operation = "me".into();
    let denied = call(&signer, &h, &forbidden).await;
    assert_eq!(denied.status, 404);
    req.username = "owner".into();
    assert_eq!(call(&signer, &h, &req).await.body, denied.body);
    req.username = "alice".into();
    sqlx::query("UPDATE channels SET restrict_view=1 WHERE id=$1")
        .bind(id)
        .execute(&h.db)
        .await
        .unwrap();
    assert_eq!(call(&signer, &h, &req).await.body, denied.body);
    sqlx::query("UPDATE channels SET restrict_view=0 WHERE id=$1")
        .bind(id)
        .execute(&h.db)
        .await
        .unwrap();
    let leave = LeaveRequest {
        username: "alice".into(),
        server: "club@home".into(),
        deleted: false,
    };
    invoke(&signer, &h, LEAVE, &leave.encode_to_vec()).await;
    assert!(!known_member(&h.db, "club@home", name).await.unwrap());
    assert_eq!(call(&signer, &h, &req).await.body, denied.body);
    done(a, ap).await;
    done(h, hp).await;
}

#[tokio::test]
async fn signed_call_rejects_foreign_names_tampering_and_replay() {
    let (a, ap) = temp_state("fed_join_proof").await;
    let (h, hp) = temp_state("fed_join_gate").await;
    let a = a.with_instance(Instance::ephemeral_at("https://member.example"));
    let h = h.with_instance(Instance::ephemeral_at("https://holder.example"));
    server(&h).await;
    settings(&h, "any").await;
    let signer = crate::fed::tests::introduce(&a, &h).await;
    let app = crate::fed::routes(h.clone());
    let unsigned = Request::post(format!("/fed{JOIN}"))
        .header(header::CONTENT_TYPE, "application/proto")
        .body(Body::from(request("alice").encode_to_vec()))
        .unwrap();
    assert!(
        !app.clone()
            .oneshot(unsigned)
            .await
            .unwrap()
            .status()
            .is_success()
    );
    let mut wrong_method = signed(&signer, &h, CALL, &request("alice").encode_to_vec());
    *wrong_method.uri_mut() = format!("/fed{JOIN}").parse().unwrap();
    assert!(
        !app.clone()
            .oneshot(wrong_method)
            .await
            .unwrap()
            .status()
            .is_success()
    );
    let mut tampered = signed(&signer, &h, JOIN, &request("alice").encode_to_vec());
    *tampered.body_mut() = Body::from(request("carol").encode_to_vec());
    assert!(
        !app.clone()
            .oneshot(tampered)
            .await
            .unwrap()
            .status()
            .is_success()
    );
    let forged = signed(
        &signer,
        &h,
        JOIN,
        &request("owner@holder.example").encode_to_vec(),
    );
    assert!(
        !app.clone()
            .oneshot(forged)
            .await
            .unwrap()
            .status()
            .is_success()
    );
    let wire = request("alice").encode_to_vec();
    let req = signed(&signer, &h, JOIN, &wire);
    let mut replay = signed(&signer, &h, JOIN, &wire);
    *replay.headers_mut() = req.headers().clone();
    assert!(
        app.clone()
            .oneshot(req)
            .await
            .unwrap()
            .status()
            .is_success()
    );
    assert!(!app.oneshot(replay).await.unwrap().status().is_success());
    assert!(
        !known_member(&h.db, "club@home", "carol@member.example")
            .await
            .unwrap()
    );
    let peer = Peer(peers::origin("member.example").unwrap());
    assert!(peer.qualified("owner@holder.example").is_err());
    let actor = peer.person(&h.db, "alice").await.unwrap();
    assert!(actor.staff().is_none());
    assert!(
        access::resolve_server(&h.db, "club@home", Some(&actor), &access::Proof::none())
            .await
            .unwrap()
            .grant::<access::grants::ManageServer>(&h.db)
            .await
            .is_err()
    );
    done(a, ap).await;
    done(h, hp).await;
}

#[tokio::test]
async fn protocol_requires_hello_and_directional_site_gate() {
    let (a, ap) = temp_state("fed_server_no_hello").await;
    let (h, hp) = temp_state("fed_server_no_hello_holder").await;
    let a = a.with_instance(Instance::ephemeral_at("https://member-nohello.example"));
    let h = h.with_instance(Instance::ephemeral_at("https://holder-nohello.example"));
    server(&h).await;
    settings(&h, "any").await;

    let local = crate::fed::hello::local(&a).unwrap();
    let signer = crate::fed::hello::signer(&a, &local);
    let wire = request("alice").encode_to_vec();
    let response = crate::fed::routes(h.clone())
        .oneshot(signed(&signer, &h, JOIN, &wire))
        .await
        .unwrap();
    assert!(
        !response.status().is_success(),
        "unnegotiated calls must be refused"
    );
    assert!(
        !known_member(&h.db, "club@home", "alice@member-nohello.example")
            .await
            .unwrap()
    );

    site_sets(&h, json!({"fed_servers_in":"off"})).await;
    let signer = crate::fed::tests::introduce(&a, &h).await;
    // Application refusals are typed responses to an authenticated call.
    let reply = invoke(&signer, &h, JOIN, &wire).await;
    let refused: JoinResponse = pb::decode_ranged(&reply, BODY).unwrap();
    assert_eq!(refused.outcome(), JoinOutcome::Refused);
    assert_eq!(refused.reason, "servers_in_off");
    assert!(
        !known_member(&h.db, "club@home", "alice@member-nohello.example")
            .await
            .unwrap()
    );

    site_sets(&h, json!({"fed_servers_in":"any"})).await;
    let origin = peers::origin("member-nohello.example").unwrap();
    let now = h.clock.unix();
    peers::change(&h.db, &origin, now, |row| {
        row.apply(
            rchat_fed::health::Event::Op(rchat_fed::health::Op::BlockIn),
            now,
        );
    })
    .await
    .unwrap();
    let blocked = crate::fed::routes(h.clone())
        .oneshot(signed(&signer, &h, JOIN, &wire))
        .await
        .unwrap();
    assert_eq!(blocked.status(), StatusCode::FORBIDDEN);
    assert!(
        !known_member(&h.db, "club@home", "alice@member-nohello.example")
            .await
            .unwrap()
    );
    peers::change(&h.db, &origin, now, |row| {
        row.apply(
            rchat_fed::health::Event::Op(rchat_fed::health::Op::Unblock),
            now,
        );
    })
    .await
    .unwrap();
    let reply = invoke(&signer, &h, JOIN, &wire).await;
    let joined: JoinResponse = pb::decode_ranged(&reply, BODY).unwrap();
    assert_eq!(joined.outcome(), JoinOutcome::Joined);

    done(a, ap).await;
    done(h, hp).await;
}

#[tokio::test]
async fn site_lists_are_directional_and_server_bans_lift_only_their_own_bans() {
    let (state, path) = temp_state("fed_server_policy").await;
    server(&state).await;
    let peer = Peer(peers::origin("a.example.org:8443").unwrap());
    site_sets(&state, json!({"fed_servers_in":"listed"})).await;
    assert!(permitted(&state.db, &peer.0, JOIN, Dir::In).await.is_err());
    permitted(&state.db, &peer.0, JOIN, Dir::Out).await.unwrap();
    // A push travels from the holder to an existing member.
    let push = rchat_fed::servers::PUSH;
    permitted(&state.db, &peer.0, push, Dir::In).await.unwrap();
    assert!(permitted(&state.db, &peer.0, push, Dir::Out).await.is_err());
    sqlx::query(
        "INSERT INTO fed_server_policies VALUES('servers.in','domain','example.org','allow')",
    )
    .execute(&state.db)
    .await
    .unwrap();
    permitted(&state.db, &peer.0, JOIN, Dir::In).await.unwrap();
    permitted(&state.db, &peer.0, push, Dir::Out).await.unwrap();
    settings(&state, "listed").await;
    let err = admit(&state, &peer, request("alice")).await.err().unwrap();
    assert_eq!(err.reason().unwrap().kind, ReasonKind::ServerListsOnly);
    let edit = |list: &str| Json(serde_json::from_value(json!({"list":list})).unwrap());
    let host = || Path(("club@home".into(), peer.0.authority().into()));
    let owner = || Authed(mem_user("owner", false));
    let _ = bounded(
        "allowing the remote host",
        management::put_server_federation_host(
            State(state.clone()),
            owner(),
            host(),
            edit("allow"),
        ),
    )
    .await
    .unwrap();
    db::NewUser::plain("legacy@a.example.org:8443")
        .add(&state.db)
        .await;
    let e = admit(&state, &peer, request("legacy")).await.err().unwrap();
    assert_eq!(e.reason().unwrap().kind, ReasonKind::NameTakenHere);
    let _ = bounded(
        "admitting a remote member",
        admit(&state, &peer, request("alice")),
    )
    .await
    .unwrap();
    let Json(counts) = bounded(
        "banning the remote host",
        management::put_server_federation_host(State(state.clone()), owner(), host(), edit("ban")),
    )
    .await
    .unwrap();
    assert_eq!(counts.banned, 1);
    let name = "alice@a.example.org:8443";
    assert!(!known_member(&state.db, "club@home", name).await.unwrap());
    assert!(
        api::bans::banned(&state.db, "club@home", name)
            .await
            .unwrap()
    );
    assert!(
        bounded(
            "refusing a banned host",
            admit(&state, &peer, request("bob"))
        )
        .await
        .is_err()
    );
    // An independent ban on the same host has no server_fed_bans tag.
    let other = "bob@a.example.org:8443";
    sqlx::query(
        "INSERT INTO server_bans(server,username,banned_by,created_at)
                 VALUES('club@home',$1,'owner',$2)",
    )
    .bind(other)
    .bind(state.clock.unix())
    .execute(&state.db)
    .await
    .unwrap();
    let _ = bounded(
        "lifting the host ban",
        management::delete_server_federation_host(
            State(state.clone()),
            owner(),
            host(),
            edit("ban"),
        ),
    )
    .await
    .unwrap();
    assert!(
        !api::bans::banned(&state.db, "club@home", name)
            .await
            .unwrap()
    );
    assert!(
        api::bans::banned(&state.db, "club@home", other)
            .await
            .unwrap()
    );
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM fed_server_outbox")
            .fetch_one(&state.db)
            .await
            .unwrap(),
        1
    );
    done(state, path).await;
}

#[tokio::test]
async fn signed_pins_and_polls_reuse_hosted_access_and_personal_votes() {
    let (origin, op) = temp_state("fed_poll_origin").await;
    let (holder, hp) = temp_state("fed_poll_holder").await;
    let origin = origin.with_instance(Instance::ephemeral_at("https://member.example:8443"));
    let holder = holder.with_instance(Instance::ephemeral_at("https://holder.example"));
    let channel = server(&holder).await;
    let signer = crate::fed::tests::introduce(&origin, &holder).await;
    settings(&holder, "any").await;
    invoke(&signer, &holder, JOIN, &request("alice").encode_to_vec()).await;
    let req = |operation: &str, id: i64, key: u8, body: Value| CallRequest {
        operation: operation.into(),
        username: "alice".into(),
        path: [("id".into(), id.to_string())].into(),
        once: if key == 0 { vec![] } else { vec![key; 16] },
        body: if body.is_null() {
            vec![]
        } else {
            serde_json::to_vec(&body).unwrap()
        },
        ..Default::default()
    };
    let posted = call(
        &signer,
        &holder,
        &req(
            "send_channel_message",
            channel,
            1,
            json!({"content":"First"}),
        ),
    )
    .await;
    assert_eq!(posted.status, 200);
    let message = serde_json::from_slice::<Value>(&posted.body).unwrap()["id"]
        .as_i64()
        .unwrap();
    let pin = req("pin_message", message, 2, Value::Null);
    assert_eq!(call(&signer, &holder, &pin).await.status, 403);
    sqlx::query("UPDATE members SET is_admin=1 WHERE server='club@home' AND username='alice@member.example:8443'")
        .execute(&holder.db).await.unwrap();
    let list = req("channel_pins", channel, 0, Value::Null);
    assert_eq!(
        call(
            &signer,
            &holder,
            &req("pin_message", message, 3, Value::Null)
        )
        .await
        .status,
        200
    );
    let pins = call(&signer, &holder, &list).await;
    assert_eq!(
        serde_json::from_slice::<Value>(&pins.body).unwrap()[0]["id"],
        message
    );
    assert_eq!(
        call(
            &signer,
            &holder,
            &req("unpin_message", message, 4, Value::Null)
        )
        .await
        .status,
        200
    );
    let poll = req(
        "send_channel_message",
        channel,
        5,
        json!({"content":"","poll":{
            "question":"Lunch?","kind":"single","options":[{"text":"Soup"},{"text":"Salad"}],
            "allow_change":true,"anonymous":false,"show_results":"always"
        }}),
    );
    let posted = call(&signer, &holder, &poll).await;
    assert_eq!(
        posted.status,
        200,
        "{}",
        String::from_utf8_lossy(&posted.body)
    );
    let poll = serde_json::from_slice::<Value>(&posted.body).unwrap();
    let id = poll["id"].as_i64().unwrap();
    let option = poll["poll"]["options"][0]["id"].as_i64().unwrap();
    let cast = req("vote", id, 6, json!({"options":[option]}));
    let vote = call(&signer, &holder, &cast).await;
    assert_eq!(vote.status, 200, "{}", String::from_utf8_lossy(&vote.body));
    assert_eq!(call(&signer, &holder, &cast).await.body, vote.body);
    let view = call(&signer, &holder, &req("get_poll", id, 0, Value::Null)).await;
    assert_eq!(
        serde_json::from_slice::<Value>(&view.body).unwrap()["mine"],
        json!([option])
    );
    let voters = call(&signer, &holder, &req("list_voters", id, 0, Value::Null)).await;
    assert_eq!(voters.status, 200);
    let page = serde_json::from_slice::<Value>(&voters.body).unwrap();
    assert_eq!(
        page["items"][0]["user"]["username"],
        "alice@member.example:8443"
    );
    assert!(page["next"].is_null());
    for (name, key) in [("retract_vote", 7), ("close_poll", 8), ("reopen_poll", 9)] {
        let result = call(&signer, &holder, &req(name, id, key, Value::Null)).await;
        assert_eq!(
            result.status,
            200,
            "{name}: {}",
            String::from_utf8_lossy(&result.body)
        );
    }
    sqlx::query("DELETE FROM members WHERE username='alice@member.example:8443'")
        .execute(&holder.db)
        .await
        .unwrap();
    assert_eq!(call(&signer, &holder, &list).await.status, 404);
    assert_eq!(
        call(&signer, &holder, &req("get_poll", id, 0, Value::Null))
            .await
            .status,
        404
    );
    done(origin, op).await;
    done(holder, hp).await;
}
