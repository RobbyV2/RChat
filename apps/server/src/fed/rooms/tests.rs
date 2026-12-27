use super::*;
use crate::{
    api::{
        messages,
        test_util::{add_member, done, mem_user, site_sets},
    },
    fed::tests::introduce,
    instance::Instance,
    ws::Hub,
};
use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use rchat_fed::call::{Call, Signer, sign_call};
use std::path::PathBuf;
use tower::ServiceExt;

async fn instance(tag: &str, origin: &str) -> (AppState, PathBuf) {
    let path = db::temp_db_path(tag);
    let db = db::open_keyed(path.to_str()).await.unwrap();
    let state = AppState::new(db, Hub::new(), None, None, Instance::ephemeral_at(origin));
    (state, path)
}

async fn setup(state: &AppState) -> i64 {
    let hash = api::auth::hash_password("a garden password").await.unwrap();
    db::NewUser::plain("owner").hash(&hash).add(&state.db).await;
    let now = state.clock.unix();
    sqlx::query("INSERT INTO servers(name,display_name,creator,created_at,join_messages,leave_messages) VALUES('garden','Garden','owner',$1,0,0)")
        .bind(now).execute(&state.db).await.unwrap();
    add_member(&state.db, "garden", "owner", 1, 0, now).await;
    sqlx::query_scalar(
        "INSERT INTO channels(server,name,created_at) VALUES('garden','general',$1) RETURNING id",
    )
    .bind(now)
    .fetch_one(&state.db)
    .await
    .unwrap()
}

async fn start(state: &AppState) -> Result<String, ApiError> {
    let Json(response) = request_share(state, "a garden password").await?;
    assert_eq!(response.items.len(), 1);
    assert_eq!(response.items[0].state, "offered");
    assert!(response.items[0].last_ok.is_none());
    let id = sqlx::query_scalar("SELECT room FROM fed_rooms WHERE server='garden'")
        .fetch_one(&state.db)
        .await?;
    Ok(id)
}

async fn request_share(state: &AppState, password: &str) -> Result<Json<Partners>, ApiError> {
    let session = reauth::Session {
        user: db::get_user(&state.db, "owner").await?.unwrap(),
        token: "test-owner-session".into(),
        created_at: state.clock.unix(),
    };
    let req = serde_json::from_value(json!({"host":"copy.example","reauth":{"password":password}}))
        .unwrap();
    Box::pin(add_partner(
        State(state.clone()),
        AuthedSession(session),
        Path("garden".into()),
        Json(req),
    ))
    .await
}

async fn call<R: Message + Default + Ranged>(
    state: &AppState,
    signer: &Signer,
    method: &str,
    msg: &impl Message,
) -> R {
    let body = msg.encode_to_vec();
    let origin = state
        .instance
        .public_url
        .as_ref()
        .unwrap()
        .origin()
        .ascii_serialization();
    let signature = sign_call(
        signer,
        &Call {
            aud: &origin,
            method,
            body: &body,
            now: state.clock.unix(),
            jti: random::array().unwrap(),
            stamp: &[],
        },
    );
    let request = Request::post(format!("/fed{method}"))
        .header(header::AUTHORIZATION, signature.authorization)
        .header(header::CONTENT_TYPE, "application/proto")
        .body(Body::from(body))
        .unwrap();
    let result = crate::fed::routes(state.clone())
        .oneshot(request)
        .await
        .unwrap();
    let status = result.status();
    let raw = to_bytes(result.into_body(), BODY).await.unwrap();
    assert_eq!(
        status,
        StatusCode::OK,
        "{method}: {}",
        String::from_utf8_lossy(&raw)
    );
    pb::decode_ranged(&raw, BODY).unwrap()
}

async fn send(state: &AppState, channel: i64, name: &str, content: &str) -> i64 {
    let Json(message) = Box::pin(messages::send_channel_message(
        State(state.clone()),
        Path(channel),
        Authed(mem_user(name, false)),
        Json(serde_json::from_value(json!({"content":content})).unwrap()),
    ))
    .await
    .unwrap();
    message.id
}

