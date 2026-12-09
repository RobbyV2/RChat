use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, header};

use super::*;
use crate::api::reauth::Session;
use crate::api::test_util::{done, temp_state};

async fn session(state: &AppState, name: &str, token: &str) -> Session {
    crate::db::NewUser::plain(name).add(&state.db).await;
    sqlx::query(
        "INSERT INTO tokens(token, username, created_at, session_id) VALUES($1, $2, $3, $4)",
    )
    .bind(secret_key(token))
    .bind(name)
    .bind(state.clock.unix())
    .bind(format!("{:032x}", name.len()))
    .execute(&state.db)
    .await
    .expect("token");
    Session {
        user: crate::db::get_user(&state.db, name)
            .await
            .expect("load")
            .expect("user"),
        token: token.to_owned(),
        created_at: state.clock.unix(),
    }
}

fn cookie(value: &str) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::COOKIE,
        HeaderValue::from_str(&format!("theme=dark; {value}")).expect("header"),
    );
    headers
}

#[tokio::test]
async fn the_media_cookie_opens_files_for_its_session_only() {
    let (state, path) = temp_state("media_cookie").await;
    let alice = session(&state, "alice", "alice-token").await;
    let Json(issued) = media_cookie(State(state.clone()), AuthedSession(alice))
        .await
        .expect("issued");
    assert!(issued.credential.starts_with("m1."));
    assert!(!issued.credential.contains("alice-token"));
    let reader_of = |headers: HeaderMap| {
        let state = state.clone();
        async move {
            reader(&state, &headers)
                .await
                .expect("read")
                .map(|u| u.username)
        }
    };
    assert_eq!(
        reader_of(cookie(&format!("rchat_media={}", issued.credential))).await,
        Some("alice".to_string())
    );
    assert_eq!(
        reader_of(cookie("rchat_token=alice-token")).await,
        None,
        "the session token in a cookie opens nothing"
    );
    let forged = issued.credential.replace("m1.", "m1.0");
    assert_eq!(
        reader_of(cookie(&format!("rchat_media={forged}"))).await,
        None
    );
    let mut bearer = HeaderMap::new();
    bearer.insert(
        header::AUTHORIZATION,
        HeaderValue::from_static("Bearer alice-token"),
    );
    assert_eq!(reader_of(bearer).await, Some("alice".to_string()));
    let api = crate::api::user_for_token(&state, &issued.credential)
        .await
        .expect("checked");
    assert!(api.is_none(), "the credential is no bearer token");
    sqlx::query("DELETE FROM tokens WHERE username = 'alice'")
        .execute(&state.db)
        .await
        .expect("sign out");
    assert_eq!(
        reader_of(cookie(&format!("rchat_media={}", issued.credential))).await,
        None,
        "it ends with its session"
    );
    done(state, path).await;
}

#[tokio::test]
async fn an_expired_media_cookie_opens_nothing() {
    let (state, path) = temp_state("media_cookie_expired").await;
    let clock = crate::clock::Clock::fixed(1_000_000);
    let state = state.with_clock(clock.clone());
    let bob = session(&state, "bob", "bob-token").await;
    let Json(issued) = media_cookie(State(state.clone()), AuthedSession(bob))
        .await
        .expect("issued");
    assert!(issued.expires_at > 1_000_000 + DAYS * 86_400);
    let value = format!("rchat_media={}", issued.credential);
    assert!(
        reader(&state, &cookie(&value))
            .await
            .expect("read")
            .is_some()
    );
    clock.set(issued.expires_at + 1);
    assert!(
        reader(&state, &cookie(&value))
            .await
            .expect("read")
            .is_none()
    );
    done(state, path).await;
}
