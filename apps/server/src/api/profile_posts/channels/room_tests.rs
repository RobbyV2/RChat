use super::*;
use axum::body::to_bytes;
use axum::http::{StatusCode, header};
use serde_json::json;

use crate::api::bridge;
use crate::api::test_util::identity::{app, call};
use crate::api::test_util::{done, site_sets, temp_state};
use crate::db::{NewUser, secret_key};

fn view() -> rooms::RoomView {
    rooms::RoomView {
        id: "published".into(),
        name: "Club & friends".into(),
        color: None,
        members: None,
        channels: vec![rooms::RoomChannel {
            id: "ch/1".into(),
            name: "news".into(),
            kind: "text".into(),
            topic: "do not copy".into(),
            sensitive: false,
            disappear_seconds: None,
            my_perms: (VIEW | HISTORY) as i64,
        }],
    }
}

#[test]
fn only_a_unique_public_text_channel_with_history_has_a_feed() {
    let mut view = view();
    assert!(room_channel(&view, "ch/1").is_ok());
    assert!(room_channel(&view, "unlisted").is_err());
    view.channels[0].my_perms = VIEW as i64;
    assert!(room_channel(&view, "ch/1").is_err());
    view.channels[0].my_perms = (VIEW | HISTORY) as i64;
    view.channels[0].kind = "voice".into();
    assert!(room_channel(&view, "ch/1").is_err());
    view.channels[0].kind = "text".into();
    view.channels[0].sensitive = true;
    assert!(room_channel(&view, "ch/1").is_err());
    view.channels[0].sensitive = false;
    view.channels.push(view.channels[0].clone());
    assert!(room_channel(&view, "ch/1").is_err());
}

async fn render(page: &rooms::RoomPage) -> String {
    let view = view();
    let channel = room_channel(&view, "ch/1").unwrap();
    let response = room_feed("https://chat.example", "site", &view, channel, page);
    assert_eq!(
        response.headers()[header::CACHE_CONTROL],
        "private, no-store"
    );
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "application/rss+xml; charset=utf-8"
    );
    String::from_utf8(
        to_bytes(response.into_body(), 128 * 1024)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap()
}

#[tokio::test]
async fn bridge_rss_links_to_stable_public_messages_without_private_metadata() {
    let message = |id: &str, text: &str| {
        rooms::message(
            json!({
                "id":id, "author":{"id":"peer-key","name":"Peer name"},
                "content":text,"created_at":10,
                "reply_to":{"id":"private-id","content":"quoted secret"}
            }),
            100,
        )
        .unwrap()
    };
    let mut timed = message("timed", "temporary");
    timed.expires_at = Some(200);
    let mut page = rooms::RoomPage {
        messages: vec![
            message("old", "earlier"),
            message("m/1", "<img> ||spoiler text||"),
            timed,
        ],
        next: Some("private-cursor".into()),
    };
    let xml = render(&page).await;
    let guid = "rchat:site:room:published:ch%2F1:m%2F1";
    let link = "https://chat.example/room/published/ch%2F1/#message-m%2F1";
    assert!(xml.contains(guid) && xml.contains(link));
    assert!(xml.contains("Club &amp; friends"));
    assert!(xml.contains("&amp;lt;img&amp;gt; [spoiler]"));
    assert!(xml.find(guid).unwrap() < xml.find("earlier").unwrap());
    for hidden in [
        "temporary",
        "spoiler text",
        "private-id",
        "peer-key",
        "Peer name",
        "quoted secret",
        "private-cursor",
        "do not copy",
    ] {
        assert!(!xml.contains(hidden), "{hidden}");
    }
    page.messages[1].content = "edited".into();
    let updated = render(&page).await;
    assert!(updated.contains(guid) && updated.contains(link) && updated.contains("edited"));
    page.messages.remove(1);
    assert!(!render(&page).await.contains(guid));
}

#[tokio::test]
async fn bridge_rss_requires_an_unassisted_guest_even_for_a_signed_in_caller() {
    let (state, path) = temp_state("rss_publication_gate").await;
    site_sets(&state, json!({"widget_bridge":true})).await;
    NewUser::plain("alice").hash("x").add(&state.db).await;
    sqlx::query("INSERT INTO tokens(token,username,created_at) VALUES($1,'alice',$2)")
        .bind(secret_key("alice"))
        .bind(state.clock.unix())
        .execute(&state.db)
        .await
        .unwrap();
    let publication = bridge::publish(&state.db, "bridge", "private-room", "Club", 50, 1)
        .await
        .unwrap()
        .unwrap();
    let app = app(&state);
    let route = format!("/rooms/{publication}/channels/news/messages.rss?key=ignored");
    let status = || async { call(&app, "GET", &route, "alice", json!(null)).await.0 };
    assert_eq!(status().await, StatusCode::NOT_FOUND);
    sqlx::query("UPDATE room_publications SET read=1 WHERE id=$1")
        .bind(&publication)
        .execute(&state.db)
        .await
        .unwrap();
    // Only a public publication can reach the disconnected bridge.
    assert_eq!(status().await, StatusCode::SERVICE_UNAVAILABLE);
    site_sets(&state, json!({"guests_enabled":false})).await;
    assert_eq!(status().await, StatusCode::UNAUTHORIZED);
    site_sets(
        &state,
        json!({"guests_enabled":true,"public_reading":false}),
    )
    .await;
    assert_eq!(status().await, StatusCode::NOT_FOUND);
    done(state, path).await;
}
