use crate::api::SettingsExt as _;
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, RwLock};
use std::time::Duration;
use tokio::time::Instant;

use axum::Json;
use axum::extract::{FromRequest, Path, Query, Request, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, KeyInit, Mac};
use rand::Rng;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use sqlx::Row;
use tokio::sync::mpsc;
use url::Url;
use utoipa::{IntoParams, ToSchema};
use zeroize::Zeroizing;

use crate::api::access::perms::Perm;
use crate::api::access::switches::{On, Switches};
use crate::api::access::{
    Proof, ResolvedChannel, ServerAccess, plain_member_perms, resolve_channel, resolve_message,
    resolve_server, timed_out_error, webhook_channel,
};
use crate::api::access_profiles::content::Manage;
use crate::api::audit::{self, Action, Actor, Details, Entry, Target, TargetKind};
use crate::api::budget::slow_down;
use crate::api::messages::{
    Place, Quoted, Quotes, SendReq, attach_embeds, cannot_reply, insert_message, load_broadcast,
    load_message, partial_quote, replied,
};
use crate::api::names::{STAFF_NAME, hidden_char, name_keys, names_clash};
use crate::api::pings::{
    GroupRights, PingScope, RoleRights, UserMentions, announce_counts, group_mentions_as,
    ping_message_for, pinged_by, store_group_pings,
};
use crate::api::polls::PollReq;
use crate::api::rare::{self, Rare};
use crate::api::rich_embeds::{Cards, RichEmbed};
use crate::api::seal;
use crate::api::{
    ApiError, ApiErrorBody, Authed, Message, OkResp, ProfanityTarget, Settings, UserRef, allowed,
    check_len, embeds, media, ok, valid_color,
};
use crate::crypt::body::{Opened, Parts};
use crate::crypt::copies::{self, DELIVERIES};
use crate::crypt::secrets::{HOOK_COLUMN, HOOK_TABLE, Sealer, open_or};
use crate::db::job_queue::{LOGOUT, OUTGOING, PEER_OUTGOING, Pool};
use crate::db::webhooks as stored;
use crate::db::{AvatarKind, ChannelKind, Db, User, get_user, live_users, lock_server, pepper};
use crate::limits::bucket::{self, Keyed};
use crate::net_guard::{self, AllowedHost, Http, Policy};
use crate::outbound::Value;
use crate::state::AppState;
use crate::ws::{Updated, WsEvent};
use rchat_settings::features::{AssetPreviews, Gifs, IncomingWebhooks, OutgoingWebhooks};
use stored::HOSTED;
pub(super) use stored::{PEER, Tables};

pub(crate) mod application;
pub(crate) mod automation;
pub(crate) mod p2p;
pub(crate) mod p2p_out;

/// Longest webhook name.
pub const NAME_MAX: usize = 80;
/// Longest outgoing webhook URL.
pub const URL_MAX: usize = 2048;
/// The refusal past `CHANNEL_WEBHOOKS_MAX` (`channel_full`) or `SERVER_WEBHOOKS_MAX`.
fn hooks_full(limits: &crate::limits::Limits, channel_full: bool) -> ApiError {
    let control = match channel_full {
        true => &rchat_settings::items::CHANNEL_WEBHOOKS_MAX,
        false => &rchat_settings::items::SERVER_WEBHOOKS_MAX,
    };
    ApiError::limit(
        StatusCode::BAD_REQUEST,
        format!(
            "A channel can have at most {} webhooks and a server {}",
            limits.channel_webhooks_max, limits.server_webhooks_max
        ),
        control,
    )
}

/// Seconds to wait before each retry; tries past the last step wait as long as the last.
pub const BACKOFF: [i64; 5] = [10, 30, 120, 600, 1800];
/// Failed deliveries in a row that turn an outgoing webhook off.
pub const DISABLE_AFTER: i64 = 10;
/// Largest payload sent.
pub const PAYLOAD_MAX: usize = 64 * 1024;
/// Most response bytes read (then discarded).
pub const RESPONSE_CAP: usize = 16 * 1024;
/// Executions per webhook in `HOOK_WINDOW`.
pub const HOOK_BURST: u32 = rchat_settings::items::WEBHOOK_HOOK_BURST.default() as u32;
const HOOK_WINDOW: Duration = Duration::from_secs(2);
/// Webhook messages per channel per minute, all of its webhooks together.
pub const CHANNEL_BUDGET: u32 = rchat_settings::items::WEBHOOK_CHANNEL_PER_MINUTE.default() as u32;
/// Most bytes of JSON in a webhook message: the body, or the `payload_json` part.
const EXECUTE_JSON_MAX: usize = 2 * 1024 * 1024;
/// Most bytes of a multipart body of a webhook that can not upload, or whose owner has no room
/// free for it: its JSON and part headers.
const EXECUTE_FORM_MAX: usize = EXECUTE_JSON_MAX + 64 * 1024;
/// The fixed User-Agent of outgoing requests: never anything about the instance or its owner.
pub const USER_AGENT: &str = "rchat-webhooks/1.0";
const TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) const UNKNOWN: &str = "Unknown webhook";
pub(crate) const UNKNOWN_MESSAGE: &str = "Unknown message";
pub(super) const MANAGE_BITS: i64 = Perm::ManageWebhooks as i64 | Perm::ManageChannels as i64;

use rchat_content::hooks::{Data, data, known_event};
pub use rchat_content::hooks::{EVENTS, author_key, envelope, hook_of};

fn avatar_parts(avatar: Option<&str>) -> (AvatarKind, Option<String>) {
    match avatar {
        Some(c) if valid_color(c) => (AvatarKind::Color, Some(c.to_lowercase())),
        Some(_) | None => (AvatarKind::Identicon, None),
    }
}

fn stored_avatar(kind: AvatarKind, color: Option<&str>) -> String {
    match (kind, color) {
        (AvatarKind::Color, Some(c)) => c.to_lowercase(),
        (_, _) => "identicon".to_string(),
    }
}

/// How a webhook message's author is shown: the name and avatar it posted with.
pub fn author_ref(id: i64, name: Option<&str>, avatar: Option<&str>) -> UserRef {
    let follow = avatar
        .and_then(|stored| stored.strip_prefix("follow:"))
        .and_then(|v| serde_json::from_str::<(AvatarKind, Option<String>, Option<String>)>(v).ok());
    let (avatar_kind, avatar_color, avatar_image) = follow.unwrap_or_else(|| {
        let (kind, color) = avatar_parts(avatar);
        (kind, color, None)
    });
    UserRef {
        username: author_key(id),
        display_name: name.unwrap_or("Webhook").to_string(),
        avatar_kind,
        avatar_color,
        avatar_image,
        reply_preference: None,
    }
}

/// Current names and avatars of webhooks, for author keys outside their own messages (forward
/// origins, ping actors). Deleted webhooks are shown as `Webhook`.
pub async fn current_refs(db: &Db, ids: &[i64]) -> HashMap<String, UserRef> {
    let mut out: HashMap<String, UserRef> = ids
        .iter()
        .map(|id| (author_key(*id), author_ref(*id, None, None)))
        .collect();
    for chunk in ids.chunks(500) {
        if let Ok(rows) = stored::shown(db, chunk).await {
            for r in &rows {
                let Ok(id) = r.try_get::<i64, _>(0) else {
                    continue;
                };
                let name: Option<String> = r.try_get(1).ok();
                let kind = r
                    .try_get::<String, _>(2)
                    .ok()
                    .and_then(|k| crate::db::avatar_kind(&k).ok())
                    .unwrap_or(AvatarKind::Identicon);
                let color: Option<String> = r.try_get(3).ok().flatten();
                let avatar = stored_avatar(kind, color.as_deref());
                out.insert(
                    author_key(id),
                    author_ref(id, name.as_deref(), Some(&avatar)),
                );
            }
        }
    }
    out
}

pub use rchat_wire::MessageWebhook;

/// What `insert_message` stores for a webhook message.
pub struct HookPost {
    pub id: i64,
    pub name: String,
    pub avatar: String,
}

impl HookPost {
    pub(super) fn from_follow(id: i64, author: &UserRef) -> Self {
        let look = serde_json::to_string(&(
            author.avatar_kind,
            &author.avatar_color,
            &author.avatar_image,
        ))
        .expect("a stored avatar is JSON");
        Self {
            id,
            name: author.display_name.clone(),
            avatar: format!("follow:{look}"),
        }
    }
}

fn blank(s: &str) -> bool {
    s.trim().is_empty()
}

fn new_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

fn mac(key: &[u8], parts: &[&[u8]]) -> Vec<u8> {
    let mut m = <Hmac<Sha256> as KeyInit>::new_from_slice(key).expect("hmac key");
    for p in parts {
        m.update(p);
    }
    m.finalize().into_bytes().to_vec()
}

/// The stored form of a webhook token: an HMAC under the instance pepper, so a leaked
/// database does not hand out working tokens.
pub fn token_hash(pepper: &[u8], token: &str) -> String {
    format!(
        "k:{}",
        hex::encode(mac(pepper, &[b"webhook-token\n", token.as_bytes()]))
    )
}

/// Compares in time that depends only on the lengths.
pub fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// `sha256=<hex>` of HMAC-SHA256 under `secret` over `<timestamp>.<body>`.
pub fn signature(secret: &str, timestamp: i64, body: &[u8]) -> String {
    format!("sha256={}", hex::encode(signed(secret, timestamp, body)))
}

/// The HMAC of a delivery under the hook's secret.
fn signed(secret: &str, timestamp: i64, body: &[u8]) -> Vec<u8> {
    mac(
        secret.as_bytes(),
        &[timestamp.to_string().as_bytes(), b".", body],
    )
}

/// Refuses while the instance has incoming webhooks off: the same answer for every caller,
/// server, webhook and token, before any of them is looked at.
/// Outgoing webhooks are on for the site, else the refusal who manages webhooks gets, for a
/// server's webhooks and a P2P room's.
pub(super) fn sending_on(switches: &Switches) -> Result<On<'_, OutgoingWebhooks>, ApiError> {
    switches.part::<OutgoingWebhooks>().ok_or_else(|| {
        ApiError::off_site(
            StatusCode::FORBIDDEN,
            "Outgoing webhooks are turned off on this instance",
            &rchat_settings::items::OUTGOING_WEBHOOKS,
        )
    })
}

fn switched_on(switches: &Switches) -> Result<On<'_, IncomingWebhooks>, ApiError> {
    switches.part::<IncomingWebhooks>().ok_or_else(|| {
        crate::api::policy::refused(
            &rchat_settings::items::FEATURE_INCOMING_WEBHOOKS,
            crate::api::access::not_found(),
        )
    })
}

pub(super) async fn takes_hook(tx: &mut sqlx::AnyConnection, id: i64) -> Result<(), ApiError> {
    use rchat_settings::features::{INCOMING_WEBHOOKS, OffAt};
    let row = stored::incoming_switches(tx, id)
        .await?
        .ok_or_else(crate::api::access::not_found)?;
    let site = row.try_get::<Option<String>, _>(0)?.map_or_else(
        || rchat_settings::items::FEATURE_INCOMING_WEBHOOKS.default(),
        |value| value == "1",
    );
    if !site {
        return Err(crate::api::access::switches::refusal(
            &INCOMING_WEBHOOKS,
            OffAt::Site,
        ));
    }
    for (col, level) in [(1, OffAt::Server), (2, OffAt::Channel)] {
        if row.try_get::<Option<i64>, _>(col)? == Some(0) {
            return Err(crate::api::access::switches::refusal(
                &INCOMING_WEBHOOKS,
                level,
            ));
        }
    }
    Ok(())
}

async fn site_switches(db: &Db) -> Switches {
    Switches::site(&Settings::cached(db).await)
}

fn unknown() -> ApiError {
    crate::api::access::missing(crate::api::access::Missing::Webhook)
}

fn unknown_message() -> ApiError {
    crate::api::access::missing(crate::api::access::Missing::WebhookMessage)
}

/// An incoming webhook as stored.
#[derive(Clone, Debug)]
struct Hook {
    id: i64,
    server: String,
    channel_id: i64,
    name: String,
    avatar_kind: AvatarKind,
    avatar_color: Option<String>,
    creator: Option<String>,
    creator_mentions: bool,
}

fn hook_row(r: &sqlx::any::AnyRow) -> sqlx::Result<Hook> {
    Ok(Hook {
        id: r.try_get(0)?,
        server: r.try_get(1)?,
        channel_id: r.try_get(2)?,
        name: r.try_get(3)?,
        avatar_kind: crate::db::avatar_kind(&r.try_get::<String, _>(4)?)?,
        avatar_color: r.try_get(5)?,
        creator: r.try_get(6)?,
        creator_mentions: r.try_get::<i64, _>(7)? != 0,
    })
}

/// The webhook `id` answers to `token`. Unknown ids, deleted webhooks and wrong tokens get the
/// same 404 after the same work.
async fn hook_for(
    on: &On<'_, IncomingWebhooks>,
    db: &Db,
    id: &str,
    token: &str,
) -> Result<Hook, ApiError> {
    let row = match hook_id(id) {
        Some(id) => stored::incoming(db, id).await?,
        None => None,
    };
    Ok(hook_row(&token_row(on, db, row, 10, token).await?)?)
}

/// The id a webhook URL names; none for anything that is no positive number.
pub(super) fn hook_id(id: &str) -> Option<i64> {
    id.parse::<i64>().ok().filter(|id| *id > 0)
}

/// The stored row of an incoming webhook of either kind when it answers to `token`, whose hash
/// the row keeps in column `hash_at`. A missing row and a wrong token get the same 404 after the
/// same work.
pub(super) async fn token_row(
    _on: &On<'_, IncomingWebhooks>,
    db: &Db,
    row: Option<sqlx::any::AnyRow>,
    hash_at: usize,
    token: &str,
) -> Result<sqlx::any::AnyRow, ApiError> {
    let pepper = pepper(db).await?;
    let given = token_hash(&pepper, token);
    let stored: String = match &row {
        Some(r) => r.try_get(hash_at)?,
        None => token_hash(&pepper, "\n"),
    };
    match (row, same(stored.as_bytes(), given.as_bytes())) {
        (Some(r), true) => Ok(r),
        (_, _) => Err(unknown()),
    }
}

/// How this server-managed webhook receives messages.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum HookKind {
    /// Messages arrive from an application using its secret URL.
    #[default]
    Incoming,
    /// Announcements arrive through the subscription owned by this channel.
    Follow,
}

/// Webhook details available to its managers. The token is never included.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct Webhook {
    /// The application that added this webhook, where applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub application: Option<String>,
    /// The source of requests to this webhook.
    #[serde(default)]
    pub kind: HookKind,
    /// Source names and current subscription state for a followed channel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = super::follows::HookFollow, required = false)]
    pub follow: Option<super::follows::HookFollow>,
    /// Webhook id, the first part of its URL.
    pub id: i64,
    /// The channel it posts into.
    pub channel_id: i64,
    /// Default name of its messages.
    pub name: String,
    /// How its default avatar is drawn.
    pub avatar_kind: AvatarKind,
    /// `#rrggbb` when `avatar_kind` is `color`.
    pub avatar_color: Option<String>,
    /// Who created it; `null` once that account is gone.
    pub creator: Option<UserRef>,
    /// Whether it may use `@everyone`, `@here` and role mentions (`allowed_mentions` still has
    /// to ask): its creator could when they created it. Checked again on every message.
    pub mentions: bool,
    /// When it was created, Unix seconds.
    pub created_at: i64,
    /// When it last posted, Unix seconds; `null` if never.
    pub last_used_at: Option<i64>,
}

/// A webhook with its token, returned once when it is created or its token is reset.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct WebhookSecret {
    #[serde(flatten)]
    pub webhook: Webhook,
    /// The secret part of its URL. Shown only now; only a keyed hash is stored.
    pub token: String,
    /// The path to post to, `/api/v1/webhooks/{id}/{token}`.
    pub path: String,
}

async fn webhook_rows(db: &Db, rows: &[sqlx::any::AnyRow]) -> Result<Vec<Webhook>, ApiError> {
    let mut through = HashMap::new();
    if let Some(row) = rows.first() {
        let server: String = row.try_get(1)?;
        let apps: Vec<(i64, String)> = sqlx::query_as(
            "SELECT h.hook_id,a.name FROM application_webhooks h JOIN webhooks w ON w.id=h.hook_id
             JOIN grants g ON g.id=h.grant_id JOIN applications a ON a.id=g.app_id
             JOIN users u ON u.uid=g.uid AND u.username=w.creator WHERE w.server=$1",
        )
        .bind(server)
        .fetch_all(db)
        .await?;
        through.extend(apps);
    }
    let creators: Vec<String> = rows
        .iter()
        .filter_map(|r| r.try_get::<Option<String>, _>(6).ok().flatten())
        .collect();
    let refs = crate::api::user_refs(db, &creators).await;
    let live: Vec<String> = live_users(db, &creators).await?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let hook = hook_row(r)?;
        let (kind, follow) = match r.try_get::<String, _>(11)?.as_str() {
            "incoming" => (HookKind::Incoming, None),
            "follow" => match super::follows::hook_follow(db, hook.id).await? {
                Some(f) => (HookKind::Follow, Some(f)),
                None => continue,
            },
            _ => continue,
        };
        out.push(Webhook {
            application: through.remove(&hook.id),
            kind,
            follow,
            id: hook.id,
            channel_id: hook.channel_id,
            name: hook.name,
            avatar_kind: hook.avatar_kind,
            avatar_color: hook.avatar_color,
            creator: hook
                .creator
                .filter(|c| live.contains(c))
                .and_then(|c| refs.get(&c).cloned()),
            mentions: hook.creator_mentions,
            created_at: r.try_get(8)?,
            last_used_at: r.try_get(9)?,
        });
    }
    Ok(out)
}

/// The server, for a manager of its webhooks: a member (or a site admin) whose permissions
/// include Manage webhooks or Manage channels. Others who can't open it, and non-members, get
/// the uniform 404.
async fn manager(state: &AppState, user: &User, name: &str) -> Result<ServerAccess, ApiError> {
    let db = &state.db;
    let access = resolve_server(db, name, Some(user), &Proof::none()).await?;
    check_manager(db, &access).await?;
    Ok(access)
}

pub(super) async fn check_manager(db: &Db, access: &ServerAccess) -> Result<(), ApiError> {
    let access = access.member_or_staff()?;
    match (access.perms(db).await?, access.view_perms(db).await?) {
        (p, _) if p & MANAGE_BITS != 0 => Ok(()),
        (_, v) if v & MANAGE_BITS != 0 => Err(timed_out_error()),
        (_, _) => Err(access
            .missing_permission(db, &[Perm::ManageWebhooks, Perm::ManageChannels])
            .await?),
    }
}

/// Who a manager's change is logged as: a site admin who manages only through instance powers
/// is the unnamed staff.
pub(super) async fn manager_actor(
    db: &Db,
    access: &ServerAccess,
    user: &User,
) -> Result<Actor, ApiError> {
    let plain = access.member_perms(db, &user.username).await?;
    Ok(access.channel_actor(user.staff().is_some() && plain & MANAGE_BITS == 0))
}

/// A change by someone other than a hook's owner that sets what it can receive or do makes
/// them the owner, so its rights are always theirs. They must hold Manage webhooks or Manage
/// channels as a plain member (as for creating one). Returns their plain permissions when
/// ownership moves, `None` when they already own it.
async fn takeover(
    db: &Db,
    access: &ServerAccess,
    user: &User,
    owner: Option<&str>,
) -> Result<Option<i64>, ApiError> {
    if owner == Some(user.username.as_str()) {
        return Ok(None);
    }
    let plain = access.member_perms(db, &user.username).await?;
    match access.is_member() && plain & MANAGE_BITS != 0 {
        true => Ok(Some(plain)),
        false => Err(ApiError::perm("Missing permission", "ManageWebhooks")),
    }
}

/// A text channel of the manager's server that they can see.
async fn manager_channel(
    db: &Db,
    access: &ServerAccess,
    user: &User,
    id: i64,
) -> Result<ResolvedChannel, ApiError> {
    let channel = allowed(resolve_channel(db, id, Some(user), &Proof::none()).await)?
        .filter(|c| c.server().name() == access.name())
        .ok_or_else(|| ApiError::invalid("Unknown channel", "channel_id"))?;
    match channel.kind() {
        ChannelKind::Text | ChannelKind::Forum => Ok(channel),
        ChannelKind::Voice => Err(ApiError::invalid(
            "Webhooks post only in text channels",
            "channel_id",
        )),
    }
}

/// Checks a webhook name: 1 to 80 characters after trimming, no control, format or invisible
/// characters, the profanity filter, and never a name that passes for someone in the server:
/// a member's username or display name, or the instance staff, compared by `name_key`.
async fn check_name(
    db: &Db,
    settings: &Settings,
    server: &str,
    raw: &str,
) -> Result<String, ApiError> {
    let name = raw.trim().to_string();
    if name.is_empty() {
        return Err(ApiError::invalid("Name is required", "name"));
    }
    check_len(&name, NAME_MAX, "Name")?;
    if name.chars().any(hidden_char) {
        return Err(ApiError::invalid("Name has invalid characters", "name"));
    }
    settings.check_profanity(ProfanityTarget::Usernames, &name)?;
    let keys = name_keys(&name);
    if keys.iter().any(String::is_empty) {
        return Err(ApiError::invalid("Name is required", "name"));
    }
    let mut taken = names_clash(&keys, &name_keys(STAFF_NAME));
    if !taken {
        let rows = stored::member_names(db, server).await?;
        for r in &rows {
            let (username, display): (String, String) = (r.try_get(0)?, r.try_get(1)?);
            if names_clash(&keys, &name_keys(&username)) || names_clash(&keys, &name_keys(&display))
            {
                taken = true;
                break;
            }
        }
    }
    match taken {
        true => Err(ApiError::conflict(
            StatusCode::BAD_REQUEST,
            "That name belongs to someone in this server. Pick another name",
        )),
        false => Ok(name),
    }
}

fn check_avatar(kind: AvatarKind, color: Option<&str>) -> Result<Option<String>, ApiError> {
    match (kind, color) {
        (AvatarKind::Identicon, _) => Ok(None),
        (AvatarKind::Color, Some(c)) if valid_color(c) => Ok(Some(c.to_lowercase())),
        (AvatarKind::Color, _) => Err(ApiError::invalid(
            "Avatar color must be #rrggbb",
            "avatar_color",
        )),
    }
}

fn webhook_entry(server: &str, actor: &Actor, action: Action, id: i64, name: &str) -> Entry {
    Entry::new(server, actor, action).target(Target::with_id(TargetKind::Webhook, id, Some(name)))
}

/// A new incoming webhook.
#[derive(Deserialize, ToSchema)]
pub struct NewWebhook {
    /// A text channel of the server that you can see.
    pub channel_id: i64,
    /// 1 to 80 characters. It cannot be the username or display name of anyone in the server.
    pub name: String,
    /// Defaults to `identicon`.
    #[serde(default)]
    pub avatar_kind: Option<AvatarKind>,
    /// `#rrggbb`, required with `avatar_kind` `color`.
    #[serde(default)]
    pub avatar_color: Option<String>,
}

/// Changes to an incoming webhook; omitted fields stay.
#[derive(Deserialize, ToSchema)]
pub struct WebhookPatch {
    /// Move it to this text channel (at most 15 webhooks per channel by default,
    /// `CHANNEL_WEBHOOKS_MAX`).
    #[serde(default)]
    pub channel_id: Option<i64>,
    /// 1 to 80 characters, checked like a new name.
    #[serde(default)]
    pub name: Option<String>,
    /// How its default avatar is drawn.
    #[serde(default)]
    pub avatar_kind: Option<AvatarKind>,
    /// `#rrggbb`, required for `color` unless it already has one.
    #[serde(default)]
    pub avatar_color: Option<String>,
}

/// List incoming webhooks
///
/// The server's incoming webhooks in channels you can see, oldest first. Requires the Manage
/// webhooks or Manage channels permission. Tokens are never listed. General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/servers/{name}/webhooks", tag = "Webhooks", params(("name" = String, Path, description = "Server name")), responses((status = 200, description = "The webhooks", body = Vec<Webhook>), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 403, description = "`Missing permission`, or `You are timed out in this server`", body = ApiErrorBody), (status = 404, description = "`Server not found or wrong password`: no such server, one you have no access to, or one you are not a member of (identical responses)", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn list_webhooks(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
) -> Result<Json<Vec<Webhook>>, ApiError> {
    let access = manager(&state, &user, &name).await?;
    let db = &state.db;
    let rights = access.channel_rights(db).await?;
    let rows = stored::list(db, access.key()).await?;
    let rows: Vec<_> = rows
        .into_iter()
        .filter(|r| r.try_get::<i64, _>(2).is_ok_and(|cid| rights.shows(cid)))
        .collect();
    Ok(Json(webhook_rows(db, &rows).await?))
}

/// Create an incoming webhook
///
/// Creates a webhook that posts into one text channel of the server, and returns its token
/// once. Anyone with the URL `/api/v1/webhooks/{id}/{token}` can post there as the webhook, so
/// treat it like a password. At most 15 per channel and 100 per server by default
/// (`CHANNEL_WEBHOOKS_MAX`, `SERVER_WEBHOOKS_MAX`). Requires membership
/// with the Manage webhooks or Manage channels permission. Whether the webhook may use group
/// mentions is fixed now from your Mention everyone permission (and checked again on every
/// message). Logged in the audit log. Answers 404 for everyone while the instance has
/// `incoming_webhooks` off. A server or channel that disables incoming webhooks refuses new
/// hooks there with a 403. Strict rate-limit bucket.
/// New webhooks, new webhook tokens and secrets, and test events are rare requests of one kind: at
/// most `RARE_REQUESTS_PER_HOUR` (20) an hour and `RARE_REQUESTS_PER_DAY` (100) a day per account
/// by default.
#[utoipa::path(post, path = "/api/v1/servers/{name}/webhooks", tag = "Webhooks", params(("name" = String, Path, description = "Server name")), request_body = NewWebhook, responses((status = 200, description = "The webhook with its token", body = WebhookSecret), (status = 400, description = "Unknown or voice channel, an invalid or taken name (`That name belongs to someone in this server. Pick another name`), an invalid avatar color, the profanity filter, or `A channel can have at most 15 webhooks and a server 100` with the configured numbers (reason `limit`)", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 403, description = "`Missing permission`, or `You are timed out in this server`", body = ApiErrorBody), (status = 404, description = "`Server not found or wrong password` (identical for servers you cannot open or are not a member of). `Not found` with reason `off_site` and control `incoming_webhooks`: the instance has incoming webhooks off", body = ApiErrorBody), (status = 429, description = "`You've done this too often. Try again later.` (JSON, with `Retry-After`): past the rare requests of this kind. Too many requests", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn create_webhook(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
    Json(req): Json<NewWebhook>,
) -> Result<Json<WebhookSecret>, ApiError> {
    let prepared = application::prepare(&state, user, &name, req).await?;
    let db = &state.db;
    let mut tx = db.begin().await?;
    let row = prepared.save(&state, &mut tx, None).await?;
    tx.commit().await?;
    let id: i64 = row.try_get(0)?;
    let token = prepared.token;
    let webhook = webhook_rows(db, &[row]).await?.remove(0);
    Ok(Json(WebhookSecret {
        path: format!("/api/v1/webhooks/{id}/{token}"),
        token,
        webhook,
    }))
}

async fn managed_hook(
    db: &Db,
    access: &ServerAccess,
    user: &User,
    id: i64,
) -> Result<(Hook, sqlx::any::AnyRow), ApiError> {
    let row = stored::managed(db, access.key(), id)
        .await?
        .ok_or_else(unknown)?;
    let hook = hook_row(&row)?;
    if allowed(resolve_channel(db, hook.channel_id, Some(user), &Proof::none()).await)?.is_none() {
        return Err(unknown());
    }
    Ok((hook, row))
}

