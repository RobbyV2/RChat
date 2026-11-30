pub(crate) mod codes;

use std::collections::HashMap;
use std::sync::LazyLock;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use sqlx::Row;
use utoipa::{IntoParams, ToSchema};

use rchat_perms::invites;

use crate::api::access::perms::Perm;
use crate::api::access::{
    Proof, ServerAccess, code_lookup, grants, password_lookup, resolve_server,
};
use crate::api::audit::{self, Action, Actor, Details, Entry, Target, TargetKind};
use crate::api::join_modes::{ALPHABET, JoinMode, random_text};
use crate::api::rare::{self, Rare};
use crate::api::servers::guard_rchat;
use crate::api::{
    ApiError, ApiErrorBody, Authed, JoinedVia, OkResp, ServerSummaryLite, check_len, ok,
    placeholders,
};
use crate::db::{Db, NO_EXTRA_HASH, NO_PERMANENT_HASH, User, lock_server, now};
use crate::state::AppState;
use crate::ws::WsEvent;

/// Live extra passwords a server may hold (of `SERVER_INVITES_LIVE`) before links made with
/// Create invites alone are refused, so the rest stay for who manages invites.
pub fn member_share(live: i64) -> i64 {
    live - (live / 10).max(10)
}

/// Shortest password an admin may choose. Generated passwords are always longer.
pub const SECRET_MIN: usize = 8;
/// The answer of a member link while the server is closed.
pub const CLOSED: &str = "This server is closed to new members";
pub const EXPIRY_MAX: i64 = 365 * 86400;
pub const EXPIRY_MIN: i64 = 60;
pub const USES_MAX: i64 = 10_000;
const LABEL_MAX: usize = 100;
const SECRET_MAX: usize = 200;
const PAGE: i64 = 50;
const WORDS: usize = 4;
/// Length of a generated invite code.
pub const CODE_LEN: usize = 12;

/// What an extra password is: `password` (typed, or four generated words), `link` (an invite
/// link: a generated code people join with at `/i/{code}/`) or `standing` (the server's own
/// invite link, which members share; see `GET /api/v1/servers/{name}/invite`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PasswordKind {
    Password,
    Link,
    Standing,
}

/// An invite link: its code and the path of the link on this instance.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct InviteLinkInfo {
    /// The invite code, or the server name for its name link.
    #[schema(example = "k7m2p9xq4tzr")]
    pub code: String,
    /// True when the server managers chose the code.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub custom: bool,
    /// The path of the link, `/i/{code}/` or `/invite/{name}/` for a name link.
    #[schema(example = "/i/k7m2p9xq4tzr/")]
    pub path: String,
}

impl InviteLinkInfo {
    pub fn of(code: String) -> InviteLinkInfo {
        InviteLinkInfo {
            custom: false,
            path: format!("/i/{code}/"),
            code,
        }
    }
}

/// A new invite code: `CODE_LEN` letters and digits that can't be mistaken for each other.
pub fn new_code() -> String {
    random_text(CODE_LEN)
}

/// `raw` as an invite code, trimmed and in lowercase; `None` when it can't be one.
pub fn clean_code(raw: &str) -> Option<String> {
    let code = raw.trim().to_lowercase();
    if (6..=32).contains(&code.len()) && code.bytes().all(|b| ALPHABET.contains(&b)) {
        return Some(code);
    }
    rchat_place::invites::custom_code(&code).ok()
}

/// `live` passwords let new people join; `expired`, `used_up` and `revoked` ones no longer do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PasswordStatus {
    Live,
    Expired,
    UsedUp,
    Revoked,
}

pub fn status(
    t: i64,
    expires_at: Option<i64>,
    max_uses: Option<i64>,
    uses: i64,
    revoked: bool,
) -> PasswordStatus {
    match (revoked, max_uses, expires_at) {
        (true, _, _) => PasswordStatus::Revoked,
        (false, Some(max), _) if uses >= max => PasswordStatus::UsedUp,
        (false, _, Some(at)) if at <= t => PasswordStatus::Expired,
        (false, _, _) => PasswordStatus::Live,
    }
}

/// An extra server password. Its hash and the password itself are never returned.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct ServerPassword {
    /// Id of the password.
    pub id: i64,
    /// Label set by the admin who created it; `null` when it has none.
    pub label: Option<String>,
    /// Username of the admin who created it; `null` when that account is gone or the
    /// creator is not someone the server's members can see.
    pub created_by: Option<String>,
    /// When it was created, Unix seconds.
    pub created_at: i64,
    /// When it stops working, Unix seconds; `null` for no expiry.
    pub expires_at: Option<i64>,
    /// How many joins and guest grants it allows; `null` for unlimited.
    pub max_uses: Option<i64>,
    /// How many joins and guest grants used it.
    pub uses: i64,
    /// Whether it still works.
    pub status: PasswordStatus,
    /// What it is: a typed or generated `password`, an invite `link`, or the server's `standing`
    /// invite link.
    pub kind: PasswordKind,
    /// True for a link that admits guests only.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub guests_only: bool,
    /// The channel a link lands in, when it was made for one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<i64>,
    /// A link's code and path: only for links you made, and only for links made since codes are
    /// kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<InviteLinkInfo>,
    /// The last 4 characters of another member's link code, so managers can tell links apart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tail: Option<String>,
    /// Why a live link doesn't work for now: `maker_left` (its maker is no member) or
    /// `maker_cant_invite` (they may not make links here now, a running timeout included).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stopped: Option<LinkStop>,
}

/// Why a link doesn't work for now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum LinkStop {
    MakerLeft,
    MakerCantInvite,
}

/// The access settings of a server.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct ServerPasswords {
    /// Whether joining needs a password. `false` for a public server.
    pub protected: bool,
    /// Whether the server has a permanent password.
    pub permanent: bool,
    /// Whether the server is closed: protected, without a permanent password and without a
    /// live extra password, so nobody new can join.
    pub closed: bool,
    /// Extra passwords, newest first, 50 a page. Dead passwords are purged 30 days after they
    /// stopped working.
    pub passwords: Vec<ServerPassword>,
    /// The `before` of the next page; `null` on the last one.
    #[serde(default)]
    pub next: Option<i64>,
}

/// Request body for creating an extra server password.
#[derive(Deserialize, ToSchema)]
pub struct NewPassword {
    /// Label shown in the password list and in the member list ("Joined with"). Trimmed;
    /// blank or omitted means none; at most 100 characters.
    label: Option<String>,
    /// The password. Trimmed; blank or omitted generates four random words joined by `-`. At
    /// most 200 characters, and different from the permanent password and from every other
    /// password of the server (also dead ones that are still listed).
    password: Option<String>,
    /// Seconds until it expires, 60 to 31536000 (one year). Use either this or `expires_at`;
    /// omit both for no expiry.
    expires_in: Option<i64>,
    /// When it expires, Unix seconds, at least 60 seconds and at most one year away.
    expires_at: Option<i64>,
    /// How many joins and guest grants it allows, 1 to 10000; omit for unlimited.
    max_uses: Option<i64>,
    /// `password` (the default) or `link`: an invite link, a generated code (returned in
    /// `password` and `link`) that people join with at `/i/{code}/`, found by the code alone.
    /// A link takes no `password`.
    #[serde(default)]
    kind: Option<PasswordKind>,
    /// Make a guest-only link. Defaults to false. Requires guest access on the site.
    #[serde(default)]
    guests_only: bool,
    /// For a link: the channel it lands in after joining (one you can view in this server),
    /// when someone who joins holding only @everyone views it.
    #[serde(default)]
    channel_id: Option<i64>,
}

