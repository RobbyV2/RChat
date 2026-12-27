use crate::api::SettingsExt as _;
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use std::time::Duration;
use tokio::time::Instant;

use axum::Json;
use axum::extract::{Path, Query, State};
use serde::{Deserialize, Serialize};
use sqlx::Row;
use tokio::sync::Semaphore;
use url::Url;
use utoipa::IntoParams;

use crate::api::access::switches::{On, Switches};
use crate::api::access::{Proof, resolve_message};
use crate::api::{ApiError, ApiErrorBody, Authed, Embed, OkResp, PreviewKind, Settings, ok};
use crate::db::{Db, now};
use crate::instance::Instance;
use crate::limits::Limits;
use crate::net_guard::Policy;
use crate::single_flight::SingleFlight;
use crate::state::AppState;
use crate::ws::{Updated, WsEvent};
use rchat_settings::features::{AssetPreviews, Gifs};

const MAX_BODY: usize = 1024 * 1024;
const CACHE_TTL: i64 = 86400;
use rchat_content::links;

pub(crate) fn ip_ok(ip: IpAddr) -> bool {
    !crate::net_guard::blocked(ip)
}

/// What link previews and their images may reach.
pub(crate) fn preview_policy() -> Policy {
    crate::api::webhooks::previews_policy()
}

/// A linked page or the verified kind of a file displayed in place of a card.
enum Page {
    Html(Url, String),
    Media(&'static str),
}

/// The picture types a link may lead to.
fn picture_type(content_type: &str) -> Option<&'static str> {
    let main = content_type.split(';').next().unwrap_or("").trim();
    ["image/png", "image/jpeg", "image/webp", "image/gif"]
        .into_iter()
        .find(|t| main.eq_ignore_ascii_case(t))
}

async fn fetch_html(start: &Url, policy: &Policy) -> anyhow::Result<Page> {
    let mut url = start.clone();
    for _ in 0..4 {
        let checked = crate::net_guard::check(&url, policy).await?;
        let mut resp = checked
            .client(Duration::from_secs(5), Duration::from_secs(5))?
            .get(url.clone())
            .header(
                "user-agent",
                crate::outbound::Value::Fixed("rchat-embed/1.0"),
            )
            .header("accept", crate::outbound::Value::Fixed("text/html"))
            .send()
            .await?;
        if resp.status().is_redirection() {
            let loc = resp
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| anyhow::anyhow!("redirect without location"))?;
            url = url.join(loc)?;
            continue;
        }
        if !resp.status().is_success() {
            anyhow::bail!("status {}", resp.status());
        }
        let declared = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let ext = url
            .path()
            .rsplit('.')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        let picture = picture_type(&declared).is_some();
        let video = matches!(
            declared.as_str(),
            "video/mp4" | "video/webm" | "video/quicktime"
        ) || (declared.is_empty() || declared == "application/octet-stream")
            && matches!(ext.as_str(), "mp4" | "webm" | "mov");
        if picture || video {
            if resp
                .content_length()
                .is_some_and(|n| n > super::preview_images::IMAGE_MAX as u64)
            {
                anyhow::bail!("preview file too large");
            }
            let mut head = Vec::new();
            while head.len() < 64 {
                let Some(chunk) = resp.chunk().await? else {
                    break;
                };
                head.extend_from_slice(&chunk[..chunk.len().min(64 - head.len())]);
            }
            let kind = if picture {
                if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
                    Some("gif")
                } else if head.starts_with(b"\x89PNG\r\n\x1a\n")
                    || head.starts_with(&[0xff, 0xd8, 0xff])
                    || head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP")
                {
                    Some("image")
                } else {
                    None
                }
            } else {
                super::preview_images::video_type(&head).map(|_| "video")
            };
            return Ok(Page::Media(
                kind.ok_or_else(|| anyhow::anyhow!("unrecognized preview file"))?,
            ));
        }
        if !declared.contains("html") {
            anyhow::bail!("not html");
        }
        let mut buf: Vec<u8> = Vec::new();
        while let Some(chunk) = resp.chunk().await? {
            buf.extend_from_slice(&chunk);
            if buf.len() >= MAX_BODY {
                break;
            }
        }
        return Ok(Page::Html(url, String::from_utf8_lossy(&buf).into_owned()));
    }
    anyhow::bail!("too many redirects")
}

use rchat_content::links::{Meta, parse_meta};

#[cfg(test)]
use rchat_content::links::parse_color;

/// Whether `url` is on one of this instance's own addresses (`PUBLIC_URL`, `ALLOWED_HOSTS`,
/// `PUBLIC_API_URL`, `PUBLIC_WS_URL`): the server never fetches its own pages for a preview; the
/// viewer's client builds those with its own access.
fn own_origin(instance: &Instance, url: &str) -> bool {
    let same = |own: &Url, url: &Url| {
        own.host() == url.host() && own.port_or_known_default() == url.port_or_known_default()
    };
    Url::parse(url).is_ok_and(|u| {
        instance.serves(&u)
            || [&instance.api_url, &instance.ws_url]
                .into_iter()
                .flatten()
                .any(|own| same(own, &u))
    })
}

fn secret_path(raw: &str) -> bool {
    Url::parse(raw).map_or(true, |url| links::sensitive_path(url.path()))
}

pub(crate) fn extract_urls(content: &str) -> Vec<String> {
    links::preview_links(content, links::MAX_URLS, links::normalize).shown
}

pub(crate) fn spoilered_urls(content: &str) -> Vec<String> {
    links::preview_links(content, links::MAX_URLS, links::normalize).hidden
}

/// Link preview jobs waiting (`EMBED_QUEUE`) and pages fetched at once (`EMBED_FETCHES`) by
/// this process.
struct Fetches {
    queued: Arc<Semaphore>,
    fetching: Arc<Semaphore>,
}

impl Fetches {
    fn new(limits: &Limits) -> Fetches {
        Fetches {
            queued: Arc::new(Semaphore::new(limits.embed_queue)),
            fetching: Arc::new(Semaphore::new(limits.embed_fetches)),
        }
    }
}

static FETCHES: LazyLock<RwLock<Arc<Fetches>>> =
    LazyLock::new(|| RwLock::new(Arc::new(Fetches::new(&Limits::default()))));

/// Sets the preview queue and fetches at once from `limits` at start. A later start in the same
/// process replaces them.
pub fn configure(limits: &Limits) {
    let fetches = Arc::new(Fetches::new(limits));
    match FETCHES.write() {
        Ok(mut held) => *held = fetches,
        Err(poisoned) => *poisoned.into_inner() = fetches,
    }
}