/// Edit an incoming webhook
///
/// Renames it, changes its avatar or moves it to another text channel you can see. The token
/// stays. Moving someone else's webhook makes you its owner: whether it may use group mentions
/// is then taken from your Mention everyone permission (this needs Manage webhooks or Manage
/// channels as a member). Requires the Manage webhooks or Manage channels permission. Logged in
/// the audit log. General rate-limit bucket.
#[utoipa::path(patch, path = "/api/v1/servers/{name}/webhooks/{id}", tag = "Webhooks", params(("name" = String, Path, description = "Server name"), ("id" = i64, Path, description = "Webhook id")), request_body = WebhookPatch, responses((status = 200, description = "The webhook", body = Webhook), (status = 400, description = "Invalid name, avatar or channel, or `A channel can have at most 15 webhooks` with the configured number (`CHANNEL_WEBHOOKS_MAX`, reason `limit`)", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 403, description = "`Missing permission`, or `You are timed out in this server`", body = ApiErrorBody), (status = 404, description = "`Server not found or wrong password`, or `Unknown webhook` (also for webhooks in channels you cannot see)", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn update_webhook(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((name, id)): Path<(String, i64)>,
    Json(req): Json<WebhookPatch>,
) -> Result<Json<Webhook>, ApiError> {
    let WebhookPatch {
        channel_id,
        name: new_name,
        avatar_kind,
        avatar_color,
    } = req;
    let access = manager(&state, &user, &name).await?;
    let db = &state.db;
    let settings = Manage::Incoming.require(db, &user.username).await?;
    let (hook, row) = managed_hook(db, &access, &user, id).await?;
    if row.try_get::<String, _>(11)? == "follow" {
        return Err(ApiError::invalid(
            "Change follows in the channel's Follows list",
            "kind",
        ));
    }

    let channel = match channel_id {
        Some(cid) if cid != hook.channel_id => {
            Some(manager_channel(db, &access, &user, cid).await?.id())
        }
        Some(_) | None => None,
    };
    let new_name = match new_name {
        Some(n) if n.trim() != hook.name => check_name(db, &settings, access.name(), &n).await?,
        Some(_) | None => hook.name.clone(),
    };
    let kind = avatar_kind.unwrap_or(hook.avatar_kind);
    let color = match (avatar_kind, avatar_color) {
        (None, None) => hook.avatar_color.clone(),
        (_, given) => check_avatar(kind, given.as_deref().or(hook.avatar_color.as_deref()))?,
    };
    let before = audit::channel_ref(db, hook.channel_id).await?;
    let after = match channel {
        Some(cid) => audit::channel_ref(db, cid).await?,
        None => before.clone(),
    };
    let mut details = Details::new()
        .change("name", hook.name.clone(), new_name.clone())
        .change(
            "avatar",
            stored_avatar(hook.avatar_kind, hook.avatar_color.as_deref()),
            stored_avatar(kind, color.as_deref()),
        );
    if let (Some(b), Some(a)) = (&before, &after) {
        details = details
            .change("channel", b.name.clone(), a.name.clone())
            .mention(b)
            .channel(a);
    }
    let owner = match channel {
        Some(_) => takeover(db, &access, &user, hook.creator.as_deref()).await?,
        None => None,
    };
    if owner.is_some() {
        details = details.change("owner", hook.creator.clone(), user.username.clone());
    }
    let actor = manager_actor(db, &access, &user).await?;
    let mut tx = db.begin().await?;
    lock_server(&mut tx, access.name()).await?;
    if let Some(id) = channel {
        takes_hook(&mut tx, id).await?;
    }
    let moved = stored::update(
        &mut tx,
        id,
        &stored::HookEdit {
            name: &new_name,
            avatar_kind: kind.as_str(),
            avatar_color: color.as_deref(),
            channel: channel.unwrap_or(hook.channel_id),
            channel_max: state.limits.channel_webhooks_max,
            editor: stored::NewOwner {
                username: &user.username,
                mentions: owner.is_some_and(|p| p & Perm::MentionEveryone as i64 != 0),
            },
            takes: owner.is_some(),
        },
    )
    .await?;
    if moved == 0 {
        return Err(ApiError::limit(
            StatusCode::BAD_REQUEST,
            format!(
                "A channel can have at most {} webhooks",
                state.limits.channel_webhooks_max
            ),
            &rchat_settings::items::CHANNEL_WEBHOOKS_MAX,
        ));
    }
    if details.has_changes() {
        audit::record(
            &mut tx,
            webhook_entry(access.name(), &actor, Action::WebhookUpdate, id, &new_name)
                .details(details),
        )
        .await?;
    }
    tx.commit().await?;
    let (_, row) = managed_hook(db, &access, &user, id).await?;
    Ok(Json(webhook_rows(db, &[row]).await?.remove(0)))
}

/// Reset an incoming webhook's token
///
/// Makes a new token and returns it once; the old URL stops working at once. Resetting someone
/// else's webhook makes you its owner: whether it may use group mentions is then taken from
/// your Mention everyone permission (this needs Manage webhooks or Manage channels as a
/// member). Instance staff without those permissions as a member reset it without taking it
/// over; the owner stays. Requires the Manage webhooks or Manage channels permission. Logged in the audit
/// log. Strict rate-limit bucket.
/// New webhooks, new webhook tokens and secrets, and test events are rare requests of one kind: at
/// most `RARE_REQUESTS_PER_HOUR` (20) an hour and `RARE_REQUESTS_PER_DAY` (100) a day per account
/// by default.
#[utoipa::path(post, path = "/api/v1/servers/{name}/webhooks/{id}/token", tag = "Webhooks", params(("name" = String, Path, description = "Server name"), ("id" = i64, Path, description = "Webhook id")), responses((status = 200, description = "The webhook with its new token", body = WebhookSecret), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 403, description = "`Missing permission` (also when taking over someone else's webhook without Manage webhooks or Manage channels as a member), or `You are timed out in this server`", body = ApiErrorBody), (status = 404, description = "`Server not found or wrong password`, or `Unknown webhook`. `Not found` with reason `off_site` and control `incoming_webhooks`: the instance has incoming webhooks off", body = ApiErrorBody), (status = 429, description = "`You've done this too often. Try again later.` (JSON, with `Retry-After`): past the rare requests of this kind. Too many requests", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn reset_token(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((name, id)): Path<(String, i64)>,
) -> Result<Json<WebhookSecret>, ApiError> {
    let settings = Manage::Incoming.require(&state.db, &user.username).await?;
    switched_on(&Switches::site(&settings))?;
    let access = manager(&state, &user, &name).await?;
    let db = &state.db;
    let (hook, row) = managed_hook(db, &access, &user, id).await?;
    if row.try_get::<String, _>(11)? == "follow" {
        return Err(ApiError::invalid("Follows have no URL", "kind"));
    }

    rare::take(&state, Rare::Webhook, Some(&user))?;
    let actor = manager_actor(db, &access, &user).await?;
    let owner = match actor.is_staff() {
        true => None,
        false => takeover(db, &access, &user, hook.creator.as_deref()).await?,
    };
    let token = new_token();
    let hash = token_hash(&pepper(db).await?, &token);
    let mut tx = db.begin().await?;
    stored::set_token(
        &mut tx,
        id,
        &hash,
        stored::NewOwner {
            username: &user.username,
            mentions: owner.is_some_and(|p| p & Perm::MentionEveryone as i64 != 0),
        },
        owner.is_some(),
    )
    .await?;
    let details = match owner {
        Some(_) => Details::new().change("owner", hook.creator.clone(), user.username.clone()),
        None => Details::new(),
    };
    audit::record(
        &mut tx,
        webhook_entry(
            access.name(),
            &actor,
            Action::WebhookTokenReset,
            id,
            &hook.name,
        )
        .details(details),
    )
    .await?;
    tx.commit().await?;
    let (_, row) = managed_hook(db, &access, &user, id).await?;
    Ok(Json(WebhookSecret {
        webhook: webhook_rows(db, &[row]).await?.remove(0),
        path: format!("/api/v1/webhooks/{id}/{token}"),
        token,
    }))
}

/// Delete an incoming webhook
///
/// Its URL stops working; messages it posted stay (moderators delete them like any message).
/// Requires the Manage webhooks or Manage channels permission. Logged in the audit log.
/// General rate-limit bucket.
#[utoipa::path(delete, path = "/api/v1/servers/{name}/webhooks/{id}", tag = "Webhooks", params(("name" = String, Path, description = "Server name"), ("id" = i64, Path, description = "Webhook id")), responses((status = 200, description = "Deleted", body = OkResp), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 403, description = "`Missing permission`, or `You are timed out in this server`", body = ApiErrorBody), (status = 404, description = "`Server not found or wrong password`, or `Unknown webhook`", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn delete_webhook(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((name, id)): Path<(String, i64)>,
) -> Result<Json<OkResp>, ApiError> {
    let access = manager(&state, &user, &name).await?;
    let db = &state.db;
    let (hook, row) = managed_hook(db, &access, &user, id).await?;
    if row.try_get::<String, _>(11)? == "follow" {
        super::follows::remove_owned(&state, &user, id, Some(access.name())).await?;
        return Ok(ok());
    }

    let actor = manager_actor(db, &access, &user).await?;
    let place = audit::channel_ref(db, hook.channel_id).await?;
    let mut tx = db.begin().await?;
    stored::delete(&mut tx, id).await?;
    let details = match &place {
        Some(p) => Details::new().channel(p),
        None => Details::new(),
    };
    audit::record(
        &mut tx,
        webhook_entry(access.name(), &actor, Action::WebhookDelete, id, &hook.name)
            .details(details),
    )
    .await?;
    tx.commit().await?;
    Ok(ok())
}

/// Which mentions in a webhook message may ping. Omitted: `@username` mentions and the replied
/// author ping; `@everyone`, `@here` and roles never do.
#[derive(Clone, Debug, Default, Deserialize, ToSchema)]
pub struct AllowedMentions {
    /// Kinds to ping wherever they appear: `users`, `roles` and `everyone` (covers `@here`).
    #[serde(default)]
    pub parse: Vec<MentionKind>,
    /// Usernames that may be pinged (when `users` is not in `parse`). At most 100.
    #[serde(default)]
    pub users: Vec<String>,
    /// Role ids that may be pinged (when `roles` is not in `parse`). At most 100.
    #[serde(default)]
    pub roles: Vec<i64>,
    /// Ping the author of the `reply_to` message. Defaults to `false` here.
    #[serde(default)]
    pub replied_user: bool,
}

/// A kind of mention for `AllowedMentions.parse`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum MentionKind {
    Users,
    Roles,
    Everyone,
}

/// A message posted through a webhook. It needs `content`, an embed, a file or a poll.
#[derive(Default, Deserialize, ToSchema)]
pub struct ExecuteReq {
    /// Text, at most `limits.message_chars` characters (by default 4000,
    /// `MESSAGE_MAX_CHARS`), like a user message.
    #[serde(default)]
    pub content: String,
    /// Name for this message only, 1 to 80 characters, checked like the webhook's name.
    #[serde(default)]
    pub username: Option<String>,
    /// Avatar for this message only: `identicon` or `#rrggbb`.
    #[serde(default)]
    pub avatar: Option<String>,
    /// Post as a reply in the thread of this top-level message of the webhook's channel.
    #[serde(default)]
    pub thread_id: Option<i64>,
    /// Quote this message (a user or poll message in the same channel, or thread).
    #[serde(default)]
    pub reply_to: Option<i64>,
    /// Which mentions may ping; see `AllowedMentions`.
    #[serde(default)]
    pub allowed_mentions: Option<AllowedMentions>,
    /// A poll, as for `POST /api/v1/channels/{id}/messages`.
    #[serde(default)]
    pub poll: Option<PollReq>,
    /// At most 10 rich embeds.
    #[serde(default)]
    pub embeds: Vec<RichEmbed>,
    /// Blur the attached file (multipart only).
    #[serde(default)]
    pub media_spoiler: Option<bool>,
}

#[derive(Deserialize, IntoParams)]
pub struct ExecuteQuery {
    /// Answer with the posted message (200) instead of an empty 204.
    #[serde(default)]
    pub wait: bool,
}

/// What an incoming webhook may say through its token.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct WebhookInfo {
    /// Webhook id.
    pub id: i64,
    /// The channel it posts into.
    pub channel_id: i64,
    /// Default name of its messages.
    pub name: String,
    /// How its default avatar is drawn.
    pub avatar_kind: AvatarKind,
    /// `#rrggbb` when `avatar_kind` is `color`.
    pub avatar_color: Option<String>,
}

/// Executions per webhook in `HOOK_WINDOW`, under `WEBHOOK_HOOK_BURST`.
static HOOK_PACE: LazyLock<Keyed> = LazyLock::new(|| Keyed::new(hook_pace(HOOK_BURST), 100_000));
/// Webhook messages per channel in a minute, under `WEBHOOK_CHANNEL_PER_MINUTE`.
static CHANNEL_PACE: LazyLock<Keyed> =
    LazyLock::new(|| Keyed::new(channel_pace(CHANNEL_BUDGET), 100_000));

fn hook_pace(limit: u32) -> bucket::Policy {
    bucket::Policy::Window {
        limit,
        window: HOOK_WINDOW,
    }
}

fn channel_pace(limit: u32) -> bucket::Policy {
    bucket::Policy::Window {
        limit,
        window: Duration::from_secs(60),
    }
}

fn paced(state: &AppState, hook: &Hook) -> Result<(), ApiError> {
    let pool = crate::db::pool_key(&state.db);
    let (limits, now) = (&state.limits, Instant::now());
    match HOOK_PACE.under(hook_pace(limits.webhook_hook_burst)).take(
        &format!("{pool}\nh{}", hook.id),
        1.0,
        now,
    ) && CHANNEL_PACE
        .under(channel_pace(limits.webhook_channel_per_minute))
        .take(&format!("{pool}\nc{}", hook.channel_id), 1.0, now)
    {
        true => Ok(()),
        false => Err(slow_down()),
    }
}

/// The account-like stand-in a webhook posts as: its author key, never a real account.
fn poster(hook: &Hook, name: &str, kind: AvatarKind, color: Option<String>) -> User {
    User::stand_in(
        author_key(hook.id),
        name.to_string(),
        "!webhook",
        kind,
        color,
    )
}

/// The reply a webhook message quotes: a user or poll message in the same place.
async fn hook_quote(
    db: &Db,
    channel: i64,
    place: Place,
    reply_to: Option<(
        crate::api::access::switches::On<'_, rchat_settings::features::Replies>,
        i64,
    )>,
    mention: bool,
) -> Result<Option<Quoted>, ApiError> {
    let Some((_on, id)) = reply_to else {
        return Ok(None);
    };
    let row = stored::quoted(db, id).await?.ok_or_else(cannot_reply)?;
    let (cid, root, author, kind): (Option<i64>, Option<i64>, String, String) = (
        row.try_get(0)?,
        row.try_get(1)?,
        row.try_get(2)?,
        row.try_get(3)?,
    );
    let here = cid == Some(channel)
        && match place {
            Place::Channel(_) => root.is_none(),
            Place::Thread(r) => id == r || root == Some(r),
            Place::Dm(_) => false,
        };
    if !here || !matches!(kind.as_str(), "user" | "poll") {
        return Err(cannot_reply());
    }
    Ok(Some(Quoted {
        id,
        mention,
        author,
    }))
}

/// Whether the webhook's creator may use group mentions right now: they could when they made
/// it, and they still can (as a plain member, ignoring timeouts like the webhook does).
async fn creator_may_group(db: &Db, hook: &Hook) -> Result<bool, ApiError> {
    if !hook.creator_mentions {
        return Ok(false);
    }
    let Some(creator) = &hook.creator else {
        return Ok(false);
    };
    if get_user(db, creator).await?.is_none() {
        return Ok(false);
    }
    Ok(plain_member_perms(db, &hook.server, creator).await? & Perm::MentionEveryone as i64 != 0)
}

/// Who a webhook's upload is charged to: its owner, and its server's webhooks together.
fn upload_charge(hook: &Hook) -> Result<media::Charge<'_>, ApiError> {
    let Some(owner) = hook.creator.as_deref() else {
        return Err(ApiError::conflict(
            StatusCode::FORBIDDEN,
            "This webhook has no owner, so it cannot upload files",
        ));
    };
    Ok(media::Charge {
        account: owner,
        hooks_of: Some(&hook.server),
    })
}

async fn read_execute(
    state: &AppState,
    hook: &Hook,
    req: Request,
) -> Result<(ExecuteReq, Option<Upload>), ApiError> {
    let multipart = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.to_ascii_lowercase().starts_with("multipart/form-data"));
    let declared = media::declared_length(req.headers());
    if !multipart {
        let (parts, body) = req.into_parts();
        let json = media::read_json(body.into_data_stream(), declared, EXECUTE_JSON_MAX).await?;
        let req = Request::from_parts(parts, axum::body::Body::from(json));
        let Json(body) = Json::<ExecuteReq>::from_request(req, state)
            .await
            .map_err(|e| ApiError::invalid(e.body_text(), "body"))?;
        return Ok((body, None));
    }
    let file_only = declared.is_some_and(|n| n > EXECUTE_FORM_MAX as u64);
    let room = async {
        let charge = upload_charge(hook)?;
        let budget = media::budget();
        let rules = super::access_profiles::content::upload(state, charge, budget).await?;
        media::check_budgets(
            &state.db,
            charge,
            1,
            rules.budget,
            budget,
            state.clock.unix(),
        )
        .await?;
        let slot = media::reading_slot(&state.db, charge.account)?;
        let body = state.limits.upload_body_bytes();
        let held = media::reserve(slot, declared, body, file_only).await?;
        Ok::<_, ApiError>((held, rules.max))
    };
    let (most, mut held, mut refused) = match room.await {
        Ok(held) => (usize::MAX, Some(held), None),
        Err(e) if file_only => return Err(e),
        Err(e) => (EXECUTE_FORM_MAX, None, Some(e)),
    };
    let (mut form, watch) = media::form(req, most)
        .await
        .map_err(|e| ApiError::invalid(e.body_text(), "body"))?;
    let over = || media::json_over(EXECUTE_JSON_MAX);
    let mut body: Option<ExecuteReq> = None;
    let mut file = None;
    while let Some(field) = media::next_part(&mut form)
        .await
        .map_err(|e| watch.error(over, ApiError::invalid(e.to_string(), "body")))?
    {
        match field.name() {
            Some("payload_json") => {
                let json = media::read_json_part(field, EXECUTE_JSON_MAX, &watch).await?;
                body = Some(
                    serde_json::from_slice(&json)
                        .map_err(|_| ApiError::invalid("Invalid payload_json", "payload_json"))?,
                );
            }
            Some(_) | None if file.is_none() && field.file_name().is_some() => {
                let (held, max) = match (held.take(), refused.take()) {
                    (Some(held), _) => held,
                    (None, Some(e)) => return Err(e),
                    (None, None) => {
                        return Err(ApiError::invalid("Send one file and payload_json", "file"));
                    }
                };
                let filename = media::clean_filename(field.file_name().unwrap_or("file"));
                let mime =
                    media::clean_mime(field.content_type().unwrap_or("application/octet-stream"));
                let data = media::read_file(field, max, held, &watch)
                    .await
                    .map_err(|e| {
                        if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
                            media::hook_too_large()
                        } else {
                            e
                        }
                    })?;
                file = Some(Upload {
                    filename,
                    mime,
                    data,
                });
            }
            Some(_) | None => {
                return Err(ApiError::invalid("Send one file and payload_json", "file"));
            }
        }
    }
    Ok((body.unwrap_or_default(), file))
}

fn override_avatar(
    raw: Option<&str>,
    hook: &Hook,
) -> Result<(AvatarKind, Option<String>), ApiError> {
    match raw.map(str::trim) {
        None => Ok((hook.avatar_kind, hook.avatar_color.clone())),
        Some("identicon") => Ok((AvatarKind::Identicon, None)),
        Some(c) if valid_color(c) => Ok((AvatarKind::Color, Some(c.to_lowercase()))),
        Some(_) => Err(ApiError::invalid(
            "Avatar must be identicon or #rrggbb",
            "avatar",
        )),
    }
}

/// Posts `req` as `hook`, like a member who may only send in the webhook's channel.
async fn post(
    state: &AppState,
    hook: &Hook,
    req: ExecuteReq,
    file: Option<Upload>,
) -> Result<Message, ApiError> {
    let ExecuteReq {
        content,
        username,
        avatar,
        thread_id,
        reply_to,
        allowed_mentions,
        poll,
        embeds: cards,
        media_spoiler,
    } = req;
    let db = &state.db;
    let settings = Settings::cached(db).await;
    check_len(&content, state.limits.message_max_chars, "Message")?;
    let text = crate::api::text::Text::screened(&settings, content.clone())?;
    let name = match username.as_deref() {
        Some(n) if n.trim() != hook.name => check_name(db, &settings, &hook.server, n).await?,
        Some(_) | None => hook.name.clone(),
    };
    let (kind, color) = override_avatar(avatar.as_deref(), hook)?;
    let channel = webhook_channel(db, hook.channel_id).await?;
    if channel.kind() != ChannelKind::Text && channel.kind() != ChannelKind::Forum {
        return Err(ApiError::conflict(
            StatusCode::BAD_REQUEST,
            "Voice channels cannot receive messages",
        ));
    }
    channel.allow_payload(file.is_some() || poll.is_some() || !cards.is_empty())?;
    let switches = channel.switches(&settings);
    switches.on::<rchat_settings::features::IncomingWebhooks>()?;
    let cards = Cards::hook(cards, &settings, &switches)?;
    let place = match thread_id {
        Some(root) => {
            let row = stored::thread_start(db, root).await?;
            let ok = row.as_ref().is_some_and(|r| {
                r.try_get::<Option<i64>, _>(0).ok().flatten() == Some(hook.channel_id)
                    && r.try_get::<Option<i64>, _>(1).ok().flatten().is_none()
                    && r.try_get::<String, _>(2)
                        .is_ok_and(|k| matches!(k.as_str(), "user" | "poll"))
            });
            if !ok {
                return Err(ApiError::invalid("Unknown thread", "thread_id"));
            }
            switches.on::<rchat_settings::features::Threads>()?;
            Place::Thread(root)
        }
        None => Place::Channel(hook.channel_id),
    };
    channel.slowmode_for(db, &author_key(hook.id)).await?;
    let mentions = allowed_mentions.clone();
    let replied_ping = mentions.as_ref().is_none_or(|m| m.replied_user);
    let reply = switches.with::<rchat_settings::features::Replies, _>(reply_to)?;
    let quote = hook_quote(db, hook.channel_id, place, reply, replied_ping).await?;
    let user = poster(hook, &name, kind, color.clone());
    let groups = match (place, &mentions) {
        (Place::Channel(_), Some(m)) => {
            let may = creator_may_group(db, hook).await?;
            let everyone = switches
                .part()
                .filter(|_| may && m.parse.contains(&MentionKind::Everyone));
            let any_role = may && m.parse.contains(&MentionKind::Roles);
            let roles = match (m.parse.contains(&MentionKind::Roles), m.roles.is_empty()) {
                (true, _) => RoleRights::Mentionable,
                (false, false) => {
                    RoleRights::MentionableAmong(m.roles.iter().take(100).copied().collect())
                }
                (false, true) => RoleRights::Nothing,
            };
            let mut found = group_mentions_as(
                db,
                &hook.server,
                &content,
                GroupRights {
                    everyone,
                    any_role,
                    roles,
                },
                state.limits.message_role_mentions_max,
            )
            .await?;
            if may && !m.roles.is_empty() && !any_role {
                let extra = group_mentions_as(
                    db,
                    &hook.server,
                    &content,
                    GroupRights {
                        everyone: None,
                        any_role: true,
                        roles: RoleRights::Nothing,
                    },
                    state.limits.message_role_mentions_max,
                )
                .await?;
                for g in extra {
                    if g.role_id.is_some_and(|r| m.roles.contains(&r)) && !found.contains(&g) {
                        found.push(g);
                    }
                }
            }
            found
        }
        (_, _) => Vec::new(),
    };
    let users = match &mentions {
        None => UserMentions::All,
        Some(m) if m.parse.contains(&MentionKind::Users) => UserMentions::All,
        Some(m) => UserMentions::Only(
            m.users
                .iter()
                .take(100)
                .map(|u| u.trim().to_lowercase())
                .collect(),
        ),
    };
    let sent = crate::automations::guard::Sent {
        server: &hook.server,
        channel: hook.channel_id,
        writer: crate::automations::guard::Writer::Webhook,
        shape: crate::automations::guard::Shape {
            reply: quote.is_some(),
            thread: matches!(place, Place::Thread(_)),
            poll: poll.is_some(),
            attachments: u32::from(file.is_some()),
            encrypted: false,
            groups: crate::api::messages::group_tokens(&groups),
        },
        edit: None,
    };
    let text = crate::api::text::Text::guarded(
        Box::pin(crate::automations::guard::message(
            state,
            sent,
            text.with_poll(poll),
        ))
        .await?,
    );
    let media_id = match file {
        Some(Upload {
            filename,
            mime,
            data,
        }) => {
            let switches = crate::api::access::switches::Switches::site(&settings);
            let Some(uploads) = switches.part::<rchat_settings::features::AssetUploads>() else {
                return Err(ApiError::off_site(
                    StatusCode::FORBIDDEN,
                    "File uploads are turned off on this server",
                    &rchat_settings::items::FEATURE_FILE_UPLOADS,
                ));
            };
            settings.check_profanity(ProfanityTarget::FileNames, &filename)?;
            let charge = upload_charge(hook)?;
            let place = media::sealed::Place::Channel(hook.channel_id);
            let key = media::sealed::place_key(db, place).await?;
            let stored = media::stored::Details::Remove.stored(data).await?;
            let (placement, stored) = crate::infrastructure::stores::prepare(
                db,
                Some(&hook.server),
                rchat_placement::Class::Attachment,
                Default::default(),
                key.is_some(),
                state.limits.upload_bytes(),
                stored,
            )
            .await?;
            let (id, _) = media::save_within(
                state,
                &uploads,
                &placement,
                charge.hooks_of,
                &filename,
                &mime,
                &stored,
                &user.username,
                charge,
                media::budget(),
                key.as_ref(),
            )
            .await?;
            Some(id)
        }
        None => None,
    };
    let thread_root_id = match place {
        Place::Thread(root) => Some(root),
        Place::Channel(_) | Place::Dm(_) => None,
    };
    let send = SendReq {
        content,
        media_id,
        media_spoiler,
        media_alt: None,
        p2p: None,
        reply_to: None,
        mention_reply: false,
        forward_of: None,
        show_source: None,
        include_attachments: None,
        poll: None,
        embeds: Vec::new(),
        no_previews: false,
        e2ee: None,
        expires_in: None,
    };
    let extra = HookPost {
        id: hook.id,
        name: name.clone(),
        avatar: stored_avatar(kind, color.as_deref()),
    };
    let message = insert_message(
        state,
        Some(hook.channel_id),
        None,
        thread_root_id,
        &user,
        text,
        send,
        quote.as_ref(),
        groups,
        crate::api::messages::PostSource::Webhook(&extra),
        cards,
        false,
        None,
        &switches,
    )
    .await?;
    stored::touch(db, hook.id, state.clock.unix()).await?;
    let server = Some(hook.server.clone());
    if !message.no_previews {
        embeds::spawn_unfurl(
            state,
            server.clone(),
            Some(hook.channel_id),
            None,
            None,
            (message.id, &message.content),
            switches.part::<Gifs>(),
        );
    }
    store_group_pings(state, &channel, &message).await;
    state.hub.broadcast(WsEvent::Message {
        at: crate::ws::At {
            server,
            channel_id: Some(hook.channel_id),
            dm_id: None,
            dm_users: None,
        },
        message: Box::new(partial_quote(message.clone())),
    });
    ping_message_for(
        state,
        PingScope::Channel(&channel),
        &message,
        &user,
        replied(&quote),
        &users,
    )
    .await;
    super::push::message(state, &message).await;
    Ok(message)
}

/// Execute a webhook
///
/// Posts a message into the webhook's channel as the webhook. No bearer token: the URL is the
/// secret. Send JSON (at most 2 MiB), or `multipart/form-data` with the JSON in a `payload_json`
/// part (at most 2 MiB) and one file part (only while file uploads are on and the webhook has an
/// owner; at most `limits.upload_bytes` of `GET /api/v1/instance`, by default 25 MiB
/// (`UPLOAD_MAX_MIB`)). A multipart body takes room for its whole declared length in the
/// owner's share of the upload buffer before it is read, like the owner's own uploads. When the
/// webhook can not upload, or a body not declared over 2 MiB and 64 KiB finds no room free at
/// once, the body may be at most 2 MiB and 64 KiB and a file part in it is refused. A body that
/// sends nothing for 30 seconds, or takes over 10 minutes in all, is dropped with 408. Files
/// count against the upload budget of the webhook's owner, and the webhooks of one server
/// together get one more budget of the same size, each file for at most 24 hours like any
/// upload. The same rules as a
/// user's message apply: length limit, profanity filter, slow mode (per webhook, no exemption),
/// attachment switches, and reply and thread placement inside its channel. Quoting a message
/// requires Replies to be enabled in that channel. The webhook can
/// always send in its own channel and nowhere else; timeouts and blocks do not apply to it.
/// `@username` mentions ping as usual unless `allowed_mentions` narrows them; `@everyone`,
/// `@here` and roles ping only when `allowed_mentions` asks and the webhook's creator had
/// and still has the Mention everyone permission (mentionable roles also when asked). Rate
/// limits: by default 5 per 2 seconds per webhook (`WEBHOOK_HOOK_BURST`), 30 per minute per
/// channel (`WEBHOOK_CHANNEL_PER_MINUTE`), and the webhook bucket per IP. Wrong ids, wrong
/// tokens and deleted webhooks all get the same 404. A valid token receives 403 with
/// `off_server` or `off_channel` while its destination disables incoming webhooks.
#[utoipa::path(post, path = "/api/v1/webhooks/{id}/{token}", tag = "Webhooks", params(("id" = String, Path, description = "Webhook id"), ("token" = String, Path, description = "Webhook token"), ExecuteQuery), request_body(content = ExecuteReq, description = "JSON, or multipart with `payload_json` and one file", content_type = "application/json"), responses((status = 200, description = "With `wait=true`: the posted message", body = Message), (status = 204, description = "Posted"), (status = 400, description = "Empty message, text over `limits.message_chars` characters (by default 4000, `MESSAGE_MAX_CHARS`), invalid embeds, name, avatar, poll, `reply_to` (`Cannot reply to that message`) or `thread_id` (`Unknown thread`), the profanity filter, or a malformed multipart body (\"Error parsing `multipart/form-data` request\"), which includes a part head over 16 KiB: from the start of the body, or the end of the part before, to the blank line after the part's headers", body = ApiErrorBody), (status = 403, description = "`File uploads are turned off on this server`, or `This webhook has no owner, so it cannot upload files`: for a file part, or a multipart body declared over 2 MiB and 64 KiB", body = ApiErrorBody), (status = 404, description = "`Unknown webhook`: no such webhook or a wrong token (identical responses). `Not found` with reason `off_site` and control `incoming_webhooks`: the instance has incoming webhooks off", body = ApiErrorBody), (status = 408, description = "`The upload stopped sending data`: the body sent nothing for 30 seconds or took over 10 minutes", body = ApiErrorBody), (status = 413, description = "File over `limits.upload_bytes`, by default 25 MiB (`UPLOAD_MAX_MIB`), or JSON (the body or `payload_json`) over 2 MiB, or a multipart body over 2 MiB and 64 KiB for a webhook that can not upload (`JSON exceeds 2MB limit`)", body = ApiErrorBody), (status = 429, description = "Slow mode (`Slow mode: wait Ns`), the webhook or channel budget (`Too many attempts. Try again later`), the upload budget of the webhook's owner or of the server's webhooks (`Upload limit reached: ...`), 3 uploads or multipart bodies of the owner, or ones holding the owner's share of the upload buffer, already being read, for a file part or a multipart body declared over 2 MiB and 64 KiB (`Too many uploads at once: ...`), or the webhook bucket", body = ApiErrorBody), (status = 503, description = "`Too many uploads right now, try again in a moment`", body = ApiErrorBody)), security(()))]
pub(crate) async fn execute(
    State(state): State<AppState>,
    Path((id, token)): Path<(String, String)>,
    Query(query): Query<ExecuteQuery>,
    req: Request,
) -> Result<Response, ApiError> {
    let switches = site_switches(&state.db).await;
    let on = switched_on(&switches)?;
    let hook = hook_for(&on, &state.db, &id, &token).await?;
    paced(&state, &hook)?;
    let cause = automation::returned(&state.db, &hook.server, req.headers()).await?;
    let (body, file) = read_execute(&state, &hook, req).await?;
    let message = crate::automations::chain::within(cause, post(&state, &hook, body, file)).await?;
    Ok(match query.wait {
        true => Json(message).into_response(),
        false => StatusCode::NO_CONTENT.into_response(),
    })
}