/// A newly created extra password, with the password itself. This is the only time the
/// password is returned.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct CreatedPassword {
    /// The new password's details (its fields appear at the top level).
    #[serde(flatten)]
    pub info: ServerPassword,
    /// The password itself; for a link, its code.
    pub password: String,
    /// For a link, its code and its path; `null` for a password.
    pub link: Option<InviteLinkInfo>,
}

static WORD_LIST: LazyLock<Vec<&'static str>> = LazyLock::new(|| {
    memorable_wordlist::WORDS
        .iter()
        .copied()
        .filter(|w| !w.is_empty() && w.chars().all(|c| c.is_ascii_lowercase()))
        .collect()
});

/// Admin-chosen passwords (permanent and extra) need at least `SECRET_MIN` characters.
pub fn check_strength(password: &str) -> Result<(), ApiError> {
    match password.trim().chars().count() < SECRET_MIN {
        true => Err(ApiError::invalid(
            "Use at least 8 characters, or leave it blank for a generated one",
            "password",
        )),
        false => Ok(()),
    }
}

pub fn generate() -> String {
    let words = &*WORD_LIST;
    rand::seq::index::sample(&mut rand::rng(), words.len(), WORDS)
        .into_iter()
        .map(|i| words[i])
        .collect::<Vec<_>>()
        .join("-")
}

async fn manage(state: &AppState, user: &User, name: &str) -> Result<ServerAccess, ApiError> {
    guard_rchat(&state.db, &name.to_lowercase()).await?;
    let access = resolve_server(&state.db, name, Some(user), &Proof::none()).await?;
    let _may_manage_invites = access.grant::<grants::ManageInvites>(&state.db).await?;
    Ok(access)
}

fn password_row(r: &sqlx::any::AnyRow, t: i64) -> sqlx::Result<ServerPassword> {
    let (expires_at, max_uses, uses): (Option<i64>, Option<i64>, i64) =
        (r.try_get(4)?, r.try_get(5)?, r.try_get(6)?);
    let revoked = r.try_get::<Option<i64>, _>(7)?.is_some();
    Ok(ServerPassword {
        id: r.try_get(0)?,
        label: r.try_get(1)?,
        created_by: r.try_get(2)?,
        created_at: r.try_get(3)?,
        expires_at,
        max_uses,
        uses,
        status: status(t, expires_at, max_uses, uses, revoked),
        kind: match r.try_get::<String, _>(8)?.as_str() {
            "standing" => PasswordKind::Standing,
            "link" => PasswordKind::Link,
            _ => PasswordKind::Password,
        },
        channel_id: r.try_get(9)?,
        guests_only: r.try_get::<i64, _>(12)? != 0,
        link: None,
        tail: None,
        stopped: None,
    })
}

const COLUMNS: &str = "id, label, created_by, created_at, expires_at, max_uses, uses, revoked_at, CASE WHEN code IS NOT NULL THEN 'standing' WHEN code_lookup IS NOT NULL THEN 'link' ELSE 'password' END, channel_id, link_code, link_code_sealed, guests_only";

/// What a list shows of a link's kept code: the code to whoever made the link, the last 4
/// characters to anyone else who lists it.
enum Shown {
    Own(InviteLinkInfo),
    Tail(String),
}

fn shown(maker: Option<&str>, caller: &str, code: String) -> Shown {
    match maker == Some(caller) {
        true => Shown::Own(InviteLinkInfo::of(code)),
        false => Shown::Tail(
            code.chars()
                .rev()
                .take(4)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect(),
        ),
    }
}

/// `rows` as `caller` lists them, with what they may see of each link's kept code.
async fn listed(
    db: &Db,
    server: &str,
    rows: &[sqlx::any::AnyRow],
    caller: &str,
    t: i64,
) -> Result<Vec<ServerPassword>, ApiError> {
    let mut out = Vec::with_capacity(rows.len());
    let mut stops: HashMap<String, Option<rchat_place::invites::Stop>> = HashMap::new();
    for r in rows {
        let mut p = password_row(r, t)?;
        if p.kind == PasswordKind::Link
            && p.status == PasswordStatus::Live
            && let Some(maker) = p.created_by.clone()
        {
            let stop = match stops.get(&maker) {
                Some(stop) => *stop,
                None => {
                    let stop = crate::api::access::maker_stop(db, server, &maker).await?;
                    stops.insert(maker, stop);
                    stop
                }
            };
            p.stopped = stop.map(|s| match s {
                rchat_place::invites::Stop::MakerLeft => LinkStop::MakerLeft,
                rchat_place::invites::Stop::MakerCantInvite => LinkStop::MakerCantInvite,
            });
        }
        let plain: String = r.try_get(10)?;
        let sealed: Option<Vec<u8>> = r.try_get(11)?;
        if p.kind == PasswordKind::Link && (!plain.is_empty() || sealed.is_some()) {
            // A code that no longer opens (its key is gone) is listed without it.
            let opened = crate::crypt::secrets::open_or(
                db,
                crate::crypt::secrets::LINK_TABLE,
                crate::crypt::secrets::LINK_COLUMN,
                &p.id.to_string(),
                sealed,
                plain,
            )
            .await;
            if let Ok(code) = opened {
                match shown(p.created_by.as_deref(), caller, code.to_string()) {
                    Shown::Own(link) => p.link = Some(link),
                    Shown::Tail(tail) => p.tail = Some(tail),
                }
            }
        }
        out.push(p);
    }
    Ok(out)
}

const LIVE: &str = "revoked_at IS NULL AND (expires_at IS NULL OR expires_at > $2) AND (max_uses IS NULL OR uses < max_uses)";

/// The answer when the server holds as many live extra passwords as `own` (a link made with
/// Create invites alone) may fill.
fn full(own: bool, live: i64) -> ApiError {
    match own {
        true => ApiError::limit(
            StatusCode::BAD_REQUEST,
            "This server has as many working invites as members can make",
            &rchat_settings::items::SERVER_INVITES_LIVE,
        ),
        false => ApiError::limit(
            StatusCode::BAD_REQUEST,
            format!("A server can have at most {live} working invites and passwords"),
            &rchat_settings::items::SERVER_INVITES_LIVE,
        ),
    }
}

/// The answer when a member has as many working links of their own as they may.
fn member_full() -> ApiError {
    ApiError::limit(
        StatusCode::BAD_REQUEST,
        "You have as many working invites here as you can. Revoke one first",
        &rchat_settings::items::MEMBER_INVITES_LIVE,
    )
}

/// The working invite links `username` made in `server`.
async fn own_live(db: &Db, server: &str, username: &str, t: i64) -> Result<i64, ApiError> {
    let sql = format!(
        "SELECT COUNT(*) FROM server_passwords WHERE server = $1 AND created_by = $3 AND code_lookup IS NOT NULL AND {LIVE}"
    );
    Ok(sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(server)
        .bind(t)
        .bind(username)
        .fetch_one(db)
        .await?
        .try_get(0)?)
}

