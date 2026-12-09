use serde_json::{Value, json};

use super::super::tests::{local_policy, receiver, switch_on};
use super::super::{run_due, signature};
use super::*;
use crate::api::test_util::{done, each_db_keyed, mem_user, site_sets, temp_state};
use crate::db::now;

const ROOM: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
const HOOK: &str = "BBBBBBBBBBBBBBBBBBBBBB";
const URL: &str = "https://93.184.216.34/in";

fn ik() -> String {
    use base64::Engine;
    let key = ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(key.verifying_key().to_bytes())
}

type Refused = (StatusCode, String);

fn refused(ApiError(code, text, _): ApiError) -> Refused {
    (code, text)
}

async fn people(state: &AppState) {
    for name in ["alice", "bob"] {
        crate::db::NewUser::plain(name).add(&state.db).await;
    }
}

async fn create(
    state: &AppState,
    who: &str,
    hook: &str,
    events: &[&str],
) -> Result<P2pOutSecret, Refused> {
    create_out_hook(
        State(state.clone()),
        Authed(mem_user(who, false)),
        Json(NewP2pOut {
            ik: ik(),
            room: ROOM.to_string(),
            hook: hook.to_string(),
            url: URL.to_string(),
            events: events.iter().map(|e| e.to_string()).collect(),
        }),
    )
    .await
    .map(|Json(made)| made)
    .map_err(refused)
}

/// Points the stored webhook at a local receiver, which the URL check of the routes refuses.
async fn aim(state: &AppState, id: i64, port: u16) {
    sqlx::query("UPDATE p2p_out_hooks SET url = $1 WHERE id = $2")
        .bind(format!("http://127.0.0.1:{port}/in"))
        .bind(id)
        .execute(&state.db)
        .await
        .expect("aim");
}

fn said(id: &str, text: &str) -> Value {
    json!({
        "id": id,
        "type": "message.created",
        "message": {
            "id": id,
            "channel_id": "general",
            "author": {"username": ik(), "display_name": "Ann"},
            "content": text,
            "created_at": 5,
        },
    })
}

async fn push(state: &AppState, who: &str, id: i64, events: Vec<Value>) -> Result<i64, Refused> {
    let pushed: P2pOutEvents = serde_json::from_value(json!({ "events": events })).expect("events");
    push_out_events(
        State(state.clone()),
        Authed(mem_user(who, false)),
        Path(id),
        Json(pushed),
    )
    .await
    .map(|Json(done)| done.queued)
    .map_err(refused)
}

async fn log(state: &AppState, who: &str, id: i64) -> Result<Vec<Delivery>, Refused> {
    list_out_deliveries(State(state.clone()), Authed(mem_user(who, false)), Path(id))
        .await
        .map(|Json(list)| list)
        .map_err(refused)
}

