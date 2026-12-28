//! Two isolated app databases, the actual signed router, and no network IO.
use super::*;
use crate::{
    api::{
        apps::links::{AppLinkRemote, tests as fixture},
        test_util::{done, site_sets, temp_state},
    },
    db::User,
    instance::Instance,
};
use axum::{
    body::Body,
    http::{Request, header},
};
use prost::Message;
use rchat_fed::{
    call::{Call as FedCall, Signer, sign_call},
    negotiate::Payload,
    pb,
};
use serde_json::json;
use tower::ServiceExt;

async fn push(to: &AppState, signer: &Signer, verb: &str, statement: Vec<u8>) {
    // Pair one legacy sender with one typed sender. This exercises both
    // encodings through the signed router, including the replayed data.
    let format = if signer.origin == "https://sender.example" {
        Payload::Protobuf
    } else {
        Payload::Json
    };
    let statement = rchat_fed::apps::link_payload(format, verb == "Send", statement).unwrap();
    assert_eq!(Payload::detect(&statement), format);
    let method = format!("/rchat.fed.v1.LinksService/{verb}");
    let body = match verb {
        "Offer" => pb::LinksServiceOfferRequest { statement }.encode_to_vec(),
        "Describe" => pb::LinksServiceDescribeRequest { statement }.encode_to_vec(),
        "Accept" => pb::LinksServiceAcceptRequest { statement }.encode_to_vec(),
        "Send" => pb::LinksServiceSendRequest { statement }.encode_to_vec(),
        _ => panic!("unexpected step"),
    };
    let aud = to
        .instance
        .public_url
        .as_ref()
        .unwrap()
        .origin()
        .ascii_serialization();
    let signed = sign_call(
        signer,
        &FedCall {
            aud: &aud,
            method: &method,
            body: &body,
            now: to.clock.unix(),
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
    let result = Box::pin(crate::fed::routes(to.clone()).oneshot(request))
        .await
        .unwrap();
    assert_eq!(result.status(), StatusCode::OK, "{verb}");
}

async fn decision(
    state: &AppState,
    owner: &User,
    app_id: i64,
    peer: &Signer,
    peer_app: i64,
    verb: &str,
) -> Vec<u8> {
    let current = fixture::list(state, owner, app_id, None).await.unwrap();
    assert!(current.remote_review && current.remote && current.owner);
    let link = current.links.first();
    let (mut tx, app, actor, settings) = access(state, owner, app_id).await.unwrap();
    let input = AppLinkRemote {
        id: link.map(|l| l.id),
        name: "registrar".into(),
        peer: peer_app,
        origin: peer.origin.clone(),
        decision: verb.into(),
        revision: app.revision,
        peer_revision: link.map_or(0, |l| l.peer_revision),
        generation: link.map_or(0, |l| l.generation),
    };
    let call = remote::decide(state, &mut tx, &app, &actor, &settings, owner.uid, &input)
        .await
        .unwrap()
        .unwrap();
    tx.commit().await.unwrap();
    call.statement_for_test()
}

async fn pending(state: &AppState) -> String {
    sqlx::query_scalar("SELECT ticket FROM app_link_outbox")
        .fetch_one(&state.db)
        .await
        .unwrap()
}

#[tokio::test]
async fn signed_transfer_needs_a_permit_rechecks_both_sides_and_never_creates_twice() {
    let (a, ap) = temp_state("links_sender").await;
    let (b, bp) = temp_state("links_receiver").await;
    let a = a.with_instance(Instance::ephemeral_at("https://sender.example"));
    let b = b.with_instance(Instance::ephemeral_at("https://receiver.example"));
    for state in [&a, &b] {
        site_sets(
            state,
            json!({"fed":true,"workspace_apps":true,"app_links":true}),
        )
        .await;
    }
    let left = transport::introduce_for_link_test(&a, &b).await;
    let right = transport::introduce_for_link_test(&b, &a).await;
    let fields = json!(["grade", "private", "memo"]);
    let mut source = fixture::source();
    source["links"][0]["sends"][0]["fields"] = fields.clone();
    let mut target = fixture::target();
    target["links"][0]["accepts"][0]["fields"] = fields;
    let (alice, source) = fixture::install(&a, "courses", "alice", source).await;
    let (bob, target) = fixture::install(&b, "registry", "bob", target).await;
    let writer = fixture::member(&a, "courses", "writer").await;
    for (action, verb) in [
        ("offer", "Offer"),
        ("describe", "Describe"),
        ("approve", "Accept"),
    ] {
        let ab = decision(&a, &alice, source, &right, target, action).await;
        let ba = decision(&b, &bob, target, &left, source, action).await;
        push(&b, &left, verb, ab).await;
        push(&a, &right, verb, ba).await;
    }
    let offer = fixture::list(&b, &bob, target, None).await.unwrap().links[0].id;
    fixture::create(&a, &writer, source, "draft", false)
        .await
        .unwrap();
    let queued: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM app_link_outbox")
        .fetch_one(&a.db)
        .await
        .unwrap();
    assert_eq!(queued, 0);
    let id = fixture::create(&a, &writer, source, "final", true)
        .await
        .unwrap();
    let ticket = pending(&a).await;
    let probe = outgoing(&a, &ticket).await.unwrap();
    let wire: Value = serde_json::from_slice(&probe.bytes).unwrap();
    assert_eq!(wire["phase"], "probe");
    assert!(wire.get("values").is_none());
    assert!(!wire.to_string().contains(&id));
    push(&b, &left, "Send", probe.bytes).await;
    assert_eq!(fixture::count(&b, target).await, 0);
    let permit = response(&b, offer, &ticket).await.unwrap();
    push(&a, &right, "Send", permit.bytes).await;
    let data = outgoing(&a, &ticket).await.unwrap();
    let wire: Value = serde_json::from_slice(&data.bytes).unwrap();
    assert_eq!(wire["phase"], "data");
    assert_eq!(wire["values"], json!({"grade":"final"}));
    assert!(!wire.to_string().contains(&id));
    let mut tampered = wire.clone();
    tampered["other_revision"] = json!(77);
    push(&b, &left, "Send", serde_json::to_vec(&tampered).unwrap()).await;
    assert_eq!(fixture::count(&b, target).await, 0);
    push(&b, &left, "Send", data.bytes.clone()).await;
    push(&b, &left, "Send", data.bytes).await;
    assert_eq!(fixture::count(&b, target).await, 1);
    assert_eq!(pending(&a).await, ticket);
    let receipt = response(&b, offer, &ticket).await.unwrap();
    push(&a, &right, "Send", receipt.bytes).await;
    let queued: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM app_link_outbox")
        .fetch_one(&a.db)
        .await
        .unwrap();
    assert_eq!(queued, 0);

    fixture::create(&a, &writer, source, "another", true)
        .await
        .unwrap();
    let ticket = pending(&a).await;
    push(
        &b,
        &left,
        "Send",
        outgoing(&a, &ticket).await.unwrap().bytes,
    )
    .await;
    push(
        &a,
        &right,
        "Send",
        response(&b, offer, &ticket).await.unwrap().bytes,
    )
    .await;
    let in_flight = outgoing(&a, &ticket).await.unwrap();
    sqlx::query("DELETE FROM members WHERE server='courses' AND username='writer'")
        .execute(&a.db)
        .await
        .unwrap();
    assert!(outgoing(&a, &ticket).await.is_err());
    sqlx::query("UPDATE servers SET roles_version=roles_version+1 WHERE name='registry'")
        .execute(&b.db)
        .await
        .unwrap();
    push(&b, &left, "Send", in_flight.bytes).await;
    assert_eq!(fixture::count(&b, target).await, 1);
    done(a, ap).await;
    done(b, bp).await;
}