async fn live_count(db: &Db, server: &str, t: i64) -> Result<i64, ApiError> {
    let sql = format!("SELECT COUNT(*) FROM server_passwords WHERE server = $1 AND {LIVE}");
    Ok(sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(server)
        .bind(t)
        .fetch_one(db)
        .await?
        .try_get(0)?)
}

/// Which extra passwords a list shows.
#[derive(Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct PasswordQuery {
    /// Only the links this account made (exact username). Create invites alone always lists its
    /// own.
    created_by: Option<String>,
    /// Only rows older than this id, for the next page.
    before: Option<i64>,
    /// Rows per page, 1 to 50 (default 50).
    limit: Option<i64>,
}

/// List server passwords
///
/// Returns the access settings of the server: whether it is protected, whether it has a
/// permanent password, whether it is closed, and its extra passwords (temporary passwords,
/// tickets and invite links) with their status, newest first, 50 at a time (`next` is the
/// `before` of the next page). Hashes and passwords are never returned; a link's code comes back
/// only to whoever made it (`link`, for links made since codes are kept), anyone else sees its
/// last 4 characters (`tail`). Requires Manage invites, Create invites (17179869184) or Manage
/// server settings. Manage invites lists every extra password, `created_by` narrows it to one
/// maker's links; Create invites alone lists the invite links you made; Manage server settings
/// alone lists none. Not available on the rchat server. General rate-limit bucket.
#[utoipa::path(
    get,
    path = "/api/v1/servers/{name}/passwords",
    tag = "Servers",
    params(("name" = String, Path, description = "Server name, case-insensitive"), PasswordQuery),
    responses(
        (status = 200, description = "The access settings and extra passwords", body = ServerPasswords),
        (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
        (status = 403, description = "Missing Manage invites, Create invites and Manage server settings, or the rchat server", body = ApiErrorBody),
        (status = 404, description = "`Server not found or wrong password`: no such server, or a password-protected one you have no access to (identical responses)", body = ApiErrorBody),
        (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)
    ),
    security(("bearer" = []))
)]
pub(crate) async fn list_passwords(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
    Query(query): Query<PasswordQuery>,
) -> Result<Json<ServerPasswords>, ApiError> {
    let PasswordQuery {
        created_by,
        before,
        limit,
    } = query;
    guard_rchat(&state.db, &name.to_lowercase()).await?;
    let access = resolve_server(&state.db, &name, Some(&user), &Proof::none()).await?;
    let invites = access.has_perm(&state.db, Perm::ManageInvites).await;
    let db = &state.db;
    let t = state.clock.unix();
    let protected = access.lite().has_password;
    let own = match invites {
        true => false,
        false => access
            .invite_right(db, invites::Kind::Link)
            .await
            .is_ok_and(|r| r.own_only()),
    };
    if !invites && !own {
        let _may_manage_server = access.grant::<grants::ManageServer>(db).await?;
    }
    let permanent = access.has_permanent_password(db).await?;
    let closed = protected && !permanent && live_count(db, access.name(), t).await? == 0;
    if !invites && !own {
        return Ok(Json(ServerPasswords {
            protected,
            permanent,
            closed,
            passwords: Vec::new(),
            next: None,
        }));
    }
    let maker = match own {
        true => Some(user.username.clone()),
        false => created_by
            .map(|m| m.trim().to_lowercase())
            .filter(|m| !m.is_empty()),
    };
    let size = limit.unwrap_or(PAGE).clamp(1, PAGE);
    let sql = format!(
        "SELECT {COLUMNS} FROM server_passwords WHERE server = $1 AND id < $2 AND ($3 = '' OR (created_by = $3 AND code_lookup IS NOT NULL)) ORDER BY id DESC LIMIT $4"
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(access.name())
        .bind(before.unwrap_or(i64::MAX))
        .bind(maker.as_deref().unwrap_or(""))
        .bind(size + 1)
        .fetch_all(db)
        .await?;
    let more = rows.len() as i64 > size;
    let mut passwords = listed(
        db,
        access.name(),
        &rows[..rows.len().min(size as usize)],
        &user.username,
        t,
    )
    .await?;
    if own {
        passwords.retain(|p| p.created_by.as_deref() == Some(user.username.as_str()));
    }
    let next = match more {
        true => passwords.last().map(|p| p.id),
        false => None,
    };
    Ok(Json(ServerPasswords {
        protected,
        permanent,
        closed,
        passwords,
        next,
    }))
}

fn expiry(
    t: i64,
    expires_in: Option<i64>,
    expires_at: Option<i64>,
) -> Result<Option<i64>, ApiError> {
    let at = match (expires_in, expires_at) {
        (Some(_), Some(_)) => {
            return Err(ApiError::invalid(
                "Use either expires_in or expires_at",
                "expires_in",
            ));
        }
        (Some(secs), None) => t.saturating_add(secs),
        (None, Some(at)) => at,
        (None, None) => return Ok(None),
    };
    match at.saturating_sub(t) {
        d if d < EXPIRY_MIN => Err(ApiError::invalid(
            "The expiry must be at least a minute away",
            "expires_in",
        )),
        d if d > EXPIRY_MAX => Err(ApiError::invalid(
            "The expiry can be at most a year away",
            "expires_in",
        )),
        _ => Ok(Some(at)),
    }
}

/// Create a server password
///
/// Adds an extra password to a password-protected server, next to its permanent password, or an
/// invite link (`kind` `link`) to any server. It can expire (`expires_in` or `expires_at`, a
/// temporary password) and can be limited to a number of uses (`max_uses`, a ticket): every
/// join and every guest grant through it uses one, invite previews do not. A link records who
/// made it, and every join through it records the link and its maker; it works only while its
/// maker is a member who may make links (a timeout stops it while it runs, leaving ends it). A
/// blank `password` generates four random words. The response is the only time the password is
/// returned. A chosen password needs at least 8 characters. A server has at most
/// `SERVER_INVITES_LIVE` (1000) live extra passwords and keeps at most `SERVER_INVITES_STORED`
/// (5000) in all (dead ones are purged 30 days after they stop working). Requires the Manage
/// invites permission, or for a link Create invites (17179869184, which @everyone holds by
/// default). A link made with Create invites alone can't open a closed server (`This server is
/// closed to new members`), counts against the `MEMBER_INVITES_LIVE` (10) working links one
/// member has in a server, and is refused once the server's live extra passwords leave only a
/// tenth (at least 10) of `SERVER_INVITES_LIVE` for who manages invites. Not available on the
/// rchat server. Strict and general rate-limit buckets.
/// New server passwords (also a new permanent one through `PATCH /api/v1/servers/{name}`) are rare
/// requests of one kind: at most `RARE_REQUESTS_PER_HOUR` (20) an hour and `RARE_REQUESTS_PER_DAY`
/// (100) a day per account by default. A password refused by its checks, or while the server is
/// busy, does not count.
#[utoipa::path(
    post,
    path = "/api/v1/servers/{name}/passwords",
    tag = "Servers",
    params(("name" = String, Path, description = "Server name, case-insensitive")),
    request_body = NewPassword,
    responses(
        (status = 200, description = "The new password, with the password itself", body = CreatedPassword),
        (status = 400, description = "A password for a server without one, a server with as many live extra passwords or stored ones as the limits allow, a member link while the server is closed, an invalid label, password (shorter than 8 characters or longer than 200), expiry or use limit, or a password the server already uses or used. Malformed JSON or a missing `Content-Type` give a plain-text 400 or 415", body = ApiErrorBody),
        (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
        (status = 403, description = "Missing the Manage invites permission (Create invites for a link), or the rchat server", body = ApiErrorBody),
        (status = 404, description = "`Server not found or wrong password`: no such server, or a password-protected one you have no access to (identical responses)", body = ApiErrorBody),
        (status = 422, description = "The body is not valid for this schema (plain-text framework error)", content_type = "text/plain", body = String),
        (status = 429, description = "`You've done this too often. Try again later.` (JSON, with `Retry-After`): past the rare requests of this kind. Too many requests in the strict or the general bucket, or `Too many attempts. Try again later` (JSON) while the server is busy checking passwords", body = ApiErrorBody)
    ),
    security(("bearer" = []))
)]
pub(crate) async fn create_password(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
    Json(req): Json<NewPassword>,
) -> Result<Json<CreatedPassword>, ApiError> {
    let NewPassword {
        label,
        password,
        expires_in,
        expires_at,
        max_uses,
        kind,
        channel_id,
        guests_only,
    } = req;
    guard_rchat(&state.db, &name.to_lowercase()).await?;
    if let Some(id) = channel_id {
        if kind != Some(PasswordKind::Link) {
            return Err(ApiError::invalid(
                "Only a link lands in a channel",
                "channel_id",
            ));
        }
        let _viewable = resolve_server(&state.db, &name, Some(&user), &Proof::none())
            .await?
            .channel(&state.db, id)
            .await?;
    }
    let access = resolve_server(&state.db, &name, Some(&user), &Proof::none()).await?;
    let wanted = match kind {
        Some(PasswordKind::Link) => invites::Kind::Link,
        Some(PasswordKind::Password | PasswordKind::Standing) | None => invites::Kind::Password,
    };
    let right = access.invite_right(&state.db, wanted).await?;
    rare::check(&state, Rare::ServerPassword, Some(&user))?;
    let db = &state.db;
    let link = match kind.unwrap_or(PasswordKind::Password) {
        PasswordKind::Password => false,
        PasswordKind::Link => true,
        PasswordKind::Standing => {
            return Err(ApiError::invalid(
                "Make the invite link with POST /api/v1/servers/{name}/invite",
                "kind",
            ));
        }
    };
    if guests_only {
        if !link {
            return Err(ApiError::invalid(
                "Only invite links can be guest-only",
                "guests_only",
            ));
        }
        let settings = crate::api::Settings::cached(&state.db).await;
        let _guests =
            crate::api::access::switches::On::<rchat_settings::features::GuestsEnabled>::at_site(
                &settings,
            )
            .ok_or_else(|| {
                ApiError::off_site(
                    StatusCode::NOT_FOUND,
                    "Guest access is disabled",
                    &rchat_settings::items::GUESTS_ENABLED,
                )
            })?;
    }
    if !link && !access.lite().has_password {
        return Err(ApiError::conflict(
            StatusCode::BAD_REQUEST,
            "Make the server password protected first",
        ));
    }
    if link && password.as_deref().is_some_and(|p| !p.trim().is_empty()) {
        return Err(ApiError::invalid("A link makes its own code", "password"));
    }
    let label = label
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty());
    if let Some(label) = &label {
        check_len(label, LABEL_MAX, "Label")?;
    }
    let secret = match password.as_deref().map(str::trim) {
        Some(p) if !p.is_empty() => {
            check_len(p, SECRET_MAX, "Password")?;
            check_strength(p)?;
            p.to_string()
        }
        _ => match link {
            true => new_code(),
            false => generate(),
        },
    };
    let t = state.clock.unix();
    let expires_at = expiry(t, expires_in, expires_at)?;
    if right.own_only() {
        if access.lite().join_mode == JoinMode::Closed {
            return Err(ApiError::conflict(StatusCode::BAD_REQUEST, CLOSED));
        }
        if own_live(db, access.name(), &user.username, t).await? >= state.limits.member_invites_live
        {
            return Err(member_full());
        }
    }
    if let Some(max) = max_uses
        && !(1..=USES_MAX).contains(&max)
    {
        return Err(ApiError::invalid(
            "Uses must be between 1 and 10000",
            "max_uses",
        ));
    }
    let live_max = state.limits.server_invites_live;
    let room = match right.own_only() {
        true => member_share(live_max),
        false => live_max,
    };
    if live_count(db, access.name(), t).await? >= room {
        return Err(full(right.own_only(), live_max));
    }
    if access.is_permanent_password(db, &secret).await? {
        return Err(ApiError::conflict(
            StatusCode::BAD_REQUEST,
            "That password is already in use",
        ));
    }
    let lookup = password_lookup(db, access.name(), &secret).await?;
    let taken = sqlx::query("SELECT 1 FROM server_passwords WHERE server = $1 AND lookup = $2")
        .bind(access.name())
        .bind(&lookup)
        .fetch_optional(db)
        .await?
        .is_some();
    if taken {
        return Err(ApiError::conflict(
            StatusCode::BAD_REQUEST,
            "That password was already used here. Pick another one",
        ));
    }
    let found_by = match link {
        true => Some(code_lookup(db, &secret).await?),
        false => None,
    };
    rare::take(&state, Rare::ServerPassword, Some(&user))?;
    let sealer = crate::crypt::secrets::Sealer::of(db)
        .await
        .map_err(ApiError::internal)?;
    let actor = right.actor().clone();
    let created_by = actor.named().map(str::to_string);
    let mut tx = db.begin().await?;
    lock_server(&mut tx, access.name()).await?;
    let sql = format!(
        "INSERT INTO server_passwords(server, label, hash, lookup, created_by, created_at, expires_at, max_uses, code_lookup, channel_id, guests_only) SELECT $1, $2, $3, $4, $5, $6, $7, $8, $11, $14, $15 WHERE (SELECT COUNT(*) FROM server_passwords WHERE server = $1 AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at > $6) AND (max_uses IS NULL OR uses < max_uses)) < $9 AND (SELECT COUNT(*) FROM server_passwords WHERE server = $1) < $10 AND ($12 = 0 OR ((SELECT COUNT(*) FROM server_passwords WHERE server = $1 AND created_by = $5 AND code_lookup IS NOT NULL AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at > $6) AND (max_uses IS NULL OR uses < max_uses)) < $13 AND NOT EXISTS(SELECT 1 FROM servers WHERE name = $1 AND join_mode = 'closed'))) RETURNING {COLUMNS}"
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(access.name())
        .bind(&label)
        .bind(NO_EXTRA_HASH)
        .bind(&lookup)
        .bind(&created_by)
        .bind(t)
        .bind(expires_at)
        .bind(max_uses)
        .bind(room)
        .bind(state.limits.server_invites_stored)
        .bind(&found_by)
        .bind(i64::from(right.own_only()))
        .bind(state.limits.member_invites_live)
        .bind(channel_id.filter(|_| link))
        .bind(i64::from(guests_only))
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| match &e {
            sqlx::Error::Database(d) if d.is_unique_violation() => ApiError::conflict(
                StatusCode::BAD_REQUEST,
                "That password was already used here. Pick another one",
            ),
            _ => ApiError::from(e),
        })?;
    let Some(row) = row else {
        drop(tx);
        let own = right.own_only();
        let closed = sqlx::query("SELECT 1 FROM servers WHERE name = $1 AND join_mode = 'closed'")
            .bind(access.name())
            .fetch_optional(db)
            .await?
            .is_some();
        return Err(match () {
            () if own && closed => ApiError::conflict(StatusCode::BAD_REQUEST, CLOSED),
            () if own
                && own_live(db, access.name(), &user.username, t).await?
                    >= state.limits.member_invites_live =>
            {
                member_full()
            }
            () if live_count(db, access.name(), t).await? >= room => full(own, live_max),
            () => ApiError::limit(
                StatusCode::BAD_REQUEST,
                "Too many old passwords. They are removed 30 days after they stop working",
                &rchat_settings::items::SERVER_INVITES_STORED,
            ),
        });
    };
    let info = password_row(&row, t)?;
    if link {
        let binding = info.id.to_string();
        let sealed = sealer.seal(
            crate::crypt::secrets::LINK_TABLE,
            crate::crypt::secrets::LINK_COLUMN,
            &binding,
            &secret,
        );
        sqlx::query(
            "UPDATE server_passwords SET link_code = $1, link_code_sealed = $2 WHERE id = $3",
        )
        .bind(match sealed {
            Some(_) => "",
            None => secret.as_str(),
        })
        .bind(sealed)
        .bind(info.id)
        .execute(&mut *tx)
        .await?;
    }
    let opened = !right.own_only() && open_closed(&mut tx, access.name()).await?;
    audit::record(
        &mut tx,
        Entry::new(access.name(), &actor, Action::PasswordCreate)
            .target(Target::with_id(
                TargetKind::Password,
                info.id,
                info.label.as_deref(),
            ))
            .details(
                Details::new()
                    .set("kind", kind_word(info.kind))
                    .set("expires_at", info.expires_at)
                    .set("max_uses", info.max_uses)
                    .set("channel_id", info.channel_id)
                    .set("guests_only", info.guests_only),
            ),
    )
    .await?;
    tx.commit().await?;
    if opened {
        state.hub.broadcast(WsEvent::ServerUpdated {
            server: ServerSummaryLite {
                join_mode: JoinMode::Invite,
                ..access.lite().clone()
            },
        });
    }
    Ok(Json(CreatedPassword {
        info,
        link: link.then(|| InviteLinkInfo::of(secret.clone())),
        password: secret,
    }))
}

