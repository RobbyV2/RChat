use super::*;
use crate::{
    Client, Secret,
    encryption::{files::Files, network::Network},
};
use axum::{
    Json, Router,
    routing::{post, put},
};
use serde_json::{Value, json};
use tokio::{net::TcpListener, sync::mpsc};

#[tokio::test]
async fn a_token_cannot_start_the_account_approval_flow() {
    let client = Client::builder("https://example.invalid")
        .token(Secret::new("token".into()))
        .build()
        .unwrap();
    assert!(matches!(
        client.approved_encryption().await,
        Err(Error::Credential)
    ));
}

fn grant(id: &str, device: Option<&str>) -> api::ConnectedApplication {
    convert(json!({
        "application": {"id":id,"name":"Board","created_at":1,"icon_kind":"none",
            "owners":[],"paused":false,"rev":1,"verified":false},
        "id":3,"devices":0,"granted_at":1,"joins":[],"scopes":[],"servers":[],
        "e2ee_device_id":device,"encrypted_review_until":device.is_none().then_some(100)
    }))
    .unwrap()
}

#[test]
fn require_an_unambiguous_connected_application() {
    assert_eq!(
        connected(vec![grant("board", None)], "Board").unwrap().id,
        3
    );
    assert!(connected(vec![grant("a", None), grant("b", None)], "Board").is_err());
    assert!(connected(vec![], "missing").is_err());
}

#[tokio::test]
async fn approval_changes_and_removal_send_only_the_public_certificate_and_selection() {
    let (sent, mut writes) = mpsc::channel(3);
    let receive = move |Json(body): Json<Value>| {
        let sent = sent.clone();
        async move {
            let (reply, response) = tokio::sync::oneshot::channel::<Value>();
            sent.send((body, reply)).await.unwrap();
            Json(response.await.unwrap())
        }
    };
    let app = Router::new()
        .route("/api/v1/e2ee/application_devices", post(receive.clone()))
        .route("/api/v1/e2ee/application_devices/3", put(receive));
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let site = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let tmp = tempfile::tempdir().unwrap();
    let client = Client::builder(&site)
        .data_dir(tmp.path())
        .build()
        .unwrap()
        .signed(&Secret::new("session".into()))
        .unwrap();
    let native = |name| Native {
        files: Files::open(tmp.path(), &site, name).unwrap(),
        net: Network(client.clone(), None),
    };
    let core = Core::start(native("alice"), true).await.unwrap();
    let owner = core.new_device("alice", false, None).await.unwrap();
    let identity = core.new_identity("alice", 1, false).unwrap();
    core.keep_identity(1).await.unwrap();
    let app = Core::start(native("app"), false).await.unwrap();
    let device = app.new_device("alice", false, None).await.unwrap();
    let keys = ApplicationKeys {
        device_id: device.id,
        signature_pub: device.signature_pub,
        history_pub: device.history_pub,
    };
    let mut dir = Directory {
        identity_pub: Some(identity.identity_pub.clone()),
        identity_seq: Some(1),
        account: None,
        devices: vec![],
        rotations: vec![],
    };
    let request = |chats: Option<&SignedChats>| {
        convert(json!({
            "application":{"id":"board","name":"Board"},"send":true,"keys":keys,
            "review_until":chats.is_none().then_some(100), "chat_list":chats
        }))
        .unwrap()
    };
    assert!(validate_review("alice", &dir, grant("board", None), request(None), 100).is_err());
    assert!(validate_review("alice", &dir, grant("different", None), request(None), 99).is_err());
    let mut current = None;
    let mut cert = None;
    for (seq, indices) in [(1, vec![0]), (2, vec![1]), (3, vec![])] {
        let review = || {
            let grant = grant("board", (seq > 1).then_some(&keys.device_id));
            let mut review =
                validate_review("alice", &dir, grant, request(current.as_ref()), 99).unwrap();
            review.device = owner.id.clone();
            review.limit = 20;
            for i in 1..=2 {
                let group = Chat {
                    group_id: format!("{i:032x}"),
                    channels: vec![],
                };
                review.choices.push(ChatChoice {
                    dm: i,
                    peer: format!("peer{i}"),
                    current: false,
                    group,
                });
            }
            review
        };
        let shown = review();
        let mut changed = review();
        changed.send = !changed.send;
        assert!(submit(&core, &shown, &changed, &indices).await.is_err());
        assert!(shown.selection(&[2]).is_err());
        assert!(shown.selection(&[1, 1]).is_err());
        if seq == 1 {
            assert!(shown.selection(&[]).is_err());
            changed.devices = changed.limit;
            assert!(changed.selection(&indices).is_err());
        }
        let refreshed = review();
        let answer = async {
            let (body, reply) =
                tokio::time::timeout(std::time::Duration::from_secs(10), writes.recv())
                    .await
                    .unwrap()
                    .unwrap();
            let list = if seq == 1 {
                assert_eq!(body["grant"], 3);
                assert_eq!(body["keys"], json!(keys));
                assert_eq!(body.as_object().unwrap().len(), 4);
                cert = Some(convert(&body["cert"]).unwrap());
                &body["chat_list"]
            } else {
                &body
            };
            let chats: SignedChats = convert(list).unwrap();
            assert_eq!(list, &json!(chats));
            assert_eq!(chats.list.seq, seq);
            assert_eq!(chats.list.groups, shown.selection(&indices).unwrap());
            let cert = cert.as_ref().unwrap();
            let checked =
                application::verify("alice", &keys, cert, &chats, &identity.identity_pub).unwrap();
            assert_eq!(checked.application().id, "board");
            if seq == 1 {
                assert_eq!(body["cert"], json!(cert));
            }
            let entry = json!({"id":keys.device_id,"username":"alice","kind":"device",
                "signature_pub":keys.signature_pub,"history_pub":keys.history_pub,
                "state":if indices.is_empty() {"revoked"} else {"active"},
                "created_at":1,"chat_list":chats,"cert":cert});
            reply.send(json!({"device":entry})).unwrap();
            (chats, convert(entry).unwrap())
        };
        let (saved, (chats, entry)) =
            tokio::join!(submit(&core, &shown, &refreshed, &indices), answer);
        saved.unwrap();
        current = Some(chats);
        dir.devices = vec![entry];
    }
    assert!(writes.try_recv().is_err());
    server.abort();
}