#[tokio::test]
async fn room_events_are_queued_once_and_delivered_in_the_shape_a_server_sends() {
    let (state, path) = temp_state("p2p_out_flow").await;
    people(&state).await;
    switch_on(&state.db).await;
    site_sets(&state, json!({"profanity_filter": true})).await;
    let made = create(
        &state,
        "alice",
        HOOK,
        &["message.created", "message.deleted"],
    )
    .await
    .expect("made");
    let id = made.webhook.id;
    assert!(made.secret.starts_with("whsec_"));
    assert_eq!(made.webhook.room, ROOM);
    let (port, seen) = receiver(vec![200, 200]).await;
    aim(&state, id, port).await;

    let gone =
        json!({"id": "ev2", "type": "message.deleted", "channel_id": "general", "ids": ["ev1"]});
    let reacted = json!({"id": "ev3", "type": "reaction.added", "message_id": "ev1", "emoji": "x", "count": 1, "user": {"username": ik(), "display_name": "Ann"}});
    assert_eq!(
        push(
            &state,
            "alice",
            id,
            vec![said("ev1", "fuck this build"), gone.clone(), reacted]
        )
        .await,
        Ok(2),
        "only the subscribed events wait"
    );
    assert_eq!(
        push(&state, "alice", id, vec![said("ev1", "again"), gone]).await,
        Ok(0),
        "an event id is queued once"
    );
    assert_eq!(
        push(&state, "bob", id, vec![said("ev9", "x")]).await,
        Err((StatusCode::NOT_FOUND, "Not found".to_string())),
        "another account hands over nothing"
    );
    assert_eq!(
        log(&state, "bob", id).await.map(|l| l.len()),
        Err((StatusCode::NOT_FOUND, "Not found".to_string()))
    );
    assert_eq!(
        push(
            &state,
            "alice",
            id,
            vec![json!({"id": "e", "type": "ping"})]
        )
        .await
        .map_err(|e| e.0),
        Err(StatusCode::BAD_REQUEST)
    );
    assert_eq!(
        push(
            &state,
            "alice",
            id,
            vec![json!({"id": "e", "type": "message.created"})]
        )
        .await
        .map_err(|e| e.0),
        Err(StatusCode::BAD_REQUEST),
        "a message event needs its message"
    );
    let many: Vec<Value> = (0..51).map(|n| said(&format!("m{n}"), "x")).collect();
    assert_eq!(
        push(&state, "alice", id, many).await,
        Err((
            StatusCode::BAD_REQUEST,
            "At most 50 events at a time".to_string()
        ))
    );

    assert_eq!(
        run_due(&state, &local_policy(), now()).await.expect("run"),
        2,
        "the worker of server webhooks sends them"
    );
    let requests = seen.await.expect("receiver");
    let (headers, body) = &requests[0];
    let sent: Value = serde_json::from_str(body).expect("json");
    let delivery = sent["id"].as_i64().expect("id");
    assert_eq!(
        sent,
        json!({
            "id": delivery,
            "webhook_id": id,
            "type": "message.created",
            "server": ROOM,
            "created_at": sent["created_at"],
            "data": {"message": {
                "id": "ev1",
                "channel_id": "general",
                "thread_root_id": null,
                "author": {"username": ik(), "display_name": "Ann"},
                "content": "fuck this build",
                "created_at": 5,
                "edited_at": null,
            }},
        }),
        "the envelope of a server's delivery, with the room as the server and the text unfiltered"
    );
    assert_eq!(headers["x-webhook-event"], "message.created");
    let stamp: i64 = headers["x-webhook-timestamp"].parse().expect("timestamp");
    assert_eq!(
        headers["x-webhook-signature"],
        signature(&made.secret, stamp, body.as_bytes())
    );
    let second: Value = serde_json::from_str(&requests[1].1).expect("json");
    assert_eq!(
        second["data"],
        json!({"channel_id": "general", "thread_root_id": null, "ids": ["ev1"]})
    );
    let listed = log(&state, "alice", id).await.expect("log");
    assert_eq!(listed.len(), 2);
    assert!(listed.iter().all(|d| d.status == "delivered"));
    let kept: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM p2p_out_deliveries WHERE payload IS NOT NULL OR payload_sealed IS NOT NULL",
    )
    .fetch_one(&state.db)
    .await
    .expect("count");
    assert_eq!(kept, 0, "a finished delivery keeps no content");
    assert_eq!(
        push(&state, "alice", id, vec![said("ev1", "late")]).await,
        Ok(0),
        "a delivered event is still known"
    );
    done(state, path).await;
}

#[tokio::test]
async fn the_owner_manages_the_webhook_and_a_new_one_replaces_it() {
    let (state, path) = temp_state("p2p_out_manage").await;
    let state = state.with_limits(std::sync::Arc::new(crate::limits::Limits {
        p2p_out_hooks_per_account: 1,
        ..Default::default()
    }));
    people(&state).await;
    assert_eq!(
        create(&state, "alice", HOOK, &["message.created"])
            .await
            .map(|_| ()),
        Err((
            StatusCode::FORBIDDEN,
            "Outgoing webhooks are turned off on this instance".to_string()
        )),
        "the refusal a server gets while the instance sends none"
    );
    let listed = list_out_hooks(State(state.clone()), Authed(mem_user("alice", false)))
        .await
        .map(|Json(list)| list)
        .map_err(refused)
        .expect("list");
    assert!(!listed.available);
    switch_on(&state.db).await;
    assert_eq!(
        create(&state, "alice", HOOK, &["nothing"])
            .await
            .map(|_| ())
            .map_err(|e| e.0),
        Err(StatusCode::BAD_REQUEST)
    );
    let made = create(&state, "alice", HOOK, &["message.created"])
        .await
        .expect("made");
    let id = made.webhook.id;
    assert_eq!(
        create(&state, "alice", "CCCC", &["message.created"])
            .await
            .map(|_| ())
            .map_err(|e| e.0),
        Err(StatusCode::BAD_REQUEST),
        "past the webhooks an account keeps"
    );
    assert_eq!(
        push(&state, "alice", id, vec![said("ev1", "x")]).await,
        Ok(1)
    );

    let as_bob = Authed(mem_user("bob", false));
    assert!(
        delete_out_hook(State(state.clone()), as_bob, Path(id))
            .await
            .is_err()
    );
    let patched = update_out_hook(
        State(state.clone()),
        Authed(mem_user("alice", false)),
        Path(id),
        Json(P2pOutPatch {
            url: None,
            events: Some(vec!["member.joined".to_string()]),
            enabled: Some(false),
        }),
    )
    .await
    .map(|Json(hook)| hook)
    .map_err(refused)
    .expect("patch");
    assert_eq!(patched.events, ["member.joined"]);
    assert!(!patched.enabled);
    assert_eq!(
        push(&state, "alice", id, vec![said("ev2", "x")]).await,
        Ok(0),
        "a webhook that is off takes nothing"
    );
    assert_eq!(
        test_out_hook(
            State(state.clone()),
            Authed(mem_user("alice", false)),
            Path(id)
        )
        .await
        .map(|_| ())
        .map_err(refused),
        Err((StatusCode::FORBIDDEN, "This webhook is off".to_string()))
    );
    let reset = reset_out_secret(
        State(state.clone()),
        Authed(mem_user("alice", false)),
        Path(id),
    )
    .await
    .map(|Json(hook)| hook)
    .map_err(refused)
    .expect("reset");
    assert_ne!(reset.secret, made.secret);

    let again = create(&state, "alice", HOOK, &["message.created"])
        .await
        .expect("the same room record gets a new destination");
    assert_eq!(again.webhook.id, id);
    assert!(again.webhook.enabled);
    assert_ne!(again.secret, reset.secret);
    assert_eq!(log(&state, "alice", id).await.expect("log").len(), 0);
    test_out_hook(
        State(state.clone()),
        Authed(mem_user("alice", false)),
        Path(id),
    )
    .await
    .map(|_| ())
    .map_err(refused)
    .expect("test");
    let listed = log(&state, "alice", id).await.expect("log");
    assert_eq!(listed[0].event, "ping");

    site_sets(&state, json!({"p2p": false})).await;
    assert_eq!(
        push(&state, "alice", id, vec![said("ev3", "x")])
            .await
            .map_err(|e| e.0),
        Err(StatusCode::NOT_FOUND)
    );
    site_sets(&state, json!({"p2p": true})).await;
    delete_out_hook(
        State(state.clone()),
        Authed(mem_user("alice", false)),
        Path(id),
    )
    .await
    .map(|_| ())
    .map_err(refused)
    .expect("delete");
    let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM p2p_out_deliveries")
        .fetch_one(&state.db)
        .await
        .expect("count");
    assert_eq!(left, 0);
    done(state, path).await;
}

