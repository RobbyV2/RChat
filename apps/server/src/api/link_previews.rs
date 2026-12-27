use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use tokio::time::Instant;

use axum::Json;
use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::{StatusCode, header};
use axum::response::Response;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use tokio::sync::Semaphore;
use url::Url;
use utoipa::{IntoParams, ToSchema};

use crate::api::access::switches::Switches;
use crate::api::lookup::{self, LookupClass};
use crate::api::{ApiError, ApiErrorBody, Authed};
#[cfg(test)]
use crate::db::now;
use crate::db::{Db, pool_key};
use crate::limits::bucket::{self, Keyed};
use crate::net_guard::Policy;
use crate::state::AppState;
use rchat_content::links;
use rchat_settings::features::AssetPreviews;

/// How long an image key from `POST /api/v1/link_previews` stays valid.
const KEY_SECS: i64 = 120;
/// Image requests per account per minute.
const IMAGES_PER_MINUTE: u32 = 60;
/// Most images fetched at once for senders by this process.
const FETCHES_MAX: usize = 4;
const FETCH_WAIT: Duration = Duration::from_secs(2);
/// Images kept in memory for a repeated request, by count and total bytes.
const HELD_MAX: usize = 64;
const HELD_BYTES: usize = 16 * 1024 * 1024;
const HELD_FOR: Duration = Duration::from_secs(600);

static IMAGES: LazyLock<Keyed> = LazyLock::new(|| {
    Keyed::new(
        bucket::Policy::Window {
            limit: IMAGES_PER_MINUTE,
            window: Duration::from_secs(60),
        },
        100_000,
    )
});
static FETCHES: LazyLock<Arc<Semaphore>> = LazyLock::new(|| Arc::new(Semaphore::new(FETCHES_MAX)));

type HeldImage = (Instant, &'static str, axum::body::Bytes);

static HELD: LazyLock<Mutex<HashMap<[u8; 32], HeldImage>>> = LazyLock::new(Default::default);

/// The links to build previews for.
#[derive(Deserialize, ToSchema)]
pub struct LinkPreviewsReq {
    /// Up to 3 `http(s)` links, as written in the message.
    #[schema(example = json!(["https://example.com/article"]))]
    pub(crate) urls: Vec<String>,
}

/// The preview of one link, for the sender to carry in a message.
#[derive(Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct LinkPreview {
    /// The link without credentials, fragment and secret query parameters. It matches the link
    /// in the message when cleaned the same way.
    #[schema(example = "https://example.com/article")]
    pub url: String,
    /// The page's site name, at most 200 characters.
    pub site_name: Option<String>,
    /// The page's title, at most 300 characters.
    pub title: Option<String>,
    /// The page's description, at most 600 characters.
    pub description: Option<String>,
    /// The path of the page's picture on this instance
    /// (`/api/v1/link_previews/image?k=...`), valid for 120 seconds for the account that asked.
    /// `null` when the page names no picture.
    pub image: Option<String>,
}

/// The key of a preview picture.
#[derive(Deserialize, IntoParams)]
pub struct ImageQuery {
    /// The key from `LinkPreview.image`.
    k: String,
}

fn off() -> ApiError {
    ApiError::off_site(
        StatusCode::NOT_FOUND,
        "Link previews are turned off on this site",
        &rchat_settings::items::FEATURE_LINK_PREVIEWS,
    )
}

fn not_found() -> ApiError {
    crate::api::access::missing(crate::api::access::Missing::Image)
}

async fn mac(db: &Db, username: &str, until: i64, source: &str) -> Result<Hmac<Sha256>, ApiError> {
    let pepper = crate::db::pepper(db).await?;
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(&pepper).map_err(ApiError::internal)?;
    mac.update(format!("link-preview-image\n{username}\n{until}\n{source}").as_bytes());
    Ok(mac)
}

/// A key naming the picture at `source` for `username` until `until`.
async fn image_key(db: &Db, username: &str, until: i64, source: &str) -> Result<String, ApiError> {
    let tag = mac(db, username, until, source).await?.finalize();
    Ok(format!(
        "{until}.{}.{}",
        URL_SAFE_NO_PAD.encode(source),
        hex::encode(tag.into_bytes())
    ))
}