async fn exchange(from: &AppState, to: &AppState, signer: &Signer, id: &str) {
    let cursor: i64 = sqlx::query_scalar("SELECT sent FROM fed_rooms WHERE room=$1")
        .bind(id)
        .fetch_one(&from.db)
        .await
        .unwrap();
    let batch = delivery::batch(&from.db, id, cursor).await.unwrap();
    assert!(!batch.ids.is_empty());
    let response: pb::RoomsServicePushResponse =
        call(to, signer, protocol::PUSH, &batch.request).await;
    assert_eq!(
        response.stored, batch.ids,
        "refused {:?}, deferred {:?}",
        response.refused, response.later
    );
    // Losing the reply, then starting a new worker, must leave every event
    // pending. Partial and invalid acknowledgements have the same result.
    let mut partial = response.clone();
    partial.stored.pop();
    assert!(
        delivery::ack(
            &from.db,
            id,
            cursor,
            batch.through,
            &batch.ids,
            partial,
            from.clock.unix()
        )
        .await
        .is_err()
    );
    let again = delivery::batch(&from.db, id, cursor).await.unwrap();
    assert_eq!(again.request.events, batch.request.events);
    let reply = call(to, signer, protocol::PUSH, &again.request).await;
    delivery::ack(
        &from.db,
        id,
        cursor,
        batch.through,
        &batch.ids,
        reply,
        from.clock.unix(),
    )
    .await
    .unwrap();
    assert!(
        delivery::batch(&from.db, id, batch.through)
            .await
            .unwrap()
            .ids
            .is_empty()
    );
}

