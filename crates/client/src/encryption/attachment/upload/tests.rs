use super::*;
use axum::{
    Json, Router,
    body::Bytes,
    extract::Query,
    http::StatusCode,
    routing::{get, post},
};
use rchat_crypto::hash::sha256;
use serde_json::json;
use std::{
    collections::HashMap,
    io::{Seek, Write},
    sync::Mutex,
};

fn source(data: &[u8]) -> Result<Source> {
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(data).unwrap();
    file.rewind().unwrap();
    Source::prepare(file, data.len() as u64)
}

async fn client(app: Router) -> Client {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = app.route(
        "/api/v1/pow/status",
        get(|| async {
            (
                StatusCode::NOT_FOUND,
                Json(json!({"error":"Disabled","reason":{"kind":"off_site","control":"pow"}})),
            )
        }),
    );
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Client::builder(format!("http://{address}"))
        .token(Secret::new("test-session".into()))
        .build()
        .unwrap()
}

#[test]
fn photos_lose_details_before_sealing_and_invalid_photos_are_refused() {
    let mut photo = source(b"GIF89a\x01\0\x01\0\0\0\0!\xfe\x03GPS\0;").unwrap();
    let mut output = Vec::new();
    photo.data.read_to_end(&mut output).unwrap();
    assert_eq!(output, b"GIF89a\x01\0\x01\0\0\0\0;");
    assert_eq!(photo.size, output.len() as u64);
    assert!(source(b"GIF89a").is_err());
}

#[tokio::test]
async fn only_an_open_unblocked_dm_on_the_signed_in_account_can_transfer_files() {
    let app = Router::new()
        .route("/api/v1/dms",get(|Query(q):Query<HashMap<String,i64>>| async move {
            let id = q["ids"];
            let username = if id == 2 {"blocked"} else {"dawn"};
            Json(json!([{
                "id":if id == 4 {5} else {id}, "closed":id == 3, "friend":false, "is_self":false,
                "other":{"username":username,"display_name":username,"avatar_kind":"identicon"},
                "seal":{"on":true,"forced":true}
            }]))
        }))
        .route("/api/v1/blocks/usernames",get(|| async { Json(json!(["blocked"])) }));
    let token = client(app).await;
    assert!(matches!(
        check_access(&token, 1).await,
        Err(Error::Credential)
    ));
    let signed = token.signed(&Secret::new("session".into())).unwrap();
    check_access(&signed, 1).await.unwrap();
    for id in 2..=4 {
        assert!(matches!(
            check_access(&signed, id).await,
            Err(Error::Attachment)
        ));
    }
}

#[tokio::test]
async fn only_neutral_padded_ciphertext_is_uploaded_and_authenticated_files_round_trip() {
    let captured = Arc::new(Mutex::new(Vec::new()));
    let sent = captured.clone();
    let served = captured.clone();
    let app = Router::new()
        .route(
            "/api/v1/media",
            post(
                move |Query(query): Query<HashMap<String, String>>, body: Bytes| async move {
                    assert_eq!(query["e2ee"], "1");
                    assert_eq!(query["place"], "d:9");
                    assert!(
                        !body
                            .windows(10)
                            .any(|w| w == b"secret.txt" || w == b"my private")
                    );
                    let at = body.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
                    let head = std::str::from_utf8(&body[..at]).unwrap();
                    assert!(head.contains("filename=\"file\""));
                    assert!(head.contains("application/octet-stream"));
                    let size = (body.len() - at) / SEALED_CHUNK * SEALED_CHUNK;
                    *sent.lock().unwrap() = body[at..at + size].to_vec();
                    Json(MediaRef::server(
                        "ab".repeat(16),
                        "file".into(),
                        size as i64,
                        false,
                        None,
                    ))
                },
            ),
        )
        .route(
            "/api/v1/media/{id}",
            get(move || async move { served.lock().unwrap().clone() }),
        );
    let client = client(app).await;
    for data in [
        Vec::new(),
        b"my private notes".to_vec(),
        vec![8; FILE_CHUNK + 1],
    ] {
        let layout = Layout::new(data.len() as u64).unwrap();
        assert!(matches!(
            source(&data)
                .unwrap()
                .upload(&client, 9, "secret.txt", layout.sealed_size() - 1)
                .await,
            Err(Error::TooLarge)
        ));
        let file = source(&data)
            .unwrap()
            .upload(&client, 9, "secret.txt", layout.sealed_size())
            .await
            .unwrap();
        let sealed = captured.lock().unwrap().clone();
        assert_eq!(sealed.len() as u64, layout.sealed_size());
        assert_eq!(
            rchat_e2ee::derive::open_file(
                &decode::<32>(&file.key).unwrap(),
                &decode::<8>(&file.prefix).unwrap(),
                &sealed,
                file.size
            )
            .unwrap(),
            data
        );
        assert_eq!(file.sha256, codec::hex(&sha256(&data)));
        let inner = serde_json::to_vec(&json!({"text":"caption","file":file})).unwrap();
        let mut file = MessageBody::parse(&inner, true).unwrap().file.unwrap();
        let mut media = MediaRef::server(
            "ab".repeat(16),
            "file".into(),
            sealed.len() as i64,
            false,
            Some(10),
        );
        assert!(file.layout(&media, 9).is_some());
        assert!(file.layout(&media, 10).is_none());
        media.id = "cd".repeat(16);
        assert!(file.layout(&media, 9).is_none());
        media.id = "ab".repeat(16);
        media.size = Some(1);
        assert!(file.layout(&media, 9).is_none());
        let mut opened = Vec::new();
        file.download(
            &client,
            layout,
            || true,
            async |block| {
                opened.extend_from_slice(&block);
                Ok(())
            },
        )
        .await
        .unwrap();
        assert_eq!(opened, data);
        assert!(
            file.download(&client, layout, || false, async |_| Ok(()))
                .await
                .is_err()
        );
        let original = std::mem::replace(&mut file.sha256, "00".repeat(32));
        assert!(
            file.download(&client, layout, || true, async |_| Ok(()))
                .await
                .is_err()
        );
        file.sha256 = original;
        captured.lock().unwrap()[0] ^= 1;
        assert!(
            file.download(&client, layout, || true, async |_| Ok(()))
                .await
                .is_err()
        );
        captured.lock().unwrap().pop();
        assert!(
            file.download(&client, layout, || true, async |_| Ok(()))
                .await
                .is_err()
        );
    }
}