/// The picture address a key names, when the key is `username`'s and still valid.
async fn keyed_source(
    db: &Db,
    username: &str,
    key: &str,
    at: i64,
) -> Result<Option<Url>, ApiError> {
    let mut parts = key.splitn(3, '.');
    let (Some(until), Some(source), Some(tag)) = (parts.next(), parts.next(), parts.next()) else {
        return Ok(None);
    };
    let (Ok(until), Ok(source), Ok(tag)) = (
        until.parse::<i64>(),
        URL_SAFE_NO_PAD.decode(source),
        hex::decode(tag),
    ) else {
        return Ok(None);
    };
    let Ok(source) = String::from_utf8(source) else {
        return Ok(None);
    };
    if until <= at
        || mac(db, username, until, &source)
            .await?
            .verify_slice(&tag)
            .is_err()
    {
        return Ok(None);
    }
    Ok(Url::parse(&source).ok())
}

async fn previews_with(
    state: &AppState,
    username: &str,
    urls: &[String],
    policy: &Policy,
) -> Result<Vec<LinkPreview>, ApiError> {
    let db = &state.db;
    if urls.len() > links::MAX_URLS {
        return Err(ApiError::invalid("At most 3 links at a time", "urls"));
    }
    let switches = Switches::site(&super::access_profiles::content::previews(db, username).await?);
    let previews = switches.part::<AssetPreviews>().ok_or_else(off)?;
    let mut out: Vec<LinkPreview> = Vec::new();
    for raw in urls {
        let Some(url) = links::normalize(raw) else {
            continue;
        };
        if out.iter().any(|p| p.url == url) {
            continue;
        }
        let Some(card) =
            super::embeds::sender_card(&previews, &state.instance, db, &url, policy).await
        else {
            continue;
        };
        let image = match card.image_url.filter(|_| card.video.is_none()) {
            Some(source) => Some(format!(
                "/api/v1/link_previews/image?k={}",
                image_key(db, username, state.clock.unix() + KEY_SECS, &source).await?
            )),
            None => None,
        };
        out.push(LinkPreview {
            url,
            site_name: card.site_name,
            title: card.title,
            description: card.description,
            image,
        });
    }
    Ok(out)
}

fn held(key: &[u8; 32], at: Instant) -> Option<(&'static str, axum::body::Bytes)> {
    let map = HELD.lock().ok()?;
    let (since, mime, bytes) = map.get(key)?;
    (at.duration_since(*since) < HELD_FOR).then(|| (*mime, bytes.clone()))
}

fn hold(key: [u8; 32], mime: &'static str, bytes: axum::body::Bytes, at: Instant) {
    if let Ok(mut map) = HELD.lock() {
        map.retain(|_, (since, _, _)| at.duration_since(*since) < HELD_FOR);
        let size =
            |map: &HashMap<[u8; 32], HeldImage>| map.values().map(|v| v.2.len()).sum::<usize>();
        if map.len() >= HELD_MAX || size(&map) + bytes.len() > HELD_BYTES {
            map.clear();
        }
        if bytes.len() <= HELD_BYTES {
            map.insert(key, (at, mime, bytes));
        }
    }
}

async fn image_with(
    state: &AppState,
    username: &str,
    key: &str,
    policy: &Policy,
) -> Result<Response, ApiError> {
    let db = &state.db;
    let limited = format!("{}\n{username}", pool_key(db));
    if !IMAGES.take(&limited, 1.0, Instant::now()) {
        return Err(crate::api::budget::slow_down());
    }
    let switches = Switches::site(&super::access_profiles::content::previews(db, username).await?);
    switches.part::<AssetPreviews>().ok_or_else(not_found)?;
    let source = keyed_source(db, username, key, state.clock.unix())
        .await?
        .ok_or_else(not_found)?;
    let cache = super::embeds::link_key(&format!("{}\n{source}", pool_key(db)));
    let (mime, bytes) = match held(&cache, Instant::now()) {
        Some(hit) => hit,
        None => {
            let permit = tokio::time::timeout(FETCH_WAIT, FETCHES.clone().acquire_owned())
                .await
                .ok()
                .and_then(Result::ok)
                .ok_or_else(not_found)?;
            let fetched = tokio::time::timeout(
                Duration::from_secs(10),
                super::preview_images::fetch_image(&source, policy),
            )
            .await;
            drop(permit);
            let (mime, data) = match fetched {
                Ok(Ok(found)) => found,
                Ok(Err(e)) => {
                    tracing::debug!("sender preview image skipped: {e}");
                    return Err(not_found());
                }
                Err(_) => return Err(not_found()),
            };
            let bytes = axum::body::Bytes::from(data);
            hold(cache, mime, bytes.clone(), Instant::now());
            (mime, bytes)
        }
    };
    Response::builder()
        .header(header::CACHE_CONTROL, "private, no-store")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; sandbox",
        )
        .header(header::REFERRER_POLICY, "no-referrer")
        .header(header::CONTENT_TYPE, mime)
        .header(header::CONTENT_LENGTH, bytes.len())
        .body(Body::from(bytes))
        .map_err(ApiError::internal)
}