/// Get a webhook through its token
///
/// The webhook's id, channel, name and avatar, to check a URL. No bearer token. Wrong ids and
/// tokens get the same 404. Webhook rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/webhooks/{id}/{token}", tag = "Webhooks", params(("id" = String, Path, description = "Webhook id"), ("token" = String, Path, description = "Webhook token")), responses((status = 200, description = "The webhook", body = WebhookInfo), (status = 404, description = "`Unknown webhook`. `Not found` with reason `off_site` and control `incoming_webhooks`: the instance has incoming webhooks off", body = ApiErrorBody), (status = 429, description = "Too many requests", body = ApiErrorBody)), security(()))]
pub(crate) async fn webhook_info(
    State(state): State<AppState>,
    Path((id, token)): Path<(String, String)>,
) -> Result<Json<WebhookInfo>, ApiError> {
    let switches = site_switches(&state.db).await;
    let on = switched_on(&switches)?;
    let Hook {
        id,
        server: _,
        channel_id,
        name,
        avatar_kind,
        avatar_color,
        creator: _,
        creator_mentions: _,
    } = hook_for(&on, &state.db, &id, &token).await?;
    Ok(Json(WebhookInfo {
        id,
        channel_id,
        name,
        avatar_kind,
        avatar_color,
    }))
}

/// A message of this webhook, still in its channel.
async fn own_message(
    db: &Db,
    hook: &Hook,
    message_id: &str,
) -> Result<stored::OwnMessage, ApiError> {
    let id: i64 = message_id.parse().map_err(|_| unknown_message())?;
    let (message, kind) = stored::own_message(db, hook.id, hook.channel_id, id)
        .await?
        .ok_or_else(unknown_message)?;
    match kind.as_str() {
        "user" | "poll" => Ok(message),
        _ => Err(unknown_message()),
    }
}

/// New text or embeds for a webhook message; omitted fields stay.
#[derive(Deserialize, ToSchema)]
pub struct WebhookEdit {
    /// New text, at most `limits.message_chars` characters (by default 4000,
    /// `MESSAGE_MAX_CHARS`).
    #[serde(default)]
    pub content: Option<String>,
    /// New embeds (replacing the old ones), at most 10; `[]` removes them.
    #[serde(default)]
    pub embeds: Option<Vec<RichEmbed>>,
}

/// Edit a webhook message
///
/// Changes the text or embeds of a message this webhook posted (no other message). Checked
/// like a new message; edits never ping. Poll messages cannot be edited. No bearer token.
/// Webhook rate-limit bucket.
#[utoipa::path(patch, path = "/api/v1/webhooks/{id}/{token}/messages/{message_id}", tag = "Webhooks", params(("id" = String, Path, description = "Webhook id"), ("token" = String, Path, description = "Webhook token"), ("message_id" = String, Path, description = "Message id")), request_body = WebhookEdit, responses((status = 200, description = "The edited message", body = Message), (status = 400, description = "Empty result, too long, invalid embeds, the profanity filter, or a poll (`Cannot edit this message`)", body = ApiErrorBody), (status = 404, description = "`Unknown webhook`, or `Unknown message` (not one of this webhook's messages). `Not found` with reason `off_site` and control `incoming_webhooks`: the instance has incoming webhooks off", body = ApiErrorBody), (status = 429, description = "The webhook budget or the webhook bucket", body = ApiErrorBody)), security(()))]
pub(crate) async fn edit_hook_message(
    State(state): State<AppState>,
    Path((id, token, message_id)): Path<(String, String, String)>,
    Json(req): Json<WebhookEdit>,
) -> Result<Json<Message>, ApiError> {
    let WebhookEdit {
        content,
        embeds: cards,
    } = req;
    let db = &state.db;
    let switches = site_switches(db).await;
    let on = switched_on(&switches)?;
    let hook = hook_for(&on, db, &id, &token).await?;
    paced(&state, &hook)?;
    let mid = own_message(db, &hook, &message_id).await?.id();
    let settings = Settings::cached(db).await;
    let switches = webhook_channel(db, hook.channel_id)
        .await?
        .switches(&settings);
    let follow_edit = super::follows::prepare_edit(&state, mid).await?;
    let (mut tx, text_only, writer) = crate::api::messages::begin_message_write(
        db,
        Some(hook.channel_id),
        None,
        rchat_content::follows::Writer::Edit,
        false,
    )
    .await?;
    let (own, row) = stored::lock_own(db, &mut tx, hook.id, hook.channel_id, mid)
        .await?
        .ok_or_else(unknown_message)?;
    let kind: String = row.try_get(0)?;
    if kind != "user" {
        return Err(ApiError::invalid("Cannot edit this message", "id"));
    }
    let attached = row.try_get::<Option<String>, _>(1)?.is_some() && row.try_get::<i64, _>(2)? == 0;
    let (author, parts) =
        match crate::api::seal::stored_parts(crate::db::ring(db), &mut tx, mid).await? {
            Some((_, author, Opened { parts, unreadable })) if !unreadable => (author, parts),
            Some(_) => return Err(ApiError::invalid("Cannot edit this message", "id")),
            None => return Err(unknown_message()),
        };
    let old = parts.content.clone();
    let old_cards = Cards::stored(parts.embeds.as_deref());
    let content = content.unwrap_or_else(|| old.clone());
    let cards = match cards {
        Some(list) if list == old_cards.list() => old_cards.clone(),
        Some(list) => Cards::hook(list, &settings, &switches)?,
        None => old_cards.clone(),
    };
    if text_only && !cards.is_empty() && cards != old_cards {
        return Err(crate::api::access::switches::text_only());
    }
    check_len(&content, state.limits.message_max_chars, "Message")?;
    settings.check_profanity(ProfanityTarget::Messages, &content)?;
    if blank(&content) && !attached && cards.is_empty() {
        return Err(ApiError::invalid("Message is empty", "content"));
    }
    if content != old || cards != old_cards {
        let relink = embeds::extract_urls(&content) != embeds::extract_urls(&old);
        let no_previews = text_only || relink && switches.part::<AssetPreviews>().is_none();
        let parts = Parts {
            content: content.clone(),
            embeds: cards.stored_form(),
            ..parts
        };
        let no_previews = super::seal::edit_parts(
            &mut tx,
            writer.as_ref(),
            own.id(),
            &author,
            &parts,
            super::seal::EditStamp {
                at: state.clock.unix(),
                no_previews,
                links_changed: relink,
            },
        )
        .await?;
        if let Some((ch, targets)) = follow_edit {
            targets
                .queue(&mut tx, ch, mid, state.clock.unix(), true)
                .await?;
        }
        tx.commit().await?;
        let server = Some(hook.server.clone());
        if relink && !no_previews {
            embeds::spawn_unfurl(
                &state,
                server.clone(),
                Some(hook.channel_id),
                None,
                None,
                (mid, &content),
                switches.part::<Gifs>(),
            );
        }
        if let Some(updated) = load_broadcast(db, mid).await? {
            state.hub.broadcast(WsEvent::MessageUpdated {
                server,
                channel_id: Some(hook.channel_id),
                update: Updated::stub(mid, updated.thread_root_id, updated.edited_at),
                dm_users: Vec::new(),
            });
        }
    } else {
        tx.commit().await?;
    }
    let message = load_message(
        db,
        mid,
        Quotes::Since(&crate::api::access::HistoryFloor::NONE),
    )
    .await?
    .ok_or_else(unknown_message)?;
    let mut msgs = [message];
    attach_embeds(db, &mut msgs).await?;
    let [message] = msgs;
    Ok(Json(message))
}

/// Delete a webhook message
///
/// Deletes a message this webhook posted (no other message). No bearer token. Webhook
/// rate-limit bucket.
#[utoipa::path(delete, path = "/api/v1/webhooks/{id}/{token}/messages/{message_id}", tag = "Webhooks", params(("id" = String, Path, description = "Webhook id"), ("token" = String, Path, description = "Webhook token"), ("message_id" = String, Path, description = "Message id")), responses((status = 204, description = "Deleted"), (status = 404, description = "`Unknown webhook`, or `Unknown message`. `Not found` with reason `off_site` and control `incoming_webhooks`: the instance has incoming webhooks off", body = ApiErrorBody), (status = 429, description = "The webhook budget or the webhook bucket", body = ApiErrorBody)), security(()))]
pub(crate) async fn delete_hook_message(
    State(state): State<AppState>,
    Path((id, token, message_id)): Path<(String, String, String)>,
) -> Result<StatusCode, ApiError> {
    let db = &state.db;
    let switches = site_switches(db).await;
    let on = switched_on(&switches)?;
    let hook = hook_for(&on, db, &id, &token).await?;
    paced(&state, &hook)?;
    let own = own_message(db, &hook, &message_id).await?;
    let mid = own.id();
    let root = stored::thread_of(db, &own).await?;
    let pinged = pinged_by(db, mid).await?;
    stored::delete_own(db, own).await?;
    announce_counts(&state, pinged).await;
    state.hub.broadcast(WsEvent::MessageDeleted {
        at: crate::ws::At {
            server: Some(hook.server.clone()),
            channel_id: Some(hook.channel_id),
            dm_id: None,
            dm_users: None,
        },
        id: mid,
        thread_root_id: root,
        notice: Some(false),
    });
    Ok(StatusCode::NO_CONTENT)
}

/// A file sent with a webhook message, its name and type already cleaned.
struct Upload {
    filename: String,
    mime: String,
    data: media::Buffered,
}

/// The operator's rules for outgoing webhook requests.
#[derive(Clone, Debug, Default)]
pub struct Outbound {
    /// Hosts (`host` or `host:port`) that may be private or loopback addresses.
    pub allowed: Vec<AllowedHost>,
    /// Plain `http` for the allowlisted hosts (never for others).
    pub allow_http: bool,
    /// The instance's own addresses, refused like private ones.
    pub own: Vec<IpAddr>,
    /// The instance's own host names, refused like its addresses (no loops back into it).
    pub own_hosts: Vec<String>,
}

impl Outbound {
    pub fn parse(
        hosts: &str,
        allow_http: bool,
        own: Vec<IpAddr>,
        own_hosts: Vec<String>,
    ) -> anyhow::Result<Outbound> {
        let allowed = hosts
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|spec| {
                AllowedHost::parse(spec).ok_or_else(|| {
                    anyhow::anyhow!(
                        "WEBHOOK_ALLOWED_HOSTS entry {spec:?} is not a host or host:port"
                    )
                })
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        Ok(Outbound {
            allowed,
            allow_http,
            own,
            own_hosts: own_hosts
                .into_iter()
                .map(|h| h.trim_end_matches('.').to_lowercase())
                .collect(),
        })
    }

    pub fn policy(&self) -> Policy {
        Policy {
            http: match self.allow_http {
                true => Http::AllowedHostsOnly,
                false => Http::Never,
            },
            web_ports_only: false,
            allowed: self.allowed.clone(),
            own: self.own.clone(),
            own_hosts: self.own_hosts.clone(),
        }
    }
}

static OUTBOUND: RwLock<Option<Outbound>> = RwLock::new(None);

/// Protect newly configured addresses before publishing them to the router.
/// Keep retired names protected until the next start, including during reload.
pub(crate) fn protect_domains(primary: &str, names: Vec<String>) {
    let mut held = OUTBOUND.write().unwrap_or_else(|e| e.into_inner());
    if let Some(policy) = held.as_mut()
        && policy.own_hosts.iter().any(|host| host == primary)
    {
        for name in names {
            if !policy.own_hosts.contains(&name) {
                policy.own_hosts.push(name);
            }
        }
    }
}

/// Sets the operator's outbound rules at startup. A later start in the same process replaces
/// them. Allowlist entries without a port open every port of that host, so they are logged as
/// a warning.
pub fn configure(outbound: Outbound) {
    for host in outbound.allowed.iter().filter(|h| h.any_port()) {
        tracing::warn!(
            "WEBHOOK_ALLOWED_HOSTS entry {host} has no port: outgoing webhooks may reach every port of it; prefer host:port"
        );
    }
    match OUTBOUND.write() {
        Ok(mut held) => *held = Some(outbound),
        Err(poisoned) => *poisoned.into_inner() = Some(outbound),
    }
}

fn outbound() -> Outbound {
    match OUTBOUND.read() {
        Ok(held) => held.clone(),
        Err(poisoned) => poisoned.into_inner().clone(),
    }
    .unwrap_or_default()
}

/// Link previews and their images: public addresses on the web ports, never this instance's
/// own addresses or host names.
pub(crate) fn previews_policy() -> Policy {
    let Outbound { own, own_hosts, .. } = outbound();
    Policy {
        own,
        own_hosts,
        ..Policy::previews()
    }
}

fn outbound_policy() -> Policy {
    outbound().policy()
}

/// An outgoing webhook. The signing secret is never listed.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct OutgoingWebhook {
    /// Outgoing webhook id.
    pub id: i64,
    /// Name shown to managers.
    pub name: String,
    /// Where events are POSTed. Only its owner gets the whole URL; other managers get its
    /// scheme and host (`https://example.com/`), since the path can itself be a credential.
    pub url: String,
    /// Whether `url` is cut to its scheme and host because you are not the owner.
    #[serde(default)]
    pub url_hidden: bool,
    /// The subscribed events.
    pub events: Vec<String>,
    /// Its owner: who created it, or the last manager who changed its URL or events, turned it
    /// on or reset its secret. `null` once that account is gone. Payloads include only what
    /// this person can view when each try is sent, under their read-history rules.
    pub creator: Option<UserRef>,
    /// Off when a manager turned it off, after 10 failed deliveries in a row, or when its owner
    /// left the server.
    pub enabled: bool,
    /// When the instance turned it off, Unix seconds; `null` otherwise.
    pub disabled_at: Option<i64>,
    /// Why the instance turned it off: `failures` (10 failed deliveries in a row) or `owner`
    /// (its owner is no longer a member). Turning it on again makes you the owner.
    pub disabled_reason: Option<String>,
    /// Failed deliveries in a row.
    pub failures: i64,
    /// When it was created, Unix seconds.
    pub created_at: i64,
}

/// An outgoing webhook with its signing secret, returned once when it is created or the
/// secret is reset.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct OutgoingSecret {
    #[serde(flatten)]
    pub webhook: OutgoingWebhook,
    /// HMAC-SHA256 key: `X-Webhook-Signature` is `sha256=` plus the hex HMAC of
    /// `<X-Webhook-Timestamp>.<raw body>`.
    pub secret: String,
}

/// The outgoing webhooks of a server, and whether the instance sends them at all.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct OutgoingList {
    /// The instance switch; while off nothing is sent and new ones cannot be made.
    pub available: bool,
    /// The outgoing webhooks, oldest first.
    pub webhooks: Vec<OutgoingWebhook>,
}

/// A new outgoing webhook.
#[derive(Deserialize, ToSchema)]
pub struct NewOutgoing {
    /// 1 to 80 characters.
    pub name: String,
    /// `https` URL (plain `http` only for hosts the operator allows), at most 2048 characters,
    /// without credentials. Private, loopback and link-local addresses and the instance's own
    /// are refused unless the operator allowlists the host.
    pub url: String,
    /// At least one of `message.created`, `message.updated`, `message.deleted`,
    /// `member.joined`, `member.left`, `reaction.added`, `reaction.removed`, `poll.ended`,
    /// `automation.action`.
    pub events: Vec<String>,
}

/// Changes to an outgoing webhook; omitted fields stay. Turning it on clears the failure
/// count.
#[derive(Deserialize, ToSchema)]
pub struct OutgoingPatch {
    /// 1 to 80 characters.
    #[serde(default)]
    pub name: Option<String>,
    /// A new URL, checked like `NewOutgoing.url`. Required when the change makes you the
    /// owner: the previous owner's URL is never shown to you.
    #[serde(default)]
    pub url: Option<String>,
    /// The new event list, at least one.
    #[serde(default)]
    pub events: Option<Vec<String>>,
    /// Turn it on or off.
    #[serde(default)]
    pub enabled: Option<bool>,
}

/// A secret reset; `url` is required when the reset makes you the owner.
#[derive(Deserialize, ToSchema, Default)]
pub struct SecretReset {
    /// The destination URL, checked like `NewOutgoing.url`.
    #[serde(default)]
    pub url: Option<String>,
}

/// Refusal when a takeover does not name the destination URL.
const TAKEOVER_URL: &str = "Enter the destination URL to take over this webhook.";

/// One delivery: status codes and timings only, never response bodies.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct Delivery {
    /// Delivery id, also sent as `X-Webhook-Delivery`.
    pub id: i64,
    /// The event type, e.g. `message.created` or `ping`.
    pub event: String,
    /// `pending` (waiting or retrying), `delivered` or `failed`.
    pub status: String,
    /// Tries so far.
    pub attempts: i64,
    /// HTTP status of the last try; `null` when it did not get a response.
    pub last_code: Option<i64>,
    /// Milliseconds the last try took.
    pub last_ms: Option<i64>,
    /// Why the last try failed (plain ASCII), e.g. `Address not allowed` or `timed out`.
    pub last_error: Option<String>,
    /// When the event was queued, Unix seconds.
    pub created_at: i64,
    /// When the next try is due, while `pending`.
    pub next_at: Option<i64>,
    /// When it was delivered or gave up, Unix seconds; `null` while `pending`.
    pub finished_at: Option<i64>,
}

/// The scheme and host of an outgoing URL, all that managers other than its owner see.
fn url_origin(url: &str) -> String {
    match Url::parse(url) {
        Ok(u) => format!("{}/", u.origin().ascii_serialization()),
        Err(_) => String::new(),
    }
}

/// Outgoing webhooks as `viewer` sees them: the whole URL only for its owner. `None` is the
/// stored form, for checks that never leave the server.
async fn outgoing_rows(
    db: &Db,
    rows: &[sqlx::any::AnyRow],
    viewer: Option<&str>,
) -> Result<Vec<OutgoingWebhook>, ApiError> {
    let creators: Vec<String> = rows
        .iter()
        .filter_map(|r| r.try_get::<Option<String>, _>(4).ok().flatten())
        .collect();
    let refs = crate::api::user_refs(db, &creators).await;
    let live = live_users(db, &creators).await?;
    rows.iter()
        .map(|r| {
            let url: String = r.try_get(2)?;
            let owner: Option<String> = r.try_get(4)?;
            let url_hidden = viewer.is_some_and(|v| owner.as_deref() != Some(v));
            Ok(OutgoingWebhook {
                id: r.try_get(0)?,
                name: r.try_get(1)?,
                url: match url_hidden {
                    true => url_origin(&url),
                    false => url,
                },
                url_hidden,
                events: r
                    .try_get::<String, _>(3)?
                    .split_whitespace()
                    .map(str::to_string)
                    .collect(),
                creator: owner
                    .filter(|c| live.contains(c))
                    .and_then(|c| refs.get(&c).cloned()),
                enabled: r.try_get::<i64, _>(5)? != 0,
                disabled_at: r.try_get(6)?,
                failures: r.try_get(7)?,
                created_at: r.try_get(8)?,
                disabled_reason: r.try_get(9)?,
            })
        })
        .collect()
}

fn check_events(list: &[String]) -> Result<String, ApiError> {
    let mut out: Vec<&str> = Vec::new();
    for e in list {
        let Some(known) = EVENTS.iter().find(|k| **k == e.trim()) else {
            return Err(ApiError::invalid("Unknown event", "events"));
        };
        if !out.contains(known) {
            out.push(known);
        }
    }
    match out.is_empty() {
        true => Err(ApiError::invalid("Choose at least one event", "events")),
        false => Ok(out.join(" ")),
    }
}

/// Checks an outgoing URL against the operator's rules, resolving it once.
async fn check_url(raw: &str) -> Result<String, ApiError> {
    let raw = raw.trim();
    check_len(raw, URL_MAX, "URL")?;
    let url = Url::parse(raw).map_err(|_| ApiError::invalid("Invalid URL", "url"))?;
    if !url.username().is_empty() || url.password().is_some() {
        return Err(ApiError::invalid("URL must not contain credentials", "url"));
    }
    if url.fragment().is_some() {
        return Err(ApiError::invalid("URL must not contain a fragment", "url"));
    }
    net_guard::check(&url, &outbound_policy())
        .await
        .map_err(|r| {
            tracing::debug!("outgoing webhook URL refused: {r}");
            ApiError::invalid(refusal_text(r), "url")
        })?;
    Ok(url.to_string())
}

fn host_of(url: &str) -> String {
    Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_default()
}

fn outgoing_entry(server: &str, actor: &Actor, action: Action, id: i64, name: &str) -> Entry {
    webhook_entry(server, actor, action, id, name)
}

fn new_secret() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    format!("whsec_{}", URL_SAFE_NO_PAD.encode(bytes))
}

/// List outgoing webhooks
///
/// The server's outgoing webhooks and whether the instance sends them. Requires the Manage
/// webhooks or Manage channels permission. Secrets are never listed, and only a webhook's
/// owner sees its whole URL (others get the scheme and host). General rate-limit
/// bucket.
#[utoipa::path(get, path = "/api/v1/servers/{name}/outgoing_webhooks", tag = "Webhooks", params(("name" = String, Path, description = "Server name")), responses((status = 200, description = "The outgoing webhooks", body = OutgoingList), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 403, description = "`Missing permission`, or `You are timed out in this server`", body = ApiErrorBody), (status = 404, description = "`Server not found or wrong password`", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn list_outgoing(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
) -> Result<Json<OutgoingList>, ApiError> {
    let access = manager(&state, &user, &name).await?;
    let db = &state.db;
    let rows = stored::outgoing(db, access.key()).await?;
    Ok(Json(OutgoingList {
        available: Settings::cached(db).await.outgoing_webhooks,
        webhooks: outgoing_rows(db, &rows, Some(&user.username)).await?,
    }))
}

/// Create an outgoing webhook
///
/// The instance will POST the chosen events of this server to the URL as signed JSON
/// (`X-Webhook-Signature`, `X-Webhook-Timestamp`, `X-Webhook-Event`, `X-Webhook-Delivery`,
/// User-Agent `rchat-webhooks/1.0`). You are its owner: payloads include only channels you can
/// view, under your read-history rules, checked when each event happens and again at every
/// try; it turns off if you leave the server. A delivery is tried 6 times by default
/// (`WEBHOOK_ATTEMPTS`) with backoff (10 s to 30 min); redirects are not followed; after 10
/// failed deliveries in a row the webhook turns off. Only while the instance allows outgoing
/// webhooks. At most 10 per server by default (`SERVER_OUTGOING_WEBHOOKS_MAX`). Returns the
/// signing secret once. Logged in the audit log (host only). Strict rate-limit bucket.
/// New webhooks, new webhook tokens and secrets, and test events are rare requests of one kind: at
/// most `RARE_REQUESTS_PER_HOUR` (20) an hour and `RARE_REQUESTS_PER_DAY` (100) a day per account
/// by default.
#[utoipa::path(post, path = "/api/v1/servers/{name}/outgoing_webhooks", tag = "Webhooks", params(("name" = String, Path, description = "Server name")), request_body = NewOutgoing, responses((status = 200, description = "The webhook with its secret", body = OutgoingSecret), (status = 400, description = "Invalid name, events or URL (`URL must use https`, `Address not allowed` (also for hosts that do not resolve), `Port not allowed`), or `A server can have at most 10 outgoing webhooks` with the configured number (`SERVER_OUTGOING_WEBHOOKS_MAX`, reason `limit`)", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 403, description = "`Missing permission`, `You are timed out in this server`, or `Outgoing webhooks are turned off on this instance`", body = ApiErrorBody), (status = 404, description = "`Server not found or wrong password`", body = ApiErrorBody), (status = 429, description = "`You've done this too often. Try again later.` (JSON, with `Retry-After`): past the rare requests of this kind. Too many requests", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn create_outgoing(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
    Json(req): Json<NewOutgoing>,
) -> Result<Json<OutgoingSecret>, ApiError> {
    let NewOutgoing {
        name: hook_name,
        url,
        events,
    } = req;
    let access = manager(&state, &user, &name).await?;
    let db = &state.db;
    let switches = Switches::site(&Manage::Outgoing.require(db, &user.username).await?);
    let _sending = sending_on(&switches)?;
    let plain = access.member_perms(db, &user.username).await?;
    if !access.is_member() || plain & MANAGE_BITS == 0 {
        return Err(ApiError::perm("Missing permission", "ManageWebhooks"));
    }
    rare::take(&state, Rare::Webhook, Some(&user))?;
    let hook_name = hook_name.trim().to_string();
    if hook_name.is_empty() {
        return Err(ApiError::invalid("Name is required", "name"));
    }
    check_len(&hook_name, NAME_MAX, "Name")?;
    let events = check_events(&events)?;
    let url = check_url(&url).await?;
    let secret = new_secret();
    let actor = manager_actor(db, &access, &user).await?;
    let sealer = Sealer::of(db).await?;
    let mut tx = db.begin().await?;
    lock_server(&mut tx, access.name()).await?;
    let row = stored::add_outgoing(
        &mut tx,
        access.key(),
        &stored::NewOutgoing {
            name: &hook_name,
            url: &url,
            events: &events,
            secret: match sealer.seals() {
                true => "",
                false => secret.as_str(),
            },
            creator: &user.username,
            at: state.clock.unix(),
            max: state.limits.server_outgoing_webhooks_max,
        },
    )
    .await?
    .ok_or_else(|| {
        ApiError::limit(
            StatusCode::BAD_REQUEST,
            format!(
                "A server can have at most {} outgoing webhooks",
                state.limits.server_outgoing_webhooks_max
            ),
            &rchat_settings::items::SERVER_OUTGOING_WEBHOOKS_MAX,
        )
    })?;
    let id: i64 = row.try_get(0)?;
    if let Some(record) = sealer.seal(HOOK_TABLE, HOOK_COLUMN, &id.to_string(), &secret) {
        stored::seal_secret(&mut tx, id, record).await?;
    }
    audit::record(
        &mut tx,
        outgoing_entry(
            access.name(),
            &actor,
            Action::OutgoingCreate,
            id,
            &hook_name,
        )
        .details(
            Details::new()
                .set("host", host_of(&url))
                .set("events", events.clone()),
        ),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(OutgoingSecret {
        webhook: outgoing_rows(db, &[row], Some(&user.username))
            .await?
            .remove(0),
        secret,
    }))
}

async fn managed_outgoing(
    db: &Db,
    access: &ServerAccess,
    id: i64,
) -> Result<sqlx::any::AnyRow, ApiError> {
    stored::managed_outgoing(db, access.key(), id)
        .await?
        .ok_or_else(unknown)
}

/// Edit an outgoing webhook
///
/// Renames it, changes its URL or events, or turns it on or off (on clears the failure count).
/// The secret stays. Changing the URL or events of someone else's webhook, or turning it on,
/// makes you its owner, and the request must then include the destination `url` (the
/// previous owner's URL is never shown): payloads then include only what you can view (this
/// needs Manage webhooks or Manage channels as a member). Requires the Manage webhooks or Manage channels
/// permission. Logged in the audit log. General rate-limit bucket.
#[utoipa::path(patch, path = "/api/v1/servers/{name}/outgoing_webhooks/{id}", tag = "Webhooks", params(("name" = String, Path, description = "Server name"), ("id" = i64, Path, description = "Outgoing webhook id")), request_body = OutgoingPatch, responses((status = 200, description = "The webhook", body = OutgoingWebhook), (status = 400, description = "Invalid name, URL or events, or `Enter the destination URL to take over this webhook.` when a change that makes you the owner has no URL", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 403, description = "`Missing permission`, `You are timed out in this server`, or turning it on while the instance switch is off", body = ApiErrorBody), (status = 404, description = "`Server not found or wrong password`, or `Unknown webhook`", body = ApiErrorBody), (status = 409, description = "`This webhook was just changed, try again`: its URL, events, switch or owner changed while this edit was being checked; nothing was written", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn update_outgoing(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((name, id)): Path<(String, i64)>,
    Json(req): Json<OutgoingPatch>,
) -> Result<Json<OutgoingWebhook>, ApiError> {
    let OutgoingPatch {
        name: new_name,
        url,
        events,
        enabled,
    } = req;
    let access = manager(&state, &user, &name).await?;
    let db = &state.db;
    let settings = Manage::Outgoing.require(db, &user.username).await?;
    let row = managed_outgoing(db, &access, id).await?;
    let owner: Option<String> = row.try_get(4)?;
    let before = outgoing_rows(db, &[row], None).await?.remove(0);
    let new_name = match new_name {
        Some(n) => {
            let n = n.trim().to_string();
            if n.is_empty() {
                return Err(ApiError::invalid("Name is required", "name"));
            }
            check_len(&n, NAME_MAX, "Name")?;
            n
        }
        None => before.name.clone(),
    };
    let events = match events {
        Some(list) => check_events(&list)?,
        None => before.events.join(" "),
    };
    let enabled = enabled.unwrap_or(before.enabled);
    let blank = url.as_deref().is_none_or(|u| u.trim().is_empty());
    if blank
        && (events != before.events.join(" ") || enabled && !before.enabled)
        && takeover(db, &access, &user, owner.as_deref())
            .await?
            .is_some()
    {
        return Err(ApiError::invalid(TAKEOVER_URL, "url"));
    }
    let url = match url {
        Some(u) if u.trim() != before.url => check_url(&u).await?,
        Some(_) | None => before.url.clone(),
    };
    if enabled && !before.enabled {
        let switches = Switches::site(&settings);
        let _sending = sending_on(&switches)?;
    }
    let moves =
        url != before.url || events != before.events.join(" ") || enabled && !before.enabled;
    let takes = match moves {
        true => takeover(db, &access, &user, owner.as_deref())
            .await?
            .is_some(),
        false => false,
    };
    let details = Details::new()
        .change("name", before.name.clone(), new_name.clone())
        .change("host", host_of(&before.url), host_of(&url))
        .change(
            "url_path_changed",
            false,
            url != before.url && host_of(&url) == host_of(&before.url),
        )
        .change("events", before.events.join(" "), events.clone())
        .change("enabled", before.enabled, enabled)
        .change(
            "owner",
            owner.clone(),
            match takes {
                true => Some(user.username.clone()),
                false => owner.clone(),
            },
        );
    let actor = manager_actor(db, &access, &user).await?;
    let reset = enabled && !before.enabled;
    let mut tx = db.begin().await?;
    let wrote = stored::write_outgoing(
        &mut tx,
        id,
        stored::Read {
            url: &before.url,
            events: &before.events.join(" "),
            enabled: before.enabled,
            owner: owner.as_deref(),
        },
        stored::Write {
            name: &new_name,
            url: &url,
            events: &events,
            enabled,
            reset,
            owner: takes.then_some(user.username.as_str()),
        },
    )
    .await?;
    if !wrote {
        return Err(ApiError::conflict(
            StatusCode::CONFLICT,
            "This webhook was just changed, try again",
        ));
    }
    if details.has_changes() {
        audit::record(
            &mut tx,
            outgoing_entry(access.name(), &actor, Action::OutgoingUpdate, id, &new_name)
                .details(details),
        )
        .await?;
    }
    tx.commit().await?;
    Ok(Json(
        outgoing_rows(
            db,
            &[managed_outgoing(db, &access, id).await?],
            Some(&user.username),
        )
        .await?
        .remove(0),
    ))
}