pub(crate) fn kind_word(kind: PasswordKind) -> &'static str {
    match kind {
        PasswordKind::Password => "password",
        PasswordKind::Link => "link",
        PasswordKind::Standing => "standing",
    }
}

/// The kind of the extra password `id`, its label and who made it, for `member.join` audit
/// entries.
pub(crate) async fn joined_with(
    conn: &mut sqlx::AnyConnection,
    id: i64,
) -> sqlx::Result<Option<(PasswordKind, Option<String>, Option<String>)>> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM server_passwords WHERE id = $1"
    )))
    .bind(id)
    .fetch_optional(&mut *conn)
    .await?;
    row.map(|r| password_row(&r, 0).map(|p| (p.kind, p.label, p.created_by)))
        .transpose()
}

const CUSTOM_LABEL: &str = "Custom code";

fn name_link(name: &str) -> InviteLinkInfo {
    const PATH_NAME: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'.')
        .remove(b'_');
    let encoded = percent_encoding::utf8_percent_encode(name, PATH_NAME);
    InviteLinkInfo {
        code: name.to_owned(),
        custom: false,
        path: format!("/invite/{encoded}/"),
    }
}

fn code_taken() -> ApiError {
    ApiError::conflict(StatusCode::CONFLICT, "That code is taken")
}