/// Build link previews to send with a message
///
/// For a message this instance does not carry (a peer-to-peer room or direct message): your
/// app asks for the previews of the links you chose and puts them into the message itself, so
/// nobody who reads it asks any server. The instance learns the links you send here.
///
/// Each link is cleaned like the links of a posted message (credentials, fragment and secret
/// query parameters dropped). Links to this instance, invite links and links that look like a
/// credential or a one-time action get no preview and are left out of the answer, as are pages
/// that could not be read. Text is returned as the page wrote it: the profanity filter does not
/// run. Nothing is stored: a page already previewed for a posted message is answered from that
/// cache, anything else is fetched and kept in memory for up to an hour.
///
/// Needs an account (guests are refused). It touches no server, channel or message, so no
/// access check applies. Counts against your search lookups (`LOOKUP_SEARCH_PER_MINUTE`).
#[utoipa::path(post, path = "/api/v1/link_previews", tag = "Messages", request_body = LinkPreviewsReq, responses((status = 200, description = "The previews that could be built, in the order asked", body = [LinkPreview]), (status = 400, description = "`At most 3 links at a time`. Malformed JSON or a missing `Content-Type` give plain-text 400/415 framework errors", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Link previews are turned off on this site`", body = ApiErrorBody), (status = 422, description = "The body is not valid for this schema (plain-text framework error)", content_type = "text/plain", body = String), (status = 429, description = "`Too many lookups. Try again later.` past your search lookups, or the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn link_previews(
    State(state): State<AppState>,
    Authed(user): Authed,
    Json(req): Json<LinkPreviewsReq>,
) -> Result<Json<Vec<LinkPreview>>, ApiError> {
    lookup::take_for(&state, LookupClass::Search, Some(&user)).await?;
    let policy = super::embeds::preview_policy();
    Ok(Json(
        previews_with(&state, &user.username, &req.urls, &policy).await?,
    ))
}