/// Reset an outgoing webhook's secret
///
/// Makes a new signing secret and returns it once; deliveries are signed with it from now on.
/// Resetting someone else's webhook makes you its owner, and you must give its destination
/// `url` in the body (the previous owner's URL is never shown): payloads then include only what you
/// can view (this needs Manage webhooks or Manage channels as a member). Requires the Manage
/// webhooks or Manage channels permission. Logged in the audit log. Strict rate-limit bucket.
/// New webhooks, new webhook tokens and secrets, and test events are rare requests of one kind: at
/// most `RARE_REQUESTS_PER_HOUR` (20) an hour and `RARE_REQUESTS_PER_DAY` (100) a day per account
/// by default.
#[utoipa::path(post, path = "/api/v1/servers/{name}/outgoing_webhooks/{id}/secret", tag = "Webhooks", params(("name" = String, Path, description = "Server name"), ("id" = i64, Path, description = "Outgoing webhook id")), request_body(content = SecretReset, description = "Needed only when the reset makes you the owner"), responses((status = 200, description = "The webhook with its new secret", body = OutgoingSecret), (status = 400, description = "`Enter the destination URL to take over this webhook.`, or an invalid URL", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 403, description = "`Missing permission` (also when taking over someone else's webhook without Manage webhooks or Manage channels as a member), or `You are timed out in this server`", body = ApiErrorBody), (status = 404, description = "`Server not found or wrong password`, or `Unknown webhook`", body = ApiErrorBody), (status = 409, description = "`This webhook was just changed, try again`: its owner changed while this reset was being checked; nothing was written", body = ApiErrorBody), (status = 429, description = "`You've done this too often. Try again later.` (JSON, with `Retry-After`): past the rare requests of this kind. Too many requests", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn reset_secret(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((name, id)): Path<(String, i64)>,
    body: Option<Json<SecretReset>>,
) -> Result<Json<OutgoingSecret>, ApiError> {
    let access = manager(&state, &user, &name).await?;
    let db = &state.db;
    Manage::Outgoing.require(db, &user.username).await?;
    let row = managed_outgoing(db, &access, id).await?;
    rare::take(&state, Rare::Webhook, Some(&user))?;
    let hook_name: String = row.try_get(1)?;
    let was_url: String = row.try_get(2)?;
    let owner: Option<String> = row.try_get(4)?;
    let takes = takeover(db, &access, &user, owner.as_deref())
        .await?
        .is_some();
    let given = body
        .and_then(|Json(b)| b.url)
        .filter(|u| !u.trim().is_empty());
    let url = match (takes, given) {
        (true, None) => return Err(ApiError::invalid(TAKEOVER_URL, "url")),
        (true, Some(u)) if u.trim() != was_url => check_url(&u).await?,
        _ => was_url.clone(),
    };
    let secret = new_secret();
    let actor = manager_actor(db, &access, &user).await?;
    let sealed = Sealer::of(db)
        .await?
        .seal(HOOK_TABLE, HOOK_COLUMN, &id.to_string(), &secret);
    let mut tx = db.begin().await?;
    let wrote = stored::set_secret(
        &mut tx,
        id,
        match sealed {
            Some(record) => stored::NewSecret::Sealed(record),
            None => stored::NewSecret::Plain(&secret),
        },
        &stored::SecretReset {
            takes,
            by: &user.username,
            owner: owner.as_deref().unwrap_or_default(),
            url: &url,
            was_url: &was_url,
        },
    )
    .await?;
    if wrote != 1 {
        return Err(ApiError::conflict(
            StatusCode::CONFLICT,
            "This webhook was just changed, try again",
        ));
    }
    let details = match takes {
        true => Details::new()
            .change("owner", owner.clone(), user.username.clone())
            .change("host", host_of(&was_url), host_of(&url))
            .change(
                "url_path_changed",
                false,
                url != was_url && host_of(&url) == host_of(&was_url),
            ),
        false => Details::new(),
    };
    audit::record(
        &mut tx,
        outgoing_entry(
            access.name(),
            &actor,
            Action::OutgoingSecretReset,
            id,
            &hook_name,
        )
        .details(details),
    )
    .await?;
    tx.commit().await?;
    Ok(Json(OutgoingSecret {
        webhook: outgoing_rows(
            db,
            &[managed_outgoing(db, &access, id).await?],
            Some(&user.username),
        )
        .await?
        .remove(0),
        secret,
    }))
}

/// Delete an outgoing webhook
///
/// Stops all deliveries, pending ones included, and drops its log. Requires the Manage webhooks
/// or Manage channels permission. Logged in the audit log. General rate-limit bucket.
#[utoipa::path(delete, path = "/api/v1/servers/{name}/outgoing_webhooks/{id}", tag = "Webhooks", params(("name" = String, Path, description = "Server name"), ("id" = i64, Path, description = "Outgoing webhook id")), responses((status = 200, description = "Deleted", body = OkResp), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 403, description = "`Missing permission`, or `You are timed out in this server`", body = ApiErrorBody), (status = 404, description = "`Server not found or wrong password`, or `Unknown webhook`", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn delete_outgoing(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((name, id)): Path<(String, i64)>,
) -> Result<Json<OkResp>, ApiError> {
    let access = manager(&state, &user, &name).await?;
    let db = &state.db;
    let row = managed_outgoing(db, &access, id).await?;
    let hook_name: String = row.try_get(1)?;
    let url: String = row.try_get(2)?;
    let actor = manager_actor(db, &access, &user).await?;
    let mut tx = db.begin().await?;
    stored::delete_outgoing(&mut tx, id).await?;
    audit::record(
        &mut tx,
        outgoing_entry(
            access.name(),
            &actor,
            Action::OutgoingDelete,
            id,
            &hook_name,
        )
        .details(Details::new().set("host", host_of(&url))),
    )
    .await?;
    tx.commit().await?;
    Ok(ok())
}

/// Recent deliveries of an outgoing webhook
///
/// The newest 50 deliveries with their status codes, timings and errors (never response
/// bodies). Kept for 7 days and at most 100 per webhook by default (`WEBHOOK_LOG_DAYS`,
/// `WEBHOOK_LOG_KEPT`). Requires the Manage webhooks or Manage
/// channels permission. General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/servers/{name}/outgoing_webhooks/{id}/deliveries", tag = "Webhooks", params(("name" = String, Path, description = "Server name"), ("id" = i64, Path, description = "Outgoing webhook id")), responses((status = 200, description = "Newest first", body = Vec<Delivery>), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 403, description = "`Missing permission`, or `You are timed out in this server`", body = ApiErrorBody), (status = 404, description = "`Server not found or wrong password`, or `Unknown webhook`", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn list_deliveries(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((name, id)): Path<(String, i64)>,
) -> Result<Json<Vec<Delivery>>, ApiError> {
    let access = manager(&state, &user, &name).await?;
    let db = &state.db;
    managed_outgoing(db, &access, id).await?;
    Ok(Json(delivery_log(db, HOSTED, id).await?))
}

/// The newest 50 deliveries of the webhook `hook` of one source.
pub(super) async fn delivery_log(
    db: &Db,
    tables: Tables,
    hook: i64,
) -> Result<Vec<Delivery>, ApiError> {
    let rows = stored::delivery_log(db, tables, hook).await?;
    let out = rows
        .iter()
        .map(|r| {
            let status: String = r.try_get(2)?;
            Ok(Delivery {
                id: r.try_get(0)?,
                event: r.try_get(1)?,
                attempts: r.try_get(3)?,
                last_code: r.try_get(4)?,
                last_ms: r.try_get(5)?,
                last_error: r.try_get(6)?,
                created_at: r.try_get(7)?,
                next_at: match status.as_str() {
                    "pending" => Some(r.try_get(8)?),
                    _ => None,
                },
                finished_at: r.try_get(9)?,
                status,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()?;
    Ok(out)
}

/// Send a test event
///
/// Queues a `ping` event to the outgoing webhook right away, to check the URL and the
/// signature. Only while the instance allows outgoing webhooks and the webhook is on. Requires
/// the Manage webhooks or Manage channels permission. Strict rate-limit bucket.
/// New webhooks, new webhook tokens and secrets, and test events are rare requests of one kind: at
/// most `RARE_REQUESTS_PER_HOUR` (20) an hour and `RARE_REQUESTS_PER_DAY` (100) a day per account
/// by default.
#[utoipa::path(post, path = "/api/v1/servers/{name}/outgoing_webhooks/{id}/test", tag = "Webhooks", params(("name" = String, Path, description = "Server name"), ("id" = i64, Path, description = "Outgoing webhook id")), responses((status = 200, description = "Queued", body = OkResp), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 403, description = "`Missing permission`, `You are timed out in this server`, `Outgoing webhooks are turned off on this instance`, or `This webhook is off`", body = ApiErrorBody), (status = 404, description = "`Server not found or wrong password`, or `Unknown webhook`", body = ApiErrorBody), (status = 429, description = "`You've done this too often. Try again later.` (JSON, with `Retry-After`): past the rare requests of this kind. Too many requests", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn test_outgoing(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((name, id)): Path<(String, i64)>,
) -> Result<Json<OkResp>, ApiError> {
    let access = manager(&state, &user, &name).await?;
    let db = &state.db;
    let switches = Switches::site(&Manage::Outgoing.require(db, &user.username).await?);
    let _sending = sending_on(&switches)?;
    let row = managed_outgoing(db, &access, id).await?;
    if row.try_get::<i64, _>(5)? == 0 {
        return Err(ApiError::conflict(
            StatusCode::FORBIDDEN,
            "This webhook is off",
        ));
    }
    rare::take(&state, Rare::Webhook, Some(&user))?;
    queue(
        &state,
        id,
        &Fact::Ping {
            server: access.name().to_string(),
            webhook_id: id,
        },
    )
    .await?;
    OUTGOING.wake();
    Ok(ok())
}

static ARMED: AtomicBool = AtomicBool::new(false);

/// Whether the hub should hand `ev` to the outgoing webhook queue.
pub fn wanted(ev: &WsEvent) -> bool {
    ARMED.load(Ordering::Relaxed)
        && matches!(
            ev,
            WsEvent::Message {
                at: crate::ws::At {
                    server: Some(_),
                    ..
                },
                ..
            } | WsEvent::MessageUpdated {
                server: Some(_),
                ..
            } | WsEvent::MessageDeleted {
                at: crate::ws::At {
                    server: Some(_),
                    ..
                },
                ..
            } | WsEvent::MessagesDeleted {
                at: crate::ws::At {
                    server: Some(_),
                    ..
                },
                ..
            } | WsEvent::MemberJoined { .. }
                | WsEvent::MemberLeft { .. }
                | WsEvent::MemberKicked { .. }
                | WsEvent::ReactionAdded {
                    at: crate::ws::At {
                        server: Some(_),
                        ..
                    },
                    ..
                }
                | WsEvent::ReactionRemoved {
                    at: crate::ws::At {
                        server: Some(_),
                        ..
                    },
                    ..
                }
                | WsEvent::PollUpdated {
                    at: crate::ws::At {
                        server: Some(_),
                        ..
                    },
                    ..
                }
        )
}

/// Starts the outgoing webhook queue: events this process broadcasts are turned into
/// deliveries. With `deliver`, also the worker that sends due deliveries. Returns the tasks it
/// started.
pub fn spawn(state: &AppState, deliver: bool) -> Vec<tokio::task::JoinHandle<()>> {
    let (tx, mut rx) = mpsc::channel::<WsEvent>(4096);
    state.hub.set_tap(tx);
    ARMED.store(true, Ordering::Relaxed);
    let events = state.clone();
    let mut tasks = vec![tokio::spawn(async move {
        while let Some(ev) = rx.recv().await {
            if let Err(e) = enqueue(&events, ev).await {
                tracing::warn!("outgoing webhook event not queued: {e}");
            }
        }
    })];
    if deliver {
        let worker = state.clone();
        let pool = Pool::new(state.limits.webhook_workers);
        tasks.push(tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = OUTGOING.wait_with(&PEER_OUTGOING) => {}
                    () = LOGOUT.wait() => {}
                }
                if let Err(e) =
                    super::oauth::backchannel::collect(&worker, worker.clock.unix()).await
                {
                    tracing::warn!("application sign-out queue failed: {e}");
                }
                let policy = outbound_policy();
                if let Err(e) = dispatch(&worker, &policy, worker.clock.unix(), &pool).await {
                    tracing::warn!("outgoing webhook deliveries failed: {e}");
                }
            }
        }));
    }
    tasks
}

/// What happened, by id only: the queue never holds message content. The payload is built
/// from it at each try, as the hook's owner may see it then.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Fact {
    Automation {
        server: String,
        automation_id: i64,
        trigger: String,
        channel_id: Option<i64>,
        message_id: Option<i64>,
        at: i64,
    },
    Created {
        server: String,
        id: i64,
        channel_id: Option<i64>,
        thread_root_id: Option<i64>,
    },
    Updated {
        server: String,
        id: i64,
        channel_id: Option<i64>,
        thread_root_id: Option<i64>,
        edited_at: Option<i64>,
    },
    Deleted {
        server: String,
        channel_id: i64,
        thread_root_id: Option<i64>,
        ids: Vec<i64>,
    },
    Joined {
        server: String,
        username: String,
    },
    Left {
        server: String,
        username: String,
        kicked: bool,
        banned: bool,
    },
    Reaction {
        server: String,
        added: bool,
        message_id: i64,
        channel_id: Option<i64>,
        thread_root_id: Option<i64>,
        emoji: String,
        username: String,
        count: i64,
    },
    PollEnded {
        server: String,
        message_id: i64,
        channel_id: Option<i64>,
        thread_root_id: Option<i64>,
    },
    Ping {
        server: String,
        webhook_id: i64,
    },
}

impl Fact {
    fn server(&self) -> &str {
        match self {
            Fact::Automation { server, .. }
            | Fact::Created { server, .. }
            | Fact::Updated { server, .. }
            | Fact::Deleted { server, .. }
            | Fact::Joined { server, .. }
            | Fact::Left { server, .. }
            | Fact::Reaction { server, .. }
            | Fact::PollEnded { server, .. }
            | Fact::Ping { server, .. } => server,
        }
    }

    fn event(&self) -> &'static str {
        match self {
            Fact::Automation { .. } => "automation.action",
            Fact::Created { .. } => "message.created",
            Fact::Updated { .. } => "message.updated",
            Fact::Deleted { .. } => "message.deleted",
            Fact::Joined { .. } => "member.joined",
            Fact::Left { .. } => "member.left",
            Fact::Reaction { added: true, .. } => "reaction.added",
            Fact::Reaction { added: false, .. } => "reaction.removed",
            Fact::PollEnded { .. } => "poll.ended",
            Fact::Ping { .. } => "ping",
        }
    }

    /// The message it is about, with where it was: `(id, channel, thread root)`.
    fn message(&self) -> Option<(i64, Option<i64>, Option<i64>)> {
        match self {
            Fact::Created {
                id,
                channel_id,
                thread_root_id,
                ..
            }
            | Fact::Updated {
                id,
                channel_id,
                thread_root_id,
                ..
            }
            | Fact::Reaction {
                message_id: id,
                channel_id,
                thread_root_id,
                ..
            }
            | Fact::PollEnded {
                message_id: id,
                channel_id,
                thread_root_id,
                ..
            } => Some((*id, *channel_id, *thread_root_id)),
            Fact::Automation { .. }
            | Fact::Deleted { .. }
            | Fact::Joined { .. }
            | Fact::Left { .. }
            | Fact::Ping { .. } => None,
        }
    }
}

/// Edits and poll ends already queued, so repeated events (previews stored after an edit, a
/// closed poll updated again) are sent once. Bounded: the oldest entries go first.
#[derive(Default)]
struct Seen {
    map: HashMap<(i64, bool), Option<i64>>,
    order: std::collections::VecDeque<(i64, bool)>,
}

const SEEN_MAX: usize = 10_000;

impl Seen {
    fn first_time(&mut self, key: (i64, bool), version: Option<i64>) -> bool {
        match self.map.insert(key, version) {
            Some(old) => old != version,
            None => {
                self.order.push_back(key);
                while self.order.len() > SEEN_MAX {
                    if let Some(gone) = self.order.pop_front() {
                        self.map.remove(&gone);
                    }
                }
                true
            }
        }
    }

    fn forget(&mut self, key: (i64, bool)) {
        if self.map.remove(&key).is_some() {
            self.order.retain(|k| *k != key);
        }
    }
}

static SEEN: LazyLock<Mutex<Seen>> = LazyLock::new(Default::default);

fn first_time(id: i64, poll: bool, version: Option<i64>) -> bool {
    match SEEN.lock() {
        Ok(mut seen) => seen.first_time((id, poll), version),
        Err(_) => true,
    }
}

fn fact(ev: WsEvent) -> Option<Fact> {
    match ev {
        WsEvent::Message {
            at:
                crate::ws::At {
                    server: Some(server),
                    channel_id,
                    ..
                },
            message,
            ..
        } if matches!(message.kind.as_str(), "user" | "poll") => Some(Fact::Created {
            server,
            id: message.id,
            channel_id: channel_id.or(message.channel_id),
            thread_root_id: message.thread_root_id,
        }),
        WsEvent::MessageUpdated {
            server: Some(server),
            channel_id,
            update,
            ..
        } => {
            let (id, channel_id, thread_root_id, edited_at) = match update {
                Updated::Stub(stub) => (stub.id, channel_id, stub.thread_root_id, stub.edited_at),
                Updated::Full { message } => (
                    message.id,
                    channel_id.or(message.channel_id),
                    message.thread_root_id,
                    message.edited_at,
                ),
            };
            edited_at.map(|_| Fact::Updated {
                server,
                id,
                channel_id,
                thread_root_id,
                edited_at,
            })
        }
        WsEvent::MessageDeleted {
            at:
                crate::ws::At {
                    server: Some(server),
                    channel_id: Some(channel_id),
                    ..
                },
            id,
            thread_root_id,
            ..
        } => Some(Fact::Deleted {
            server,
            channel_id,
            thread_root_id,
            ids: vec![id],
        }),
        WsEvent::MessagesDeleted {
            at:
                crate::ws::At {
                    server: Some(server),
                    channel_id: Some(channel_id),
                    ..
                },
            thread_root_id,
            ids,
            ..
        } => Some(Fact::Deleted {
            server,
            channel_id,
            thread_root_id,
            ids,
        }),
        WsEvent::MemberJoined { server, member } => Some(Fact::Joined {
            server,
            username: member.user.username,
        }),
        WsEvent::MemberLeft { server, username } => Some(Fact::Left {
            server,
            username,
            kicked: false,
            banned: false,
        }),
        WsEvent::MemberKicked {
            server,
            username,
            banned,
        } => Some(Fact::Left {
            server,
            username,
            kicked: true,
            banned,
        }),
        WsEvent::ReactionAdded {
            at:
                crate::ws::At {
                    server: Some(server),
                    channel_id,
                    ..
                },
            message_id,
            thread_root_id,
            emoji,
            username,
            count,
            line: Some(line),
            ..
        } if line.post() => Some(Fact::Reaction {
            server,
            added: true,
            message_id,
            channel_id,
            thread_root_id,
            emoji,
            username,
            count,
        }),
        WsEvent::ReactionRemoved {
            at:
                crate::ws::At {
                    server: Some(server),
                    channel_id,
                    ..
                },
            message_id,
            thread_root_id,
            emoji,
            username,
            count,
            line: Some(line),
            ..
        } if line.post() => Some(Fact::Reaction {
            server,
            added: false,
            message_id,
            channel_id,
            thread_root_id,
            emoji,
            username,
            count,
        }),
        WsEvent::PollUpdated {
            at:
                crate::ws::At {
                    server: Some(server),
                    channel_id,
                    ..
                },
            message_id,
            thread_root_id,
            poll,
            ..
        } => match poll.closed {
            true => Some(Fact::PollEnded {
                server,
                message_id,
                channel_id,
                thread_root_id,
            }),
            false => {
                if let Ok(mut seen) = SEEN.lock() {
                    seen.forget((message_id, true));
                }
                None
            }
        },
        _ => None,
    }
}

/// The message `id` as the hook's owner may read it now (view rights, read-history floor),
/// with link previews and without a filled-in quote.
async fn readable_message(db: &Db, owner: &User, id: i64) -> Result<Option<Message>, ApiError> {
    if allowed(resolve_message(db, id, Some(owner), &Proof::none()).await)?.is_none() {
        return Ok(None);
    }
    Ok(load_broadcast(db, id)
        .await?
        .filter(|m| m.expires_at.is_none()))
}

/// The owner of an outgoing hook as they count for its payloads: a live account that is a
/// member of the server, with site-admin powers stripped. `None` when they lost access.
async fn hook_owner(db: &Db, server: &str, owner: Option<&str>) -> Result<Option<User>, ApiError> {
    let Some(name) = owner else {
        return Ok(None);
    };
    let Some(user) = get_user(db, name).await? else {
        return Ok(None);
    };
    let user = user.plain();
    let member = allowed(resolve_server(db, server, Some(&user), &Proof::none()).await)?
        .is_some_and(|a| a.is_member());
    Ok(member.then_some(user))
}

/// The event type and `data` of `fact` for an outgoing hook owned by `owner`, built from what
/// exists now, or `None` when the owner may not see it. A message that is gone is sent as a
/// `message.deleted` event with ids only; an edited one with its current content.
async fn payload(
    db: &Db,
    owner: &User,
    fact: &Fact,
) -> Result<Option<(&'static str, serde_json::Value)>, ApiError> {
    let can_view = async |cid: i64| {
        Ok::<_, ApiError>(
            allowed(resolve_channel(db, cid, Some(owner), &Proof::none()).await)?.is_some(),
        )
    };
    if let Some((id, _, _)) = fact.message()
        && !stored::message_exists(db, id).await?
    {
        return Ok(None);
    }
    let event = fact.event();
    type Built = Data<Message, UserRef, i64>;
    let built: Option<Built> = match fact {
        Fact::Automation {
            automation_id,
            trigger,
            channel_id,
            message_id,
            at,
            ..
        } => {
            if let Some(channel) = channel_id
                && !can_view(*channel).await?
            {
                return Ok(None);
            }
            if let Some(id) = message_id
                && allowed(resolve_message(db, *id, Some(owner), &Proof::none()).await)?.is_none()
            {
                return Ok(None);
            }
            Some(Data::Automation {
                automation_id: *automation_id,
                trigger: trigger.clone(),
                channel_id: *channel_id,
                message_id: *message_id,
                at: *at,
            })
        }
        Fact::Created { id, .. } | Fact::Updated { id, .. } => {
            readable_message(db, owner, *id).await?.map(Data::Message)
        }
        Fact::Deleted {
            channel_id,
            thread_root_id,
            ids,
            ..
        } => match can_view(*channel_id).await? {
            true => Some(Data::Deleted {
                channel_id: *channel_id,
                thread_root_id: *thread_root_id,
                ids: ids.clone(),
            }),
            false => None,
        },
        Fact::Joined { username, .. } => {
            Some(Data::Joined(crate::api::user_ref(db, username).await))
        }
        Fact::Left {
            username,
            kicked,
            banned,
            ..
        } => Some(Data::Left {
            username: username.clone(),
            kicked: *kicked,
            banned: *banned,
        }),
        Fact::Reaction {
            message_id,
            emoji,
            username,
            count,
            ..
        } => match allowed(resolve_message(db, *message_id, Some(owner), &Proof::none()).await)? {
            Some(m) => Some(Data::Reaction {
                message_id: *message_id,
                channel_id: m.scope().channel_id(),
                thread_root_id: m.scope().thread_root_id(),
                emoji: emoji.clone(),
                user: crate::api::user_ref(db, username).await,
                count: *count,
            }),
            None => None,
        },
        Fact::PollEnded { message_id, .. } => readable_message(db, owner, *message_id)
            .await?
            .map(Data::Message),
        Fact::Ping { webhook_id, .. } => Some(Data::Ping {
            webhook_id: *webhook_id,
        }),
    };
    let data = built.as_ref().map(data);
    Ok(data.map(|d| (event, d)))
}

/// What a queued delivery of either source keeps of its payload: the text in its row, or a
/// sealed copy beside the row while the payload's source stores copies sealed.
pub(super) struct Kept<'a> {
    sealer: Option<copies::Sealer>,
    text: &'a str,
}

impl<'a> Kept<'a> {
    pub(super) async fn of(
        db: &Db,
        conn: &mut sqlx::AnyConnection,
        source: seal::Source<'_>,
        text: &'a str,
    ) -> Result<Self, ApiError> {
        let sealer = seal::copy_sealer_of(&crate::db::ring(db), conn, source).await?;
        Ok(Self { sealer, text })
    }

    /// What the row itself holds: nothing while a sealed copy stands for it.
    pub(super) fn plain(&self) -> Option<&'a str> {
        match self.sealer {
            Some(_) => None,
            None => Some(self.text),
        }
    }

    /// Stores the sealed copy of the queued delivery `id`, where there is one.
    pub(super) async fn seal(
        &self,
        conn: &mut sqlx::AnyConnection,
        tables: Tables,
        at: copies::Column,
        id: i64,
    ) -> Result<(), ApiError> {
        if let Some(sealer) = &self.sealer {
            let record = sealer.seal(at, &id.to_string(), self.text.as_bytes());
            stored::seal_payload(conn, tables, id, record).await?;
        }
        Ok(())
    }
}

/// Queues `fact` for `hook`. Only the fact is stored (ids, never content), sealed while its
/// server stores content sealed.
async fn queue(state: &AppState, hook: i64, fact: &Fact) -> Result<(), ApiError> {
    let mut tx = crate::db::begin_write(&state.db).await?;
    queue_in(state, &mut tx, hook, fact).await?;
    tx.commit().await?;
    Ok(())
}

async fn queue_in(
    state: &AppState,
    tx: &mut sqlx::AnyConnection,
    hook: i64,
    fact: &Fact,
) -> Result<Option<i64>, ApiError> {
    let db = &state.db;
    let text = serde_json::to_string(fact).map_err(ApiError::internal)?;
    let t = state.clock.unix();
    let (status, payload, error, finished) = match text.len() > PAYLOAD_MAX {
        true => ("failed", None, Some("Payload too large"), Some(t)),
        false => ("pending", Some(text), None, None),
    };
    let kept = match &payload {
        Some(text) => {
            let source = seal::Source::Server(fact.server());
            Some(Kept::of(db, &mut *tx, source, text).await?)
        }
        None => None,
    };
    let queued = stored::queue(
        &mut *tx,
        hook,
        &stored::NewDelivery {
            event: fact.event(),
            payload: kept.as_ref().and_then(|kept| kept.plain()),
            status,
            at: t,
            error,
            finished,
            queue_max: state.limits.webhook_queue_max,
        },
    )
    .await?;
    if let (Some(kept), Some(id)) = (&kept, queued) {
        kept.seal(&mut *tx, HOSTED, DELIVERIES, id).await?;
    }
    Ok(queued)
}

/// Why a hook was turned off by the instance.
const OFF_FAILURES: &str = "failures";
const OFF_OWNER: &str = "owner";
const OWNER_GONE: &str = "Owner has no access to this server";
const SECRET_LOST: &str = "The secret can't be opened. Reset it";

/// Turns `hook` off because its owner is no longer a member (or their account is gone).
async fn owner_gone(db: &Db, hook: i64, at: i64) -> Result<(), ApiError> {
    let off = stored::turn_off(db, hook, at, OFF_OWNER).await?;
    if off > 0 {
        tracing::info!("outgoing webhook {hook} turned off: its owner has no access");
    }
    Ok(())
}