async fn standing_link_on(
    conn: &mut sqlx::AnyConnection,
    server: &str,
    mode: JoinMode,
) -> Result<Option<InviteLinkInfo>, ApiError> {
    if mode == JoinMode::Closed {
        return Ok(None);
    }
    let row: Option<(String, Option<String>)> = sqlx::query_as("SELECT code,label FROM server_passwords WHERE server=$1 AND code IS NOT NULL AND revoked_at IS NULL ORDER BY id DESC LIMIT 1")
        .bind(server).fetch_optional(conn).await?;
    Ok(match row {
        Some((code, label)) => Some(InviteLinkInfo {
            custom: label.as_deref() == Some(CUSTOM_LABEL),
            ..InviteLinkInfo::of(code)
        }),
        None if mode == JoinMode::Name => Some(name_link(server)),
        None => None,
    })
}

/// A new invite link for a server, with its two lookup keys.
pub(crate) struct NewLink {
    code: String,
    lookup: String,
    found_by: String,
    custom: bool,
}

impl NewLink {
    pub(crate) async fn make(db: &Db, server: &str) -> Result<NewLink, ApiError> {
        Self::with_code(db, server, new_code(), false).await
    }

    async fn with_code(
        db: &Db,
        server: &str,
        code: String,
        custom: bool,
    ) -> Result<Self, ApiError> {
        Ok(NewLink {
            custom,
            lookup: password_lookup(db, server, &code).await?,
            found_by: code_lookup(db, &code).await?,
            code,
        })
    }

    pub(crate) fn info(&self) -> InviteLinkInfo {
        InviteLinkInfo {
            custom: self.custom,
            ..InviteLinkInfo::of(self.code.clone())
        }
    }

    /// Stores it as the invite link of `server`, within the caps of live and stored passwords.
    /// `None` when they are reached.
    pub(crate) async fn insert(
        &mut self,
        db: &Db,
        conn: &mut sqlx::AnyConnection,
        limits: &crate::limits::Limits,
        server: &str,
        created_by: Option<&str>,
        t: i64,
    ) -> Result<Option<i64>, ApiError> {
        for attempt in 0..2 {
            if let Some(id) = self.try_insert(conn, limits, server, created_by, t).await? {
                return Ok(Some(id));
            }
            let collided = sqlx::query(
                "SELECT 1 FROM server_passwords WHERE code_lookup=$1 OR (server=$2 AND lookup=$3)",
            )
            .bind(&self.found_by)
            .bind(server)
            .bind(&self.lookup)
            .fetch_optional(&mut *conn)
            .await?
            .is_some();
            if !collided {
                return Ok(None);
            }
            if self.custom || attempt == 1 {
                return Err(code_taken());
            }
            *self = Self::make(db, server).await?;
        }
        unreachable!("both insert attempts return")
    }

    async fn try_insert(
        &self,
        conn: &mut sqlx::AnyConnection,
        limits: &crate::limits::Limits,
        server: &str,
        created_by: Option<&str>,
        t: i64,
    ) -> Result<Option<i64>, ApiError> {
        Ok(sqlx::query("INSERT INTO server_passwords(server, hash, lookup, created_by, created_at, code, code_lookup, label) SELECT $1, $2, $3, $4, $5, $6, $7, $10 WHERE (SELECT COUNT(*) FROM server_passwords WHERE server = $1 AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at > $5) AND (max_uses IS NULL OR uses < max_uses)) < $8 AND (SELECT COUNT(*) FROM server_passwords WHERE server = $1) < $9 ON CONFLICT DO NOTHING RETURNING id")
            .bind(server)
            .bind(NO_EXTRA_HASH)
            .bind(&self.lookup)
            .bind(created_by)
            .bind(t)
            .bind(&self.code)
            .bind(&self.found_by)
            .bind(limits.server_invites_live)
            .bind(limits.server_invites_stored)
            .bind(self.custom.then_some(CUSTOM_LABEL))
            .fetch_optional(&mut *conn)
            .await?
            .map(|r| r.try_get(0))
            .transpose()?)
    }
}