fn fetches() -> Arc<Fetches> {
    match FETCHES.read() {
        Ok(held) => Arc::clone(&held),
        Err(poisoned) => Arc::clone(&poisoned.into_inner()),
    }
}
static IN_FLIGHT: SingleFlight = SingleFlight::new();

/// The key a link is kept under in this process's memory: a fixed-size digest, whatever the
/// link's length.
pub(crate) fn link_key(url: &str) -> [u8; 32] {
    <sha2::Sha256 as sha2::Digest>::digest(url.as_bytes()).into()
}

const FAILED_FOR: Duration = Duration::from_secs(60);
const FAILED_MAX: usize = 10_000;

static FAILED: LazyLock<Mutex<HashMap<[u8; 32], Instant>>> = LazyLock::new(Default::default);

fn failed_lately(url: &str, now: Instant) -> bool {
    FAILED
        .lock()
        .ok()
        .and_then(|map| map.get(&link_key(url)).copied())
        .is_some_and(|at| now.duration_since(at) < FAILED_FOR)
}

fn note_failure(url: &str, now: Instant) {
    if let Ok(mut map) = FAILED.lock() {
        if map.len() >= FAILED_MAX {
            map.retain(|_, at| now.duration_since(*at) < FAILED_FOR);
            if map.len() >= FAILED_MAX {
                map.clear();
            }
        }
        map.insert(link_key(url), now);
    }
}

/// Where a fetched card stays: in the shared `embeds` rows of posted messages, or only in this
/// process's memory for a card nobody posted here.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Keep {
    Rows,
    Memory,
}

const HELD_FOR: Duration = Duration::from_secs(3600);
const HELD_MAX: usize = 2_000;

