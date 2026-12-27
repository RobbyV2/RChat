use super::*;
use crate::{
    api::{
        Authed,
        letters::forward::{ForwardItem, ForwardReq, send},
        test_util::{done, temp_state},
    },
    db::{self, letters},
    fed::{mixed, tests::introduce},
    instance::Instance,
};
use axum::{Json, extract::State, http::HeaderMap};
use prost::Message;

#[tokio::test]
async fn plain_forward_lands_only_with_the_forwarders_signed_snapshots() {
    let (sender, s) = temp_state("plain_forward_sender").await;
    let (recipient, r) = temp_state("plain_forward_receiver").await;
    let sender = sender.with_instance(Instance::ephemeral_at("https://sender.example"));
    let recipient = recipient.with_instance(Instance::ephemeral_at("https://receiver.example"));
    for name in ["alice", "bob", "hidden"] {
        db::NewUser::plain(name).add(&sender.db).await;
    }
    db::NewUser::plain("carol").add(&recipient.db).await;
    let source = letters::create(
        &sender.db,
        "alice",
        &letters::SendInput {
            to: vec!["bob".into()],
            cc: vec![],
            bcc: vec!["hidden".into()],
            subject: "Original".into(),
            body: "Selected words".into(),
            files: vec![],
        },
        None,
        1,
    )
    .await
    .unwrap();
    let bob = db::get_user(&sender.db, "bob").await.unwrap().unwrap();
    let Json(created) = send(
        State(sender.clone()),
        Authed(bob),
        HeaderMap::new(),
        Json(ForwardReq {
            carrier: None,
            salt: None,
            items: vec![ForwardItem {
                cid: source.cid.clone(),
                id: source.id.clone(),
            }],
            history: false,
            files: false,
            to: vec![],
            cc: vec![],
            bcc: vec!["carol@receiver.example".into()],
            subject: "Enclosed".into(),
            body: String::new(),
        }),
    )
    .await
    .unwrap();
    let bytes: Vec<u8> = sqlx::query_scalar("SELECT body FROM letter_outbox WHERE msg=$1")
        .bind(&created.id)
        .fetch_one(&sender.db)
        .await
        .unwrap();
    let out: letters::RemoteBundle = serde_json::from_slice(&bytes).unwrap();
    let request = DeliverRequest::decode(out.core.as_slice()).unwrap();
    assert_eq!(request.objects.len(), 1);
    assert_eq!(request.snapshots.len(), 1);
    assert_eq!(request.rcpt[0].via(), pb::Via::Bcc);
    assert!(!String::from_utf8_lossy(&request.snapshots[0].core).contains("hidden"));
    assert!(!String::from_utf8_lossy(&request.objects[0].core).contains("carol"));
    let _signer = introduce(&sender, &recipient).await;
    let origin = peers::origin("sender.example").unwrap();
    let check = |req: &DeliverRequest| {
        let request = req.clone();
        let state = recipient.clone();
        let issuer = origin.clone();
        async move { mixed::validate(&state, &issuer, &request).await }
    };
    check(&request).await.unwrap();
    let mut missing = request.clone();
    missing.snapshots.clear();
    assert!(check(&missing).await.is_err());
    let mut changed = request.clone();
    changed.snapshots[0].core[0] ^= 1;
    assert!(check(&changed).await.is_err());
    let mut substituted = request.clone();
    substituted.snapshots[0].seal = request.objects[0].seal.clone();
    assert!(check(&substituted).await.is_err());
    let mut duplicate = request.clone();
    duplicate.snapshots.push(request.snapshots[0].clone());
    assert!(check(&duplicate).await.is_err());
    mixed::land(
        &recipient,
        &origin,
        &request,
        &request.rcpt[0],
        &request.objects[0],
    )
    .await
    .unwrap();
    let pending = letters::thread(&recipient.db, "carol", &created.cid, 2)
        .await
        .unwrap()
        .unwrap();
    assert!(pending.messages[0].request);
    assert!(pending.messages[0].snapshots.is_empty());
    assert!(
        letters::accept_request(&recipient.db, "carol", &created.cid)
            .await
            .unwrap()
    );
    let accepted = letters::thread(&recipient.db, "carol", &created.cid, 3)
        .await
        .unwrap()
        .unwrap();
    let copy = &accepted.messages[0];
    assert_eq!(copy.reasons, "bcc");
    assert!(copy.bcc.is_empty());
    assert_eq!(copy.snapshots[0].body, "Selected words");
    assert_eq!(copy.snapshots[0].forwarder, "bob@sender.example");
    assert_eq!(copy.snapshots[0].author, "alice@sender.example");
    assert!(
        letters::thread(&recipient.db, "carol", &source.cid, 3)
            .await
            .unwrap()
            .is_none()
    );
    done(sender, s).await;
    done(recipient, r).await;
}