/// Revokes the invite link of `server`, ends the guest grants it gave and logs it. Whoever
/// joined with it stays.
async fn end_standing(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    server: &str,
    actor: &Actor,
    t: i64,
) -> Result<(), ApiError> {
    let ids: Vec<i64> = sqlx::query("SELECT id FROM server_passwords WHERE server = $1 AND code IS NOT NULL AND revoked_at IS NULL")
        .bind(server)
        .fetch_all(&mut **tx)
        .await?
        .iter()
        .map(|r| r.try_get(0))
        .collect::<sqlx::Result<_>>()?;
    for id in ids {
        sqlx::query("UPDATE server_passwords SET revoked_at = $1 WHERE id = $2")
            .bind(t)
            .bind(id)
            .execute(&mut **tx)
            .await?;
        sqlx::query("DELETE FROM guest_grants WHERE password_id = $1")
            .bind(id)
            .execute(&mut **tx)
            .await?;
        audit::record(
            tx,
            Entry::new(server, actor, Action::PasswordRevoke)
                .target(Target::with_id(TargetKind::Password, id, None))
                .details(Details::new().set("kind", "standing")),
        )
        .await?;
    }
    Ok(())
}

/// Get the invite link
///
/// Returns the server's invite link, which any member may share: its code and the path of the
/// link (`/i/{code}/`, or `/invite/{name}/` for a name server with no code), or `null` when the server has none. A server people join with an invite
/// gets one when it is made, unless it was made without; its managers replace or remove it with
/// `POST` and `DELETE` on this path. Requires a bearer token and membership. General rate-limit
/// bucket.
#[utoipa::path(
    get,
    path = "/api/v1/servers/{name}/invite",
    tag = "Servers",
    params(("name" = String, Path, description = "Server name, case-insensitive")),
    responses(
        (status = 200, description = "The invite link, or `null`", body = Option<InviteLinkInfo>),
        (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
        (status = 403, description = "`Not a member`", body = ApiErrorBody),
        (status = 404, description = "`Server not found or wrong password`: no such server, or a password-protected one you have no access to (identical responses)", body = ApiErrorBody),
        (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)
    ),
    security(("bearer" = []))
)]
pub(crate) async fn get_standing_invite(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
) -> Result<Json<Option<InviteLinkInfo>>, ApiError> {
    let access = resolve_server(&state.db, &name, Some(&user), &Proof::none()).await?;
    access.require_member()?;
    if super::servers::is_builtin(&state.db, access.name()).await {
        return Ok(Json(None));
    }
    let mut conn = state.db.acquire().await?;
    Ok(Json(
        standing_link_on(&mut conn, access.name(), access.lite().join_mode).await?,
    ))
}

/// Make a new invite link
///
/// Gives the server a new invite link and revokes the one before: whoever joined with the old
/// one stays, and the guest grants it gave end. A closed server opens to invites. A name server may also have a link. Requires the Manage invites permission. Not
/// available on the rchat server. Emits `server_updated` to the server. Strict and general
/// rate-limit buckets. New invite links count with new server passwords as rare requests: at
/// most `RARE_REQUESTS_PER_HOUR` (20) an hour and `RARE_REQUESTS_PER_DAY` (100) a day per
/// account by default.
#[utoipa::path(
    post,
    path = "/api/v1/servers/{name}/invite",
    tag = "Servers",
    params(("name" = String, Path, description = "Server name, case-insensitive")),
    responses(
        (status = 200, description = "The new invite link", body = InviteLinkInfo),
        (status = 400, description = "`Anyone can join this server by its name` with reason `invalid` and field `join_mode`: a server without a password needs no link. Or the server already has 50 live extra passwords or 500 stored ones", body = ApiErrorBody),
        (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
        (status = 403, description = "Missing the Manage invites permission, or the rchat server", body = ApiErrorBody),
        (status = 404, description = "`Server not found or wrong password`: no such server, or a password-protected one you have no access to (identical responses)", body = ApiErrorBody),
        (status = 429, description = "`You've done this too often. Try again later.` (JSON, with `Retry-After`): past the rare requests of this kind. Too many requests in the strict or the general bucket, or `Too many attempts. Try again later` (JSON) while the server is busy checking passwords", body = ApiErrorBody)
    ),
    security(("bearer" = []))
)]
pub(crate) async fn make_standing_invite(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
) -> Result<Json<InviteLinkInfo>, ApiError> {
    let access = manage(&state, &user, &name).await?;
    rare::check(&state, Rare::ServerPassword, Some(&user))?;
    let db = &state.db;
    let mut link = NewLink::make(db, access.name()).await?;
    rare::take(&state, Rare::ServerPassword, Some(&user))?;
    let actor = access
        .grant::<grants::ManageInvites>(db)
        .await?
        .actor()
        .clone();
    let created_by = actor.named().map(str::to_string);
    let t = state.clock.unix();
    let mut tx = db.begin().await?;
    lock_server(&mut tx, access.name()).await?;
    end_standing(&mut tx, access.name(), &actor, t).await?;
    let Some(id) = link
        .insert(
            db,
            &mut tx,
            &state.limits,
            access.name(),
            created_by.as_deref(),
            t,
        )
        .await?
    else {
        drop(tx);
        return Err(full(false, state.limits.server_invites_live));
    };
    let opened = open_closed(&mut tx, access.name()).await?;
    audit::record(
        &mut tx,
        Entry::new(access.name(), &actor, Action::PasswordCreate)
            .target(Target::with_id(TargetKind::Password, id, None))
            .details(Details::new().set("kind", "standing")),
    )
    .await?;
    tx.commit().await?;
    state.hub.broadcast(WsEvent::ServerUpdated {
        server: ServerSummaryLite {
            join_mode: match opened {
                true => JoinMode::Invite,
                false => access.lite().join_mode,
            },
            ..access.lite().clone()
        },
    });
    Ok(Json(link.info()))
}

/// Remove the invite link
///
/// Revokes the server's invite link: whoever joined with it stays, and the guest grants it gave
/// end. Removing it when there is none does nothing. Requires the Manage invites permission. Not
/// available on the rchat server. Emits `server_updated` to the server. General rate-limit
/// bucket.
#[utoipa::path(
    delete,
    path = "/api/v1/servers/{name}/invite",
    tag = "Servers",
    params(("name" = String, Path, description = "Server name, case-insensitive")),
    responses(
        (status = 200, description = "Removed", body = OkResp),
        (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
        (status = 403, description = "Missing the Manage invites permission, or the rchat server", body = ApiErrorBody),
        (status = 404, description = "`Server not found or wrong password`: no such server, or a password-protected one you have no access to (identical responses)", body = ApiErrorBody),
        (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)
    ),
    security(("bearer" = []))
)]
pub(crate) async fn delete_standing_invite(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
) -> Result<Json<OkResp>, ApiError> {
    let access = manage(&state, &user, &name).await?;
    let actor = access
        .grant::<grants::ManageInvites>(&state.db)
        .await?
        .actor()
        .clone();
    let mut tx = state.db.begin().await?;
    lock_server(&mut tx, access.name()).await?;
    end_standing(&mut tx, access.name(), &actor, state.clock.unix()).await?;
    tx.commit().await?;
    state.hub.broadcast(WsEvent::ServerUpdated {
        server: access.lite().clone(),
    });
    Ok(ok())
}