async fn enqueue(state: &AppState, ev: WsEvent) -> Result<(), ApiError> {
    let Some(fact) = fact(ev) else {
        return Ok(());
    };
    let db = &state.db;
    if Switches::site(&Settings::cached(db).await)
        .part::<OutgoingWebhooks>()
        .is_none()
    {
        return Ok(());
    }
    let rows = stored::listening(db, fact.server()).await?;
    let event = fact.event();
    let hooks: Vec<(i64, Option<String>)> = rows
        .iter()
        .filter(|r| {
            r.try_get::<String, _>(1)
                .is_ok_and(|e| e.split_whitespace().any(|x| x == event))
        })
        .map(|r| Ok((r.try_get(0)?, r.try_get(2)?)))
        .collect::<Result<_, sqlx::Error>>()?;
    if hooks.is_empty() {
        return Ok(());
    }
    let fresh = match &fact {
        Fact::Updated { id, edited_at, .. } => first_time(*id, false, *edited_at),
        Fact::PollEnded { message_id, .. } => first_time(*message_id, true, None),
        _ => true,
    };
    if !fresh {
        return Ok(());
    }
    let mut queued = false;
    for (hook, owner) in hooks {
        let Some(user) = hook_owner(db, fact.server(), owner.as_deref()).await? else {
            owner_gone(db, hook, state.clock.unix()).await?;
            continue;
        };
        if payload(db, &user, &fact).await?.is_some() {
            queue(state, hook, &fact).await?;
            queued = true;
        }
    }
    if queued {
        OUTGOING.wake();
    }
    Ok(())
}

/// The result of one try.
#[derive(Clone, Debug, PartialEq)]
pub struct Attempt {
    pub code: Option<u16>,
    pub ms: i64,
    pub error: Option<String>,
}

impl Attempt {
    fn delivered(&self) -> bool {
        self.code.is_some_and(|c| (200..300).contains(&c))
    }
}

/// A refusal as managers see it: an unknown host reads like a refused address, so the
/// refusal texts never tell whether an internal name exists.
fn refusal_text(r: net_guard::Refusal) -> &'static str {
    match r {
        net_guard::Refusal::Lookup => net_guard::Refusal::Address.as_str(),
        other => other.as_str(),
    }
}

struct DeliveryRequest<'a> {
    cause: Option<&'a [u8]>,
    url: &'a str,
    secret: &'a str,
    event: &'a str,
    delivery: i64,
    body: &'a [u8],
    at: i64,
}

/// POSTs the delivery once: the address is checked and pinned for this request, redirects
/// are not followed, and at most `RESPONSE_CAP` bytes of the response are read and dropped,
/// all within the request timeout.
async fn send(
    _on: &On<'_, OutgoingWebhooks>,
    policy: &Policy,
    request: DeliveryRequest<'_>,
) -> Attempt {
    let DeliveryRequest {
        cause,
        url,
        secret,
        event,
        delivery,
        body,
        at,
    } = request;
    let started = Instant::now();
    let ms = |s: Instant| s.elapsed().as_millis().min(i64::MAX as u128) as i64;
    let fail = |error: &str, s: Instant| Attempt {
        code: None,
        ms: ms(s),
        error: Some(error.to_string()),
    };
    let Ok(parsed) = Url::parse(url) else {
        return fail("Invalid URL", started);
    };
    let deadline = tokio::time::Instant::now() + TIMEOUT;
    let checked = match tokio::time::timeout_at(deadline, net_guard::check(&parsed, policy)).await {
        Err(_) => return fail("timed out", started),
        Ok(Ok(c)) => c,
        Ok(Err(r)) => {
            tracing::debug!("outgoing webhook delivery {delivery} refused: {r}");
            return fail(refusal_text(r), started);
        }
    };
    let left = deadline.saturating_duration_since(tokio::time::Instant::now());
    if left.is_zero() {
        return fail("timed out", started);
    }
    let Ok(client) = checked.client(left, CONNECT_TIMEOUT.min(left)) else {
        return fail("client error", started);
    };
    let Some(event) = known_event(event) else {
        return fail("request failed", started);
    };
    let request = client
        .post(parsed)
        .header(header::CONTENT_TYPE, Value::Fixed("application/json"))
        .header(header::USER_AGENT, Value::Fixed(USER_AGENT))
        .header("x-webhook-event", Value::Fixed(event))
        .header("x-webhook-delivery", Value::Number(delivery))
        .header("x-webhook-timestamp", Value::Number(at))
        .header(
            "x-webhook-signature",
            Value::Digest("sha256=", &signed(secret, at, body)),
        );
    let request = match cause {
        Some(tag) => request.header("x-rchat-cause", Value::Digest("v1.", tag)),
        None => request,
    };
    let sent = request.body(body.to_vec()).send().await;
    let mut resp = match sent {
        Ok(r) => r,
        Err(e) if e.is_timeout() => return fail("timed out", started),
        Err(e) if e.is_connect() => return fail("connection failed", started),
        Err(_) => return fail("request failed", started),
    };
    let code = resp.status().as_u16();
    let mut read = 0;
    while read < RESPONSE_CAP {
        match resp.chunk().await {
            Ok(Some(chunk)) => read += chunk.len(),
            Ok(None) | Err(_) => break,
        }
    }
    drop(resp);
    Attempt {
        code: Some(code),
        ms: ms(started),
        error: match code {
            200..=299 => None,
            300..=399 => Some("Redirects are not followed".to_string()),
            _ => Some(format!("HTTP {code}")),
        },
    }
}

/// Starts the due deliveries of servers and of P2P rooms on the one pool.
async fn dispatch(
    state: &AppState,
    policy: &Policy,
    at: i64,
    pool: &Pool,
) -> Result<Vec<tokio::task::JoinHandle<bool>>, ApiError> {
    let mut started = OUTGOING
        .dispatch_where(
            &state.db,
            at,
            pool,
            |server, hook| {
                state
                    .hub
                    .placement()
                    .job(Some(server), &format!("webhook:{hook}"))
            },
            |id| {
                let (state, policy) = (state.clone(), policy.clone());
                async move { deliver(&state, &policy, id, at).await }
            },
        )
        .await?;
    started.extend(
        PEER_OUTGOING
            .dispatch(&state.db, at, pool, |id| {
                let (state, policy) = (state.clone(), policy.clone());
                async move { p2p_out::deliver(&state, &policy, id, at).await }
            })
            .await?,
    );
    started.extend(
        LOGOUT
            .dispatch(&state.db, at, pool, |id| {
                let (state, policy) = (state.clone(), policy.clone());
                async move { super::oauth::backchannel::deliver(&state, &policy, id, at).await }
            })
            .await?,
    );
    Ok(started)
}

/// Sends every delivery due at `at` and waits for them, at most `WEBHOOK_WORKERS` at once and
/// one per hook at a time. Returns how many requests were sent.
#[cfg(test)]
pub async fn run_due(state: &AppState, policy: &Policy, at: i64) -> Result<usize, ApiError> {
    let pool = Pool::new(state.limits.webhook_workers);
    let mut done = 0;
    loop {
        let started = dispatch(state, policy, at, &pool).await?;
        if started.is_empty() {
            return Ok(done);
        }
        for task in started {
            if task.await.unwrap_or(false) {
                done += 1;
            }
        }
    }
}

/// One try of the claimed delivery `id`. The owner is checked again and the payload rebuilt
/// from current data first. Returns whether a request was sent.
async fn deliver(state: &AppState, policy: &Policy, id: i64, at: i64) -> Result<bool, ApiError> {
    let db = &state.db;
    let row = stored::pending(db, id).await?;
    let Some(row) = row else {
        return Ok(false);
    };
    let (hook, stored, attempts, created): (i64, Option<String>, i64, i64) = (
        row.try_get(0)?,
        row.try_get(1)?,
        row.try_get(2)?,
        row.try_get(3)?,
    );
    let (url, secret, enabled, server, owner): (String, String, i64, String, Option<String>) = (
        row.try_get(4)?,
        row.try_get(5)?,
        row.try_get(6)?,
        row.try_get(7)?,
        row.try_get(8)?,
    );
    let sealed: Option<Vec<u8>> = row.try_get(9)?;
    let record: Option<Vec<u8>> = row.try_get(10)?;
    let opener = copies::Opener::of(db, record.as_deref()).await?;
    let stored = copies::text_or(
        &opener,
        DELIVERIES,
        &id.to_string(),
        record.as_deref(),
        stored,
    );
    let claimed = Claimed {
        id,
        hook,
        attempts,
        secret,
        sealed,
        enabled,
    };
    let give_up = async |why: &str| claimed.give_up(state, HOSTED, why, at).await;
    let switches = Switches::site(&Settings::cached(db).await);
    let Some((on, secret)) = claimed.admit(state, &switches, HOSTED, at).await? else {
        return Ok(false);
    };
    let Some(owner) = hook_owner(db, &server, owner.as_deref()).await? else {
        give_up(OWNER_GONE).await?;
        owner_gone(db, hook, at).await?;
        return Ok(false);
    };
    let Some(fact) = stored.and_then(|s| serde_json::from_str::<Fact>(&s).ok()) else {
        give_up("Unknown event").await?;
        return Ok(false);
    };
    let Some((event, data)) = payload(db, &owner, &fact).await? else {
        let gone = match fact.message() {
            Some((id, _, _)) => !stored::message_exists(db, id).await?,
            None => false,
        };
        give_up(match gone {
            true => "Message was deleted",
            false => "Owner cannot see this",
        })
        .await?;
        return Ok(false);
    };
    if event != fact.event() {
        stored::set_event(db, id, event).await?;
    }
    attempt(
        state,
        policy,
        &on,
        HOSTED,
        Ready {
            id,
            hook,
            attempts,
            created,
            url: &url,
            secret: &secret,
            server: &server,
            event,
            data: &data,
        },
        at,
    )
    .await
}

/// A queued delivery of either source as its row tells: its hook, the hook's switch and its
/// secret, plain or sealed.
pub(super) struct Claimed {
    pub id: i64,
    pub hook: i64,
    pub attempts: i64,
    pub secret: String,
    pub sealed: Option<Vec<u8>>,
    pub enabled: i64,
}

impl Claimed {
    /// Ends the delivery as failed for `why`.
    pub(super) async fn give_up(
        &self,
        state: &AppState,
        tables: Tables,
        why: &str,
        at: i64,
    ) -> Result<(), ApiError> {
        finish(
            state,
            tables,
            self.id,
            self.hook,
            "failed",
            self.attempts,
            None,
            None,
            Some(why),
            at,
            false,
        )
        .await
    }

    /// The checks every delivery takes before its event: the site's switch and the hook's own,
    /// then the hook's secret. A failed check gives the delivery up and answers None.
    pub(super) async fn admit<'s>(
        &self,
        state: &AppState,
        switches: &'s Switches,
        tables: Tables,
        at: i64,
    ) -> Result<Option<(On<'s, OutgoingWebhooks>, Zeroizing<String>)>, ApiError> {
        let on = match (switches.part::<OutgoingWebhooks>(), self.enabled) {
            (Some(on), enabled) if enabled != 0 => on,
            (delivering, _) => {
                let why = match delivering {
                    None => "Outgoing webhooks are turned off on this instance",
                    Some(_) => "This webhook is off",
                };
                self.give_up(state, tables, why, at).await?;
                return Ok(None);
            }
        };
        let (table, column) = tables.secret();
        let hook = self.hook.to_string();
        match open_or(
            &state.db,
            table,
            column,
            &hook,
            self.sealed.clone(),
            self.secret.clone(),
        )
        .await
        {
            Ok(secret) => Ok(Some((on, secret))),
            Err(e) => match e.downcast::<sqlx::Error>() {
                Ok(e) => Err(e.into()),
                Err(e) => {
                    tracing::warn!("outgoing webhook {hook} of {table}: {e:#}");
                    self.give_up(state, tables, SECRET_LOST, at).await?;
                    Ok(None)
                }
            },
        }
    }
}

/// A claimed delivery with everything one try needs.
pub(super) struct Ready<'a> {
    pub id: i64,
    pub hook: i64,
    pub attempts: i64,
    pub created: i64,
    pub url: &'a str,
    pub secret: &'a str,
    /// The server's name, or the id of the P2P room.
    pub server: &'a str,
    pub event: &'static str,
    pub data: &'a serde_json::Value,
}