/// Get the picture of a link preview you asked for
///
/// Serves the path in `LinkPreview.image`. The instance fetches up to 5 MiB from a public
/// address and recognizes PNG, JPEG, GIF and WebP from their bytes, within the pixel and side
/// limits of preview images. The response has the sniffed content type, `nosniff` and a
/// sandboxing content security policy. Nothing is stored.
///
/// Only the account the key was made for may use it, for 120 seconds. It touches no server,
/// channel or message, so no access check applies. At most 60 requests per minute per account.
#[utoipa::path(get, path = "/api/v1/link_previews/image", tag = "Messages", params(ImageQuery), responses((status = 200, description = "Image bytes, `Cache-Control: private, no-store`"), (status = 400, description = "Missing `k` (plain-text framework error)", content_type = "text/plain", body = String), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Image not found`: link previews are off, the key is not yours, is malformed or ran out, or the image could not be fetched or is not an accepted image; identical responses", body = ApiErrorBody), (status = 429, description = "`Too many attempts. Try again later` past the image requests of your account, or the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn link_preview_image(
    State(state): State<AppState>,
    Authed(user): Authed,
    Query(q): Query<ImageQuery>,
) -> Result<Response, ApiError> {
    let policy = super::embeds::preview_policy();
    image_with(&state, &user.username, &q.k, &policy).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::embeds::tests::elsewhere;
    use crate::api::preview_images::fake::{png, response, upstream};
    use crate::api::test_util::{done, mem_user, temp_state};
    use crate::api::{Settings, SettingsExt as _};
    use sqlx::Row;

    const PAGE: &[u8] = b"<html><head><title>A  damn title</title><meta property=\"og:site_name\" content=\"Site\"><meta property=\"og:description\" content=\"About\"><meta property=\"og:image\" content=\"/pic.png\"></head></html>";

    async fn count(db: &Db, sql: &'static str) -> i64 {
        sqlx::query(sql)
            .fetch_one(db)
            .await
            .expect("count")
            .try_get(0)
            .expect("n")
    }

    async fn cards(db: &Db) -> i64 {
        count(db, "SELECT COUNT(*) FROM embeds").await
    }

    async fn pictures(db: &Db) -> i64 {
        count(db, "SELECT COUNT(*) FROM preview_images").await
    }

    async fn switch(db: &Db, on: &str) {
        sqlx::query("INSERT INTO settings(key, value) VALUES('asset_previews', $1) ON CONFLICT(key) DO UPDATE SET value = excluded.value")
            .bind(on)
            .execute(db)
            .await
            .expect("setting");
        Settings::forget(db);
    }

    #[tokio::test]
    async fn previews_are_built_without_rows_and_left_unfiltered() {
        let (state, path) = temp_state("sender_previews").await;
        let state = elsewhere(state);
        let page = upstream(response(
            "200 OK",
            &[("content-type", "text/html".to_string())],
            PAGE,
        ))
        .await;
        let policy = page.policy();
        let asked = vec![format!("{}?token=x&id=3#top", page.url("/article"))];
        let got = previews_with(&state, "alice", &asked, &policy)
            .await
            .expect("previews");
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].url, page.url("/article?id=3"));
        assert_eq!(got[0].site_name.as_deref(), Some("Site"));
        assert_eq!(got[0].title.as_deref(), Some("A  damn title"));
        assert_eq!(got[0].description.as_deref(), Some("About"));
        assert!(
            got[0]
                .image
                .as_deref()
                .is_some_and(|i| i.starts_with("/api/v1/link_previews/image?k="))
        );
        let again = previews_with(&state, "alice", &asked, &policy)
            .await
            .expect("again");
        assert_eq!(again[0].title, got[0].title);
        assert_eq!(page.hits(), 1, "the second answer comes from memory");
        assert_eq!(cards(&state.db).await, 0);
        assert_eq!(pictures(&state.db).await, 0);
        done(state, path).await;
    }

    #[tokio::test]
    async fn stored_cards_are_read_and_refused_links_are_left_out() {
        let (state, path) = temp_state("sender_previews_refused").await;
        let page = upstream(response(
            "200 OK",
            &[("content-type", "text/html".to_string())],
            PAGE,
        ))
        .await;
        let policy = page.policy();
        sqlx::query("INSERT INTO embeds(url, site_name, title, description, image_url, fetched_at) VALUES('https://stored.example/a', NULL, 'Stored', NULL, NULL, $1)")
            .bind(now())
            .execute(&state.db)
            .await
            .expect("cached");
        let state = elsewhere(state);
        let asked = vec![
            "https://stored.example/a".to_string(),
            page.url("/invite/abc"),
            page.url("/reset/now"),
            "https://chat.example/@zed".to_string(),
        ];
        assert!(
            previews_with(&state, "alice", &asked, &policy)
                .await
                .is_err(),
            "four links are too many"
        );
        let got = previews_with(&state, "alice", &asked[..3], &policy)
            .await
            .expect("previews");
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].title.as_deref(), Some("Stored"));
        assert_eq!(got[0].image, None);
        let own = previews_with(&state, "alice", &asked[3..], &policy)
            .await
            .expect("own");
        assert!(own.is_empty());
        assert_eq!(page.hits(), 0, "nothing refused is fetched");
        assert_eq!(cards(&state.db).await, 1);
        done(state, path).await;
    }

    #[tokio::test]
    async fn a_link_past_the_length_limit_is_never_fetched() {
        let (state, path) = temp_state("sender_previews_long").await;
        let state = elsewhere(state);
        let page = upstream(response(
            "200 OK",
            &[("content-type", "text/html".to_string())],
            PAGE,
        ))
        .await;
        let policy = page.policy();
        let long = page.url(&format!("/article/{}", "a".repeat(links::URL_MAX)));
        let got = previews_with(&state, "alice", std::slice::from_ref(&long), &policy)
            .await
            .expect("previews");
        assert!(got.is_empty());
        assert_eq!(page.hits(), 0, "a long link is left out before any fetch");
        assert!(!super::super::embeds::tests::failed_lately_for(&long));
        let short = previews_with(&state, "alice", &[page.url("/article")], &policy)
            .await
            .expect("short");
        assert_eq!(short.len(), 1);
        done(state, path).await;
    }

    #[tokio::test]
    async fn sender_previews_and_issued_image_keys_follow_the_current_profile() {
        use crate::api::ReasonKind;
        use crate::api::access_profiles::content::tests::{assign, exception};

        let (state, path) = temp_state("sender_profile").await;
        let state = elsewhere(state);
        let db = &state.db;
        crate::db::NewUser::plain("alice").add(db).await;
        let page = upstream(response(
            "200 OK",
            &[("content-type", "text/html".into())],
            PAGE,
        ))
        .await;
        let policy = page.policy();
        let asked = [page.url("/article")];
        let key = image_key(
            db,
            "alice",
            state.clock.unix() + KEY_SECS,
            &page.url("/pic.png"),
        )
        .await
        .unwrap();
        assign(db, "alice", &[("asset_previews", "false")]).await;
        let denied = previews_with(&state, "alice", &asked, &policy)
            .await
            .unwrap_err();
        assert_eq!(denied.status(), StatusCode::NOT_FOUND);
        assert_eq!(denied.reason().unwrap().kind, ReasonKind::OffAccount);
        assert!(image_with(&state, "alice", &key, &policy).await.is_err());
        assert_eq!(page.hits(), 0);
        switch(db, "0").await;
        exception(db, "alice", "asset_previews", "true").await;
        assert_eq!(
            previews_with(&state, "alice", &asked, &policy)
                .await
                .unwrap()
                .len(),
            1
        );
        assert_eq!(page.hits(), 1);
        done(state, path).await;
    }

    #[tokio::test]
    async fn the_switch_turns_previews_off() {
        let (state, path) = temp_state("sender_previews_off").await;
        switch(&state.db, "0").await;
        let policy = Policy::previews();
        let refused = previews_with(
            &state,
            "alice",
            &["https://a.example/".to_string()],
            &policy,
        )
        .await
        .expect_err("off");
        assert_eq!(refused.status(), StatusCode::NOT_FOUND);
        let key = image_key(&state.db, "alice", now() + 60, "https://a.example/p.png")
            .await
            .expect("key");
        let image = image_with(&state, "alice", &key, &policy)
            .await
            .expect_err("off");
        assert_eq!(image.status(), StatusCode::NOT_FOUND);
        done(state, path).await;
    }

    #[tokio::test]
    async fn an_image_key_is_bound_to_its_account_and_time() {
        let (state, path) = temp_state("sender_previews_image").await;
        let picture = upstream(response(
            "200 OK",
            &[("content-type", "image/png".to_string())],
            &png(4, 4),
        ))
        .await;
        let policy = picture.policy();
        let source = picture.url("/pic.png");
        let db = &state.db;
        let key = image_key(db, "alice", now() + KEY_SECS, &source)
            .await
            .expect("key");
        let served = image_with(&state, "alice", &key, &policy)
            .await
            .expect("image");
        assert_eq!(served.status(), StatusCode::OK);
        assert_eq!(served.headers()[header::CONTENT_TYPE], "image/png");
        for (who, k) in [
            ("bob", key.clone()),
            (
                "alice",
                image_key(db, "alice", now() - 1, &source)
                    .await
                    .expect("old"),
            ),
            ("alice", format!("{key}0")),
            ("alice", "nonsense".to_string()),
        ] {
            let refused = image_with(&state, who, &k, &policy)
                .await
                .expect_err("refused");
            assert_eq!(refused.status(), StatusCode::NOT_FOUND, "{who} {k}");
        }
        assert_eq!(picture.hits(), 1, "a refused key fetches nothing");
        assert_eq!(pictures(db).await, 0);
        done(state, path).await;
    }

    #[tokio::test]
    async fn previews_count_as_search_lookups() {
        let (state, path) = temp_state("sender_previews_budget").await;
        let user = mem_user("alice", false);
        let burst = LookupClass::Search.burst(state.limits.lookup_search_per_minute);
        for _ in 0..burst {
            let _ = link_previews(
                State(state.clone()),
                Authed(user.clone()),
                Json(LinkPreviewsReq { urls: Vec::new() }),
            )
            .await
            .expect("within the budget");
        }
        let refused = link_previews(
            State(state.clone()),
            Authed(user),
            Json(LinkPreviewsReq { urls: Vec::new() }),
        )
        .await
        .expect_err("past the budget");
        assert_eq!(refused.status(), StatusCode::TOO_MANY_REQUESTS);
        done(state, path).await;
    }
}