#[tokio::test]
async fn checkpoints_and_signed_events_replicate_in_both_directions() {
    let (home, hp) = instance("shared_home", "https://home.example").await;
    let (copy, cp) = instance("shared_copy", "https://copy.example").await;
    let channel = setup(&home).await;
    let h = peers::origin("home.example").unwrap();
    assert!(!allowed(&copy.db, &h, Dir::In).await.unwrap());
    for state in [&home, &copy] {
        site_sets(state,json!({"fed":true,"fed_servers_hold":"any","fed_servers_in":"any","fed_servers_out":"any"})).await;
    }
    let home_signer = introduce(&home, &copy).await;
    let copy_signer = introduce(&copy, &home).await;
    db::NewUser::plain("alice").add(&copy.db).await;
    db::NewUser::plain("other").add(&copy.db).await;
    sqlx::query("INSERT INTO fed_joined(username,host,server,state,joined_at,updated_at) VALUES('alice','home.example','garden','active',1,1)")
        .execute(&copy.db).await.unwrap();
    sqlx::query("INSERT INTO fed_people(name,username,host,display_name,profile_at,first_seen,last_seen) VALUES('alice@copy.example','alice','copy.example','Alice',1,1,1)")
        .execute(&home.db).await.unwrap();
    add_member(
        &home.db,
        "garden",
        "alice@copy.example",
        0,
        0,
        home.clock.unix(),
    )
    .await;
    sqlx::query("INSERT INTO server_fed(server,members_in,updated_at) VALUES('garden','any',1)")
        .execute(&home.db)
        .await
        .unwrap();
    let original = send(&home, channel, "owner", "from before sharing").await;
    let _ = Box::pin(api::reactions::add_reaction(
        State(home.clone()),
        Path((original, "\u{2764}".into())),
        Authed(mem_user("owner", false)),
    ))
    .await
    .unwrap();
    let id = start(&home).await.unwrap();
    let offer = delivery::offer(&home.db, &id).await.unwrap();
    let mut bad = offer.clone();
    let mut transfer: Value = serde_json::from_slice(&bad.server).unwrap();
    transfer["cp"]["sum"] = json!("a false checkpoint");
    bad.server = serde_json::to_vec(&transfer).unwrap();
    let declined: pb::OfferResponse = call(&copy, &home_signer, protocol::OFFER, &bad).await;
    assert!(!declined.accepted);
    let accepted: pb::OfferResponse = call(&copy, &home_signer, protocol::OFFER, &offer).await;
    assert!(accepted.accepted, "{}", accepted.reason);
    let retried: pb::OfferResponse = call(&copy, &home_signer, protocol::OFFER, &offer).await;
    assert!(retried.accepted);
    sqlx::query("UPDATE fed_rooms SET state='joining' WHERE room=$1")
        .bind(&id)
        .execute(&home.db)
        .await
        .unwrap();
    let request = delivery::proposal(&copy, &id, &h).await.unwrap().unwrap();
    let mut impostor = request.clone();
    let mut keys: Value = serde_json::from_slice(&impostor.keys).unwrap();
    keys["account"] = json!("owner@home.example");
    impostor.keys = serde_json::to_vec(&keys).unwrap();
    let denied: pb::CustodyResponse = call(&home, &copy_signer, protocol::CUSTODY, &impostor).await;
    assert!(!denied.found);
    let registered: pb::CustodyResponse =
        call(&home, &copy_signer, protocol::CUSTODY, &request).await;
    assert!(registered.found);
    exchange(&home, &copy, &home_signer, &id).await;
    let remote_channel: i64 =
        sqlx::query_scalar("SELECT channel FROM fed_room_channels WHERE room=$1")
            .bind(&id)
            .fetch_one(&copy.db)
            .await
            .unwrap();
    assert!(
        can_read_copy(&copy.db, "garden", "home.example", "alice")
            .await
            .unwrap()
    );
    sqlx::query("INSERT INTO fed_server_policies(service,kind,pattern,policy) VALUES('servers.hold','host','home.example','block')")
        .execute(&copy.db).await.unwrap();
    assert!(
        access::resolve_channel(
            &copy.db,
            remote_channel,
            Some(&mem_user("alice", false)),
            &Proof::none()
        )
        .await
        .is_err()
    );
    sqlx::query(
        "DELETE FROM fed_server_policies WHERE service='servers.hold' AND pattern='home.example'",
    )
    .execute(&copy.db)
    .await
    .unwrap();
    assert!(
        access::resolve_channel(
            &copy.db,
            remote_channel,
            Some(&mem_user("other", false)),
            &Proof::none()
        )
        .await
        .is_err()
    );
    let first:i64=sqlx::query_scalar("SELECT COUNT(*) FROM messages WHERE channel_id=$1 AND author='owner@home.example' AND content='from before sharing'")
        .bind(remote_channel).fetch_one(&copy.db).await.unwrap();
    assert_eq!(first, 1);
    let hearts: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM reactions WHERE username='owner@home.example' AND emoji=$1",
    )
    .bind("\u{2764}\u{fe0f}")
    .fetch_one(&copy.db)
    .await
    .unwrap();
    assert_eq!(hearts, 1);
    // A peer that rolls back to its initial checkpoint must be able to
    // request the entire prefix again, without duplicating hosted messages.
    let sent: i64 = sqlx::query_scalar("SELECT sent FROM fed_rooms WHERE room=$1")
        .bind(&id)
        .fetch_one(&home.db)
        .await
        .unwrap();
    delivery::reconcile(
        &home.db,
        &id,
        sent,
        pb::HeadsResponse {
            found: true,
            ..Default::default()
        },
        home.clock.unix(),
    )
    .await
    .unwrap();
    exchange(&home, &copy, &home_signer, &id).await;
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM messages WHERE channel_id=$1")
        .bind(remote_channel)
        .fetch_one(&copy.db)
        .await
        .unwrap();
    assert_eq!(count, 1);
    let reply = send(&copy, remote_channel, "alice", "reply on my own copy").await;
    exchange(&copy, &home, &copy_signer, &id).await;
    let mirrored:i64=sqlx::query_scalar("SELECT id FROM messages WHERE channel_id=$1 AND author='alice@copy.example' AND content='reply on my own copy'")
        .bind(channel).fetch_one(&home.db).await.unwrap();
    let _ = Box::pin(messages::edit_message(
        State(copy.clone()),
        Path(reply),
        Authed(mem_user("alice", false)),
        Json(serde_json::from_value(json!({"content":"edited"})).unwrap()),
    ))
    .await
    .unwrap();
    exchange(&copy, &home, &copy_signer, &id).await;
    let text: String = sqlx::query_scalar("SELECT content FROM messages WHERE id=$1")
        .bind(mirrored)
        .fetch_one(&home.db)
        .await
        .unwrap();
    assert_eq!(text, "edited");
    // Acknowledgements are dropped and retried by exchange(). Both the
    // positive and negative selections must apply exactly once.
    for selected in [true, false] {
        let owner = Authed(mem_user("owner", false));
        let author = Authed(mem_user("alice", false));
        let reaction = Path((reply, "\u{1f44d}".to_owned()));
        if selected {
            let _ = Box::pin(api::pins::pin_message(
                State(home.clone()),
                Path(mirrored),
                owner,
            ))
            .await
            .unwrap();
            let _ = Box::pin(api::reactions::add_reaction(
                State(copy.clone()),
                reaction,
                author,
            ))
            .await
            .unwrap();
        } else {
            let _ = Box::pin(api::pins::unpin_message(
                State(home.clone()),
                Path(mirrored),
                owner,
            ))
            .await
            .unwrap();
            let _ = Box::pin(api::reactions::remove_reaction(
                State(copy.clone()),
                reaction,
                author,
            ))
            .await
            .unwrap();
        }
        exchange(&home, &copy, &home_signer, &id).await;
        exchange(&copy, &home, &copy_signer, &id).await;
        let pinned_by: Option<String> =
            sqlx::query_scalar("SELECT pinned_by FROM messages WHERE id=$1")
                .bind(reply)
                .fetch_one(&copy.db)
                .await
                .unwrap();
        assert_eq!(
            pinned_by.as_deref(),
            selected.then_some("owner@home.example")
        );
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM reactions WHERE message_id=$1 AND username='alice@copy.example' AND emoji=$2")
            .bind(mirrored).bind("\u{1f44d}").fetch_one(&home.db).await.unwrap();
        assert_eq!(count, i64::from(selected));
    }
    let _ = Box::pin(messages::delete_message(
        State(home.clone()),
        Path(mirrored),
        Authed(mem_user("owner", false)),
    ))
    .await
    .unwrap();
    exchange(&home, &copy, &home_signer, &id).await;
    assert!(
        sqlx::query("SELECT 1 FROM messages WHERE id=$1")
            .bind(reply)
            .fetch_optional(&copy.db)
            .await
            .unwrap()
            .is_none()
    );
    Box::pin(channel_changes(&home, &copy, &home_signer, &id)).await;
    let foreign = peers::origin("stranger.example").unwrap();
    let heads = pb::HeadsRequest {
        room: offer.room.clone(),
        ..Default::default()
    };
    assert_eq!(
        protocol::heads(&copy, &foreign, heads.clone())
            .await
            .err()
            .expect("non-partner must be denied")
            .status(),
        StatusCode::NOT_FOUND
    );
    let left: pb::RoomsServiceLeaveResponse = call(
        &copy,
        &home_signer,
        protocol::LEAVE,
        &pb::RoomsServiceLeaveRequest {
            room: offer.room,
            why: pb::LeaveReason::Stopped as i32,
        },
    )
    .await;
    assert!(left.found);
    let after: pb::HeadsResponse = call(&copy, &home_signer, protocol::HEADS, &heads).await;
    assert!(!after.found);
    let mut tx = db::begin_write(&copy.db).await.unwrap();
    detach(&mut tx, "home.example", "garden", "alice")
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert!(
        access::resolve_channel(
            &copy.db,
            remote_channel,
            Some(&mem_user("alice", false)),
            &Proof::none()
        )
        .await
        .is_err()
    );
    done(home, hp).await;
    done(copy, cp).await;
}