/// Opens a closed server to invites, as making a way in does. Whether it was closed.
async fn open_closed(conn: &mut sqlx::AnyConnection, server: &str) -> sqlx::Result<bool> {
    Ok(sqlx::query(
        "UPDATE servers SET join_mode = 'invite' WHERE name = $1 AND join_mode = 'closed' AND password_hash = $2",
    )
    .bind(server)
    .bind(NO_PERMANENT_HASH)
    .execute(&mut *conn)
    .await?
    .rows_affected()
        > 0)
}

/// Revoke a server password
///
/// Stops an extra password from letting anyone new join. Members who joined with it stay;
/// guest grants issued through it end now. The password stays listed as `revoked` until it is
/// purged 30 days later. Revoking a revoked password does nothing. Your own invite links take
/// Create invites; anyone else's take Manage invites and, once the role order is confirmed, a rank
/// above whoever made it. Not available on the rchat server. Emits `server_updated` to the server, so
/// guests whose grant ended lose the server. General rate-limit bucket.
#[utoipa::path(
    delete,
    path = "/api/v1/servers/{name}/passwords/{id}",
    tag = "Servers",
    params(
        ("name" = String, Path, description = "Server name, case-insensitive"),
        ("id" = i64, Path, description = "Password id")
    ),
    responses(
        (status = 200, description = "Revoked", body = OkResp),
        (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
        (status = 403, description = "Missing the permission, `You can't revoke this invite` (reason `rank`) for an invite of someone who ranks at or above you, or the rchat server", body = ApiErrorBody),
        (status = 404, description = "`Server not found or wrong password`: no such server, or a password-protected one you have no access to (identical responses); or `Password not found`", body = ApiErrorBody),
        (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)
    ),
    security(("bearer" = []))
)]
pub(crate) async fn revoke_password(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((name, id)): Path<(String, i64)>,
) -> Result<Json<OkResp>, ApiError> {
    guard_rchat(&state.db, &name.to_lowercase()).await?;
    let access = resolve_server(&state.db, &name, Some(&user), &Proof::none()).await?;
    let made_by =
        sqlx::query("SELECT created_by FROM server_passwords WHERE id = $1 AND server = $2")
            .bind(id)
            .bind(access.name())
            .fetch_optional(&state.db)
            .await?
            .map(|r| r.try_get::<Option<String>, _>(0))
            .transpose()?;
    let right = access
        .revoke_right(&state.db, made_by.flatten().as_deref())
        .await?;
    let actor = right.actor().clone();
    let mut tx = state.db.begin().await?;
    lock_server(&mut tx, access.name()).await?;
    let found = sqlx::query("SELECT label FROM server_passwords WHERE id = $1 AND server = $2")
        .bind(id)
        .bind(access.name())
        .fetch_optional(&mut *tx)
        .await?;
    let Some(found) = found else {
        return Err(crate::api::access::missing("Password not found"));
    };
    let label: Option<String> = found.try_get(0)?;
    let revoked = sqlx::query(
        "UPDATE server_passwords SET revoked_at = $1 WHERE id = $2 AND revoked_at IS NULL",
    )
    .bind(state.clock.unix())
    .bind(id)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if revoked > 0 {
        audit::record(
            &mut tx,
            Entry::new(access.name(), &actor, Action::PasswordRevoke).target(Target::with_id(
                TargetKind::Password,
                id,
                label.as_deref(),
            )),
        )
        .await?;
    }
    sqlx::query("DELETE FROM guest_grants WHERE password_id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    state.hub.broadcast(WsEvent::ServerUpdated {
        server: access.lite().clone(),
    });
    Ok(ok())
}

/// Whose links to revoke.
#[derive(Deserialize, ToSchema)]
pub struct RevokeLinks {
    /// The username whose live invite links go.
    pub created_by: String,
}

/// How many links were revoked.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct RevokedLinks {
    /// How many live links were revoked.
    pub revoked: u64,
}

/// Revoke someone's invite links
///
/// Revokes every live invite link `created_by` made in the server and ends the guest grants
/// they gave, in one step. Your own, or with the Manage invites permission another member's
/// whom you outrank. Logged as `access.password_revoke_all` with the count. Emits
/// `server_updated`. Not available on the rchat server. General rate-limit bucket.
#[utoipa::path(
    post,
    path = "/api/v1/servers/{name}/passwords/revoke",
    tag = "Servers",
    params(("name" = String, Path, description = "Server name, case-insensitive")),
    request_body = RevokeLinks,
    responses(
        (status = 200, description = "How many links were revoked", body = RevokedLinks),
        (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
        (status = 403, description = "Missing Manage invites, a member you don't outrank, or the rchat server", body = ApiErrorBody),
        (status = 404, description = "`Server not found or wrong password`: no such server, or a password-protected one you have no access to (identical responses)", body = ApiErrorBody),
        (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)
    ),
    security(("bearer" = []))
)]
pub(crate) async fn revoke_links_of(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
    Json(RevokeLinks { created_by }): Json<RevokeLinks>,
) -> Result<Json<RevokedLinks>, ApiError> {
    guard_rchat(&state.db, &name.to_lowercase()).await?;
    let access = resolve_server(&state.db, &name, Some(&user), &Proof::none()).await?;
    let maker = created_by.trim().to_lowercase();
    let right = access.revoke_right(&state.db, Some(&maker)).await?;
    let actor = right.actor().clone();
    let mut tx = state.db.begin().await?;
    lock_server(&mut tx, access.name()).await?;
    let revoked =
        crate::api::servers::end_links_of(&mut tx, access.name(), &maker, state.clock.unix())
            .await?;
    if revoked > 0 {
        audit::record(
            &mut tx,
            Entry::new(access.name(), &actor, Action::PasswordRevokeAll).details(
                Details::new()
                    .set("created_by", maker.as_str())
                    .set("count", revoked as i64),
            ),
        )
        .await?;
    }
    tx.commit().await?;
    state.hub.broadcast(WsEvent::ServerUpdated {
        server: access.lite().clone(),
    });
    Ok(Json(RevokedLinks { revoked }))
}

