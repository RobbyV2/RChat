use axum::Router;
use rchat_client::{Client, Secret, wire::MediaRef};
use serde_json::{Value, json};

pub(crate) async fn client(app: Router) -> Client {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Client::builder(format!("http://{address}"))
        .token(Secret::new("test-session".into()))
        .build()
        .unwrap()
}

pub(crate) fn media(id: i64, size: i64) -> MediaRef {
    MediaRef::server(
        format!("{id:032x}"),
        "../../report.txt".into(),
        size,
        false,
        None,
    )
}

pub(crate) fn message(id: i64) -> Value {
    json!({
        "id":id, "channel_id":7,
        "author":{"username":"dawn","display_name":"Dawn","avatar_kind":"identicon"},
        "content":"hello","created_at":42,"reply_count":0,"embeds":[],"kind":"user",
        "media":media(id, 2),
    })
}