async fn channel_changes(home: &AppState, copy: &AppState, signer: &Signer, room: &str) {
    let account = db::get_user(&home.db, "owner").await.unwrap().unwrap();
    let owner = || Authed(account.clone());
    let Json(created) = Box::pin(api::servers::create_channel(
        State(home.clone()),
        owner(),
        Path("garden".to_owned()),
        Json(serde_json::from_value(json!({"name":"planning"})).unwrap()),
    ))
    .await
    .unwrap();
    exchange(home, copy, signer, room).await;
    let copy_id:i64=sqlx::query_scalar(
        "SELECT k.channel FROM fed_room_channels k JOIN channels c ON c.id=k.channel WHERE k.room=$1 AND c.name='planning'")
        .bind(room).fetch_one(&copy.db).await.unwrap();
    let _ = Box::pin(api::servers::update_channel(
        State(home.clone()),
        owner(),
        Path(created.id),
        Json(
            serde_json::from_value(
                json!({"name":"calendar","topic":"Plan the next meeting", "text_only":true}),
            )
            .unwrap(),
        ),
    ))
    .await
    .unwrap();
    exchange(home, copy, signer, room).await;
    let fields: (String, String, i64) =
        sqlx::query_as("SELECT name,topic,text_only FROM channels WHERE id=$1")
            .bind(copy_id)
            .fetch_one(&copy.db)
            .await
            .unwrap();
    assert_eq!(
        fields,
        ("calendar".into(), "Plan the next meeting".into(), 1)
    );
    // A setting that cannot travel must not be left enabled on one site.
    assert!(
        Box::pin(api::servers::update_channel(
            State(home.clone()),
            owner(),
            Path(created.id),
            Json(serde_json::from_value(json!({"slowmode_seconds":5})).unwrap())
        ))
        .await
        .is_err()
    );
    let slow: i64 = sqlx::query_scalar("SELECT slowmode_seconds FROM channels WHERE id=$1")
        .bind(created.id)
        .fetch_one(&home.db)
        .await
        .unwrap();
    assert_eq!(slow, 0);
    let _ = Box::pin(api::servers::delete_channel(
        State(home.clone()),
        owner(),
        Path(created.id),
    ))
    .await
    .unwrap();
    exchange(home, copy, signer, room).await;
    assert!(
        sqlx::query("SELECT 1 FROM channels WHERE id=$1")
            .bind(copy_id)
            .fetch_optional(&copy.db)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn owner_gate_unsupported_settings_and_atomic_signer() {
    let (state, path) = instance("shared_signer", "https://home.example").await;
    let state = state.with_clock(crate::clock::Clock::fixed(1_800_000_000));
    let channel = setup(&state).await;
    db::NewUser::plain("staff").add(&state.db).await;
    add_member(&state.db, "garden", "staff", 0, 0, state.clock.unix()).await;
    assert!(
        owner(&state, "garden", &mem_user("staff", true))
            .await
            .is_err()
    );
    let disabled = start(&state).await.unwrap_err();
    assert_eq!(disabled.reason().unwrap().kind, ReasonKind::HostNotAllowed);
    site_sets(&state, json!({"fed":true,"fed_servers_hold":"any"})).await;
    let wrong = request_share(&state, "wrong password")
        .await
        .err()
        .expect("wrong password must fail");
    assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(wrong.error(), "Wrong password");
    // The same session must wait between proofs, including after a valid
    // proof when the server settings subsequently prevent sharing.
    let retry = start(&state).await.unwrap_err();
    assert_eq!(retry.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(retry.reason().unwrap().retry_after, Some(3));
    state.clock.advance(3);
    sqlx::query("UPDATE channels SET restrict_view=1 WHERE id=$1")
        .bind(channel)
        .execute(&state.db)
        .await
        .unwrap();
    let restricted = start(&state).await.unwrap_err();
    assert_eq!(restricted.status(), StatusCode::CONFLICT);
    assert_eq!(restricted.error(), store::unsupported().error());
    assert!(
        sqlx::query("SELECT 1 FROM fed_rooms")
            .fetch_optional(&state.db)
            .await
            .unwrap()
            .is_none()
    );
    sqlx::query("UPDATE channels SET restrict_view=0 WHERE id=$1")
        .bind(channel)
        .execute(&state.db)
        .await
        .unwrap();
    state.clock.advance(3);
    let id = start(&state).await.unwrap();
    let (a, b) = tokio::join!(
        Box::pin(send(&state, channel, "owner", "one")),
        Box::pin(send(&state, channel, "owner", "two"))
    );
    assert_ne!(a, b);
    let seq: Vec<i64> = sqlx::query_scalar(
        "SELECT l.seq FROM fed_room_log l JOIN fed_rooms r ON r.room=l.room AND r.owner_ik=l.author
        WHERE l.room=$1 ORDER BY l.position",
    )
    .bind(id)
    .fetch_all(&state.db)
    .await
    .unwrap();
    assert_eq!(seq, (0..seq.len() as i64).collect::<Vec<_>>());
    done(state, path).await;
}