type HeldCard = (Instant, Meta, Option<&'static str>);

static HELD: LazyLock<Mutex<HashMap<[u8; 32], HeldCard>>> = LazyLock::new(Default::default);

fn held_key(db: &Db, url: &str) -> [u8; 32] {
    link_key(&format!("{}\n{url}", crate::db::pool_key(db)))
}

fn held(db: &Db, url: &str, now: Instant) -> Option<(Meta, Option<&'static str>)> {
    let map = HELD.lock().ok()?;
    let (at, meta, kind) = map.get(&held_key(db, url))?;
    (now.duration_since(*at) < HELD_FOR).then(|| (meta.clone(), *kind))
}

fn hold(db: &Db, url: &str, meta: &Meta, kind: Option<&'static str>, now: Instant) {
    if let Ok(mut map) = HELD.lock() {
        if map.len() >= HELD_MAX {
            map.retain(|_, (at, _, _)| now.duration_since(*at) < HELD_FOR);
            if map.len() >= HELD_MAX {
                map.clear();
            }
        }
        map.insert(held_key(db, url), (now, meta.clone(), kind));
    }
}

/// The card of a link for the account that asked for it, to send along with a message that
/// this instance never sees. Nothing is fetched for one of the instance's own pages or a link
/// that looks like a credential, and nothing is written to the database.
pub(crate) async fn sender_card(
    previews: &On<'_, AssetPreviews>,
    instance: &Instance,
    db: &Db,
    url: &str,
    policy: &Policy,
) -> Option<Embed> {
    if own_origin(instance, url) || secret_path(url) {
        return None;
    }
    match resolve(previews, db, url, policy, Keep::Memory).await {
        Ok(found) => found,
        Err(e) => {
            tracing::debug!("sender preview skipped: {e}");
            None
        }
    }
}

async fn resolve(
    _previews: &On<'_, AssetPreviews>,
    db: &Db,
    url: &str,
    policy: &Policy,
    keep: Keep,
) -> anyhow::Result<Option<Embed>> {
    let _flight = IN_FLIGHT.enter(&hex::encode(link_key(url))).await;
    match failed_lately(url, Instant::now()) {
        true => Ok(None),
        false => {
            let out = resolve_once(db, url, policy, keep).await;
            if !matches!(out, Ok(Some(_))) {
                note_failure(url, Instant::now());
            }
            out
        }
    }
}

async fn resolve_once(
    db: &Db,
    url: &str,
    policy: &Policy,
    keep: Keep,
) -> anyhow::Result<Option<Embed>> {
    let embed = |site_name, title, description, mut image_url, color, stored| Embed {
        video: super::PreviewVideo::take(stored, &mut image_url),
        ord: 0,
        url: url.to_string(),
        site_name,
        title,
        description,
        image_url,
        placeholder: None,
        banner_removed: false,
        color,
        media_kind: PreviewKind::parse(stored),
    };
    let cached = sqlx::query(
        "SELECT site_name, title, description, image_url, color, media_kind FROM embeds WHERE url = $1 AND fetched_at > $2",
    )
    .bind(url)
    .bind(now() - CACHE_TTL)
    .fetch_optional(db)
    .await?;
    if let Some(r) = cached {
        return Ok(Some(embed(
            r.try_get(0)?,
            r.try_get(1)?,
            r.try_get(2)?,
            r.try_get(3)?,
            r.try_get(4)?,
            r.try_get::<Option<String>, _>(5)?.as_deref(),
        )));
    }
    if keep == Keep::Memory
        && let Some((meta, kind)) = held(db, url, Instant::now())
    {
        return Ok(Some(embed(
            meta.site_name,
            meta.title,
            meta.description,
            meta.image,
            meta.color,
            kind,
        )));
    }
    let parsed = Url::parse(url)?;
    let fetching = fetches().fetching.clone();
    let _permit = fetching.acquire().await?;
    let (meta, kind) =
        match tokio::time::timeout(Duration::from_secs(5), fetch_html(&parsed, policy)).await?? {
            Page::Media(kind) => (
                Meta {
                    image: Some(url.to_owned()),
                    ..Meta::default()
                },
                Some(kind),
            ),
            Page::Html(at, html) => {
                let mut meta = parse_meta(&html, &at);
                if meta.is_empty() {
                    return Ok(None);
                }
                let gif_site = at.host_str().is_some_and(|host| {
                    ["giphy.com", "klipy.com"].iter().any(|&site| {
                        host == site
                            || host
                                .strip_suffix(site)
                                .is_some_and(|prefix| prefix.ends_with('.'))
                    })
                });
                let kind = if let Some(video) = meta.video.take() {
                    meta.image = Some(video);
                    Some(if gif_site { "gif_video" } else { "video" })
                } else if gif_site
                    && meta
                        .image
                        .as_ref()
                        .and_then(|s| Url::parse(s).ok())
                        .is_some_and(|u| u.path().to_ascii_lowercase().ends_with(".gif"))
                {
                    Some("gif")
                } else {
                    None
                };
                (meta, kind)
            }
        };
    match keep {
        Keep::Memory => hold(db, url, &meta, kind, Instant::now()),
        Keep::Rows => {
            sqlx::query(
                "INSERT INTO embeds(url, site_name, title, description, image_url, color, media_kind, fetched_at) VALUES($1, $2, $3, $4, $5, $6, $7, $8) ON CONFLICT(url) DO UPDATE SET site_name = excluded.site_name, title = excluded.title, description = excluded.description, image_url = excluded.image_url, color = excluded.color, media_kind = excluded.media_kind, fetched_at = excluded.fetched_at",
            )
            .bind(url)
            .bind(&meta.site_name)
            .bind(&meta.title)
            .bind(&meta.description)
            .bind(&meta.image)
            .bind(&meta.color)
            .bind(kind)
            .bind(now())
            .execute(db)
            .await?;
        }
    }
    Ok(Some(embed(
        meta.site_name,
        meta.title,
        meta.description,
        meta.image,
        meta.color,
        kind,
    )))
}

async fn preview_source(
    db: &Db,
    message_id: i64,
) -> sqlx::Result<Option<(Option<String>, String)>> {
    sqlx::query_as(
        "SELECT c.server, m.author FROM messages m LEFT JOIN channels c ON c.id = m.channel_id WHERE m.id = $1 AND m.expires_at IS NULL AND m.no_previews = 0 AND m.embeds_hidden = 0 AND COALESCE(c.text_only, 0) = 0",
    )
    .bind(message_id)
    .fetch_optional(db)
    .await
}

/// Where stored previews belong: the message's thread root and edit time.
struct Stored {
    thread_root_id: Option<i64>,
    edited_at: Option<i64>,
}

/// Stores the previews only while the message still has exactly the links `urls`. The no-op
/// update locks the message row first, so an edit (which rewrites the row and clears previews
/// in one transaction) runs wholly before or after: a stale job never adds previews of links
/// the text no longer has. `None` when nothing was stored.
async fn store_embeds(
    db: &Db,
    message_id: i64,
    urls: &[String],
    embeds: &[Embed],
) -> sqlx::Result<Option<Stored>> {
    let settings = Settings::cached(db).await;
    let mut tx = db.begin().await?;
    let locked = sqlx::query("UPDATE messages SET edited_at = edited_at WHERE id = $1 AND no_previews = 0 AND embeds_hidden = 0 AND NOT EXISTS (SELECT 1 FROM channels c WHERE c.id = messages.channel_id AND c.text_only != 0)")
        .bind(message_id)
        .execute(&mut *tx)
        .await?;
    if locked.rows_affected() == 0 {
        return Ok(None);
    }
    let row = sqlx::query("SELECT thread_root_id, edited_at, author FROM messages WHERE id = $1")
        .bind(message_id)
        .fetch_one(&mut *tx)
        .await?;
    // The author can move profiles while the remote page is being fetched.
    let author: String = row.try_get(2)?;
    if !super::access_profiles::enabled_in(
        &mut tx,
        &author,
        rchat_access_policy::Switch::Previews,
        settings.asset_previews,
    )
    .await?
    {
        return Ok(None);
    }
    let content =
        match crate::api::seal::stored_parts(crate::db::ring(db), &mut tx, message_id).await? {
            Some((_, _, opened)) => opened.parts.content,
            None => return Ok(None),
        };
    if extract_urls(&content) != urls {
        return Ok(None);
    }
    let hidden = spoilered_urls(&content);
    let stored = Stored {
        thread_root_id: row.try_get(0)?,
        edited_at: row.try_get(1)?,
    };
    for embed in embeds.iter().filter(|e| !hidden.contains(&e.url)) {
        sqlx::query(
            "INSERT INTO message_embeds(message_id, ord, url, banner_removed, removed) VALUES($1, $2, $3, 0, 0) ON CONFLICT(message_id, ord) DO NOTHING",
        )
        .bind(message_id)
        .bind(embed.ord)
        .bind(&embed.url)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(Some(stored))
}

#[derive(Serialize, Deserialize)]
pub struct UnfurlJob {
    server: Option<String>,
    channel_id: Option<i64>,
    dm_id: Option<i64>,
    dm_users: Option<Vec<String>>,
    message_id: i64,
    urls: Vec<String>,
    #[serde(default)]
    no_gifs: bool,
}

pub(crate) fn spawn_unfurl(
    state: &AppState,
    server: Option<String>,
    channel_id: Option<i64>,
    dm_id: Option<i64>,
    dm_users: Option<Vec<String>>,
    message: (i64, &str),
    gifs: Option<On<'_, Gifs>>,
) {
    let (message_id, content) = message;
    let urls = extract_urls(content);
    if urls.is_empty() {
        return;
    }
    let job = UnfurlJob {
        server,
        channel_id,
        dm_id,
        dm_users,
        message_id,
        urls,
        no_gifs: gifs.is_none(),
    };
    let Ok(permit) = fetches().queued.clone().try_acquire_owned() else {
        tracing::debug!("embed queue full, no previews for message {message_id}");
        return;
    };
    let state = state.clone();
    tokio::spawn(async move {
        let _permit = permit;
        let (queue, local) = state.hub.placement().embeds(job.server.as_deref());
        match &state.bus {
            Some(bus) if !bus.unfurls_locally() || !local => {
                if let Err(e) = bus.enqueue_placed(&queue, &job).await {
                    tracing::warn!(
                        "embed job for message {message_id} not queued, unfurling here: {e}"
                    );
                    unfurl(&state, job).await;
                }
            }
            Some(_) | None => unfurl(&state, job).await,
        }
    });
}

/// Fetches and stores the previews of one message, unless link previews are off: then nothing
/// is fetched or stored.
pub async fn unfurl(state: &AppState, job: UnfurlJob) {
    unfurl_with(state, job, &preview_policy()).await
}

async fn unfurl_with(state: &AppState, job: UnfurlJob, policy: &Policy) {
    // Jobs can run on another copy. Resolve the author from the live message,
    // before touching either the preview cache or an external URL.
    let Ok(Some((_, author))) = preview_source(&state.db, job.message_id).await else {
        return;
    };
    let Ok(settings) = super::access_profiles::content::previews(&state.db, &author).await else {
        return;
    };
    let switches = Switches::site(&settings);
    let Some(previews) = switches.part::<AssetPreviews>() else {
        return;
    };
    let UnfurlJob {
        server,
        channel_id,
        dm_id,
        dm_users,
        message_id,
        urls,
        no_gifs,
    } = job;
    let gifs = !no_gifs && switches.part::<Gifs>().is_some();
    let mut embeds: Vec<Embed> = Vec::new();
    for url in &urls {
        if own_origin(&state.instance, url) || secret_path(url) {
            continue;
        }
        match resolve(&previews, &state.db, url, policy, Keep::Rows).await {
            Ok(Some(embed))
                if !gifs
                    && (embed.media_kind == Some(PreviewKind::Gif)
                        || embed.video.as_ref().is_some_and(|v| v.looping)) => {}
            Ok(Some(mut embed)) => {
                embed.ord = embeds.len() as i64;
                embeds.push(embed);
            }
            Ok(None) => {}
            Err(e) => tracing::debug!("unfurl {url} skipped: {e}"),
        }
    }
    if embeds.is_empty() {
        return;
    }
    let stored = match store_embeds(&state.db, message_id, &urls, &embeds).await {
        Ok(Some(stored)) => stored,
        Ok(None) => return,
        Err(e) => {
            tracing::debug!("embed insert for message {message_id} skipped: {e}");
            return;
        }
    };
    let server = match preview_source(&state.db, message_id).await {
        Ok(Some((current, _))) => current,
        Ok(None) => return,
        Err(_) => server,
    };
    let Stored {
        thread_root_id,
        edited_at,
    } = stored;
    if let Err(e) = super::preview_images::show_images(
        &state.db,
        embeds.iter_mut().map(|embed| (message_id, embed)).collect(),
    )
    .await
    {
        tracing::debug!("the resolved images of message {message_id} could not be read: {e}");
        return;
    }
    let event = match (&server, edited_at) {
        (Some(_), Some(_)) => WsEvent::MessageUpdated {
            server,
            channel_id,
            update: Updated::stub(message_id, thread_root_id, edited_at),
            dm_users: Vec::new(),
        },
        (_, _) => WsEvent::EmbedsResolved {
            at: crate::ws::At {
                server,
                channel_id,
                dm_id,
                dm_users,
            },
            message_id,
            embeds,
        },
    };
    state.hub.broadcast(event);
}

/// What to remove from the link preview.
#[derive(Deserialize, IntoParams)]
pub struct BannerQuery {
    /// `1` hides only the preview image (the embed's `banner_removed` becomes `true`); any
    /// other value, or omitting it, removes the whole preview.
    #[param(example = 1)]
    banner: Option<i64>,
}

/// Remove a link preview
///
/// Removes one link preview (embed) from a message, or with `banner=1` only its image. Requires
/// a bearer token and being the message's author, or in servers Manage messages in the channel
/// and a rank above the author (see `Role.position`). Repeating a removal succeeds again. Emits
/// `embeds_removed` (with `ord` and `banner`) to clients in the server that can see the
/// channel, or to both DM participants. General rate-limit bucket.
#[utoipa::path(delete, path = "/api/v1/messages/{id}/embeds/{ord}", tag = "Messages", params(("id" = i64, Path, description = "Message id"), ("ord" = i64, Path, description = "Position of the preview in the message's `embeds` (its `ord`, starting at 0)"), BannerQuery), responses((status = 200, description = "Removed; body `{\"ok\": true}`", body = OkResp), (status = 400, description = "Non-numeric id, ord or banner (plain-text framework error)", content_type = "text/plain", body = String), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 403, description = "Not the author, and no Manage messages permission in the channel or no rank above the author (in DMs only the author may remove previews)", body = ApiErrorBody), (status = 404, description = "`Not found`: no such message, its author's account is being deleted, or you cannot read it (hidden channel, before your join without read history, a server you have no access to, or a DM you are not in); identical responses; or no preview with this `ord` (`Embed not found`)", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn delete_embed(
    State(state): State<AppState>,
    Path((id, ord)): Path<(i64, i64)>,
    Query(q): Query<BannerQuery>,
    Authed(user): Authed,
) -> Result<Json<OkResp>, ApiError> {
    let message = resolve_message(&state.db, id, Some(&user), &Proof::none()).await?;
    user.removal("delete_embed", &message)?
        .message()
        .delete_right(&state.db)
        .await?;
    let scope = message.scope();
    let banner = q.banner == Some(1);
    let col = match banner {
        true => "banner_removed",
        false => "removed",
    };
    let sql = format!("UPDATE message_embeds SET {col} = 1 WHERE message_id = $1 AND ord = $2");
    let res = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .bind(ord)
        .execute(&state.db)
        .await?;
    if res.rows_affected() == 0 {
        return Err(crate::api::access::missing(
            crate::api::access::Missing::Embed,
        ));
    }
    state.hub.broadcast(WsEvent::EmbedsRemoved {
        at: crate::ws::At {
            server: scope.server().map(str::to_string),
            channel_id: scope.channel_id(),
            dm_id: scope.dm_id(),
            dm_users: scope.dm_users().map(<[String]>::to_vec),
        },
        message_id: id,
        ord,
        banner,
    });
    Ok(ok())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use axum::http::StatusCode;

    #[test]
    fn invite_links_and_secrets_never_reach_the_fetcher() {
        let urls = extract_urls(
            "join https://chat.example/invite/club/?password=hunter2 or http://other.example/invite/x and https://site.example/page?token=abc&id=7#frag https://u:p@site.example/a?password=x&q=1",
        );
        assert_eq!(
            urls,
            [
                "https://site.example/page?id=7",
                "https://site.example/a?q=1"
            ]
        );
        assert!(
            urls.iter()
                .all(|u| !u.contains("hunter2") && !u.contains("password"))
        );
        assert_eq!(
            extract_urls("https://x.example/invite/club/sub https://x.example/invites/a"),
            [
                "https://x.example/invite/club/sub",
                "https://x.example/invites/a"
            ]
        );
        assert_eq!(
            extract_urls("https://s3.example/o?X-Amz-Signature=s&X-Amz-Credential=c&v=1"),
            ["https://s3.example/o?v=1"]
        );
    }

    #[test]
    fn links_with_secrets_in_the_path_are_never_fetched() {
        for (url, secret) in [
            (
                "https://discord.com/api/webhooks/123/AbCdEfGhIjKlMnOpQrStUvWxYz012345-_x",
                true,
            ),
            ("https://hooks.slack.com/services/T0/B0/xyz", false),
            ("https://hooks.example/hooks/abc", true),
            ("https://site.example/password/reset/abc", true),
            ("https://site.example/Verify-Email?x=1", true),
            ("https://site.example/auth/magic-link", true),
            ("https://news.example/unsubscribe/7", true),
            ("https://site.example/login/once", true),
            (
                "https://site.example/s/aB3dE5gH7jK9mN1pQ3sT5vW7yZ9bC1dE",
                true,
            ),
            ("https://site.example/blog/how-to-reset", false),
            (
                "https://site.example/blog/a-perfectly-ordinary-but-long-title",
                false,
            ),
            ("https://site.example/watch?v=dQw4w9WgXcQ", false),
            ("https://site.example/", false),
        ] {
            assert_eq!(secret_path(url), secret, "{url}");
        }
    }

    #[test]
    fn own_origins_are_never_fetched() {
        let mut pinned = std::sync::Arc::into_inner(Instance::ephemeral()).expect("instance");
        pinned.public_url = Some(Url::parse("https://c.example").expect("url"));
        let mut hosted = std::sync::Arc::into_inner(Instance::ephemeral()).expect("instance");
        hosted.allowed_hosts =
            crate::instance::parse_allowed_hosts("chat.example:8443").expect("hosts");
        let mut split = std::sync::Arc::into_inner(Instance::ephemeral()).expect("instance");
        split.public_url = Some(Url::parse("https://c.example").expect("url"));
        split.api_url = Some(Url::parse("https://api.example").expect("url"));
        split.ws_url = Some(Url::parse("wss://ws.example:8443").expect("url"));
        for (instance, url, skipped) in [
            (&split, "https://api.example/api/v1/users/zed/card", true),
            (
                &split,
                "https://API.example:443/api/v1/users/search?q=ze",
                true,
            ),
            (
                &split,
                "https://ws.example:8443/api/v1/users/zed/card",
                true,
            ),
            (&split, "https://c.example/@zed", true),
            (&split, "https://ws.example/api/v1/users/zed/card", false),
            (&split, "https://api.example:8443/x", false),
            (&split, "https://other.example/api/v1/users/zed/card", false),
            (&pinned, "https://c.example/s/rust/4/90", true),
            (&pinned, "https://c.example:443/s/rust/4/t/88/90/", true),
            (&pinned, "https://c.example/dm/3/91", true),
            (&pinned, "https://c.example/s/rust/4/", true),
            (&pinned, "https://c.example/@zed", true),
            (&pinned, "https://c.example/api/v1/users/zed/card", true),
            (&pinned, "https://c.example/", true),
            (&pinned, "https://C.Example/invite/club", true),
            (&pinned, "https://other.example/s/rust/4/90", false),
            (&pinned, "https://c.example:8443/s/rust/4/90", false),
            (&pinned, "https://sub.c.example/s/rust/4/90", false),
            (&pinned, "http://localhost/s/rust/4/90", false),
            (&hosted, "https://chat.example:8443/s/rust/4/90", true),
            (&hosted, "https://chat.example:8443/u/zed", true),
            (&hosted, "https://chat.example/s/rust/4/90", false),
            (&hosted, "http://localhost:3000/dm/3/91", true),
            (&hosted, "http://127.0.0.1:4000/anything", true),
            (&hosted, "https://c.example/s/rust/4/90", false),
            (&hosted, "not a url", false),
        ] {
            assert_eq!(own_origin(instance, url), skipped, "{url}");
        }
        assert_eq!(
            extract_urls("https://c.example/s/rust/4/90 https://other.example/dm/3/91"),
            [
                "https://c.example/s/rust/4/90",
                "https://other.example/dm/3/91"
            ]
        );
    }

    #[test]
    fn page_colors_come_from_theme_color_then_tile_color() {
        let base = Url::parse("https://site.example/").unwrap();
        let color = |head: &str| {
            parse_meta(
                &format!("<html><head><title>T</title>{head}</head></html>"),
                &base,
            )
            .color
        };
        assert_eq!(
            color(r##"<meta name="theme-color" content="#F00">"##).as_deref(),
            Some("#ff0000")
        );
        assert_eq!(
            color(
                r##"<meta name="theme-color" media="(prefers-color-scheme: dark)" content="#111111"><meta name="theme-color" content="#2A2B2C">"##
            )
            .as_deref(),
            Some("#2a2b2c"),
            "a color without a media condition wins"
        );
        assert_eq!(
            color(
                r##"<meta name="theme-color" media="(prefers-color-scheme: light)" content="#fefefe"><meta name="theme-color" media="(prefers-color-scheme: dark)" content="#111111">"##
            )
            .as_deref(),
            Some("#fefefe"),
            "else the first with one"
        );
        assert_eq!(
            color(
                r##"<meta name="theme-color" content="rgba(255, 255, 255, 0.98)"><meta name="msapplication-TileColor" content="rgb(0, 128, 255)">"##
            )
            .as_deref(),
            Some("#0080ff"),
            "an unreadable theme color falls back to the tile color"
        );
        assert_eq!(color(r#"<meta name="theme-color" content="red">"#), None);
        assert_eq!(color(""), None);
        let empty = parse_meta(
            r##"<html><head><meta name="theme-color" content="#ff0000"></head></html>"##,
            &base,
        );
        assert!(empty.is_empty(), "a color alone makes no preview");
    }

    #[test]
    fn colors_parse_strictly() {
        for (raw, want) in [
            ("#abc", Some("#aabbcc")),
            ("  #A1B2C3 ", Some("#a1b2c3")),
            ("rgb(255,0,10)", Some("#ff000a")),
            ("RGB( 1 , 2 , 3 )", Some("#010203")),
            ("rgb(1 2 3)", Some("#010203")),
            ("#abcd", None),
            ("#ggg", None),
            ("abc", None),
            ("rgb(256,0,0)", None),
            ("rgb(1,2)", None),
            ("rgb(1,,2,3)", None),
            ("rgb(-1,2,3)", None),
            ("rgb(1.5,2,3)", None),
            ("rgba(1,2,3,1)", None),
            ("rgb(1,2,3", None),
            ("", None),
        ] {
            assert_eq!(parse_color(raw).as_deref(), want, "{raw}");
        }
    }

    #[test]
    fn scrubbed_urls_match_the_client() {
        for (posted, stored) in [
            (
                "https://dl.example/f.zip?sig=abc&exp=9",
                "https://dl.example/f.zip?exp=9",
            ),
            (
                "https://site.example/page?code=123",
                "https://site.example/page",
            ),
            (
                "https://site.example/a?q=a+b&Key=k#x",
                "https://site.example/a?q=a+b",
            ),
            ("https://Site.Example/Path", "https://site.example/Path"),
            (
                "https://site.example/a?q=%2F&x",
                "https://site.example/a?q=%2F&x=",
            ),
        ] {
            assert_eq!(
                extract_urls(posted),
                [stored],
                "apps/web/app/lib/embed_links.ts"
            );
        }
    }

    #[test]
    fn translated_and_special_ranges_are_not_routable() {
        let bad = [
            "64:ff9b::a9fe:a9fe",
            "64:ff9b::7f00:1",
            "64:ff9b:1::1",
            "2002:c0a8:0101::1",
            "2002:7f00:1::",
            "::a9fe:a9fe",
            "::ffff:10.0.0.1",
            "::1",
            "::",
            "fec0::1",
            "fe80::1",
            "fd00::1",
            "2001::1",
            "2001:db8::1",
            "::ffff:0:a9fe:a9fe",
            "::ffff:0:7f00:1",
            "100::1",
            "ff02::1",
            "2001:10::1",
            "2001:2::1",
            "3fff::1",
            "4000::1",
            "192.0.0.8",
            "198.18.0.1",
            "198.19.255.255",
            "192.0.2.1",
            "203.0.113.9",
            "169.254.169.254",
            "100.64.0.1",
            "10.1.2.3",
        ];
        for ip in bad {
            assert!(!ip_ok(ip.parse().expect("ip")), "{ip}");
        }
        let good = [
            "93.184.216.34",
            "64:ff9b::5db8:d822",
            "2002:5db8:d822::1",
            "2606:4700::1111",
            "2001:4860:4860::8888",
            "2a00:1450:4001::200e",
            "::ffff:0:5db8:d822",
            "198.20.0.1",
        ];
        for ip in good {
            assert!(ip_ok(ip.parse().expect("ip")), "{ip}");
        }
    }

    #[tokio::test]
    async fn unfurl_skips_deleted_messages_and_uses_the_current_server() {
        let (state, path) = crate::api::test_util::temp_state("unfurl_live").await;
        let db = &state.db;
        let cid: i64 = sqlx::query("SELECT id FROM channels WHERE server = 'rchat'")
            .fetch_one(db)
            .await
            .expect("general")
            .try_get(0)
            .expect("id");
        let mid: i64 = sqlx::query("INSERT INTO messages(channel_id, author, content, created_at) VALUES($1, 'a', 'x', 1) RETURNING id")
            .bind(cid)
            .fetch_one(db)
            .await
            .expect("msg")
            .try_get(0)
            .expect("id");
        assert_eq!(
            preview_source(db, mid).await.expect("q"),
            Some((Some("rchat".to_string()), "a".to_string()))
        );
        assert_eq!(preview_source(db, mid + 1).await.expect("q"), None);
        crate::api::test_util::done(state, path).await;
    }

    #[tokio::test]
    async fn previews_are_stored_only_for_the_links_the_message_has() {
        let (state, path) = crate::api::test_util::temp_state("unfurl_stale").await;
        let db = state.db.clone();
        let cid: i64 = sqlx::query("SELECT id FROM channels WHERE server = 'rchat'")
            .fetch_one(&db)
            .await
            .expect("general")
            .try_get(0)
            .expect("id");
        let mid: i64 = sqlx::query("INSERT INTO messages(channel_id, author, content, created_at) VALUES($1, 'a', 'see https://a.example/x', 1) RETURNING id")
            .bind(cid)
            .fetch_one(&db)
            .await
            .expect("msg")
            .try_get(0)
            .expect("id");
        let preview = |url: &str| Embed {
            ord: 0,
            url: url.to_string(),
            site_name: None,
            title: Some("T".to_string()),
            description: None,
            image_url: None,
            placeholder: None,
            banner_removed: false,
            color: None,
            media_kind: None,
            video: None,
        };
        let count = |db: Db| async move {
            sqlx::query("SELECT COUNT(*) FROM message_embeds WHERE message_id = $1")
                .bind(mid)
                .fetch_one(&db)
                .await
                .expect("count")
                .try_get::<i64, _>(0)
                .expect("n")
        };
        let old = vec!["https://a.example/x".to_string()];
        let new = vec!["https://b.example/y".to_string()];
        crate::db::NewUser::plain("a").add(&db).await;
        let exception = crate::api::access_profiles::content::tests::exception;
        exception(&db, "a", "asset_previews", "false").await;
        assert!(
            store_embeds(&db, mid, &old, &[preview(&old[0])])
                .await
                .expect("policy changed during fetch")
                .is_none()
        );
        exception(&db, "a", "asset_previews", "true").await;
        assert!(
            store_embeds(&db, mid, &new, &[preview(&new[0])])
                .await
                .expect("store")
                .is_none()
        );
        assert_eq!(count(db.clone()).await, 0);
        let mut edit = db.begin().await.expect("edit tx");
        sqlx::query(
            "UPDATE messages SET content = 'now https://b.example/y', edited_at = 5 WHERE id = $1",
        )
        .bind(mid)
        .execute(&mut *edit)
        .await
        .expect("edit");
        let job = {
            let db = db.clone();
            let old = old.clone();
            tokio::spawn(async move { store_embeds(&db, mid, &old, &[preview(&old[0])]).await })
        };
        tokio::time::sleep(Duration::from_millis(150)).await;
        sqlx::query("DELETE FROM message_embeds WHERE message_id = $1")
            .bind(mid)
            .execute(&mut *edit)
            .await
            .expect("clear");
        edit.commit().await.expect("commit");
        let stale = job.await.expect("join").expect("store");
        assert!(
            stale.is_none(),
            "a job queued before the edit stores nothing"
        );
        assert_eq!(count(db.clone()).await, 0);
        sqlx::query("UPDATE messages SET embeds_hidden = 1 WHERE id = $1")
            .bind(mid)
            .execute(&db)
            .await
            .expect("hide");
        assert_eq!(preview_source(&db, mid).await.expect("not fetched"), None);
        assert!(
            store_embeds(&db, mid, &new, &[preview(&new[0])])
                .await
                .expect("old job")
                .is_none()
        );
        assert_eq!(count(db.clone()).await, 0);
        sqlx::query("UPDATE messages SET embeds_hidden = 0 WHERE id = $1")
            .bind(mid)
            .execute(&db)
            .await
            .expect("show");
        let stored = store_embeds(&db, mid, &new, &[preview(&new[0])])
            .await
            .expect("store")
            .expect("current links");
        assert_eq!(stored.edited_at, Some(5));
        assert_eq!(stored.thread_root_id, None);
        assert_eq!(count(db.clone()).await, 1);
        crate::api::test_util::done(state, path).await;
    }

    /// `state` for an instance whose own address is `https://chat.example`, so pages of the test
    /// upstreams on 127.0.0.1 are someone else's.
    pub(crate) fn failed_lately_for(url: &str) -> bool {
        failed_lately(url, Instant::now())
    }

    pub(crate) fn elsewhere(state: AppState) -> AppState {
        let mut instance = std::sync::Arc::into_inner(Instance::ephemeral()).expect("instance");
        instance.public_url = Some(Url::parse("https://chat.example").expect("url"));
        state.with_instance(std::sync::Arc::new(instance))
    }

    #[tokio::test]
    async fn a_link_to_a_picture_becomes_a_picture_preview() {
        use crate::api::preview_images::fake::{png, response, upstream};
        let (state, path) = crate::api::test_util::temp_state("unfurl_picture").await;
        let state = elsewhere(state);
        let db = state.db.clone();
        let picture = upstream(response(
            "200 OK",
            &[("content-type", "image/gif".to_string())],
            b"GIF89a\x01\0\x01\0\0\0\0,\0\0\0\0\x01\0\x01\0\0",
        ))
        .await;
        let url = picture.url("/cat.gif");
        let embed = resolve_once(&db, &url, &picture.policy(), Keep::Rows)
            .await
            .expect("resolve")
            .expect("a preview");
        assert_eq!(embed.media_kind, Some(PreviewKind::Gif));
        assert_eq!(
            (embed.title, embed.image_url.as_deref()),
            (None, Some(url.as_str()))
        );
        let cached = resolve_once(&db, &url, &picture.policy(), Keep::Rows)
            .await
            .expect("cached")
            .expect("a preview");
        assert_eq!(cached.media_kind, Some(PreviewKind::Gif));
        assert_eq!(picture.hits(), 1, "the second answer came from the cache");
        let labeled_gif = upstream(response(
            "200 OK",
            &[("content-type", "image/gif".into())],
            &png(4, 4),
        ))
        .await;
        let actual = resolve_once(
            &db,
            &labeled_gif.url("/image"),
            &labeled_gif.policy(),
            Keep::Rows,
        )
        .await
        .expect("resolve")
        .expect("picture");
        assert_eq!(actual.media_kind, Some(PreviewKind::Image));
        assert_eq!(picture_type("image/png; charset=binary"), Some("image/png"));
        assert_eq!(picture_type("image/svg+xml"), None, "no vector pictures");
        sqlx::query("INSERT INTO settings(key, value) VALUES('gifs', '1') ON CONFLICT(key) DO UPDATE SET value = excluded.value")
            .execute(&db)
            .await
            .expect("turn GIFs on");
        Settings::forget(&db);
        let channel: i64 = sqlx::query_scalar("SELECT id FROM channels WHERE server = 'rchat'")
            .fetch_one(&db)
            .await
            .expect("channel");
        let message: i64 = sqlx::query_scalar("INSERT INTO messages(channel_id, author, content, created_at) VALUES($1, 'a', $2, 1) RETURNING id").bind(channel).bind(&url).fetch_one(&db).await.expect("post");
        for (no_gifs, expected) in [(true, 0_i64), (false, 1)] {
            unfurl_with(
                &state,
                UnfurlJob {
                    server: Some("rchat".to_string()),
                    channel_id: Some(channel),
                    dm_id: None,
                    dm_users: None,
                    message_id: message,
                    urls: vec![url.clone()],
                    no_gifs,
                },
                &picture.policy(),
            )
            .await;
            let stored: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM message_embeds WHERE message_id = $1")
                    .bind(message)
                    .fetch_one(&db)
                    .await
                    .expect("preview rows");
            assert_eq!(stored, expected);
        }
        crate::api::test_util::done(state, path).await;
    }

    #[tokio::test]
    async fn direct_and_page_video_previews_keep_the_source_on_the_server() {
        use super::super::preview_images::{
            fake::{response, upstream},
            show_images,
        };
        let (state, path) = crate::api::test_util::temp_state("preview_video_links").await;
        let video = upstream(response(
            "200 OK",
            &[("content-type", "video/quicktime".into())],
            b"\0\0\0\x14ftypqt  \0\0\0\0qt  ",
        ))
        .await;
        let url = video.url("/movie.mov");
        let page = upstream(response("200 OK", &[("content-type", "text/html".into())],
            format!(r#"<title>Clip</title><meta property="og:video:type" content="video/quicktime"><meta property="og:video" content="{url}">"#).as_bytes())).await;
        for (link, policy) in [(&url, video.policy()), (&page.url("/clip"), page.policy())] {
            let mut card = resolve_once(&state.db, link, &policy, Keep::Rows)
                .await
                .expect("resolve")
                .expect("clip");
            assert_eq!(
                card.video.as_ref().map(|v| (v.url.as_str(), v.looping)),
                Some((url.as_str(), false))
            );
            assert!(card.image_url.is_none() && card.media_kind.is_none());
            show_images(&state.db, vec![(7, &mut card)])
                .await
                .expect("proxy path");
            assert!(
                card.video
                    .expect("video")
                    .url
                    .starts_with("/api/messages/7/embeds/0/image?v=")
            );
            let mut again = resolve_once(&state.db, link, &policy, Keep::Rows)
                .await
                .expect("cache")
                .expect("clip");
            again.banner_removed = true;
            show_images(&state.db, vec![(7, &mut again)])
                .await
                .expect("removed");
            assert!(again.video.is_none() && again.image_url.is_none());
        }
        assert_eq!((video.hits(), page.hits()), (1, 1));
        let wrong = upstream(response(
            "200 OK",
            &[("content-type", "video/mp4".into())],
            b"ordinary text",
        ))
        .await;
        assert!(
            resolve_once(
                &state.db,
                &wrong.url("/fake.mp4"),
                &wrong.policy(),
                Keep::Rows
            )
            .await
            .is_err()
        );
        let fallback = parse_meta(
            r#"<meta property="og:video" content="/play"><meta property="og:video:type" content="text/html"><meta property="og:image" content="/cover.png">"#,
            &Url::parse("https://site.example").expect("base"),
        );
        assert!(fallback.video.is_none());
        assert_eq!(
            fallback.image.as_deref(),
            Some("https://site.example/cover.png")
        );
        crate::api::test_util::done(state, path).await;
    }

    #[tokio::test]
    async fn the_instance_never_previews_its_own_pages() {
        use crate::api::preview_images::fake::{response, upstream};
        let (state, path) = crate::api::test_util::temp_state("unfurl_own").await;
        let db = state.db.clone();
        let page = upstream(response(
            "200 OK",
            &[("content-type", "text/html".to_string())],
            b"<html><head><title>Own page</title></head></html>",
        ))
        .await;
        let cid: i64 = sqlx::query("SELECT id FROM channels WHERE server = 'rchat'")
            .fetch_one(&db)
            .await
            .expect("general")
            .try_get(0)
            .expect("id");
        let content = format!("see {}", page.url("/@zed"));
        let mid: i64 = sqlx::query("INSERT INTO messages(channel_id, author, content, created_at) VALUES($1, 'a', $2, 1) RETURNING id")
            .bind(cid)
            .bind(&content)
            .fetch_one(&db)
            .await
            .expect("msg")
            .try_get(0)
            .expect("id");
        let job = || UnfurlJob {
            server: Some("rchat".to_string()),
            channel_id: Some(cid),
            dm_id: None,
            dm_users: None,
            message_id: mid,
            urls: extract_urls(&content),
            no_gifs: false,
        };
        let stored = |db: Db| async move {
            sqlx::query("SELECT COUNT(*) FROM message_embeds WHERE message_id = $1")
                .bind(mid)
                .fetch_one(&db)
                .await
                .expect("count")
                .try_get::<i64, _>(0)
                .expect("n")
        };
        let mut hosted = std::sync::Arc::into_inner(Instance::ephemeral()).expect("instance");
        hosted.allowed_hosts =
            crate::instance::parse_allowed_hosts(&format!("127.0.0.1:{}", page.port))
                .expect("hosts");
        let own = state.clone().with_instance(std::sync::Arc::new(hosted));
        unfurl_with(&own, job(), &page.policy()).await;
        assert_eq!(page.hits(), 0, "the server never asked for its own page");
        assert_eq!(stored(db.clone()).await, 0, "no server-made preview");
        unfurl_with(&elsewhere(state.clone()), job(), &page.policy()).await;
        assert_eq!(page.hits(), 1, "someone else's page is fetched");
        assert_eq!(stored(db.clone()).await, 1);
        crate::api::test_util::done(state, path).await;
    }

    #[tokio::test]
    async fn previews_off_makes_no_requests_stores_and_serves_nothing() {
        use crate::api::preview_images::fake::{png, response, upstream};
        let (state, path) = crate::api::test_util::temp_state("unfurl_switch").await;
        let state = elsewhere(state);
        let db = state.db.clone();
        let image = upstream(response("200 OK", &[], &png(4, 4))).await;
        let html = format!(
            "<html><head><title>Page</title><meta property=\"og:image\" content=\"{}\"></head></html>",
            image.url("/og.png")
        );
        let page = upstream(response(
            "200 OK",
            &[("content-type", "text/html".to_string())],
            html.as_bytes(),
        ))
        .await;
        let cid: i64 = sqlx::query("SELECT id FROM channels WHERE server = 'rchat'")
            .fetch_one(&db)
            .await
            .expect("general")
            .try_get(0)
            .expect("id");
        let content = format!("see {}", page.url("/post"));
        let mid: i64 = sqlx::query("INSERT INTO messages(channel_id, author, content, created_at) VALUES($1, 'a', $2, 1) RETURNING id")
            .bind(cid)
            .bind(&content)
            .fetch_one(&db)
            .await
            .expect("msg")
            .try_get(0)
            .expect("id");
        let job = || UnfurlJob {
            server: Some("rchat".to_string()),
            channel_id: Some(cid),
            dm_id: None,
            dm_users: None,
            message_id: mid,
            urls: extract_urls(&content),
            no_gifs: false,
        };
        let switch = |on: &'static str| {
            let db = db.clone();
            async move {
                sqlx::query("INSERT INTO settings(key, value) VALUES('asset_previews', $1) ON CONFLICT(key) DO UPDATE SET value = excluded.value")
                    .bind(on)
                    .execute(&db)
                    .await
                    .expect("setting");
                crate::api::Settings::forget(&db);
            }
        };
        let stored = |db: Db| async move {
            sqlx::query("SELECT COUNT(*) FROM message_embeds WHERE message_id = $1")
                .bind(mid)
                .fetch_one(&db)
                .await
                .expect("count")
                .try_get::<i64, _>(0)
                .expect("n")
        };
        let shown = |db: Db| async move {
            crate::api::messages::load_broadcast(&db, mid)
                .await
                .expect("load")
                .expect("message")
                .embeds
        };
        let image_status = |state: AppState, policy: Policy| async move {
            match crate::api::preview_images::serve(
                &state,
                &axum::http::HeaderMap::new(),
                mid,
                0,
                &policy,
            )
            .await
            {
                Ok(res) => res.status(),
                Err(ApiError(code, _, _)) => code,
            }
        };
        switch("0").await;
        unfurl_with(&state, job(), &page.policy()).await;
        assert_eq!(page.hits(), 0, "no request for the page");
        assert_eq!(stored(db.clone()).await, 0, "nothing stored");
        switch("1").await;
        crate::db::NewUser::plain("a").add(&db).await;
        crate::api::access_profiles::content::tests::assign(
            &db,
            "a",
            &[("asset_previews", "false")],
        )
        .await;
        unfurl_with(&state, job(), &page.policy()).await;
        assert_eq!(
            page.hits(),
            0,
            "the stored author's profile denies the queued job"
        );
        assert_eq!(stored(db.clone()).await, 0);
        sqlx::query("UPDATE users SET profile_id=NULL WHERE username='a'")
            .execute(&db)
            .await
            .expect("move the author back to Default");
        unfurl_with(&state, job(), &page.policy()).await;
        assert_eq!(page.hits(), 1);
        assert_eq!(stored(db.clone()).await, 1);
        let embeds = shown(db.clone()).await;
        let served = embeds[0].image_url.clone().expect("image");
        assert!(
            served.starts_with(&format!("/api/messages/{mid}/embeds/0/image?v=")),
            "{served}"
        );
        assert!(
            !served.contains("127.0.0.1"),
            "the source never reaches clients"
        );
        switch("0").await;
        assert!(
            shown(db.clone()).await.is_empty(),
            "stored previews are not served"
        );
        assert_eq!(
            image_status(state.clone(), image.policy()).await,
            StatusCode::NOT_FOUND
        );
        assert_eq!(image.hits(), 0, "no request for the image");
        let exception = crate::api::access_profiles::content::tests::exception;
        exception(&db, "a", "asset_previews", "true").await;
        assert_eq!(shown(db.clone()).await.len(), 1);
        assert_eq!(
            image_status(state.clone(), image.policy()).await,
            StatusCode::OK
        );
        assert_eq!(image.hits(), 1);
        switch("1").await;
        exception(&db, "a", "asset_previews", "false").await;
        assert!(shown(db.clone()).await.is_empty());
        assert_eq!(
            image_status(state.clone(), image.policy()).await,
            StatusCode::NOT_FOUND
        );
        assert_eq!(image.hits(), 1);
        crate::api::test_util::done(state, path).await;
    }

    #[test]
    fn failed_urls_are_skipped_for_a_while() {
        let url = "https://dead.example/failed-skip";
        let start = Instant::now();
        assert!(!failed_lately(url, start));
        note_failure(url, start);
        assert!(failed_lately(url, start + Duration::from_secs(5)));
        assert!(!failed_lately(url, start + FAILED_FOR));
    }
}