/// The usernames whose invite links let in `names`, for who manages invites. It outlives the
/// link row.
pub(crate) async fn invited_by(
    db: &Db,
    server: &str,
    names: &[String],
) -> Result<HashMap<String, String>, ApiError> {
    if names.is_empty() {
        return Ok(HashMap::new());
    }
    let sql = format!(
        "SELECT username, invited_by FROM members WHERE server = $1 AND invited_by IS NOT NULL AND username IN ({})",
        placeholders(2, names.len())
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(server);
    for name in names {
        query = query.bind(name);
    }
    let mut out = HashMap::new();
    for r in &query.fetch_all(db).await? {
        out.insert(r.try_get(0)?, r.try_get(1)?);
    }
    Ok(out)
}

/// Stop the passwords that do not carry into the new join mode. A name server can keep a
/// custom server link, while closing ends every link.
pub(crate) async fn revoke_for_mode(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    server: &str,
    keep_custom: bool,
) -> Result<(), ApiError> {
    sqlx::query("UPDATE server_passwords SET revoked_at=$1 WHERE server=$2 AND revoked_at IS NULL AND ($3=0 OR code IS NULL OR COALESCE(label,'') <> $4)")
        .bind(now()).bind(server).bind(i64::from(keep_custom)).bind(CUSTOM_LABEL).execute(&mut **tx).await?;
    clear_revoked_grants(tx, server).await
}

async fn clear_revoked_grants(
    conn: &mut sqlx::AnyConnection,
    server: &str,
) -> Result<(), ApiError> {
    sqlx::query("DELETE FROM guest_grants WHERE server=$1 AND password_id IN (SELECT id FROM server_passwords WHERE server=$1 AND revoked_at IS NOT NULL)")
        .bind(server).execute(conn).await?;
    Ok(())
}

/// Compute Argon2 keys before taking the server write lock. Rows created concurrently are
/// picked up under the lock; revocation between reading a row and renaming never restores it.
pub(crate) struct RenameLinks {
    known: HashMap<i64, String>,
    salt: [u8; 16],
}

const STORED_CODES: &str = "SELECT id, code, link_code, link_code_sealed FROM server_passwords WHERE server=$1 AND revoked_at IS NULL AND (code IS NOT NULL OR link_code <> '' OR link_code_sealed IS NOT NULL)";

async fn renamed_lookup(
    db: &Db,
    conn: &mut sqlx::AnyConnection,
    salt: [u8; 16],
    row: &sqlx::any::AnyRow,
) -> Result<String, ApiError> {
    let code: Option<String> = row.try_get(1)?;
    let id: i64 = row.try_get(0)?;
    let member_code;
    let source = match code.as_deref() {
        Some(value) => value,
        None => {
            member_code = crate::crypt::secrets::open_or_on(
                &crate::db::ring(db),
                conn,
                crate::crypt::secrets::LINK_TABLE,
                crate::crypt::secrets::LINK_COLUMN,
                &id.to_string(),
                row.try_get(3)?,
                row.try_get(2)?,
            )
            .await
            .map_err(ApiError::internal)?;
            &member_code
        }
    };
    crate::api::auth::derive_key(source, salt).await
}

impl RenameLinks {
    pub(crate) async fn prepare(db: &Db, old: &str, new_name: &str) -> Result<Self, ApiError> {
        let salt = super::access::password_salt(db, new_name).await?;
        let mut known = HashMap::new();
        let mut conn = db.acquire().await?;
        for row in sqlx::query(STORED_CODES)
            .bind(old)
            .fetch_all(&mut *conn)
            .await?
        {
            known.insert(
                row.try_get(0)?,
                renamed_lookup(db, &mut conn, salt, &row).await?,
            );
        }
        Ok(Self { known, salt })
    }

    pub(crate) async fn apply(
        mut self,
        db: &Db,
        conn: &mut sqlx::AnyConnection,
        name: &str,
    ) -> Result<(), ApiError> {
        sqlx::query("UPDATE server_passwords SET revoked_at=$1 WHERE server=$2 AND revoked_at IS NULL AND code IS NULL AND link_code='' AND link_code_sealed IS NULL")
            .bind(now()).bind(name).execute(&mut *conn).await?;
        for row in sqlx::query(STORED_CODES)
            .bind(name)
            .fetch_all(&mut *conn)
            .await?
        {
            let id: i64 = row.try_get(0)?;
            let lookup = match self.known.remove(&id) {
                Some(value) => value,
                None => renamed_lookup(db, conn, self.salt, &row).await?,
            };
            sqlx::query("UPDATE server_passwords SET lookup='retired:' || CAST(id AS TEXT) WHERE server=$1 AND lookup=$2 AND id<>$3 AND revoked_at IS NOT NULL")
                .bind(name).bind(&lookup).bind(id).execute(&mut *conn).await?;
            sqlx::query("UPDATE server_passwords SET lookup=$1 WHERE server=$2 AND id=$3")
                .bind(&lookup)
                .bind(name)
                .bind(id)
                .execute(&mut *conn)
                .await?;
        }
        clear_revoked_grants(conn, name).await
    }
}

/// The extra password each of `names` joined `server` with, when it is still listed.
pub(crate) async fn joined_via(
    db: &Db,
    server: &str,
    names: &[String],
) -> Result<HashMap<String, JoinedVia>, ApiError> {
    if names.is_empty() {
        return Ok(HashMap::new());
    }
    let sql = format!(
        "SELECT m.username, p.id, p.label FROM members m JOIN server_passwords p ON p.id = m.joined_via AND p.server = m.server WHERE m.server = $1 AND m.username IN ({})",
        placeholders(2, names.len())
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(server);
    for name in names {
        query = query.bind(name);
    }
    let mut out = HashMap::new();
    for r in &query.fetch_all(db).await? {
        out.insert(
            r.try_get(0)?,
            JoinedVia {
                id: r.try_get(1)?,
                label: r.try_get(2)?,
            },
        );
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_follow_revocation_uses_and_expiry() {
        let t = 1000;
        assert_eq!(status(t, None, None, 5, false), PasswordStatus::Live);
        assert_eq!(
            status(t, Some(1001), Some(3), 2, false),
            PasswordStatus::Live
        );
        assert_eq!(
            status(t, Some(1000), None, 0, false),
            PasswordStatus::Expired
        );
        assert_eq!(status(t, None, Some(1), 1, false), PasswordStatus::UsedUp);
        assert_eq!(
            status(t, Some(1), Some(1), 1, false),
            PasswordStatus::UsedUp
        );
        assert_eq!(
            status(t, Some(1), Some(1), 1, true),
            PasswordStatus::Revoked
        );
        assert_eq!(status(t, None, None, 0, true), PasswordStatus::Revoked);
    }

    #[test]
    fn expiry_is_bounded_and_single_sourced() {
        let t = 10_000;
        assert_eq!(expiry(t, None, None).ok(), Some(None));
        assert_eq!(expiry(t, Some(1800), None).ok(), Some(Some(t + 1800)));
        assert_eq!(
            expiry(t, None, Some(t + EXPIRY_MAX)).ok(),
            Some(Some(t + EXPIRY_MAX))
        );
        assert!(expiry(t, None, Some(t + EXPIRY_MAX + 1)).is_err());
        assert!(expiry(t, Some(59), None).is_err());
        assert!(expiry(t, None, Some(t - 5)).is_err());
        assert!(expiry(t, Some(i64::MAX), None).is_err());
        assert!(expiry(t, Some(i64::MIN), None).is_err());
        assert!(expiry(t, None, Some(i64::MIN)).is_err());
        assert!(expiry(t, None, Some(i64::MAX)).is_err());
        assert!(expiry(-t, None, Some(i64::MAX)).is_err());
        assert!(expiry(t, Some(60), Some(t + 60)).is_err());
    }

    #[test]
    fn generated_passwords_are_four_distinct_words() {
        for _ in 0..50 {
            let secret = generate();
            let words: Vec<&str> = secret.split('-').collect();
            assert_eq!(words.len(), WORDS);
            assert!(
                words
                    .iter()
                    .all(|w| !w.is_empty() && w.chars().all(|c| c.is_ascii_lowercase()))
            );
            let mut unique = words.clone();
            unique.sort();
            unique.dedup();
            assert_eq!(unique.len(), WORDS);
        }
        assert!(WORD_LIST.len() > 10_000);
    }
}