#[tokio::test]
async fn waiting_deliveries_and_secrets_are_sealed_and_sent() {
    for (state, temp) in each_db_keyed("p2p_out_sealed").await {
        people(&state).await;
        switch_on(&state.db).await;
        let made = create(&state, "alice", HOOK, &["message.created"])
            .await
            .expect("made");
        let id = made.webhook.id;
        let (plain, sealed): (String, Option<Vec<u8>>) =
            sqlx::query_as("SELECT secret, secret_sealed FROM p2p_out_hooks WHERE id = $1")
                .bind(id)
                .fetch_one(&state.db)
                .await
                .expect("secret");
        assert_eq!(plain, "", "no plain copy of the secret");
        assert!(!String::from_utf8_lossy(&sealed.expect("record")).contains(&made.secret));
        crate::api::seal::put_required(
            State(state.clone()),
            Authed(mem_user("root", true)),
            Json(crate::api::seal::RequireReq { on: true }),
        )
        .await
        .map(|_| ())
        .expect("site");
        assert_eq!(
            push(&state, "alice", id, vec![said("ev1", "secret text")]).await,
            Ok(1)
        );
        let (payload, record): (Option<String>, Option<Vec<u8>>) =
            sqlx::query_as("SELECT payload, payload_sealed FROM p2p_out_deliveries")
                .fetch_one(&state.db)
                .await
                .expect("row");
        assert!(payload.is_none(), "no plain copy of a sealed delivery");
        assert!(!String::from_utf8_lossy(&record.expect("record")).contains("secret text"));
        let (port, seen) = receiver(vec![200]).await;
        aim(&state, id, port).await;
        assert_eq!(
            run_due(&state, &local_policy(), now()).await.expect("run"),
            1
        );
        let requests = seen.await.expect("receiver");
        assert!(requests[0].1.contains("secret text"));
        let stamp: i64 = requests[0].0["x-webhook-timestamp"]
            .parse()
            .expect("timestamp");
        assert_eq!(
            requests[0].0["x-webhook-signature"],
            signature(&made.secret, stamp, requests[0].1.as_bytes())
        );
        temp.done(state).await;
    }
}

#[tokio::test]
async fn unknown_events_are_skipped_and_hand_overs_are_capped() {
    let (state, path) = temp_state("p2p_out_cap").await;
    let state = state.with_limits(std::sync::Arc::new(crate::limits::Limits {
        p2p_out_events_per_minute: 3,
        ..Default::default()
    }));
    people(&state).await;
    switch_on(&state.db).await;
    let id = create(&state, "alice", HOOK, &["message.created"])
        .await
        .expect("made")
        .webhook
        .id;
    let newer = json!({"id": "n1", "type": "thread.created", "thread": {"id": "t"}});
    assert_eq!(
        push(&state, "alice", id, vec![newer, said("m1", "hi")]).await,
        Ok(1),
        "a type this instance does not know is skipped, the rest is queued"
    );
    assert_eq!(
        push(&state, "alice", id, vec![said("m2", "x")]).await,
        Ok(1)
    );
    assert_eq!(
        push(&state, "alice", id, vec![said("m3", "x")])
            .await
            .map_err(|e| e.0),
        Err(StatusCode::TOO_MANY_REQUESTS),
        "past P2P_OUT_EVENTS_PER_MINUTE"
    );
    done(state, path).await;
}