/// One try of a delivery of either source, and what follows from its outcome: done, another
/// try after the backoff, or given up. Returns whether a request was sent.
pub(super) async fn attempt(
    state: &AppState,
    policy: &Policy,
    on: &On<'_, OutgoingWebhooks>,
    tables: Tables,
    ready: Ready<'_>,
    at: i64,
) -> Result<bool, ApiError> {
    let db = &state.db;
    let Ready {
        id,
        hook,
        attempts,
        created,
        url,
        secret,
        server,
        event,
        data,
    } = ready;
    let body = envelope(id, hook, server, event, created, data);
    if body.len() > PAYLOAD_MAX {
        finish(
            state,
            tables,
            id,
            hook,
            "failed",
            attempts,
            None,
            None,
            Some("Payload too large"),
            at,
            false,
        )
        .await?;
        return Ok(false);
    }
    let cause = if tables.hooks() == HOSTED.hooks() && event == "automation.action" {
        stored::cause_tag(db, id).await?
    } else {
        None
    };
    let attempt = send(
        on,
        policy,
        DeliveryRequest {
            cause: cause.as_deref(),
            url,
            secret,
            event,
            delivery: id,
            body: body.as_bytes(),
            at: state.clock.unix(),
        },
    )
    .await;
    let tries = attempts + 1;
    let code = attempt.code.map(i64::from);
    let err = attempt.error.as_deref();
    match (attempt.delivered(), tries >= state.limits.webhook_attempts) {
        (true, _) => {
            finish(
                state,
                tables,
                id,
                hook,
                "delivered",
                tries,
                code,
                Some(attempt.ms),
                None,
                at,
                false,
            )
            .await?;
        }
        (false, true) => {
            finish(
                state,
                tables,
                id,
                hook,
                "failed",
                tries,
                code,
                Some(attempt.ms),
                err,
                at,
                true,
            )
            .await?;
        }
        (false, false) => {
            let wait = BACKOFF[(tries as usize - 1).min(BACKOFF.len() - 1)];
            stored::retry_at(
                db,
                tables,
                id,
                &stored::Tried {
                    attempts: tries,
                    code,
                    ms: Some(attempt.ms),
                    error: err,
                },
                at + wait,
            )
            .await?;
        }
    }
    Ok(true)
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn finish(
    state: &AppState,
    tables: Tables,
    id: i64,
    hook: i64,
    status: &str,
    attempts: i64,
    code: Option<i64>,
    ms: Option<i64>,
    error: Option<&str>,
    at: i64,
    counts: bool,
) -> Result<(), ApiError> {
    let turned_off = stored::finish(
        &state.db,
        tables,
        (id, hook),
        &stored::Ended {
            status,
            tried: stored::Tried {
                attempts,
                code,
                ms,
                error,
            },
            at,
        },
        match (status, counts) {
            ("delivered", _) => stored::Tally::Reset,
            (_, true) => stored::Tally::Failed {
                disable_after: DISABLE_AFTER,
                reason: OFF_FAILURES,
            },
            (_, false) => stored::Tally::Keep,
        },
        state.limits.webhook_log_kept,
    )
    .await?;
    if turned_off {
        tracing::info!(
            "outgoing webhook {hook} of {} turned off after {DISABLE_AFTER} failed deliveries",
            tables.hooks()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::db::now;
    use axum::body::Body;
    use serde_json::{Value, json};
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::sync::Semaphore;

    use super::*;
    use crate::api::test_util::{add_member, done, mem_user, temp_state};

    async fn exec(db: &Db, sql: &str) {
        sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
            .execute(db)
            .await
            .expect(sql);
    }

    async fn int(db: &Db, sql: &str) -> i64 {
        sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
            .fetch_one(db)
            .await
            .expect(sql)
            .try_get(0)
            .expect("int")
    }

    async fn add_user(db: &Db, name: &str, display: &str) {
        crate::db::NewUser::plain(name)
            .shown(display)
            .at(1)
            .add(db)
            .await;
    }

    async fn general(db: &Db) -> i64 {
        int(
            db,
            "SELECT id FROM channels WHERE server = 'rchat' AND name = 'general'",
        )
        .await
    }

    /// `owner` (admin, every permission), `plain` (member, no permission), `outsider`.
    async fn setup(tag: &str) -> (AppState, std::path::PathBuf, i64) {
        let (state, path) = temp_state(tag).await;
        let db = &state.db;
        for (name, display) in [
            ("owner", "Owner"),
            ("plain", "Alice B"),
            ("outsider", "Out"),
        ] {
            add_user(db, name, display).await;
        }
        add_member(db, "rchat", "owner", 1, 0, 1).await;
        add_member(db, "rchat", "plain", 0, 0, 1).await;
        exec(
            db,
            "UPDATE settings SET value = '0' WHERE key = 'profanity_filter'",
        )
        .await;
        Settings::forget(db);
        let cid = general(db).await;
        (state, path, cid)
    }

    async fn create(
        state: &AppState,
        who: &str,
        cid: i64,
        name: &str,
    ) -> Result<WebhookSecret, ApiError> {
        create_webhook(
            State(state.clone()),
            Authed(mem_user(who, false)),
            Path("rchat".to_string()),
            Json(NewWebhook {
                channel_id: cid,
                name: name.to_string(),
                avatar_kind: None,
                avatar_color: None,
            }),
        )
        .await
        .map(|Json(h)| h)
    }

    async fn run(
        state: &AppState,
        id: &str,
        token: &str,
        body: Value,
    ) -> Result<Message, ApiError> {
        let req = Request::builder()
            .method("POST")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .expect("request");
        let resp = execute(
            State(state.clone()),
            Path((id.to_string(), token.to_string())),
            Query(ExecuteQuery { wait: true }),
            req,
        )
        .await?;
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .expect("body");
        Ok(serde_json::from_slice(&bytes).expect("message"))
    }

    fn code(r: Result<impl Sized, ApiError>) -> (StatusCode, String) {
        match r {
            Ok(_) => (StatusCode::OK, String::new()),
            Err(ApiError(s, m, _)) => (s, m),
        }
    }

    #[test]
    fn tokens_are_long_random_and_stored_keyed() {
        let a = new_token();
        let b = new_token();
        assert_ne!(a, b);
        assert_eq!(URL_SAFE_NO_PAD.decode(&a).expect("base64").len(), 32);
        let h1 = token_hash(b"pepper-one", &a);
        assert!(h1.starts_with("k:"));
        assert!(!h1.contains(&a));
        assert_ne!(h1, token_hash(b"pepper-two", &a), "keyed by the pepper");
        assert_eq!(h1, token_hash(b"pepper-one", &a));
        assert!(same(b"abc", b"abc"));
        assert!(!same(b"abc", b"abd"));
        assert!(!same(b"abc", b"abcd"));
    }

    #[test]
    fn signatures_match_a_reference_hmac() {
        assert_eq!(
            signature("whsec_test", 1_700_000_000, br#"{"a":1}"#),
            "sha256=38877139021993b830af32feea6e18a8da83eb2f6e49ee50bd9e4cf4ca4d3789"
        );
    }

    #[test]
    fn author_keys_never_name_accounts() {
        assert_eq!(author_key(7), "@webhook:7");
        assert_eq!(hook_of("@webhook:7"), Some(7));
        assert_eq!(hook_of("webhook:7"), None);
        assert_eq!(hook_of("alice"), None);
        let r = author_ref(7, Some("CI"), Some("#AABBCC"));
        assert_eq!(r.display_name, "CI");
        assert_eq!(r.avatar_kind, AvatarKind::Color);
        assert_eq!(r.avatar_color.as_deref(), Some("#aabbcc"));
        assert_eq!(
            author_ref(7, None, Some("identicon")).avatar_kind,
            AvatarKind::Identicon
        );
    }

    #[tokio::test]
    async fn managers_create_hooks_with_limits_and_honest_names() {
        let (state, path, cid) = setup("wh_create").await;
        let state = crate::api::rare::tests::unlimited(state);
        let db = &state.db;
        let made = create(&state, "owner", cid, "Deploys")
            .await
            .expect("create");
        assert_eq!(
            made.path,
            format!("/api/v1/webhooks/{}/{}", made.webhook.id, made.token)
        );
        assert!(made.webhook.mentions, "the owner may mention everyone");
        let stored: String = sqlx::query("SELECT token_hash FROM webhooks WHERE id = $1")
            .bind(made.webhook.id)
            .fetch_one(db)
            .await
            .expect("row")
            .try_get(0)
            .expect("hash");
        assert!(!stored.contains(&made.token), "only a keyed hash is stored");
        assert_eq!(
            int(
                db,
                "SELECT COUNT(*) FROM audit_log WHERE action = 'webhook.create'"
            )
            .await,
            1
        );
        let Json(list) = list_webhooks(
            State(state.clone()),
            Authed(mem_user("owner", false)),
            Path("rchat".to_string()),
        )
        .await
        .expect("list");
        assert_eq!(list.len(), 1);
        assert!(
            !serde_json::to_string(&list)
                .expect("json")
                .contains(&made.token)
        );
        assert_eq!(
            code(create(&state, "plain", cid, "Mine").await).0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            code(create(&state, "outsider", cid, "Mine").await),
            (
                StatusCode::NOT_FOUND,
                crate::api::access::DENIED.to_string()
            )
        );
        for name in ["owner", "OWNER", "alice b", "Instance Staff", " ", ""] {
            assert_eq!(
                code(create(&state, "owner", cid, name).await).0,
                StatusCode::BAD_REQUEST,
                "{name}"
            );
        }
        assert!(
            code(create(&state, "owner", cid, "Alice B").await)
                .1
                .contains("belongs to someone")
        );
        for i in 1..crate::limits::Limits::default().channel_webhooks_max {
            create(&state, "owner", cid, &format!("Hook {i}"))
                .await
                .expect("fill");
        }
        assert_eq!(
            code(create(&state, "owner", cid, "One more").await).0,
            StatusCode::BAD_REQUEST
        );
        let voice: i64 = sqlx::query("INSERT INTO channels(server, name, kind, created_at) VALUES('rchat', 'talk', 'voice', 1) RETURNING id")
            .fetch_one(db)
            .await
            .expect("voice")
            .try_get(0)
            .expect("id");
        assert_eq!(
            code(create(&state, "owner", voice, "Voice").await).0,
            StatusCode::BAD_REQUEST
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn execute_json_is_capped_apart_from_the_upload_size() {
        use crate::server::client_ip::{ClientIp, ProxyTrust};
        let (state, path, cid) = setup("wh_json_cap").await;
        let state = state.with_limits(Arc::new(crate::limits::Limits {
            upload_max_mib: 64,
            ..Default::default()
        }));
        let made = create(&state, "owner", cid, "Big").await.expect("create");
        let at = format!("/webhooks/{}/{}", made.webhook.id, made.token);
        let trusted = ProxyTrust::from_config(false, Some("127.0.0.1")).expect("trust");
        let app = crate::api::routes(
            state.clone(),
            &crate::config::Roles::ALL,
            ClientIp(trusted),
            None,
        )
        .with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await
        });
        let mib = 1024 * 1024;
        let padded = |n: usize| json!({"content": "hi", "pad": "x".repeat(n)}).to_string();
        let client = reqwest::Client::new();
        let send = |body: String, kind: &str| {
            client
                .post(format!("http://{addr}{at}"))
                .header("content-type", kind)
                .body(body)
                .send()
        };
        let res = send(padded(mib + mib / 2), "application/json")
            .await
            .expect("send");
        assert_eq!(res.status(), StatusCode::NO_CONTENT, "1.5 MiB of JSON fits");
        let boundary = "XyZ";
        let parts = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"payload_json\"\r\n\r\n{}\r\n--{boundary}--\r\n",
            padded(3 * mib)
        );
        for (body, kind) in [
            (padded(3 * mib), "application/json".to_string()),
            (parts, format!("multipart/form-data; boundary={boundary}")),
        ] {
            let res = send(body, &kind).await.expect("send");
            let status = res.status();
            let text = res.text().await.expect("text");
            assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{kind}: {text}");
            assert!(text.contains("JSON exceeds 2MB limit"), "{text}");
        }
        let mut sock = tokio::net::TcpStream::connect(addr).await.expect("connect");
        let head = format!(
            "POST {at} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            3 * mib
        );
        sock.write_all(head.as_bytes()).await.expect("head");
        sock.write_all(&[b' '; 1024]).await.expect("start");
        let mut got = [0u8; 12];
        tokio::time::timeout(Duration::from_secs(10), sock.read_exact(&mut got))
            .await
            .expect("answered before the body arrives")
            .expect("read");
        assert_eq!(&got, b"HTTP/1.1 413");
        server.abort();
        done(state, path).await;
    }

    #[tokio::test]
    async fn execute_forms_take_room_or_are_capped_before_parsing() {
        use crate::server::client_ip::{ClientIp, ProxyTrust};
        let (state, path, cid) = setup("wh_form_room").await;
        let db = &state.db;
        let made = create(&state, "owner", cid, "Files").await.expect("create");
        let at = format!("/webhooks/{}/{}", made.webhook.id, made.token);
        let trusted = ProxyTrust::from_config(false, Some("127.0.0.1")).expect("trust");
        let app = crate::api::routes(
            state.clone(),
            &crate::config::Roles::ALL,
            ClientIp(trusted),
            None,
        )
        .with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await
        });
        let mib = 1024 * 1024;
        let open = |length: Option<usize>| {
            let at = at.clone();
            async move {
                let mut sock = tokio::net::TcpStream::connect(addr).await.expect("connect");
                let length = match length {
                    Some(n) => format!("Content-Length: {n}"),
                    None => "Transfer-Encoding: chunked".to_string(),
                };
                let head = format!(
                    "POST {at} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: multipart/form-data; boundary=XB\r\n{length}\r\n\r\n"
                );
                sock.write_all(head.as_bytes()).await.expect("head");
                sock
            }
        };
        let status = |mut sock: tokio::net::TcpStream| async move {
            let mut got = [0u8; 12];
            tokio::time::timeout(Duration::from_secs(10), sock.read_exact(&mut got))
                .await
                .expect("answered before the body arrives")
                .expect("read");
            String::from_utf8_lossy(&got).to_string()
        };
        let until = |kib: u64, why: &'static str| async move {
            let ceiling = tokio::time::Instant::now() + Duration::from_secs(10);
            while media::share_held(db, "owner") != kib {
                assert!(tokio::time::Instant::now() < ceiling, "{why}");
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        let mut sock = open(Some(mib)).await;
        sock.write_all(&[b'x'; 1024]).await.expect("preamble");
        until(
            1024,
            "an owned webhook's body takes room for its owner first",
        )
        .await;
        drop(sock);
        until(0, "and gives it back when the client goes").await;
        exec(db, "UPDATE webhooks SET creator = NULL").await;
        let mut sock = open(Some(3 * mib)).await;
        sock.write_all(&[b'x'; 1024]).await.expect("preamble");
        assert_eq!(
            status(sock).await,
            "HTTP/1.1 403",
            "an owner-less webhook takes no body that only a file could fill"
        );
        let sock = open(None).await;
        let (mut read, mut write) = sock.into_split();
        let writer = tokio::spawn(async move {
            let opened = b"--XB\r\nContent-Disposition: form-data; name=\"payload_json\"\r\n\r\n";
            let start = [
                format!("{:x}\r\n", opened.len()).as_bytes(),
                opened,
                b"\r\n",
            ]
            .concat();
            write.write_all(&start).await.expect("part head");
            let mut left = EXECUTE_FORM_MAX + 1;
            while left > 0 {
                let n = left.min(64 * 1024);
                let chunk = [
                    format!("{n:x}\r\n").into_bytes(),
                    vec![b'x'; n],
                    b"\r\n".to_vec(),
                ];
                if write.write_all(&chunk.concat()).await.is_err() {
                    break;
                }
                left -= n;
            }
            write
        });
        let mut got = [0u8; 12];
        tokio::time::timeout(Duration::from_secs(10), read.read_exact(&mut got))
            .await
            .expect("answered")
            .expect("read");
        assert_eq!(&got, b"HTTP/1.1 413", "nor more than its JSON");
        drop(writer.await);
        server.abort();
        done(state, path).await;
    }

    #[tokio::test]
    async fn text_forms_post_while_the_owner_has_no_room() {
        let (state, path, cid) = setup("wh_form_busy").await;
        let db = &state.db;
        let made = create(&state, "owner", cid, "Files").await.expect("create");
        let id = made.webhook.id.to_string();
        let form = |file: bool| {
            let file = match file {
                true => {
                    "--XyZ\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.txt\"\r\nContent-Type: text/plain\r\n\r\nall good\r\n"
                }
                false => "",
            };
            format!(
                "--XyZ\r\nContent-Disposition: form-data; name=\"payload_json\"\r\n\r\n{{\"content\": \"hi\"}}\r\n{file}--XyZ--\r\n"
            )
        };
        let send = |body: String, declared: Option<usize>| {
            let mut req = Request::builder()
                .method("POST")
                .header(header::CONTENT_TYPE, "multipart/form-data; boundary=XyZ");
            if let Some(n) = declared {
                req = req.header(header::CONTENT_LENGTH, n);
            }
            let req = req.body(Body::from(body)).expect("request");
            HOOK_PACE.forget_prefix(&format!("{}\n", crate::db::pool_key(db)));
            execute(
                State(state.clone()),
                Path((id.clone(), made.token.clone())),
                Query(ExecuteQuery { wait: false }),
                req,
            )
        };
        let status = |r: Result<Response, ApiError>| match r {
            Ok(r) => (r.status(), String::new()),
            Err(ApiError(s, m, _)) => (s, m),
        };
        let length = |file: bool| Some(form(file).len());
        let posted = (StatusCode::NO_CONTENT, String::new());
        let busy = (
            StatusCode::TOO_MANY_REQUESTS,
            format!(
                "Too many uploads at once: up to {} per account",
                media::UPLOADS_PER_ACCOUNT
            ),
        );
        let slots: Vec<_> = (0..media::UPLOADS_PER_ACCOUNT)
            .map(|_| media::reading_slot(db, "owner").expect("slot"))
            .collect();
        for (text, file) in [(length(false), length(true)), (None, None)] {
            assert_eq!(
                status(send(form(false), text).await),
                posted,
                "a text-only form posts while the owner reads its most uploads"
            );
            assert_eq!(
                status(send(form(true), file).await),
                busy,
                "a file is refused"
            );
        }
        assert_eq!(
            status(send(form(false), Some(3 * 1024 * 1024)).await),
            busy,
            "a body only a file could fill is refused before it is read"
        );
        drop(slots);
        let full = Arc::new(Semaphore::new(0));
        let started = Instant::now();
        for (text, file) in [(length(false), length(true)), (None, None)] {
            assert_eq!(
                status(media::with_buffer(full.clone(), send(form(false), text)).await),
                posted,
                "nor waits for room in a full buffer"
            );
            assert_eq!(
                status(media::with_buffer(full.clone(), send(form(true), file)).await),
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Too many uploads right now, try again in a moment".to_string()
                )
            );
        }
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "without waiting"
        );
        assert_eq!(status(send(form(true), length(true)).await), posted);
        done(state, path).await;
    }

    #[tokio::test]
    async fn form_part_heads_past_their_cap_are_refused() {
        let (state, path, cid) = setup("wh_form_heads").await;
        let made = create(&state, "owner", cid, "Files").await.expect("create");
        let id = made.webhook.id.to_string();
        let head = |n: usize| {
            let start = "\r\n--XyZ\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.txt\"\r\nX-Pad: ";
            format!("{start}{}\r\n\r\n", "p".repeat(n - start.len() - 4))
        };
        let form = |file_head: usize| {
            format!(
                "--XyZ\r\nContent-Disposition: form-data; name=\"payload_json\"\r\n\r\n{{\"content\": \"hi\"}}{}all good\r\n--XyZ--\r\n",
                head(file_head)
            )
        };
        let send = |body: String| {
            let req = Request::builder()
                .method("POST")
                .header(header::CONTENT_TYPE, "multipart/form-data; boundary=XyZ")
                .body(Body::from(body))
                .expect("request");
            HOOK_PACE.forget_prefix(&format!("{}\n", crate::db::pool_key(&state.db)));
            execute(
                State(state.clone()),
                Path((id.clone(), made.token.clone())),
                Query(ExecuteQuery { wait: false }),
                req,
            )
        };
        let status = |r: Result<Response, ApiError>| match r {
            Ok(r) => (r.status(), String::new()),
            Err(ApiError(s, m, _)) => (s, m),
        };
        let cap = crate::api::form_heads::HEAD_MAX;
        assert_eq!(
            status(send(form(cap)).await),
            (StatusCode::NO_CONTENT, String::new())
        );
        assert_eq!(
            status(send(form(cap + 1)).await),
            (
                StatusCode::BAD_REQUEST,
                "Error parsing `multipart/form-data` request".to_string()
            )
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn incoming_webhooks_follow_the_destination_settings() {
        let (state, path, cid) = setup("webhook_intake").await;
        let db = &state.db;
        let made = create(&state, "owner", cid, "Updates")
            .await
            .expect("create webhook");
        let id = made.webhook.id.to_string();
        sqlx::query("UPDATE channels SET member_posts=0 WHERE id=$1")
            .bind(cid)
            .execute(db)
            .await
            .expect("close member posting");
        run(
            &state,
            &id,
            &made.token,
            json!({"content":"Incoming update"}),
        )
        .await
        .expect("independent webhook posting");
        sqlx::query("INSERT INTO server_features(server,feature,enabled) VALUES('rchat','incoming_webhooks',0)").execute(db).await.expect("server switch");
        sqlx::query("INSERT INTO channel_features(channel_id,server,feature,enabled) VALUES($1,'rchat','incoming_webhooks',0)").bind(cid).execute(db).await.expect("channel switch");
        for level in [
            crate::api::ReasonKind::OffServer,
            crate::api::ReasonKind::OffChannel,
        ] {
            let error = run(&state, &id, &made.token, json!({"content":"Off"}))
                .await
                .err()
                .expect("existing hook refuses");
            assert_eq!(
                error.reason().map(|r| (r.kind, r.control.as_deref())),
                Some((level, Some("incoming_webhooks")))
            );
            let error = create(&state, "owner", cid, "New hook")
                .await
                .err()
                .expect("creation refuses");
            assert_eq!(error.reason().map(|r| r.kind), Some(level));
            sqlx::query(
                "DELETE FROM server_features WHERE server='rchat' AND feature='incoming_webhooks'",
            )
            .execute(db)
            .await
            .expect("resume server");
        }
        sqlx::query(
            "DELETE FROM channel_features WHERE channel_id=$1 AND feature='incoming_webhooks'",
        )
        .bind(cid)
        .execute(db)
        .await
        .expect("resume channel");
        run(
            &state,
            &id,
            &made.token,
            json!({"content":"Resumed update"}),
        )
        .await
        .expect("existing token resumes");
        done(state, path).await;
    }

    #[tokio::test]
    async fn webhooks_respect_the_channel_poll_switch() {
        let (state, path, cid) = setup("hook_poll_switch").await;
        let made = create(&state, "owner", cid, "Deploys")
            .await
            .expect("webhook");
        let id = made.webhook.id.to_string();
        let body = json!({"poll":{"kind":"yes_no","question":"Ready?"}});
        run(&state, &id, &made.token, body.clone())
            .await
            .expect("enabled poll");
        sqlx::query("INSERT INTO channel_features(channel_id,server,feature,enabled) VALUES($1,'rchat','polls',0)").bind(cid).execute(&state.db).await.expect("channel switch");
        assert_eq!(
            code(run(&state, &id, &made.token, body).await),
            (
                StatusCode::FORBIDDEN,
                "Polls are turned off in this channel".into()
            )
        );
        run(
            &state,
            &id,
            &made.token,
            json!({"content":"Still listening"}),
        )
        .await
        .expect("ordinary message");
        done(state, path).await;
    }

    #[tokio::test]
    async fn webhooks_in_text_only_channels_post_links_and_reject_cards_and_polls() {
        let (state, path, cid) = setup("text_only_hooks").await;
        let made = create(&state, "owner", cid, "Deploys")
            .await
            .expect("create");
        let id = made.webhook.id.to_string();
        let previous = run(
            &state,
            &id,
            &made.token,
            json!({"content":"history", "embeds":[{"title":"Before"}]}),
        )
        .await
        .expect("card before text only");
        sqlx::query("UPDATE channels SET text_only = 1 WHERE id = $1")
            .bind(cid)
            .execute(&state.db)
            .await
            .expect("enable");
        let posted = run(
            &state,
            &id,
            &made.token,
            json!({"content":"See https://example.org"}),
        )
        .await
        .expect("link text");
        assert!(posted.no_previews);
        for body in [
            json!({"content":"card","thread_id":posted.id,"embeds":[{"title":"Card"}]}),
            json!({"content":"poll","poll":{"kind":"yes_no","question":"Ready?"}}),
        ] {
            assert_eq!(
                code(run(&state, &id, &made.token, body).await),
                (
                    StatusCode::BAD_REQUEST,
                    "This channel only accepts text".to_string()
                )
            );
        }
        let patch_previous = |body| {
            edit_hook_message(
                State(state.clone()),
                Path((id.clone(), made.token.clone(), previous.id.to_string())),
                Json(serde_json::from_value(body).expect("edit")),
            )
        };
        HOOK_PACE.forget_prefix(&format!("{}\n", crate::db::pool_key(&state.db)));
        let (clear, edit) = tokio::join!(
            patch_previous(json!({"embeds":[]})),
            patch_previous(json!({"content":"edited text"})),
        );
        let _ = clear.expect("remove cards");
        let _ = edit.expect("edit text concurrently");
        let refreshed = patch_previous(json!({"content":"after removal"}))
            .await
            .expect("edit after removal")
            .0;
        assert!(refreshed.webhook.expect("webhook").embeds.is_empty());
        HOOK_PACE.forget_prefix(&format!("{}\n", crate::db::pool_key(&state.db)));
        let patch = serde_json::from_value(json!({"embeds":[{"title":"Card"}]})).expect("patch");
        assert_eq!(
            code(
                edit_hook_message(
                    State(state.clone()),
                    Path((id, made.token, posted.id.to_string())),
                    Json(patch)
                )
                .await
            ),
            (
                StatusCode::BAD_REQUEST,
                "This channel only accepts text".to_string()
            )
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn hook_messages_follow_the_configured_length() {
        let (state, path, cid) = setup("wh_length").await;
        let state = state.with_limits(std::sync::Arc::new(crate::limits::Limits {
            message_max_chars: 5,
            ..Default::default()
        }));
        let made = create(&state, "owner", cid, "Deploys")
            .await
            .expect("create");
        let id = made.webhook.id.to_string();
        assert_eq!(
            code(run(&state, &id, &made.token, json!({"content": "x".repeat(6)})).await),
            (
                StatusCode::BAD_REQUEST,
                "Message must be at most 5 characters".to_string()
            )
        );
        HOOK_PACE.forget_prefix(&format!("{}\n", crate::db::pool_key(&state.db)));
        run(&state, &id, &made.token, json!({"content": "x".repeat(5)}))
            .await
            .expect("5 fit");
        done(state, path).await;
    }

    #[tokio::test]
    async fn guards_block_webhook_posts_with_their_rule_message() {
        let (state, path, cid) = setup("wh_guard").await;
        crate::automations::saved(
            &state,
            "rchat",
            "owner",
            crate::automations::words_guard(&["nitro"], "No ads", json!([])),
        )
        .await;
        let made = create(&state, "owner", cid, "Deploys")
            .await
            .expect("create");
        let id = made.webhook.id.to_string();
        let Err(ApiError(status, error, reason)) =
            run(&state, &id, &made.token, json!({"content": "free nitro"})).await
        else {
            panic!("the post is blocked");
        };
        assert_eq!(
            (
                status,
                error.as_str(),
                reason.and_then(|r| r.rule_message.clone())
            ),
            (
                StatusCode::BAD_REQUEST,
                "Blocked by a server rule",
                Some("No ads".to_string())
            )
        );
        HOOK_PACE.forget_prefix(&format!("{}\n", crate::db::pool_key(&state.db)));
        run(&state, &id, &made.token, json!({"content": "deployed"}))
            .await
            .expect("a post no guard matches");
        done(state, path).await;
    }

    #[tokio::test]
    async fn execute_checks_tokens_and_validates_like_users() {
        let (state, path, cid) = setup("wh_execute").await;
        let db = &state.db;
        let made = create(&state, "owner", cid, "Deploys")
            .await
            .expect("create");
        let id = made.webhook.id.to_string();
        let posted = run(&state, &id, &made.token, json!({"content": "build ok"}))
            .await
            .expect("post");
        assert_eq!(posted.author.username, author_key(made.webhook.id));
        assert_eq!(posted.author.display_name, "Deploys");
        assert_eq!(posted.webhook.as_ref().map(|w| w.id), Some(made.webhook.id));
        let loaded = load_message(db, posted.id, Quotes::Skip)
            .await
            .expect("load")
            .expect("message");
        assert_eq!(loaded.author.display_name, "Deploys");
        let wrong = [
            (id.clone(), "x".repeat(43)),
            ("999999".to_string(), made.token.clone()),
            ("abc".to_string(), made.token.clone()),
            ("-1".to_string(), made.token.clone()),
        ];
        for (i, t) in wrong {
            assert_eq!(
                code(run(&state, &i, &t, json!({"content": "x"})).await),
                (StatusCode::NOT_FOUND, UNKNOWN.to_string()),
                "{i}"
            );
        }
        let cases = [
            json!({"content": ""}),
            json!({"content": "x".repeat(state.limits.message_max_chars + 1)}),
            json!({"content": "x", "username": "owner"}),
            json!({"content": "x", "avatar": "red"}),
            json!({"embeds": [{}]}),
            json!({"embeds": [{"title": "t", "url": "javascript:alert(1)"}]}),
            json!({"embeds": [{"title": "t", "color": 16777216}]}),
            json!({"embeds": [{"description": "x".repeat(4097)}]}),
            json!({"embeds": (0..11).map(|_| json!({"title": "t"})).collect::<Vec<_>>()}),
            json!({"embeds": [{"fields": [{"name": "", "value": "v"}]}]}),
            json!({"content": "x", "thread_id": 999_999}),
            json!({"content": "x", "reply_to": 999_999}),
        ];
        for body in cases {
            HOOK_PACE.forget_prefix(&format!("{}\n", crate::db::pool_key(db)));
            assert_eq!(
                code(run(&state, &id, &made.token, body.clone()).await).0,
                StatusCode::BAD_REQUEST,
                "{body}"
            );
        }
        HOOK_PACE.forget_prefix(&format!("{}\n", crate::db::pool_key(db)));
        let card = run(
            &state,
            &id,
            &made.token,
            json!({"username": "Nightly", "avatar": "#112233", "embeds": [{"title": "Report", "url": "https://example.com/r", "color": 255, "fields": [{"name": "Passed", "value": "120", "inline": true}], "footer": {"text": "ci"}}]}),
        )
        .await
        .expect("embed only");
        assert_eq!(card.author.display_name, "Nightly");
        assert_eq!(card.author.avatar_color.as_deref(), Some("#112233"));
        assert_eq!(card.webhook.as_ref().map(|w| w.embeds.len()), Some(1));
        let thread = run(
            &state,
            &id,
            &made.token,
            json!({"content": "in thread", "thread_id": posted.id, "reply_to": posted.id}),
        )
        .await
        .expect("thread");
        assert_eq!(thread.thread_root_id, Some(posted.id));
        assert!(thread.reply_to.is_some());
        exec(db, &format!("INSERT INTO channel_features(channel_id, server, feature, enabled) VALUES({cid}, 'rchat', 'replies', 0)")).await;
        HOOK_PACE.forget_prefix(&format!("{}\n", crate::db::pool_key(db)));
        let closed = run(
            &state,
            &id,
            &made.token,
            json!({"content":"later","reply_to":posted.id}),
        )
        .await;
        assert_eq!(
            code(closed),
            (
                StatusCode::FORBIDDEN,
                "Replies are turned off in this channel".into()
            )
        );

        exec(db, &format!("INSERT INTO channel_features(channel_id, server, feature, enabled) VALUES({}, 'rchat', 'threads', 0)", posted.channel_id.expect("channel"))).await;
        HOOK_PACE.forget_prefix(&format!("{}\n", crate::db::pool_key(db)));
        let off = run(
            &state,
            &id,
            &made.token,
            json!({"content":"later","thread_id":posted.id}),
        )
        .await;
        assert_eq!(
            code(off),
            (
                StatusCode::FORBIDDEN,
                "Threads are turned off in this channel".into()
            )
        );

        exec(
            db,
            "UPDATE settings SET value = '1' WHERE key = 'profanity_filter'",
        )
        .await;
        Settings::forget(db);
        HOOK_PACE.forget_prefix(&format!("{}\n", crate::db::pool_key(db)));
        assert_eq!(
            code(run(&state, &id, &made.token, json!({"content": "fuck"})).await).0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            code(
                run(
                    &state,
                    &id,
                    &made.token,
                    json!({"embeds": [{"title": "shit"}]})
                )
                .await
            )
            .0,
            StatusCode::BAD_REQUEST
        );
        exec(db, "UPDATE channels SET slowmode_seconds = 60").await;
        HOOK_PACE.forget_prefix(&format!("{}\n", crate::db::pool_key(db)));
        assert_eq!(
            code(run(&state, &id, &made.token, json!({"content": "again"})).await).0,
            StatusCode::TOO_MANY_REQUESTS,
            "slow mode applies to webhooks"
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn multipart_files_follow_the_upload_switch() {
        let (state, path, cid) = setup("wh_multipart").await;
        let db = &state.db;
        let made = create(&state, "owner", cid, "Files").await.expect("create");
        let send_as = |state: AppState, id: String, token: String, name: String, mime: String| async move {
            let boundary = "XyZ";
            let body = format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"payload_json\"\r\n\r\n{{\"content\": \"report attached\"}}\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: {mime}\r\n\r\nall good\r\n--{boundary}--\r\n"
            );
            let req = Request::builder()
                .method("POST")
                .header(
                    header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(Body::from(body))
                .expect("request");
            let resp = execute(
                State(state),
                Path((id, token)),
                Query(ExecuteQuery { wait: true }),
                req,
            )
            .await?;
            let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
                .await
                .expect("body");
            Ok::<Message, ApiError>(serde_json::from_slice(&bytes).expect("message"))
        };
        let send = |state: AppState, id: String, token: String| {
            send_as(
                state,
                id,
                token,
                "report.txt".to_string(),
                "text/plain".to_string(),
            )
        };
        let id = made.webhook.id.to_string();
        let posted = send(state.clone(), id.clone(), made.token.clone())
            .await
            .expect("upload");
        assert_eq!(posted.content, "report attached");
        assert_eq!(
            posted.media.as_ref().map(|m| m.filename.as_str()),
            Some("report.txt")
        );
        HOOK_PACE.forget_prefix(&format!("{}\n", crate::db::pool_key(db)));
        let long = send_as(
            state.clone(),
            id.clone(),
            made.token.clone(),
            format!("{}.log", "r".repeat(300)),
            format!("text/plain; x={}", "y".repeat(10_000)),
        )
        .await
        .expect("long name");
        let stored = long.media.as_ref().expect("media");
        assert!(stored.filename.len() <= 255 && stored.filename.ends_with(".log"));
        let mime: String = sqlx::query("SELECT mime FROM media WHERE id = $1")
            .bind(&stored.id)
            .fetch_one(db)
            .await
            .expect("media row")
            .try_get(0)
            .expect("mime");
        assert_eq!(mime, "text/plain");
        exec(
            db,
            "INSERT INTO settings(key, value) VALUES('asset_uploads', '0') ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        )
        .await;
        Settings::forget(db);
        HOOK_PACE.forget_prefix(&format!("{}\n", crate::db::pool_key(db)));
        assert_eq!(
            code(send(state.clone(), id, made.token.clone()).await).0,
            StatusCode::FORBIDDEN
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn webhooks_are_paced_per_hook() {
        let (state, path, cid) = setup("wh_pace").await;
        let made = create(&state, "owner", cid, "Spam").await.expect("create");
        let id = made.webhook.id.to_string();
        let mut limited = false;
        for i in 0..(HOOK_BURST + 1) {
            if let Err(ApiError(StatusCode::TOO_MANY_REQUESTS, _, _)) = run(
                &state,
                &id,
                &made.token,
                json!({"content": format!("n{i}")}),
            )
            .await
            {
                limited = true;
            }
        }
        assert!(limited);
        done(state, path).await;
    }

    #[tokio::test]
    async fn webhook_pacing_is_configurable() {
        let (state, path, cid) = setup("wh_pace_set").await;
        let state = state.with_limits(std::sync::Arc::new(crate::limits::Limits {
            webhook_hook_burst: 2,
            webhook_channel_per_minute: 3,
            ..crate::limits::Limits::default()
        }));
        let first = create(&state, "owner", cid, "One").await.expect("create");
        let second = create(&state, "owner", cid, "Two").await.expect("create");
        let mut sent = Vec::new();
        for (made, n) in [
            (&first, 0),
            (&first, 1),
            (&first, 2),
            (&second, 3),
            (&second, 4),
        ] {
            let id = made.webhook.id.to_string();
            let answer = run(
                &state,
                &id,
                &made.token,
                json!({"content": format!("n{n}")}),
            )
            .await;
            sent.push(match answer {
                Ok(_) => "sent",
                Err(ApiError(StatusCode::TOO_MANY_REQUESTS, _, _)) => "paced",
                Err(ApiError(status, body, _)) => panic!("{status} {body}"),
            });
        }
        assert_eq!(
            sent,
            ["sent", "sent", "paced", "sent", "paced"],
            "two per webhook in its window, three per channel in a minute"
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn group_mentions_need_allowed_mentions_and_the_creators_permission() {
        let (state, path, cid) = setup("wh_mentions").await;
        let db = &state.db;
        let made = create(&state, "owner", cid, "Alerts")
            .await
            .expect("create");
        let id = made.webhook.id.to_string();
        let send = |body: Value| {
            let state = state.clone();
            let id = id.clone();
            let token = made.token.clone();
            async move {
                HOOK_PACE.forget_prefix(&format!("{}\n", crate::db::pool_key(db)));
                run(&state, &id, &token, body).await.expect("post")
            }
        };
        assert!(
            send(json!({"content": "@everyone hi"}))
                .await
                .group_mentions
                .is_empty()
        );
        assert_eq!(
            send(json!({"content": "@everyone hi", "allowed_mentions": {"parse": ["everyone"]}}))
                .await
                .group_mentions
                .len(),
            1
        );
        sqlx::query("INSERT INTO channel_features(channel_id,server,feature,enabled) VALUES($1,'rchat','mention_everyone',0)")
            .bind(cid).execute(db).await.expect("quiet channel");
        let quiet = send(
            json!({"content": "@everyone and @here", "allowed_mentions": {"parse":["everyone"]}}),
        )
        .await;
        assert_eq!(quiet.content, "@everyone and @here");
        assert!(quiet.group_mentions.is_empty());
        exec(
            db,
            "DELETE FROM channel_features WHERE feature='mention_everyone'",
        )
        .await;
        exec(db, "UPDATE members SET perms = 1 WHERE username = 'owner'").await;
        assert!(
            send(json!({"content": "@everyone hi", "allowed_mentions": {"parse": ["everyone"]}}))
                .await
                .group_mentions
                .is_empty(),
            "re-checked at send time"
        );
        exec(db, "UPDATE members SET perms = 0 WHERE username = 'owner'").await;
        exec(db, "UPDATE webhooks SET creator_mentions = 0").await;
        assert!(
            send(json!({"content": "@here", "allowed_mentions": {"parse": ["everyone"]}}))
                .await
                .group_mentions
                .is_empty(),
            "needs the permission at creation too"
        );
        exec(db, "INSERT INTO roles(server, name, color, perms, mentionable) VALUES('rchat', 'oncall', '#ffffff', 0, 1)").await;
        let role = int(db, "SELECT id FROM roles WHERE name = 'oncall'").await;
        assert!(
            send(json!({"content": "@oncall", "allowed_mentions": {}}))
                .await
                .group_mentions
                .is_empty()
        );
        assert_eq!(
            send(json!({"content": "@oncall", "allowed_mentions": {"roles": [role]}}))
                .await
                .group_mentions
                .len(),
            1,
            "mentionable roles when asked"
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn webhook_management_follows_the_manager_but_execution_stays_with_the_server() {
        use crate::api::ReasonKind;
        use crate::api::access_profiles::content::tests::{assign, exception};
        let (state, path, cid) = setup("hook_profile").await;
        let db = &state.db;
        switch_on(db).await;
        let existing = create(&state, "owner", cid, "Existing").await.unwrap();
        let incoming = existing.webhook.id;
        let outgoing =
            outgoing_hook(db, "https://93.184.216.34/a", "message.created", "owner").await;
        assign(
            db,
            "owner",
            &[
                ("incoming_webhooks", "false"),
                ("outgoing_webhooks", "false"),
                ("profanity_filter", "true"),
            ],
        )
        .await;
        let denied = |err: ApiError, key: &str| {
            assert_eq!(err.status(), StatusCode::NOT_FOUND);
            let reason = err.reason().unwrap();
            assert_eq!(reason.kind, ReasonKind::OffAccount);
            assert_eq!(reason.control.as_deref(), Some(key));
        };
        let owner = || Authed(mem_user("owner", false));
        let at = |id| Path(("rchat".to_string(), id));
        denied(
            create(&state, "owner", cid, "New").await.err().unwrap(),
            "incoming_webhooks",
        );
        denied(
            update_webhook(
                State(state.clone()),
                owner(),
                at(incoming),
                Json(serde_json::from_value(json!({"name":"Other"})).unwrap()),
            )
            .await
            .err()
            .unwrap(),
            "incoming_webhooks",
        );
        denied(
            reset_token(State(state.clone()), owner(), at(incoming))
                .await
                .err()
                .unwrap(),
            "incoming_webhooks",
        );
        denied(
            create_outgoing(
                State(state.clone()),
                owner(),
                Path("rchat".into()),
                Json(NewOutgoing {
                    name: "New".into(),
                    url: "invalid".into(),
                    events: vec![],
                }),
            )
            .await
            .err()
            .unwrap(),
            "outgoing_webhooks",
        );
        denied(
            update_outgoing(
                State(state.clone()),
                owner(),
                at(outgoing),
                Json(serde_json::from_value(json!({"enabled":false})).unwrap()),
            )
            .await
            .err()
            .unwrap(),
            "outgoing_webhooks",
        );
        denied(
            reset_secret(State(state.clone()), owner(), at(outgoing), None)
                .await
                .err()
                .unwrap(),
            "outgoing_webhooks",
        );
        denied(
            test_outgoing(State(state.clone()), owner(), at(outgoing))
                .await
                .err()
                .unwrap(),
            "outgoing_webhooks",
        );
        let posted = run(
            &state,
            &incoming.to_string(),
            &existing.token,
            json!({"content":"still here"}),
        )
        .await
        .unwrap();
        assert_eq!(posted.content, "still here");
        exception(db, "owner", "incoming_webhooks", "true").await;
        let err = create(&state, "owner", cid, "fuck").await.err().unwrap();
        assert!(err.error().contains("profanity"));
        assert!(create(&state, "owner", cid, "Restored").await.is_ok());
        assert!(
            delete_outgoing(State(state.clone()), owner(), at(outgoing))
                .await
                .is_ok()
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn the_incoming_webhooks_switch_stops_creating_and_posting_and_keeps_them() {
        use crate::api::admin::{get_settings, patch_settings};
        use crate::api::{Reason, ReasonKind};
        let (state, path, cid) = setup("wh_switch").await;
        let db = &state.db;
        let site = |on: bool| {
            let state = state.clone();
            async move {
                let patch =
                    serde_json::from_value(json!({"incoming_webhooks": on})).expect("patch");
                let _ = patch_settings(State(state), Authed(mem_user("root", true)), Json(patch))
                    .await
                    .expect("settings");
            }
        };
        let wire = || async {
            serde_json::to_value(get_settings(State(state.clone())).await.0).expect("json")
                ["incoming_webhooks"]
                .clone()
        };
        let full = |r: Result<(), ApiError>| match r {
            Ok(()) => (StatusCode::OK, String::new(), None),
            Err(ApiError(status, error, reason)) => (status, error, reason.map(|r| *r)),
        };
        let off = || {
            (
                StatusCode::NOT_FOUND,
                "Not found".to_string(),
                Some(Reason {
                    kind: ReasonKind::OffSite,
                    control: Some("incoming_webhooks".to_string()),
                    value: None,
                    retry_after: None,
                    field: None,
                    until: None,
                    channel: None,
                    problems: None,
                    device: None,
                    epoch: None,
                    detail: None,
                    rule_message: None,
                    second_factor: None,
                    setup: None,
                }),
            )
        };
        let make = |who: &'static str, admin: bool, server: &'static str| {
            let state = state.clone();
            async move {
                create_webhook(
                    State(state),
                    Authed(mem_user(who, admin)),
                    Path(server.to_string()),
                    Json(NewWebhook {
                        channel_id: cid,
                        name: format!("By {who}"),
                        avatar_kind: None,
                        avatar_color: None,
                    }),
                )
                .await
                .map(|_| ())
            }
        };
        let reset = |who: &'static str, admin: bool, server: &'static str, id: i64| {
            let state = state.clone();
            async move {
                reset_token(
                    State(state),
                    Authed(mem_user(who, admin)),
                    Path((server.to_string(), id)),
                )
                .await
                .map(|_| ())
            }
        };
        let pace = || HOOK_PACE.forget_prefix(&format!("{}\n", crate::db::pool_key(db)));
        assert_eq!(wire().await, json!(true));
        let hook = create(&state, "owner", cid, "Deploys").await.expect("hook");
        let (id, token) = (hook.webhook.id.to_string(), hook.token.clone());
        let first = run(&state, &id, &token, json!({"content": "one"}))
            .await
            .expect("post");

        let mut rx = state.hub.subscribe();
        site(false).await;
        let event = serde_json::to_value(rx.try_recv().expect("settings_changed")).expect("json");
        assert_eq!(event["settings"]["incoming_webhooks"], json!(false));
        assert_eq!(wire().await, json!(false));
        for (who, admin, server) in [
            ("owner", false, "rchat"),
            ("plain", false, "rchat"),
            ("outsider", false, "rchat"),
            ("root", true, "rchat"),
            ("owner", false, "nowhere"),
        ] {
            assert_eq!(
                full(make(who, admin, server).await),
                off(),
                "{who} creates in {server}: a manager, a member, a non-member, the site admin and an unknown server answer alike"
            );
            assert_eq!(
                full(reset(who, admin, server, hook.webhook.id).await),
                off(),
                "{who} resets in {server}"
            );
        }
        for (id, token) in [
            (id.clone(), token.clone()),
            (id.clone(), "wrong".to_string()),
            ("999999".to_string(), token.clone()),
        ] {
            pace();
            assert_eq!(
                full(
                    run(&state, &id, &token, json!({"content": "two"}))
                        .await
                        .map(|_| ())
                ),
                off(),
                "posting: the right token, a wrong one and an unknown webhook answer alike"
            );
            assert_eq!(
                full(
                    webhook_info(State(state.clone()), Path((id.clone(), token.clone())))
                        .await
                        .map(|_| ())
                ),
                off()
            );
            assert_eq!(
                full(
                    edit_hook_message(
                        State(state.clone()),
                        Path((id.clone(), token.clone(), first.id.to_string())),
                        Json(WebhookEdit {
                            content: Some("edited".to_string()),
                            embeds: None,
                        }),
                    )
                    .await
                    .map(|_| ())
                ),
                off()
            );
            assert_eq!(
                full(
                    delete_hook_message(
                        State(state.clone()),
                        Path((id.clone(), token.clone(), first.id.to_string())),
                    )
                    .await
                    .map(|_| ())
                ),
                off()
            );
        }
        assert_eq!(int(db, "SELECT COUNT(*) FROM webhooks").await, 1, "kept");
        assert_eq!(
            int(db, "SELECT COUNT(*) FROM messages WHERE content = 'one'").await,
            1,
            "its message stays"
        );
        let Json(listed) = list_webhooks(
            State(state.clone()),
            Authed(mem_user("owner", false)),
            Path("rchat".to_string()),
        )
        .await
        .expect("still listed");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, "Deploys");

        site(true).await;
        pace();
        let again = run(&state, &id, &token, json!({"content": "three"}))
            .await
            .expect("the same URL posts again");
        assert_eq!(again.content, "three");
        create(&state, "owner", cid, "Second")
            .await
            .expect("creating works again");
        let older: Settings = serde_json::from_value(json!({
            "profanity_filter": true,
            "asset_previews": true,
            "asset_uploads": true,
            "guests_enabled": true,
        }))
        .expect("a copy from before the switch");
        assert!(older.incoming_webhooks);
        done(state, path).await;
    }

    #[tokio::test]
    async fn hooks_edit_and_delete_only_their_own_messages() {
        let (state, path, cid) = setup("wh_own").await;
        let db = &state.db;
        let a = create(&state, "owner", cid, "A").await.expect("a");
        let b = create(&state, "owner", cid, "B").await.expect("b");
        let mine = run(
            &state,
            &a.webhook.id.to_string(),
            &a.token,
            json!({"content": "one"}),
        )
        .await
        .expect("post");
        let user_msg: i64 = sqlx::query("INSERT INTO messages(channel_id, author, content, created_at) VALUES($1, 'owner', 'hi', 1) RETURNING id")
            .bind(cid)
            .fetch_one(db)
            .await
            .expect("user msg")
            .try_get(0)
            .expect("id");
        let edit = |id: String, token: String, mid: i64, content: &str| {
            let state = state.clone();
            let content = content.to_string();
            async move {
                HOOK_PACE.forget_prefix(&format!("{}\n", crate::db::pool_key(db)));
                edit_hook_message(
                    State(state),
                    Path((id, token, mid.to_string())),
                    Json(WebhookEdit {
                        content: Some(content),
                        embeds: None,
                    }),
                )
                .await
            }
        };
        assert_eq!(
            code(edit(b.webhook.id.to_string(), b.token.clone(), mine.id, "x").await),
            (StatusCode::NOT_FOUND, UNKNOWN_MESSAGE.to_string())
        );
        assert_eq!(
            code(edit(a.webhook.id.to_string(), a.token.clone(), user_msg, "x").await),
            (StatusCode::NOT_FOUND, UNKNOWN_MESSAGE.to_string())
        );
        assert_eq!(
            code(edit(a.webhook.id.to_string(), b.token.clone(), mine.id, "x").await).1,
            UNKNOWN
        );
        let Json(edited) = edit(a.webhook.id.to_string(), a.token.clone(), mine.id, "two")
            .await
            .expect("edit");
        assert_eq!(edited.content, "two");
        assert!(edited.edited_at.is_some());
        HOOK_PACE.forget_prefix(&format!("{}\n", crate::db::pool_key(db)));
        assert_eq!(
            code(
                delete_hook_message(
                    State(state.clone()),
                    Path((
                        b.webhook.id.to_string(),
                        b.token.clone(),
                        mine.id.to_string()
                    )),
                )
                .await
            )
            .0,
            StatusCode::NOT_FOUND
        );
        HOOK_PACE.forget_prefix(&format!("{}\n", crate::db::pool_key(db)));
        delete_hook_message(
            State(state.clone()),
            Path((
                a.webhook.id.to_string(),
                a.token.clone(),
                mine.id.to_string(),
            )),
        )
        .await
        .expect("delete");
        assert_eq!(
            int(
                db,
                &format!("SELECT COUNT(*) FROM messages WHERE id = {}", mine.id)
            )
            .await,
            0
        );
        let Json(reset) = reset_token(
            State(state.clone()),
            Authed(mem_user("owner", false)),
            Path(("rchat".to_string(), a.webhook.id)),
        )
        .await
        .expect("reset");
        HOOK_PACE.forget_prefix(&format!("{}\n", crate::db::pool_key(db)));
        assert_eq!(
            code(
                run(
                    &state,
                    &a.webhook.id.to_string(),
                    &a.token,
                    json!({"content": "old"})
                )
                .await
            )
            .0,
            StatusCode::NOT_FOUND,
            "the old token stops working"
        );
        HOOK_PACE.forget_prefix(&format!("{}\n", crate::db::pool_key(db)));
        run(
            &state,
            &a.webhook.id.to_string(),
            &reset.token,
            json!({"content": "new"}),
        )
        .await
        .expect("new token");
        let Json(_) = delete_webhook(
            State(state.clone()),
            Authed(mem_user("owner", false)),
            Path(("rchat".to_string(), a.webhook.id)),
        )
        .await
        .expect("delete hook");
        HOOK_PACE.forget_prefix(&format!("{}\n", crate::db::pool_key(db)));
        assert_eq!(
            code(
                run(
                    &state,
                    &a.webhook.id.to_string(),
                    &reset.token,
                    json!({"content": "gone"})
                )
                .await
            ),
            (StatusCode::NOT_FOUND, UNKNOWN.to_string())
        );
        assert_eq!(
            int(db, "SELECT COUNT(*) FROM messages WHERE content = 'new'").await,
            1,
            "messages stay after the hook is deleted"
        );
        done(state, path).await;
    }

    /// A tiny HTTP receiver: answers each request with the next status in `codes` and returns
    /// what it saw (headers lowercase, body).
    pub(super) async fn receiver(
        codes: Vec<u16>,
    ) -> (
        u16,
        tokio::task::JoinHandle<Vec<(HashMap<String, String>, String)>>,
    ) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let task = tokio::spawn(async move {
            let mut seen = Vec::new();
            for status in codes {
                let (mut sock, _) = listener.accept().await.expect("accept");
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let (head, body) = loop {
                    let n = sock.read(&mut chunk).await.expect("read");
                    buf.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&buf).to_string();
                    if let Some(at) = text.find("\r\n\r\n") {
                        let head = text[..at].to_string();
                        let len: usize = head
                            .lines()
                            .find_map(|l| {
                                l.to_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse().unwrap_or(0))
                            })
                            .unwrap_or(0);
                        while buf.len() < at + 4 + len {
                            let n = sock.read(&mut chunk).await.expect("read body");
                            buf.extend_from_slice(&chunk[..n]);
                        }
                        break (
                            head,
                            String::from_utf8_lossy(&buf[at + 4..at + 4 + len]).to_string(),
                        );
                    }
                };
                let headers = head
                    .lines()
                    .skip(1)
                    .filter_map(|l| l.split_once(':'))
                    .map(|(k, v)| (k.trim().to_lowercase(), v.trim().to_string()))
                    .collect();
                seen.push((headers, body));
                let reply = format!(
                    "HTTP/1.1 {status} X\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok"
                );
                sock.write_all(reply.as_bytes()).await.expect("write");
            }
            seen
        });
        (port, task)
    }

    pub(super) fn local_policy() -> Policy {
        Outbound::parse("127.0.0.1", true, Vec::new(), Vec::new())
            .expect("outbound")
            .policy()
    }

    fn ping(hook: i64) -> Fact {
        Fact::Ping {
            server: "rchat".to_string(),
            webhook_id: hook,
        }
    }

    /// An outgoing webhook whose secret `whsec_test` is stored sealed, as `create_outgoing`
    /// stores one.
    async fn outgoing_hook(db: &Db, url: &str, events: &str, creator: &str) -> i64 {
        let id: i64 = sqlx::query("INSERT INTO outgoing_webhooks(server, name, url, events, secret, creator, created_at) VALUES('rchat', 'Out', $1, $2, '', $3, 1) RETURNING id")
            .bind(url)
            .bind(events)
            .bind(creator)
            .fetch_one(db)
            .await
            .expect("hook")
            .try_get(0)
            .expect("id");
        let record = Sealer::of(db)
            .await
            .expect("sealer")
            .seal(HOOK_TABLE, HOOK_COLUMN, &id.to_string(), "whsec_test")
            .expect("sealed");
        sqlx::query("UPDATE outgoing_webhooks SET secret_sealed = $1 WHERE id = $2")
            .bind(record)
            .bind(id)
            .execute(db)
            .await
            .expect("seal");
        id
    }

    async fn stored_secret(db: &Db, id: i64) -> (String, Option<Vec<u8>>) {
        sqlx::query_as("SELECT secret, secret_sealed FROM outgoing_webhooks WHERE id = $1")
            .bind(id)
            .fetch_one(db)
            .await
            .expect("hook")
    }

    #[tokio::test]
    async fn outgoing_secrets_are_stored_sealed() {
        let (state, path, _) = setup("wh_out_sealed").await;
        let db = &state.db;
        switch_on(db).await;
        let Json(made) = create_outgoing(
            State(state.clone()),
            Authed(mem_user("owner", false)),
            Path("rchat".to_string()),
            Json(NewOutgoing {
                name: "Out".to_string(),
                url: "https://93.184.216.34/a".to_string(),
                events: vec!["message.created".to_string()],
            }),
        )
        .await
        .expect("create");
        let id = made.webhook.id;
        let opened = |(plain, sealed): (String, Option<Vec<u8>>)| async move {
            assert!(plain.is_empty() && sealed.is_some(), "no plain copy");
            open_or(db, HOOK_TABLE, HOOK_COLUMN, &id.to_string(), sealed, plain)
                .await
                .expect("opens")
                .to_string()
        };
        assert!(made.secret.starts_with("whsec_"));
        assert_eq!(opened(stored_secret(db, id).await).await, made.secret);
        let Json(reset) = reset_secret(
            State(state.clone()),
            Authed(mem_user("owner", false)),
            Path(("rchat".to_string(), id)),
            None,
        )
        .await
        .expect("reset");
        assert_ne!(reset.secret, made.secret);
        assert_eq!(opened(stored_secret(db, id).await).await, reset.secret);

        let other = outgoing_hook(db, "https://93.184.216.34/b", "message.created", "owner").await;
        let (_, moved) = stored_secret(db, id).await;
        sqlx::query("UPDATE outgoing_webhooks SET secret_sealed = $1 WHERE id = $2")
            .bind(moved.expect("record"))
            .bind(other)
            .execute(db)
            .await
            .expect("move");
        let (plain, sealed) = stored_secret(db, other).await;
        assert!(
            open_or(
                db,
                HOOK_TABLE,
                HOOK_COLUMN,
                &other.to_string(),
                sealed,
                plain
            )
            .await
            .is_err(),
            "a record moved to another webhook does not open"
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn a_delivery_whose_secret_does_not_open_fails_without_sending() {
        let (state, path, _) = setup("wh_out_lost").await;
        let db = &state.db;
        switch_on(db).await;
        let (port, seen) = receiver(vec![200]).await;
        let url = format!("http://127.0.0.1:{port}/in");
        let lost = outgoing_hook(db, &url, "message.created", "owner").await;
        let good = outgoing_hook(db, &url, "message.created", "owner").await;
        let (_, moved) = stored_secret(db, good).await;
        sqlx::query("UPDATE outgoing_webhooks SET secret_sealed = $1 WHERE id = $2")
            .bind(moved.expect("record"))
            .bind(lost)
            .execute(db)
            .await
            .expect("swap");
        let last = |hook: i64| async move {
            sqlx::query_as::<_, (String, i64, Option<String>)>("SELECT status, attempts, last_error FROM webhook_deliveries WHERE hook_id = $1 ORDER BY id DESC LIMIT 1")
                .bind(hook)
                .fetch_one(db)
                .await
                .expect("delivery")
        };
        queue(&state, lost, &ping(lost)).await.expect("queue");
        let policy = local_policy();
        let mut at = now();
        for _ in 0..10 {
            assert_eq!(run_due(&state, &policy, at).await.expect("run"), 0);
            at += 3600;
        }
        assert_eq!(
            last(lost).await,
            ("failed".to_string(), 0, Some(SECRET_LOST.to_string()))
        );
        assert_eq!(
            int(
                db,
                &format!("SELECT failures FROM outgoing_webhooks WHERE id = {lost}")
            )
            .await,
            0
        );
        exec(
            db,
            &format!("UPDATE outgoing_webhooks SET enabled = 0 WHERE id = {lost}"),
        )
        .await;
        queue(&state, lost, &ping(lost)).await.expect("queue");
        assert_eq!(run_due(&state, &policy, at).await.expect("off"), 0);
        assert_eq!(
            last(lost).await,
            (
                "failed".to_string(),
                0,
                Some("This webhook is off".to_string())
            ),
            "a hook that is off says so first"
        );
        queue(&state, good, &ping(good)).await.expect("queue");
        assert_eq!(run_due(&state, &policy, at).await.expect("good"), 1);
        assert_eq!(last(good).await.0, "delivered");
        assert_eq!(seen.await.expect("receiver").len(), 1, "one request in all");
        done(state, path).await;
    }

    #[tokio::test]
    async fn webhook_caps_are_configurable() {
        let (state, path, cid) = setup("wh_caps").await;
        switch_on(&state.db).await;
        let state = state.with_limits(Arc::new(crate::limits::Limits {
            channel_webhooks_max: 1,
            server_webhooks_max: 2,
            webhook_queue_max: 2,
            webhook_attempts: 2,
            webhook_log_kept: 1,
            ..Default::default()
        }));
        let db = &state.db;
        let refused = |res: Result<WebhookSecret, ApiError>| match res {
            Err(ApiError(code, msg, reason)) => (code, msg, reason.and_then(|r| r.control)),
            Ok(_) => panic!("expected a refusal"),
        };
        create(&state, "owner", cid, "One").await.expect("first");
        assert_eq!(
            refused(create(&state, "owner", cid, "Two").await),
            (
                StatusCode::BAD_REQUEST,
                "A channel can have at most 1 webhooks and a server 2".to_string(),
                Some("channel_webhooks_max".to_string())
            )
        );
        let other = int(db, "INSERT INTO channels(server, name, created_at) VALUES('rchat', 'other', 1) RETURNING id").await;
        let third = int(db, "INSERT INTO channels(server, name, created_at) VALUES('rchat', 'third', 1) RETURNING id").await;
        create(&state, "owner", other, "Other")
            .await
            .expect("second");
        assert_eq!(
            refused(create(&state, "owner", third, "Third").await),
            (
                StatusCode::BAD_REQUEST,
                "A channel can have at most 1 webhooks and a server 2".to_string(),
                Some("server_webhooks_max".to_string())
            ),
            "the server holds two"
        );
        let (port, _seen) = receiver(vec![500, 500, 500, 500]).await;
        let hook = outgoing_hook(
            db,
            &format!("http://127.0.0.1:{port}/in"),
            "message.created",
            "owner",
        )
        .await;
        for _ in 0..3 {
            queue(&state, hook, &ping(hook)).await.expect("queue");
        }
        assert_eq!(
            int(
                db,
                "SELECT COUNT(*) FROM webhook_deliveries WHERE status = 'pending'"
            )
            .await,
            2,
            "the queue holds two"
        );
        let policy = local_policy();
        let mut at = now();
        for _ in 0..4 {
            run_due(&state, &policy, at).await.expect("try");
            at += 3600;
        }
        assert_eq!(
            int(
                db,
                "SELECT COUNT(*) FROM webhook_deliveries WHERE status = 'pending'"
            )
            .await,
            0,
            "two tries each, then failed"
        );
        assert_eq!(
            int(db, "SELECT MAX(attempts) FROM webhook_deliveries").await,
            2
        );
        assert_eq!(
            int(db, "SELECT COUNT(*) FROM webhook_deliveries").await,
            1,
            "the log keeps one finished delivery"
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn deliveries_of_an_encrypted_server_are_stored_sealed() {
        for (state, temp) in crate::api::test_util::each_db_keyed("wh_sealed").await {
            let db = &state.db;
            add_user(db, "owner", "Owner").await;
            add_member(db, "rchat", "owner", 1, 0, 1).await;
            exec(
                db,
                "UPDATE settings SET value = '1' WHERE key = 'outgoing_webhooks'",
            )
            .await;
            Settings::forget(db);
            let (port, seen) = receiver(vec![200, 200, 200]).await;
            let url = format!("http://127.0.0.1:{port}/in");
            let hook = outgoing_hook(db, &url, "ping", "owner").await;
            let rows = || async {
                sqlx::query_as::<_, (i64, Option<String>, Option<Vec<u8>>, String)>(
                    "SELECT id, payload, payload_sealed, status FROM webhook_deliveries ORDER BY id",
                )
                .fetch_all(db)
                .await
                .expect("deliveries")
            };
            queue(&state, hook, &ping(hook)).await.expect("plain");
            crate::api::servers::update_server(
                State(state.clone()),
                Authed(mem_user("owner", false)),
                Path("rchat".to_string()),
                Json(serde_json::from_value(json!({"seal": true})).expect("patch")),
            )
            .await
            .map(|_| ())
            .expect("switch");
            for _ in 0..3 {
                queue(&state, hook, &ping(hook)).await.expect("sealed");
            }
            let queued = rows().await;
            let forms: Vec<(bool, bool)> = queued
                .iter()
                .map(|(_, plain, record, _)| (plain.is_some(), record.is_some()))
                .collect();
            assert_eq!(
                forms,
                [(true, false), (false, true), (false, true), (false, true)],
                "only the record holds what a sealed server queues"
            );
            assert!(
                queued[0]
                    .1
                    .as_deref()
                    .is_some_and(|p| p.contains("webhook_id"))
            );
            let (moved_from, moved_to) = (queued[2].0, queued[3].0);
            sqlx::query("UPDATE webhook_deliveries SET payload_sealed = (SELECT payload_sealed FROM webhook_deliveries WHERE id = $1) WHERE id = $2")
                .bind(moved_from)
                .bind(moved_to)
                .execute(db)
                .await
                .expect("move");
            assert_eq!(
                run_due(&state, &local_policy(), now()).await.expect("run"),
                3
            );
            let done = rows().await;
            let ends: Vec<(&str, bool)> = done
                .iter()
                .map(|(_, plain, record, status)| {
                    (status.as_str(), plain.is_none() && record.is_none())
                })
                .collect();
            assert_eq!(
                ends,
                [
                    ("delivered", true),
                    ("delivered", true),
                    ("delivered", true),
                    ("failed", true)
                ],
                "a record moved to another delivery does not open, and nothing is kept once done"
            );
            let bodies = seen.await.expect("receiver");
            assert_eq!(bodies.len(), 3);
            for (_, body) in &bodies {
                let sent: Value = serde_json::from_str(body).expect("json");
                assert_eq!(sent["data"]["webhook_id"], json!(hook), "{body}");
            }
            temp.done(state).await;
        }
    }

    #[tokio::test]
    async fn webhook_out_continues_the_saved_chain_only_once_even_after_a_retry() {
        let events = vec![String::from("automation.action")];
        assert_eq!(check_events(&events).unwrap(), "automation.action");
        use crate::automations::{exec as worker, produce, queue as jobs, saved};

        let (state, path, cid) = setup("wh_auto_echo").await;
        let db = &state.db;
        exec(
            db,
            "UPDATE settings SET value = '1' WHERE key = 'outgoing_webhooks'",
        )
        .await;
        Settings::forget(db);
        let incoming = create(&state, "owner", cid, "Echo")
            .await
            .expect("incoming");
        let (port, seen) = receiver(vec![503, 200]).await;
        let hook = outgoing_hook(
            db,
            &format!("http://127.0.0.1:{port}/in"),
            "automation.action",
            "owner",
        )
        .await;
        let rule = |name: &str| {
            json!({
                "name": name,
                "trigger": {"type": "message_sent", "channels": {"only": [{"channel": cid}]}},
                "actions": [{"aid": "h", "type": "webhook_out", "hook": hook}],
            })
        };
        let first = saved(&state, "rchat", "owner", rule("Forward")).await;
        let event = produce::Event::new("message_sent", "original")
            .at(produce::Spot {
                channel: cid,
                category: None,
            })
            .about("plain");
        let mut tx = db.begin().await.expect("transaction");
        let made = produce::event(&mut tx, &state, "rchat", &event)
            .await
            .expect("produce");
        tx.commit().await.expect("commit");
        assert_eq!(made.queued, [first]);
        let claim = jobs::claim(db, &jobs::Claimable::of(&Settings::cached(db).await), 1)
            .await
            .expect("claim");
        let job = &claim.jobs[0];
        for _ in 0..2 {
            assert_eq!(
                worker::run(&state, job, claim.now).await,
                worker::RunOutcome::Done
            );
        }
        jobs::finish(db, &claim.token, job).await.expect("finish");
        assert_eq!(int(db, "SELECT COUNT(*) FROM webhook_deliveries").await, 1);
        let policy = local_policy();
        assert_eq!(run_due(&state, &policy, now()).await.expect("try"), 1);
        let next = int(db, "SELECT next_at FROM webhook_deliveries").await;
        assert_eq!(run_due(&state, &policy, next).await.expect("retry"), 1);
        let attempts = seen.await.expect("receiver");
        let tag = &attempts[0].0["x-rchat-cause"];
        assert_eq!(tag, &attempts[1].0["x-rchat-cause"]);
        let sent: Value = serde_json::from_str(&attempts[0].1).expect("payload");
        assert_eq!(sent["type"], "automation.action");
        assert_eq!(sent["data"]["automation_id"], first);
        assert_eq!(sent["data"]["channel_id"], cid);
        assert!(sent["data"].get("content").is_none());
        let echo = |header: &str| {
            let req = Request::builder()
                .method("POST")
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-rchat-cause", header)
                .body(Body::from(json!({"content":"delivered"}).to_string()))
                .expect("request");
            execute(
                State(state.clone()),
                Path((incoming.webhook.id.to_string(), incoming.token.clone())),
                Query(ExecuteQuery { wait: false }),
                req,
            )
        };
        assert_eq!(
            code(echo(&format!("v1.{}", "0".repeat(64))).await).0,
            StatusCode::BAD_REQUEST
        );
        let mut headers = axum::http::HeaderMap::new();
        headers.insert("x-rchat-cause", tag.parse().expect("header"));
        assert!(automation::returned(db, "another", &headers).await.is_err());
        let second = saved(&state, "rchat", "owner", rule("Follow")).await;
        let response = echo(tag).await.expect("echo");
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        let jobs = jobs::claim(db, &jobs::Claimable::of(&Settings::cached(db).await), 10)
            .await
            .expect("follow-up");
        assert_eq!(jobs.jobs.len(), 1, "the first rule must not trigger itself");
        let follow = &jobs.jobs[0];
        assert_eq!(follow.automation, Some(second));
        assert_eq!(follow.cause.ids(), &[first]);
        assert_eq!(follow.payload["answers"], "plain");
        done(state, path).await;
    }

    #[tokio::test]
    async fn deliveries_are_signed_retried_and_turn_off_after_failures() {
        let (state, path, _) = setup("wh_deliver").await;
        let db = &state.db;
        exec(
            db,
            "UPDATE settings SET value = '1' WHERE key = 'outgoing_webhooks'",
        )
        .await;
        Settings::forget(db);
        let (port, seen) = receiver(vec![500, 302, 200]).await;
        let hook = outgoing_hook(
            db,
            &format!("http://127.0.0.1:{port}/in"),
            "message.created",
            "owner",
        )
        .await;
        queue(&state, hook, &ping(hook)).await.expect("queue");
        let policy = local_policy();
        let t = now();
        assert_eq!(run_due(&state, &policy, t).await.expect("first"), 1);
        assert_eq!(run_due(&state, &policy, t).await.expect("not due yet"), 0);
        let (status, attempts, next_at, last_code): (String, i64, i64, Option<i64>) = {
            let r =
                sqlx::query("SELECT status, attempts, next_at, last_code FROM webhook_deliveries")
                    .fetch_one(db)
                    .await
                    .expect("row");
            (
                r.try_get(0).expect("s"),
                r.try_get(1).expect("a"),
                r.try_get(2).expect("n"),
                r.try_get(3).expect("c"),
            )
        };
        assert_eq!(
            (status.as_str(), attempts, last_code),
            ("pending", 1, Some(500))
        );
        assert_eq!(next_at, t + BACKOFF[0]);
        assert_eq!(run_due(&state, &policy, next_at).await.expect("second"), 1);
        assert_eq!(
            int(db, "SELECT last_code FROM webhook_deliveries").await,
            302,
            "redirects count as failures"
        );
        let next: i64 = int(db, "SELECT next_at FROM webhook_deliveries").await;
        assert_eq!(next, next_at + BACKOFF[1]);
        assert_eq!(run_due(&state, &policy, next).await.expect("third"), 1);
        let r = sqlx::query("SELECT status, attempts, payload, last_ms FROM webhook_deliveries")
            .fetch_one(db)
            .await
            .expect("row");
        assert_eq!(r.try_get::<String, _>(0).expect("s"), "delivered");
        assert_eq!(r.try_get::<i64, _>(1).expect("a"), 3);
        assert!(
            r.try_get::<Option<String>, _>(2).expect("p").is_none(),
            "payload dropped once done"
        );
        assert!(r.try_get::<Option<i64>, _>(3).expect("ms").is_some());
        let seen = seen.await.expect("receiver");
        assert_eq!(seen.len(), 3);
        for (headers, body) in &seen {
            let ts: i64 = headers["x-webhook-timestamp"].parse().expect("ts");
            assert_eq!(
                headers["x-webhook-signature"],
                signature("whsec_test", ts, body.as_bytes())
            );
            assert_eq!(headers["user-agent"], USER_AGENT);
            assert_eq!(headers["x-webhook-event"], "ping");
            let v: Value = serde_json::from_str(body).expect("json");
            assert_eq!(v["type"], "ping");
            assert_eq!(v["webhook_id"], hook);
        }
        exec(
            db,
            &format!(
                "UPDATE outgoing_webhooks SET failures = {} WHERE id = {hook}",
                DISABLE_AFTER - 1
            ),
        )
        .await;
        exec(
            db,
            &format!(
                "UPDATE outgoing_webhooks SET url = 'https://127.0.0.2:1/x' WHERE id = {hook}"
            ),
        )
        .await;
        queue(&state, hook, &ping(hook)).await.expect("queue");
        let strict = Outbound::default().policy();
        let mut at = now();
        for _ in 0..crate::limits::Limits::default().webhook_attempts {
            run_due(&state, &strict, at).await.expect("try");
            at += 3600;
        }
        let r = sqlx::query("SELECT status, last_error FROM webhook_deliveries ORDER BY id DESC")
            .fetch_one(db)
            .await
            .expect("row");
        assert_eq!(r.try_get::<String, _>(0).expect("s"), "failed");
        assert_eq!(
            r.try_get::<Option<String>, _>(1).expect("e").as_deref(),
            Some("Address not allowed")
        );
        assert_eq!(
            int(
                db,
                &format!("SELECT enabled FROM outgoing_webhooks WHERE id = {hook}")
            )
            .await,
            0
        );
        assert!(
            int(
                db,
                &format!(
                    "SELECT COALESCE(disabled_at, 0) FROM outgoing_webhooks WHERE id = {hook}"
                )
            )
            .await
                > 0
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn payloads_follow_the_creators_view_and_the_switch() {
        let (state, path, cid) = setup("wh_payload").await;
        let db = &state.db;
        let hook = outgoing_hook(
            db,
            "https://example.com/in",
            "message.created member.joined",
            "plain",
        )
        .await;
        let secret: i64 = sqlx::query("INSERT INTO channels(server, name, restrict_view, created_at) VALUES('rchat', 'staff', 1, 1) RETURNING id")
            .fetch_one(db)
            .await
            .expect("private")
            .try_get(0)
            .expect("id");
        let post = |channel: i64, text: &str| {
            let text = text.to_string();
            async move {
                sqlx::query("INSERT INTO messages(channel_id, author, content, created_at) VALUES($1, 'owner', $2, $3) RETURNING id")
                    .bind(channel)
                    .bind(text)
                    .bind(now())
                    .fetch_one(db)
                    .await
                    .expect("msg")
                    .try_get::<i64, _>(0)
                    .expect("id")
            }
        };
        let event = |id: i64| async move {
            WsEvent::Message {
                at: crate::ws::At {
                    server: Some("rchat".to_string()),
                    channel_id: Some(cid),
                    dm_id: None,
                    dm_users: None,
                },
                message: Box::new(
                    load_message(db, id, Quotes::Skip)
                        .await
                        .expect("load")
                        .expect("message"),
                ),
            }
        };
        let open = post(cid, "visible").await;
        enqueue(&state, event(open).await).await.expect("off");
        assert_eq!(
            int(db, "SELECT COUNT(*) FROM webhook_deliveries").await,
            0,
            "switch off"
        );
        exec(
            db,
            "UPDATE settings SET value = '1' WHERE key = 'outgoing_webhooks'",
        )
        .await;
        Settings::forget(db);
        enqueue(&state, event(open).await).await.expect("on");
        let hidden = post(secret, "secret plans").await;
        enqueue(&state, event(hidden).await).await.expect("hidden");
        let rows = sqlx::query("SELECT payload FROM webhook_deliveries WHERE hook_id = $1")
            .bind(hook)
            .fetch_all(db)
            .await
            .expect("rows");
        assert_eq!(rows.len(), 1, "only what the creator can view");
        let payload: String = rows[0].try_get(0).expect("payload");
        let fact: Fact = serde_json::from_str(&payload).expect("fact");
        assert!(matches!(fact, Fact::Created { id, .. } if id == open));
        assert!(!payload.contains("visible"), "ids only, never content");
        exec(db, "DELETE FROM members WHERE username = 'plain'").await;
        enqueue(&state, event(open).await).await.expect("left");
        assert_eq!(
            int(db, "SELECT COUNT(*) FROM webhook_deliveries").await,
            1,
            "creator left: nothing"
        );
        assert_eq!(
            int(
                db,
                &format!("SELECT enabled FROM outgoing_webhooks WHERE id = {hook}")
            )
            .await,
            0,
            "and the hook turns off"
        );
        done(state, path).await;
    }

    async fn post_msg(db: &Db, channel: i64, text: &str) -> i64 {
        sqlx::query("INSERT INTO messages(channel_id, author, content, created_at) VALUES($1, 'owner', $2, $3) RETURNING id")
            .bind(channel)
            .bind(text)
            .bind(now())
            .fetch_one(db)
            .await
            .expect("msg")
            .try_get(0)
            .expect("id")
    }

    async fn created(db: &Db, cid: i64, id: i64) -> WsEvent {
        WsEvent::Message {
            at: crate::ws::At {
                server: Some("rchat".to_string()),
                channel_id: Some(cid),
                dm_id: None,
                dm_users: None,
            },
            message: Box::new(
                load_message(db, id, Quotes::Skip)
                    .await
                    .expect("load")
                    .expect("message"),
            ),
        }
    }

    pub(super) async fn switch_on(db: &Db) {
        exec(
            db,
            "UPDATE settings SET value = '1' WHERE key = 'outgoing_webhooks'",
        )
        .await;
        Settings::forget(db);
    }

    async fn text(db: &Db, sql: &str) -> Option<String> {
        sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
            .fetch_one(db)
            .await
            .expect(sql)
            .try_get(0)
            .expect("text")
    }

    /// `moder` holds only Manage webhooks; `root` is a site admin who is not a member.
    async fn add_moder(db: &Db) {
        add_user(db, "moder", "Moder").await;
        add_user(db, "root", "Root").await;
        add_member(db, "rchat", "moder", 0, 0, 1).await;
        exec(
            db,
            &format!(
                "INSERT INTO roles(server, name, color, perms, mentionable) VALUES('rchat', 'hooks', '#ffffff', {}, 0)",
                Perm::ManageWebhooks as i64
            ),
        )
        .await;
        exec(db, "INSERT INTO user_roles(server, username, role_id) SELECT 'rchat', 'moder', id FROM roles WHERE name = 'hooks'").await;
    }

    #[tokio::test]
    async fn names_that_pass_for_members_are_refused_however_written() {
        let (state, path, cid) = setup("wh_names").await;
        let db = &state.db;
        add_user(db, "elodie", "Élodie").await;
        add_member(db, "rchat", "elodie", 0, 0, 1).await;
        for name in [
            "Alice\u{200b} B",
            "Al\u{ad}ice B",
            "\u{202e}Alice B",
            "Alice\u{2028}B",
            "\u{3164}",
            "Instance\u{a0}staff",
            "Instance  staff",
            "INSTANCE STAFF",
            "\u{430}lice B",
            "ＡＬＩＣＥ Ｂ",
            "élodie",
            "ÉLODIE",
            "0wner",
            "p\u{200d}lain",
        ] {
            assert_eq!(
                code(create(&state, "owner", cid, name).await).0,
                StatusCode::BAD_REQUEST,
                "{name:?}"
            );
        }
        for name in ["Deploy Bot", "Café ☕", "\u{2764}\u{fe0f} Hearts"] {
            create(&state, "owner", cid, name).await.expect(name);
        }
        done(state, path).await;
    }

    #[tokio::test]
    async fn incoming_changes_by_another_manager_make_them_the_owner() {
        let (state, path, cid) = setup("wh_takeover_in").await;
        let db = &state.db;
        add_moder(db).await;
        let made = create(&state, "owner", cid, "Deploys")
            .await
            .expect("create");
        let id = made.webhook.id;
        assert!(made.webhook.mentions);
        let owner_of = |id: i64| async move {
            let r = sqlx::query("SELECT creator, creator_mentions FROM webhooks WHERE id = $1")
                .bind(id)
                .fetch_one(db)
                .await
                .expect("row");
            (
                r.try_get::<Option<String>, _>(0).expect("creator"),
                r.try_get::<i64, _>(1).expect("mentions"),
            )
        };
        let patch = |name: Option<&str>, channel: Option<i64>| WebhookPatch {
            channel_id: channel,
            name: name.map(str::to_string),
            avatar_kind: None,
            avatar_color: None,
        };
        let _ = update_webhook(
            State(state.clone()),
            Authed(mem_user("moder", false)),
            Path(("rchat".to_string(), id)),
            Json(patch(Some("Renamed"), None)),
        )
        .await
        .expect("rename");
        assert_eq!(
            owner_of(id).await,
            (Some("owner".to_string()), 1),
            "a rename keeps the owner"
        );
        let Json(by_staff) = reset_token(
            State(state.clone()),
            Authed(mem_user("root", true)),
            Path(("rchat".to_string(), id)),
        )
        .await
        .expect("staff resets a leaked token");
        assert_eq!(
            owner_of(id).await,
            (Some("owner".to_string()), 1),
            "staff powers reset without taking the hook over"
        );
        assert_eq!(
            code(
                run(
                    &state,
                    &id.to_string(),
                    &made.token,
                    json!({"content": "old"})
                )
                .await
            )
            .0,
            StatusCode::NOT_FOUND,
            "the leaked token is dead"
        );
        run(
            &state,
            &id.to_string(),
            &by_staff.token,
            json!({"content": "new"}),
        )
        .await
        .expect("the new token posts");
        let entry = sqlx::query("SELECT actor, staff, details FROM audit_log WHERE action = 'webhook.token_reset' ORDER BY id DESC LIMIT 1")
            .fetch_one(db)
            .await
            .expect("entry");
        assert_eq!(
            (
                entry.get::<Option<String>, _>(0),
                entry.get::<i64, _>(1),
                entry.get::<String, _>(2).contains("owner"),
            ),
            (None, 1, false),
            "logged as Instance staff, nobody named"
        );
        let Json(fresh) = reset_token(
            State(state.clone()),
            Authed(mem_user("moder", false)),
            Path(("rchat".to_string(), id)),
        )
        .await
        .expect("reset");
        assert!(!fresh.webhook.mentions);
        assert_eq!(
            owner_of(id).await,
            (Some("moder".to_string()), 0),
            "the new owner's rights, not the old one's"
        );
        let user = run(
            &state,
            &id.to_string(),
            &fresh.token,
            json!({"content": "@everyone hi", "allowed_mentions": {"parse": ["everyone"]}}),
        )
        .await
        .expect("post");
        assert!(
            user.group_mentions.is_empty(),
            "no group pings through the new owner"
        );
        assert!(
            text(
                db,
                "SELECT details FROM audit_log WHERE action = 'webhook.token_reset' ORDER BY id DESC LIMIT 1"
            )
            .await
            .is_some_and(|d| d.contains("\"owner\"") && d.contains("moder"))
        );
        let other: i64 = sqlx::query(
            "INSERT INTO channels(server, name, created_at) VALUES('rchat', 'ops', 1) RETURNING id",
        )
        .fetch_one(db)
        .await
        .expect("ops")
        .try_get(0)
        .expect("id");
        let _ = reset_token(
            State(state.clone()),
            Authed(mem_user("owner", false)),
            Path(("rchat".to_string(), id)),
        )
        .await
        .expect("owner takes it back");
        assert_eq!(owner_of(id).await, (Some("owner".to_string()), 1));
        let _ = update_webhook(
            State(state.clone()),
            Authed(mem_user("moder", false)),
            Path(("rchat".to_string(), id)),
            Json(patch(None, Some(other))),
        )
        .await
        .expect("move");
        assert_eq!(
            owner_of(id).await,
            (Some("moder".to_string()), 0),
            "moving it to another channel makes the mover the owner"
        );
        done(state, path).await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_slow_lookup_shares_the_delivery_timeout() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let silent = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((sock, _)) = listener.accept().await {
                held.push(sock);
            }
        });
        let host = "9.stall.test";
        let policy = Policy {
            http: Http::AllowedHostsOnly,
            web_ports_only: false,
            allowed: vec![AllowedHost::parse(&format!("{host}:{port}")).expect("host")],
            own: Vec::new(),
            own_hosts: Vec::new(),
        };
        let started = tokio::time::Instant::now();
        let attempt = send(
            &On::fixture(),
            &policy,
            DeliveryRequest {
                cause: None,
                url: &format!("http://{host}:{port}/hook"),
                secret: "whsec_test",
                event: "ping",
                delivery: 1,
                body: b"{}",
                at: 1,
            },
        )
        .await;
        assert_eq!(attempt.error.as_deref(), Some("timed out"));
        assert!(
            started.elapsed() <= TIMEOUT + Duration::from_millis(500),
            "a 9 s lookup leaves 1 s for the request, took {:?}",
            started.elapsed()
        );
        silent.abort();
    }

    #[tokio::test]
    async fn only_the_owner_sees_the_whole_outgoing_url() {
        let (state, path, _) = setup("wh_out_url").await;
        let db = &state.db;
        add_moder(db).await;
        switch_on(db).await;
        let hook = outgoing_hook(
            db,
            "https://hooks.example:8443/services/T0/B0/secret?key=1",
            "message.created",
            "owner",
        )
        .await;
        let listed = |who: &'static str| {
            let state = state.clone();
            async move {
                let Json(list) = list_outgoing(
                    State(state),
                    Authed(mem_user(who, false)),
                    Path("rchat".to_string()),
                )
                .await
                .expect("list");
                list.webhooks.into_iter().next().expect("hook")
            }
        };
        let mine = listed("owner").await;
        assert_eq!(
            (mine.url.as_str(), mine.url_hidden),
            (
                "https://hooks.example:8443/services/T0/B0/secret?key=1",
                false
            )
        );
        let theirs = listed("moder").await;
        assert_eq!(
            (theirs.url.as_str(), theirs.url_hidden),
            ("https://hooks.example:8443/", true)
        );
        let Json(renamed) = update_outgoing(
            State(state.clone()),
            Authed(mem_user("moder", false)),
            Path(("rchat".to_string(), hook)),
            Json(OutgoingPatch {
                name: Some("Renamed".to_string()),
                url: None,
                events: None,
                enabled: None,
            }),
        )
        .await
        .expect("rename");
        assert_eq!(
            (renamed.url.as_str(), renamed.url_hidden),
            ("https://hooks.example:8443/", true)
        );
        assert_eq!(
            text(
                db,
                &format!("SELECT url FROM outgoing_webhooks WHERE id = {hook}")
            )
            .await
            .as_deref(),
            Some("https://hooks.example:8443/services/T0/B0/secret?key=1"),
            "a rename keeps the URL"
        );
        let refused = |r: Result<(), ApiError>| {
            let e = r.expect_err("takeover without a URL");
            assert_eq!((e.0, e.1.as_str()), (StatusCode::BAD_REQUEST, TAKEOVER_URL));
        };
        refused(
            reset_secret(
                State(state.clone()),
                Authed(mem_user("moder", false)),
                Path(("rchat".to_string(), hook)),
                None,
            )
            .await
            .map(|_| ()),
        );
        refused(
            reset_secret(
                State(state.clone()),
                Authed(mem_user("moder", false)),
                Path(("rchat".to_string(), hook)),
                Some(Json(SecretReset {
                    url: Some("  ".to_string()),
                })),
            )
            .await
            .map(|_| ()),
        );
        for (url, events, enabled) in [
            (None, Some(vec!["message.deleted".to_string()]), None),
            (Some(""), Some(vec!["message.deleted".to_string()]), None),
        ] {
            refused(
                update_outgoing(
                    State(state.clone()),
                    Authed(mem_user("moder", false)),
                    Path(("rchat".to_string(), hook)),
                    Json(OutgoingPatch {
                        name: None,
                        url: url.map(str::to_string),
                        events,
                        enabled,
                    }),
                )
                .await
                .map(|_| ()),
            );
        }
        exec(
            db,
            &format!("UPDATE outgoing_webhooks SET enabled = 0 WHERE id = {hook}"),
        )
        .await;
        refused(
            update_outgoing(
                State(state.clone()),
                Authed(mem_user("moder", false)),
                Path(("rchat".to_string(), hook)),
                Json(OutgoingPatch {
                    name: None,
                    url: None,
                    events: None,
                    enabled: Some(true),
                }),
            )
            .await
            .map(|_| ()),
        );
        exec(
            db,
            &format!("UPDATE outgoing_webhooks SET enabled = 1 WHERE id = {hook}"),
        )
        .await;
        assert_eq!(
            text(
                db,
                &format!("SELECT creator FROM outgoing_webhooks WHERE id = {hook}")
            )
            .await
            .as_deref(),
            Some("owner"),
            "a refused takeover changes nothing"
        );
        let Json(reset) = reset_secret(
            State(state.clone()),
            Authed(mem_user("moder", false)),
            Path(("rchat".to_string(), hook)),
            Some(Json(SecretReset {
                url: Some("https://93.184.216.35/fresh".to_string()),
            })),
        )
        .await
        .expect("reset with a URL makes moder the owner");
        assert_eq!(
            (reset.webhook.url.as_str(), reset.webhook.url_hidden),
            ("https://93.184.216.35/fresh", false)
        );
        let seen = format!(
            "{} {} {}",
            serde_json::to_string(&reset.webhook).expect("json"),
            serde_json::to_string(&listed("moder").await).expect("json"),
            sqlx::query("SELECT COALESCE(details, '') FROM audit_log")
                .fetch_all(db)
                .await
                .expect("audit")
                .iter()
                .map(|r| r.try_get::<String, _>(0).expect("details"))
                .collect::<Vec<_>>()
                .join(" "),
        );
        assert!(!seen.contains("T0/B0") && !seen.contains("key=1"), "{seen}");
        let Json(log) = list_deliveries(
            State(state.clone()),
            Authed(mem_user("moder", false)),
            Path(("rchat".to_string(), hook)),
        )
        .await
        .expect("log");
        let log = serde_json::to_string(&log).expect("json");
        assert!(!log.contains("T0/B0") && !log.contains("key=1"), "{log}");
        let before = listed("owner").await;
        assert!(before.url_hidden, "the old owner now sees the host only");
        done(state, path).await;
    }

    #[tokio::test]
    async fn outgoing_changes_by_another_manager_make_them_the_owner() {
        let (state, path, cid) = setup("wh_takeover_out").await;
        let db = &state.db;
        add_moder(db).await;
        switch_on(db).await;
        let staff: i64 = sqlx::query("INSERT INTO channels(server, name, restrict_view, created_at) VALUES('rchat', 'staff', 1, 1) RETURNING id")
            .fetch_one(db)
            .await
            .expect("private")
            .try_get(0)
            .expect("id");
        let hook = outgoing_hook(db, "https://93.184.216.34/a", "message.created", "owner").await;
        let creator = |hook: i64| async move {
            text(
                db,
                &format!("SELECT creator FROM outgoing_webhooks WHERE id = {hook}"),
            )
            .await
        };
        let patch = |url: Option<&str>, enabled: Option<bool>| OutgoingPatch {
            name: Some("Renamed".to_string()),
            url: url.map(str::to_string),
            events: None,
            enabled,
        };
        let edit = |who: &'static str, p: OutgoingPatch| {
            update_outgoing(
                State(state.clone()),
                Authed(mem_user(who, false)),
                Path(("rchat".to_string(), hook)),
                Json(p),
            )
        };
        let _ = edit("moder", patch(None, None)).await.expect("rename");
        let _ = edit("moder", patch(None, Some(false)))
            .await
            .expect("turn off");
        assert_eq!(creator(hook).await.as_deref(), Some("owner"));
        let _ = edit("owner", patch(None, Some(true)))
            .await
            .expect("owner turns on");
        let secret = post_msg(db, staff, "staff only").await;
        enqueue(&state, created(db, staff, secret).await)
            .await
            .expect("owner sees staff");
        assert_eq!(int(db, "SELECT COUNT(*) FROM webhook_deliveries").await, 1);
        exec(db, "DELETE FROM webhook_deliveries").await;
        let Json(after) = edit("moder", patch(Some("https://93.184.216.35/b"), None))
            .await
            .expect("move url");
        assert_eq!(creator(hook).await.as_deref(), Some("moder"));
        assert_eq!(after.creator.map(|c| c.username).as_deref(), Some("moder"));
        assert!(
            text(
                db,
                "SELECT details FROM audit_log WHERE action = 'webhook.outgoing_update' ORDER BY id DESC LIMIT 1"
            )
            .await
            .is_some_and(|d| d.contains("\"owner\"") && d.contains("moder"))
        );
        enqueue(&state, created(db, staff, secret).await)
            .await
            .expect("moder does not");
        assert_eq!(
            int(db, "SELECT COUNT(*) FROM webhook_deliveries").await,
            0,
            "a channel only the old owner can see is never sent to the new URL"
        );
        let open = post_msg(db, cid, "for all").await;
        enqueue(&state, created(db, cid, open).await)
            .await
            .expect("open");
        assert_eq!(int(db, "SELECT COUNT(*) FROM webhook_deliveries").await, 1);
        let second = outgoing_hook(db, "https://93.184.216.34/c", "message.created", "owner").await;
        assert_eq!(
            code(
                reset_secret(
                    State(state.clone()),
                    Authed(mem_user("root", true)),
                    Path(("rchat".to_string(), second)),
                    Some(Json(SecretReset {
                        url: Some("https://93.184.216.35/c".to_string()),
                    })),
                )
                .await
            )
            .0,
            StatusCode::FORBIDDEN
        );
        let _ = reset_secret(
            State(state.clone()),
            Authed(mem_user("moder", false)),
            Path(("rchat".to_string(), second)),
            Some(Json(SecretReset {
                url: Some("https://93.184.216.35/c".to_string()),
            })),
        )
        .await
        .expect("secret");
        assert_eq!(creator(second).await.as_deref(), Some("moder"));
        let third = outgoing_hook(db, "https://93.184.216.34/d", "message.created", "owner").await;
        exec(
            db,
            &format!("UPDATE outgoing_webhooks SET enabled = 0, disabled_at = 5, disabled_reason = 'failures' WHERE id = {third}"),
        )
        .await;
        let _ = update_outgoing(
            State(state.clone()),
            Authed(mem_user("moder", false)),
            Path(("rchat".to_string(), third)),
            Json(OutgoingPatch {
                name: None,
                url: Some("https://93.184.216.34/d".to_string()),
                events: None,
                enabled: Some(true),
            }),
        )
        .await
        .expect("turn on");
        assert_eq!(creator(third).await.as_deref(), Some("moder"));
        assert_eq!(
            text(
                db,
                &format!("SELECT disabled_reason FROM outgoing_webhooks WHERE id = {third}")
            )
            .await,
            None
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn queued_deliveries_are_rebuilt_and_rechecked_when_sent() {
        let (state, path, cid) = setup("wh_rebuild").await;
        let db = &state.db;
        switch_on(db).await;
        let (port, seen) = receiver(vec![200]).await;
        let hook = outgoing_hook(
            db,
            &format!("http://127.0.0.1:{port}/in"),
            "message.created",
            "plain",
        )
        .await;
        let edited = post_msg(db, cid, "first draft").await;
        enqueue(&state, created(db, cid, edited).await)
            .await
            .expect("edited");
        let gone = post_msg(db, cid, "doomed words").await;
        enqueue(&state, created(db, cid, gone).await)
            .await
            .expect("gone");
        let stored = sqlx::query("SELECT payload FROM webhook_deliveries ORDER BY id")
            .fetch_all(db)
            .await
            .expect("rows");
        assert_eq!(stored.len(), 2);
        for r in &stored {
            let p: String = r.try_get(0).expect("payload");
            assert!(!p.contains("first draft") && !p.contains("doomed"), "{p}");
        }
        exec(
            db,
            &format!(
                "UPDATE messages SET content = 'final text', edited_at = 9 WHERE id = {edited}"
            ),
        )
        .await;
        exec(db, &format!("DELETE FROM messages WHERE id = {gone}")).await;
        let policy = local_policy();
        assert_eq!(run_due(&state, &policy, now()).await.expect("run"), 1);
        let seen = seen.await.expect("receiver");
        let bodies: Vec<Value> = seen
            .iter()
            .map(|(_, b)| serde_json::from_str(b).expect("json"))
            .collect();
        assert_eq!(bodies.len(), 1);
        assert_eq!(bodies[0]["type"], "message.created");
        assert_eq!(bodies[0]["data"]["message"]["content"], "final text");
        assert!(!seen[0].1.contains("first draft"));
        let dropped = sqlx::query(
            "SELECT event, status, last_error FROM webhook_deliveries ORDER BY id DESC LIMIT 1",
        )
        .fetch_one(db)
        .await
        .expect("row");
        assert_eq!(
            (
                dropped.get::<String, _>(0),
                dropped.get::<String, _>(1),
                dropped.get::<Option<String>, _>(2),
            ),
            (
                "message.created".to_string(),
                "failed".to_string(),
                Some("Message was deleted".to_string())
            ),
            "a hook not subscribed to deletions never gets one"
        );
        let late = post_msg(db, cid, "late").await;
        enqueue(&state, created(db, cid, late).await)
            .await
            .expect("late");
        exec(db, "DELETE FROM members WHERE username = 'plain'").await;
        assert_eq!(
            run_due(&state, &policy, now()).await.expect("owner gone"),
            0,
            "nothing is sent once the owner left"
        );
        let r = sqlx::query(
            "SELECT status, last_error, payload FROM webhook_deliveries ORDER BY id DESC LIMIT 1",
        )
        .fetch_one(db)
        .await
        .expect("row");
        assert_eq!(r.try_get::<String, _>(0).expect("s"), "failed");
        assert_eq!(
            r.try_get::<Option<String>, _>(1).expect("e").as_deref(),
            Some(OWNER_GONE)
        );
        assert!(r.try_get::<Option<String>, _>(2).expect("p").is_none());
        let h = sqlx::query("SELECT enabled, disabled_reason FROM outgoing_webhooks WHERE id = $1")
            .bind(hook)
            .fetch_one(db)
            .await
            .expect("hook");
        assert_eq!(h.try_get::<i64, _>(0).expect("enabled"), 0);
        assert_eq!(
            h.try_get::<Option<String>, _>(1).expect("why").as_deref(),
            Some(OFF_OWNER)
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn deliveries_lost_from_view_are_dropped() {
        let (state, path, cid) = setup("wh_hidden").await;
        let db = &state.db;
        switch_on(db).await;
        let hook = outgoing_hook(db, "http://127.0.0.1:9/in", "message.created", "plain").await;
        let m = post_msg(db, cid, "soon private").await;
        enqueue(&state, created(db, cid, m).await)
            .await
            .expect("queued");
        exec(
            db,
            &format!("UPDATE channels SET restrict_view = 1 WHERE id = {cid}"),
        )
        .await;
        assert_eq!(
            run_due(&state, &local_policy(), now()).await.expect("run"),
            0
        );
        assert_eq!(
            text(db, "SELECT last_error FROM webhook_deliveries")
                .await
                .as_deref(),
            Some("Owner cannot see this")
        );
        assert_eq!(
            int(
                db,
                &format!("SELECT enabled FROM outgoing_webhooks WHERE id = {hook}")
            )
            .await,
            1,
            "one hidden channel does not turn the hook off"
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn a_slow_hook_does_not_hold_up_the_others() {
        let (state, path, _) = setup("wh_slow").await;
        let db = &state.db;
        switch_on(db).await;
        let tarpit = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let slow_port = tarpit.local_addr().expect("addr").port();
        let pit = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((sock, _)) = tarpit.accept().await {
                held.push(sock);
            }
        });
        let (port, seen) = receiver(vec![200]).await;
        let slow = outgoing_hook(
            db,
            &format!("http://127.0.0.1:{slow_port}/in"),
            "message.created",
            "owner",
        )
        .await;
        let fast = outgoing_hook(
            db,
            &format!("http://127.0.0.1:{port}/in"),
            "message.created",
            "owner",
        )
        .await;
        queue(&state, slow, &ping(slow)).await.expect("slow");
        queue(&state, slow, &ping(slow)).await.expect("slow again");
        queue(&state, fast, &ping(fast)).await.expect("fast");
        let runner = {
            let state = state.clone();
            tokio::spawn(async move { run_due(&state, &local_policy(), now()).await })
        };
        let started = Instant::now();
        loop {
            let delivered = int(
                db,
                &format!("SELECT COUNT(*) FROM webhook_deliveries WHERE hook_id = {fast} AND status = 'delivered'"),
            )
            .await;
            if delivered == 1 {
                break;
            }
            assert!(
                started.elapsed() < Duration::from_secs(4),
                "the fast hook waited behind the slow one"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(
            int(
                db,
                &format!("SELECT COUNT(*) FROM webhook_deliveries WHERE hook_id = {slow} AND status = 'pending' AND attempts = 0 AND claimed_at > 0")
            )
            .await,
            1,
            "one request per hook at a time"
        );
        assert_eq!(seen.await.expect("receiver").len(), 1);
        runner.abort();
        pit.abort();
        done(state, path).await;
    }

    #[tokio::test]
    async fn refusals_read_the_same_for_unknown_hosts() {
        assert_eq!(
            code(check_url("https://no-such-host.invalid/hook").await),
            (StatusCode::BAD_REQUEST, "Address not allowed".to_string())
        );
        assert_eq!(
            code(check_url("https://10.0.0.5/hook").await),
            (StatusCode::BAD_REQUEST, "Address not allowed".to_string())
        );
    }

    #[tokio::test]
    async fn webhook_messages_follow_spoiler_and_inbox_rules() {
        let (state, path, cid) = setup("wh_spoilers").await;
        let db = &state.db;
        let made = create(&state, "owner", cid, "Deploys")
            .await
            .expect("create");
        let id = made.webhook.id.to_string();
        let content = "||https://example.com/a|| for @plain";
        let posted = run(
            &state,
            &id,
            &made.token,
            json!({
                "content": content,
                "embeds": [{
                    "title": "||Spoiled||",
                    "description": "||https://example.com/b||",
                    "fields": [{"name": "Link", "value": "||https://example.com/c||"}],
                }],
            }),
        )
        .await
        .expect("post");
        assert_eq!(posted.content, content, "markers are kept");
        assert!(embeds::extract_urls(&posted.content).is_empty());
        assert_eq!(
            int(
                db,
                &format!(
                    "SELECT COUNT(*) FROM message_embeds WHERE message_id = {}",
                    posted.id
                )
            )
            .await,
            0,
            "nothing is fetched"
        );
        let q: crate::api::inbox::InboxQuery = serde_json::from_value(json!({})).expect("query");
        let items = crate::api::inbox::list_inbox(
            State(state.clone()),
            crate::api::Authed(mem_user("plain", false)),
            Query(q),
        )
        .await
        .expect("inbox")
        .0
        .items;
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].message_id, Some(posted.id));
        assert_eq!(items[0].actor.username, author_key(made.webhook.id));
        assert_eq!(items[0].actor.display_name, "Deploys");
        assert_eq!(items[0].content.as_deref(), Some(content));
        exec(
            db,
            "UPDATE settings SET value = '1' WHERE key = 'outgoing_webhooks'",
        )
        .await;
        Settings::forget(db);
        let owner = get_user(db, "owner").await.expect("db").expect("owner");
        let fact = Fact::Created {
            server: "rchat".to_string(),
            id: posted.id,
            channel_id: Some(cid),
            thread_root_id: None,
        };
        let (event, data) = payload(db, &owner, &fact)
            .await
            .expect("payload")
            .expect("visible");
        assert_eq!(event, "message.created");
        assert_eq!(data["message"]["content"], content, "raw content goes out");
        done(state, path).await;
    }

    #[tokio::test]
    async fn a_stale_edit_never_pairs_an_old_url_with_a_new_owner() {
        let (state, path, _) = setup("wh_stale_edit").await;
        let db = &state.db;
        let hook = outgoing_hook(db, "https://a.example/in", "message.created", "owner").await;
        let edit = async |read: stored::Read<'_>, name: &str| {
            let url = read_url(db, hook).await;
            let mut tx = db.begin().await.expect("tx");
            let wrote = stored::write_outgoing(
                &mut tx,
                hook,
                read,
                stored::Write {
                    name,
                    url: &url,
                    events: "message.created",
                    enabled: true,
                    reset: false,
                    owner: None,
                },
            )
            .await
            .expect("write");
            tx.commit().await.expect("commit");
            wrote
        };
        let a_read = || stored::Read {
            url: "https://a.example/in",
            events: "message.created",
            enabled: true,
            owner: Some("owner"),
        };
        assert!(
            edit(a_read(), "Renamed").await,
            "nothing changed in between"
        );
        exec(
            db,
            &format!("UPDATE outgoing_webhooks SET url = 'https://b.example/in', creator = 'mod' WHERE id = {hook}"),
        )
        .await;
        assert!(
            !edit(a_read(), "Stale").await,
            "a takeover landed in between"
        );
        let row = sqlx::query("SELECT name, url, creator FROM outgoing_webhooks WHERE id = $1")
            .bind(hook)
            .fetch_one(db)
            .await
            .expect("row");
        let got: (String, String, String) = (
            row.try_get(0).expect("name"),
            row.try_get(1).expect("url"),
            row.try_get(2).expect("creator"),
        );
        assert_eq!(
            got,
            (
                "Renamed".to_string(),
                "https://b.example/in".to_string(),
                "mod".to_string()
            )
        );
        done(state, path).await;
    }

    async fn read_url(db: &Db, hook: i64) -> String {
        sqlx::query("SELECT url FROM outgoing_webhooks WHERE id = $1")
            .bind(hook)
            .fetch_one(db)
            .await
            .expect("url")
            .try_get(0)
            .expect("text")
    }

    #[tokio::test]
    async fn facts_about_a_deleted_message_are_not_sent_as_its_deletion() {
        let (state, path, cid) = setup("wh_deleted_facts").await;
        let db = &state.db;
        let owner = get_user(db, "owner").await.expect("db").expect("owner");
        let gone = 999_999;
        let created = Fact::Created {
            server: "rchat".to_string(),
            id: gone,
            channel_id: Some(cid),
            thread_root_id: None,
        };
        let updated = Fact::Updated {
            server: "rchat".to_string(),
            id: gone,
            channel_id: Some(cid),
            thread_root_id: None,
            edited_at: Some(1),
        };
        for fact in [
            created,
            updated,
            Fact::Reaction {
                server: "rchat".to_string(),
                added: true,
                message_id: gone,
                channel_id: Some(cid),
                thread_root_id: None,
                emoji: "+1".to_string(),
                username: "owner".to_string(),
                count: 1,
            },
            Fact::PollEnded {
                server: "rchat".to_string(),
                message_id: gone,
                channel_id: Some(cid),
                thread_root_id: None,
            },
        ] {
            assert!(
                payload(db, &owner, &fact).await.expect("payload").is_none(),
                "{}",
                fact.event()
            );
        }
        done(state, path).await;
    }
}
