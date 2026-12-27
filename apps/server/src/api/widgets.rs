use super::access::switches::{On, Switches};
use crate::api::SettingsExt as _;
use crate::api::guest_switch::GuestSwitch as _;
use axum::Json;
use axum::extract::{FromRequestParts, Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header, request::Parts};
use hmac::{Hmac, KeyInit, Mac};
use rchat_settings::features::{
    Calls, P2pFeature, ScreenShare, Video, WidgetBridge, WidgetChat, WidgetReadLinks, Widgets,
};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use sqlx::Row;
use sqlx::any::AnyRow;
use utoipa::{IntoParams, ToSchema};

use super::access::perms::held;
use super::access::{
    Proof, Reading, ResolvedChannel, Via, grants::ServerManager, not_found, resolve_channel,
    resolve_reading,
};
use super::rooms::RoomMessage;
use super::{
    ApiError, Authed, LIST_PAGE, MaybeAuthed, Message, Paged, Settings, audit, guest_chat,
    messages, require_guest_ok, servers, unauthorized,
};
use crate::db::{ChannelKind, Db, User};
use crate::identity::random_id;
use crate::state::AppState;
use crate::ws::WsEvent;
use rchat_perms::masks;

pub(crate) mod forum;
pub(crate) mod frames;

use frames::{FrameRoom, RoomFrame};

/// A request without account credentials can use guest access. A presented account
/// credential must still identify a live session.
pub(crate) struct WidgetViewer(pub Option<User>);

impl FromRequestParts<AppState> for WidgetViewer {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let MaybeAuthed(user) = MaybeAuthed::from_request_parts(parts, state).await?;
        if user.is_none() && parts.headers.contains_key(header::AUTHORIZATION) {
            return Err(unauthorized());
        }
        Ok(Self(user))
    }
}

/// Which audience may use the channel and whether it supports participation.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    PublicRead,
    PublicChat,
    Members,
    ReadLink,
    Voice,
}

impl Mode {
    fn accepts(self, kind: ChannelKind) -> bool {
        match self {
            Self::Members => true,
            Self::Voice => kind == ChannelKind::Voice,
            Self::PublicChat | Self::PublicRead | Self::ReadLink => {
                kind == ChannelKind::Text || kind == ChannelKind::Forum
            }
        }
    }

    fn word(self) -> &'static str {
        match self {
            Self::PublicRead => "public_read",
            Self::PublicChat => "public_chat",
            Self::Members => "members",
            Self::ReadLink => "read_link",
            Self::Voice => "voice",
        }
    }
}

/// Manager choices for one embedded channel.
#[derive(Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct WidgetConfig {
    /// Channel in the managed server.
    pub channel_id: i64,
    /// Audience and interaction mode.
    pub mode: Mode,
    /// Whether this widget accepts sessions.
    pub enabled: bool,
    /// Allow text entry when the viewer may post.
    pub composer: bool,
    /// Allowed HTTP or HTTPS parent origins. An empty list permits public framing.
    pub origins: Vec<String>,
}

impl WidgetConfig {
    fn needs_public_channel(&self) -> bool {
        self.origins.is_empty() || matches!(self.mode, Mode::PublicChat | Mode::PublicRead)
    }

    fn validate(&self, kind: ChannelKind, public: bool) -> Result<(), ApiError> {
        if !self.mode.accepts(kind) {
            return Err(ApiError::invalid(
                "Choose a channel of the right kind",
                "channel_id",
            ));
        }
        if matches!(self.mode, Mode::PublicRead | Mode::PublicChat) && !public {
            return Err(ApiError::invalid(
                "Choose a public text channel or forum",
                "channel_id",
            ));
        }
        if self.origins.is_empty()
            && (!public || matches!(self.mode, Mode::ReadLink | Mode::Members))
        {
            return Err(ApiError::invalid(
                "Set at least one allowed origin for this widget",
                "origins",
            ));
        }
        Ok(())
    }
}

/// A managed widget and its current configuration.
#[derive(Serialize, ToSchema)]
pub struct Widget {
    /// Public widget id.
    pub id: String,
    /// Server name.
    pub server: String,
    #[serde(flatten)]
    /// Configuration chosen by the manager.
    pub config: WidgetConfig,
    /// A read link's revocable key, visible only to managers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read_key: Option<String>,
    #[serde(skip)]
    revision: String,
}

const COLUMNS: &str = "id,server,channel_id,mode,enabled,composer,origins,revision";

fn from_row(row: AnyRow) -> Result<Widget, ApiError> {
    let mode: String = row.try_get(3)?;
    Ok(Widget {
        id: row.try_get(0)?,
        server: row.try_get(1)?,
        config: WidgetConfig {
            channel_id: row.try_get(2)?,
            mode: serde_json::from_value(mode.into()).map_err(|_| not_found())?,
            enabled: row.try_get::<i64, _>(4)? != 0,
            composer: row.try_get::<i64, _>(5)? != 0,
            origins: stored_origins(&row.try_get::<String, _>(6)?, HOSTED_ORIGINS)?,
        },
        read_key: None,
        revision: row.try_get(7)?,
    })
}

fn signature(revision: &str, what: &str) -> Hmac<Sha256> {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(revision.as_bytes()).expect("HMAC accepts any key");
    mac.update(what.as_bytes());
    mac
}
fn read_key(revision: &str) -> String {
    hex::encode(signature(revision, "read link").finalize().into_bytes())
}

fn verifies(revision: &str, message: &str, tag: &str) -> bool {
    let mut bytes = [0; 32];
    hex::decode_to_slice(tag, &mut bytes).is_ok()
        && signature(revision, message).verify_slice(&bytes).is_ok()
}

impl Widget {
    fn for_manager(mut self) -> Self {
        if self.config.mode == Mode::ReadLink {
            self.read_key = Some(read_key(&self.revision));
        }
        self
    }
}

/// Where a widget's channel is: a server of this instance, or a P2P server published here.
pub(crate) enum WidgetPlace {
    Server(Widget),
    Room(RoomFrame),
}

/// What every widget has, wherever its channel is.
struct Core<'a> {
    id: &'a str,
    mode: Mode,
    enabled: bool,
    origins: &'a [String],
    revision: &'a str,
}

impl WidgetPlace {
    fn core(&self) -> Core<'_> {
        match self {
            Self::Server(w) => Core {
                id: &w.id,
                mode: w.config.mode,
                enabled: w.config.enabled,
                origins: &w.config.origins,
                revision: &w.revision,
            },
            Self::Room(f) => Core {
                id: &f.id,
                mode: f.mode,
                enabled: f.enabled,
                origins: &f.origins,
                revision: &f.revision,
            },
        }
    }
}

impl Core<'_> {
    fn message(&self, parent: &str, until: i64) -> String {
        format!("widget {} {until} {parent}", self.id)
    }

    fn issue(&self, parent: &str, at: i64) -> String {
        let until = at.saturating_add(86400);
        let tag = signature(self.revision, &self.message(parent, until))
            .finalize()
            .into_bytes();
        format!("{until}.{}", hex::encode(tag))
    }

    fn valid_ticket(&self, ticket: &str, parent: &str, at: i64) -> bool {
        if ticket.len() > 85 || parent.len() > ORIGIN_BYTES {
            return false;
        }
        let Some((expiry, tag)) = ticket.split_once('.') else {
            return false;
        };
        let Ok(until) = expiry.parse::<i64>() else {
            return false;
        };
        until > at
            && until.to_string() == expiry
            && verifies(self.revision, &self.message(parent, until), tag)
    }
}

/// The widget `id`: ids of frames of published P2P servers start with `r`.
async fn fetch(db: &Db, id: &str) -> Result<WidgetPlace, ApiError> {
    if id.starts_with('r') {
        return Ok(WidgetPlace::Room(frames::fetch(db, id).await?));
    }
    let sql = format!("SELECT {COLUMNS} FROM widgets WHERE id=$1");
    Ok(WidgetPlace::Server(from_row(
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .fetch_optional(db)
            .await?
            .ok_or_else(not_found)?,
    )?))
}

impl Mode {
    fn available<'a>(&self, switches: &'a Switches) -> Option<On<'a, Widgets>> {
        if *self == Mode::ReadLink {
            switches.part::<WidgetReadLinks>()?;
        }
        switches.part::<Widgets>()
    }
}

async fn enabled(db: &Db, id: &str) -> Result<WidgetPlace, ApiError> {
    let widget = fetch(db, id).await?;
    let switches = Switches::site(&Settings::cached(db).await);
    let on = widget
        .core()
        .mode
        .available(&switches)
        .ok_or_else(not_found)?;
    if matches!(widget, WidgetPlace::Room(_))
        && (switches.part::<P2pFeature>().is_none() || switches.part::<WidgetBridge>().is_none())
    {
        return Err(not_found());
    }
    let core = widget.core();
    if core.revision.is_empty()
        || (core.origins.is_empty() && matches!(core.mode, Mode::Members | Mode::ReadLink))
    {
        return Err(not_found());
    }
    widget.enabled(&on)
}

impl WidgetPlace {
    fn enabled(self, _on: &On<'_, Widgets>) -> Result<WidgetPlace, ApiError> {
        if self.core().enabled {
            Ok(self)
        } else {
            Err(not_found())
        }
    }
}

/// Return the configured frame ancestors for the widget document.
///
/// The widget document uses this value for its frame-ancestors policy. Disabled and unknown widgets return 404.
#[utoipa::path(get, path = "/api/v1/widgets/{id}/framing", tag = "Widgets", params(("id" = String, Path, description = "Widget id")), responses((status = 200, description = "Allowed frame ancestors", body = String), (status = 404, description = "Widget unavailable")))]
pub(crate) async fn framing(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<String>, ApiError> {
    let w = enabled(&state.db, &id).await?;
    let origins = w.core().origins;
    if origins.is_empty() {
        match &w {
            WidgetPlace::Server(w) => {
                let channel = resolve_channel(&state.db, w.config.channel_id, None, &Proof::none())
                    .await
                    .map_err(|e| if e.failed() { e } else { not_found() })?;
                if channel.restricted(&state.db).await? {
                    return Err(not_found());
                }
            }
            WidgetPlace::Room(f) => {
                if !frames::frames_anywhere(&state.db, f).await? {
                    return Err(not_found());
                }
            }
        }
    }
    Ok(Json(if origins.is_empty() {
        "*".into()
    } else {
        format!("'self' {}", origins.join(" "))
    }))
}

const ORIGIN_BYTES: usize = 512;
const HOSTED_ORIGINS: usize = 32;

fn origin(s: &str) -> Result<String, ApiError> {
    let err = || {
        ApiError::invalid(
            "Enter a full HTTP or HTTPS origin without a path",
            "origins",
        )
    };
    if s.len() > ORIGIN_BYTES || s.chars().any(char::is_control) {
        return Err(err());
    }
    let u = crate::instance::origin_url(s, "Origin", &["http", "https"]).map_err(|_| err())?;
    let text = u.origin().ascii_serialization();
    // Each entry also becomes one literal frame-ancestors source.
    if u.path() != "/"
        || text.len() > ORIGIN_BYTES
        || !text.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b':' | b'/' | b'-' | b'.' | b'[' | b']' | b'_')
        })
    {
        return Err(err());
    }
    Ok(text)
}

fn allowed_origins(values: &[String], limit: usize) -> Result<Vec<String>, ApiError> {
    if values.len() > limit {
        return Err(ApiError::invalid(
            format!("Choose up to {limit} origins"),
            "origins",
        ));
    }
    let mut origins = values
        .iter()
        .map(|s| origin(s))
        .collect::<Result<Vec<_>, _>>()?;
    origins.sort_unstable();
    origins.dedup();
    Ok(origins)
}

fn stored_origins(raw: &str, limit: usize) -> Result<Vec<String>, ApiError> {
    if raw.len() > (ORIGIN_BYTES + 3) * limit + 2 {
        return Err(not_found());
    }
    let parsed = serde_json::from_str::<Vec<String>>(raw).map_err(|_| not_found())?;
    allowed_origins(&parsed, limit).map_err(|_| not_found())
}

#[derive(Deserialize, IntoParams)]
pub struct WidgetListQuery {
    /// Page size, clamped to 1-50. Defaults to 50.
    limit: Option<i64>,
    /// Cursor from the previous page's X-Next-Cursor header.
    cursor: Option<String>,
}

/// List a page of the server's widget configurations, ordered by id.
///
/// Requires permission to manage the server. A read link includes its current read key.
#[utoipa::path(get, path = "/api/v1/servers/{name}/widgets", operation_id = "widget_list", tag = "Widgets", params(("name" = String, Path, description = "Server name"), WidgetListQuery), responses((status = 200, description = "Configured widgets", body = Vec<Widget>, headers(("X-Next-Cursor" = String, description = "Cursor for the next page, absent on the last page"))), (status = 400, description = "Invalid cursor or page size"), (status = 404, description = "Server unavailable")), security(("bearer" = [])))]
pub(crate) async fn list(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
    Query(query): Query<WidgetListQuery>,
) -> Result<Paged<Widget>, ApiError> {
    if !Settings::cached(&state.db).await.widgets {
        return Err(not_found());
    }
    let manager = ServerManager::open(&state.db, &name, &user).await?;
    let WidgetListQuery { limit, cursor } = query;
    let after = cursor.unwrap_or_default();
    if !after.is_empty() && (after.len() != 32 || !after.bytes().all(|b| b.is_ascii_hexdigit())) {
        return Err(ApiError::invalid("Invalid cursor", "cursor"));
    }
    let limit = limit.unwrap_or(LIST_PAGE).clamp(1, LIST_PAGE);
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM widgets WHERE server=$1 AND id>$2 ORDER BY id LIMIT $3"
    )))
    .bind(manager.access().name())
    .bind(after)
    .bind(limit + 1)
    .fetch_all(&state.db)
    .await?;
    let more = rows.len() > limit as usize;
    let widgets = rows
        .into_iter()
        .take(limit as usize)
        .map(|r| from_row(r).map(Widget::for_manager))
        .collect::<Result<Vec<_>, _>>()?;
    let next = match (more, widgets.last()) {
        (true, Some(w)) => Some(w.id.clone()),
        _ => None,
    };
    Ok(Paged(widgets, next))
}

/// Create a chat, read-only forum or voice widget in one channel.
///
/// Requires permission to manage the server. Private and members-only widgets require an explicit list of parent origins.
#[utoipa::path(post, path = "/api/v1/servers/{name}/widgets", operation_id = "widget_create", tag = "Widgets", params(("name" = String, Path, description = "Server name")), request_body = WidgetConfig, responses((status = 200, description = "Saved widget configuration", body = Widget)), security(("bearer" = [])))]
pub(crate) async fn create(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
    Json(config): Json<WidgetConfig>,
) -> Result<Json<Widget>, ApiError> {
    save(&state, &user, &name, None, config).await
}

/// Change the channel, access or appearance of a widget. Replaces its live sessions and read key.
///
/// Requires permission to manage the server. Saving replaces the widget revision, invalidating existing sessions and read keys.
#[utoipa::path(put, path = "/api/v1/servers/{name}/widgets/{id}", tag = "Widgets", params(("name" = String, Path, description = "Server name"), ("id" = String, Path, description = "Widget id")), request_body = WidgetConfig, responses((status = 200, description = "Saved widget configuration", body = Widget)), security(("bearer" = [])))]
pub(crate) async fn update(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((name, id)): Path<(String, String)>,
    Json(config): Json<WidgetConfig>,
) -> Result<Json<Widget>, ApiError> {
    save(&state, &user, &name, Some(id), config).await
}

async fn save(
    state: &AppState,
    user: &User,
    name: &str,
    id: Option<String>,
    mut config: WidgetConfig,
) -> Result<Json<Widget>, ApiError> {
    let db = &state.db;
    let manager = ServerManager::open(db, name, user).await?;
    let settings = super::access_profiles::content::Manage::Widget
        .require(db, &user.username)
        .await?;
    let switches = Switches::site(&settings);
    if config.enabled && config.mode.available(&switches).is_none() {
        return Err(ApiError::off_site(
            StatusCode::BAD_REQUEST,
            "Widgets of this kind are turned off on this site",
            &rchat_settings::items::WIDGETS,
        ));
    }
    let server = manager.access().name().to_owned();
    let channel = resolve_channel(db, config.channel_id, Some(user), &Proof::none()).await?;
    if channel.kind() == ChannelKind::Forum {
        config.composer = false;
    }
    config.origins = allowed_origins(&config.origins, HOSTED_ORIGINS)?;
    let reading = Reading::now(db).await;
    let mut edit = manager.grant().editing(db).await?;
    edit.channel(&channel).await?;
    let at = audit::channel_ref(edit.conn(), config.channel_id)
        .await?
        .ok_or_else(not_found)?;
    let public = !at.private && edit.readable_by_name(reading).await?;
    config.validate(channel.kind(), public)?;
    let origins = serde_json::to_string(&config.origins).expect("string list");
    let revision = random_id();
    let fresh = id.is_none();
    let id = id.unwrap_or_else(random_id);
    let sql = if fresh {
        "INSERT INTO widgets(id,server,channel_id,mode,enabled,composer,origins,revision) VALUES($1,$2,$3,$4,$5,$6,$7,$8)"
    } else {
        "UPDATE widgets SET channel_id=$3,mode=$4,enabled=$5,composer=$6,origins=$7,revision=$8 WHERE id=$1 AND server=$2"
    };
    if sqlx::query(sql)
        .bind(&id)
        .bind(&server)
        .bind(config.channel_id)
        .bind(config.mode.word())
        .bind(i64::from(config.enabled))
        .bind(i64::from(config.composer))
        .bind(origins)
        .bind(&revision)
        .execute(edit.conn())
        .await?
        .rows_affected()
        != 1
    {
        return Err(not_found());
    }
    let details = audit::Details::new()
        .channel(&at)
        .set("widget", id.as_str())
        .set("mode", config.mode.word())
        .set("enabled", config.enabled);
    edit.record(audit::Action::ServerUpdate, details).await?;
    edit.commit().await?;
    let lite = manager.access().lite().clone();
    state.hub.broadcast(WsEvent::ServerUpdated { server: lite });
    Ok(Json(
        Widget {
            id,
            server,
            config,
            revision,
            read_key: None,
        }
        .for_manager(),
    ))
}

/// Information supplied by the widget document when opening a session.
#[derive(Deserialize, ToSchema)]
#[schema(as = WidgetOpen)]
pub struct Open {
    /// Origin of the immediate parent document.
    parent: String,
    /// Revocable read-link key from the URL fragment, when required.
    read_key: Option<String>,
}
/// An origin-bound session for this widget.
#[derive(Serialize, ToSchema)]
pub struct Session {
    /// Access mode used to offer the appropriate sign-in or password form.
    mode: Mode,
    /// Short-lived credential scoped to this widget configuration and parent origin.
    ticket: String,
}

/// Open an embed session for its configured parent origin and mode.
///
/// The widget supplies the parent document's origin and, for a read link, its key. The returned ticket belongs to that origin and widget revision.
#[utoipa::path(post, path = "/api/v1/widgets/{id}/session", tag = "Widgets", params(("id" = String, Path, description = "Widget id")), request_body = Open, responses((status = 200, description = "Widget session", body = Session), (status = 404, description = "Widget unavailable")))]
pub(crate) async fn open(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<Open>,
) -> Result<Json<Session>, ApiError> {
    if headers
        .get("sec-fetch-site")
        .is_some_and(|v| v != "same-origin")
    {
        return Err(not_found());
    }
    let w = enabled(&state.db, &id).await?;
    let core = w.core();
    let parent = origin(&req.parent).map_err(|_| not_found())?;
    let own = state.instance.origin(None, &headers);
    if !core.origins.is_empty() && parent != own && !core.origins.contains(&parent) {
        return Err(not_found());
    }
    if core.mode == Mode::ReadLink
        && !req
            .read_key
            .as_deref()
            .is_some_and(|tag| verifies(core.revision, "read link", tag))
    {
        return Err(not_found());
    }
    Ok(Json(Session {
        mode: core.mode,
        ticket: core.issue(&parent, state.clock.unix()),
    }))
}

fn header<'a>(headers: &'a HeaderMap, key: &str) -> Result<&'a str, ApiError> {
    headers
        .get(key)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(not_found)
}

/// The enabled widget `id` for a session opened under `parent`.
pub(crate) async fn scoped(
    state: &AppState,
    id: &str,
    ticket: &str,
    parent: &str,
) -> Result<WidgetPlace, ApiError> {
    let w = enabled(&state.db, id).await?;
    if !w.core().valid_ticket(ticket, parent, state.clock.unix()) {
        return Err(not_found());
    }
    Ok(w)
}

pub(crate) struct Room {
    pub widget: Widget,
    pub channel: ResolvedChannel,
    pub participate: bool,
    pub may_stay: bool,
}

/// What a widget session opens: a channel of a server here, or the channel a P2P server's
/// frame shows.
pub(crate) enum Opened {
    Server(Box<Room>),
    Room(Box<FrameRoom>),
}

/// The room of the widget `id` as `user` may use it under this session.
pub(crate) async fn opened(
    state: &AppState,
    id: &str,
    ticket: &str,
    parent: &str,
    user: Option<&User>,
    proof: &Proof<'_>,
) -> Result<Opened, ApiError> {
    Ok(match scoped(state, id, ticket, parent).await? {
        WidgetPlace::Server(widget) => {
            Opened::Server(Box::new(room(state, widget, user, proof).await?))
        }
        WidgetPlace::Room(frame) => {
            Opened::Room(Box::new(frames::frame_room(state, frame, user).await?))
        }
    })
}

async fn authorized_channel(
    state: &AppState,
    widget: Widget,
    user: Option<&User>,
    proof: &Proof<'_>,
) -> Result<(Widget, ResolvedChannel), ApiError> {
    let db = &state.db;
    require_guest_ok(db, user).await.map_err(|_| not_found())?;
    let config = &widget.config;
    let channel = match config.mode {
        Mode::ReadLink => super::access::read_link_channel(db, config.channel_id, user).await?,
        _ => resolve_channel(db, config.channel_id, user, proof).await?,
    };
    if channel.server().name() != widget.server {
        return Err(not_found());
    }
    if config.mode == Mode::Members && !channel.server().is_member() {
        return Err(not_found());
    }
    let public = config.needs_public_channel()
        && resolve_reading(db, &widget.server, None).await?.is_some()
        && !channel.restricted(db).await?;
    config
        .validate(channel.kind(), public)
        .map_err(|_| not_found())?;
    Ok((widget, channel))
}

async fn room(
    state: &AppState,
    widget: Widget,
    user: Option<&User>,
    proof: &Proof<'_>,
) -> Result<Room, ApiError> {
    let db = &state.db;
    let (widget, channel) = authorized_channel(state, widget, user, proof).await?;
    let config = &widget.config;
    let settings = Settings::cached(db).await;
    let switches = Switches::site(&settings);
    let interactive = match channel.kind() {
        ChannelKind::Forum => false,
        ChannelKind::Text => {
            matches!(config.mode, Mode::PublicChat | Mode::Members)
                && config.composer
                && switches.part::<WidgetChat>().is_some()
        }
        ChannelKind::Voice => {
            matches!(config.mode, Mode::Voice | Mode::Members) && switches.part::<Calls>().is_some()
        }
    };
    let may_stay = interactive
        && channel.kind() == ChannelKind::Voice
        && match user {
            None => channel.guest_allowed(&settings),
            Some(_) => {
                channel.server().via() != Via::Staff
                    && channel
                        .member_rights(db)
                        .await?
                        .holds(masks::VIEW | held::CONNECT)
            }
        };
    let participate = if channel.kind() == ChannelKind::Voice {
        may_stay && super::allowed(channel.timeout_gate(db).await)?.is_some()
    } else if !interactive {
        false
    } else if user.is_none() {
        channel.guest_allowed(&settings)
    } else {
        channel.can_send_text(db).await?
    };
    Ok(Room {
        widget,
        channel,
        participate,
        may_stay,
    })
}

/// Authorized channel identity available before opening its content.
#[derive(Serialize, ToSchema)]
pub struct RoomMetadata {
    /// Canonical server identifier.
    server: String,
    /// Channel id within this instance.
    channel_id: i64,
    /// Text, forum or voice.
    kind: ChannelKind,
    /// The configured channel carries a shared sensitive-content label.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    sensitive: bool,
    /// For a frame of a published P2P server: the channel's id in that server. `server` is then
    /// the publication's id and `channel_id` is 0.
    #[serde(skip_serializing_if = "Option::is_none")]
    room_channel: Option<String>,
}

impl RoomMetadata {
    fn from_channel(channel: &ResolvedChannel) -> Self {
        Self {
            server: channel.server().name().into(),
            channel_id: channel.id(),
            kind: channel.kind(),
            sensitive: channel.sensitive(),
            room_channel: None,
        }
    }

    fn from_frame(shown: &FrameRoom) -> Self {
        Self {
            server: shown.frame.publication.clone(),
            channel_id: 0,
            kind: shown.kind,
            sensitive: shown.sensitive,
            room_channel: Some(shown.frame.ch.clone()),
        }
    }
}

fn check_room_revision(headers: &HeaderMap, channel: &ResolvedChannel) -> Result<(), ApiError> {
    check_revision(headers, &channel.viewing_revision())
}

fn check_revision(headers: &HeaderMap, revision: &str) -> Result<(), ApiError> {
    if let Some(observed) = headers.get("x-widget-room-revision")
        && observed.as_bytes() != revision.as_bytes()
    {
        return Err(ApiError::conflict(
            StatusCode::PRECONDITION_FAILED,
            "Room information changed",
        ));
    }
    Ok(())
}

/// Discover the widget's authorized room before opening its content.
///
/// Uses the same widget session, parent origin, account and password-grant checks as the view.
/// Only channel identity, kind and its shared sensitive-content label are returned. History, roster, media and live subscriptions open separately.
#[utoipa::path(get, path = "/api/v1/widgets/{id}/room", tag = "Widgets", params(("id" = String, Path, description = "Widget id")), responses((status = 200, description = "Authorized room metadata", body = RoomMetadata), (status = 401, description = "The supplied account session has expired"), (status = 404, description = "Widget unavailable")), security((), ("bearer" = [])))]
pub(crate) async fn metadata(
    State(state): State<AppState>,
    WidgetViewer(user): WidgetViewer,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<RoomMetadata>, ApiError> {
    let widget = scoped(
        &state,
        &id,
        header(&headers, "x-widget-session")?,
        header(&headers, "x-widget-parent")?,
    )
    .await?;
    match widget {
        WidgetPlace::Server(widget) => {
            let proof = Proof::headers(&headers, &state.limits);
            let (_, channel) = authorized_channel(&state, widget, user.as_ref(), &proof).await?;
            Ok(Json(RoomMetadata::from_channel(&channel)))
        }
        WidgetPlace::Room(frame) => {
            let shown = frames::frame_room(&state, frame, user.as_ref()).await?;
            Ok(Json(RoomMetadata::from_frame(&shown)))
        }
    }
}

/// The single channel and controls available to this viewer.
#[derive(Serialize, ToSchema)]
pub struct View {
    /// Identity of the authorized room.
    #[serde(flatten)]
    room: RoomMetadata,
    /// Channel name.
    name: String,
    /// Whether the viewer may send text or join voice here.
    participate: bool,
    /// Cameras are turned off in the voice channel.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    video_off: bool,
    /// Screen sharing is turned off in the voice channel.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    screen_share_off: bool,
    /// Readable top-level chat history, oldest first.
    messages: Vec<Message>,
    /// For a frame of a published P2P server: the newest messages of its channel, oldest
    /// first, at most 50, as the server's members wrote them. Not filtered. `messages` is then
    /// empty.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    room_messages: Vec<RoomMessage>,
    /// Public P2P chat only. Quick join uses the visitor's own P2P identity.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(required = false)]
    onboarding: Option<frames::FrameOnboarding>,
    /// Signed-in visitors to a public chat may use the ordinary join flow here.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    quick_join: bool,
    /// Voice participants visible to this viewer.
    users: Vec<String>,
}

/// Read only the widget's configured channel, subject to its viewer's access.
///
/// Send X-Widget-Session and X-Widget-Parent. Members authenticate normally and guests in protected voice rooms also supply their password grant.
#[utoipa::path(get, path = "/api/v1/widgets/{id}/view", tag = "Widgets", params(("id" = String, Path, description = "Widget id"), ("X-Widget-Room-Revision" = Option<String>, Header, description = "Channel ID and shared sensitive label from room discovery, formatted as id.0 or id.1")), responses((status = 200, description = "Visible channel", body = View), (status = 401, description = "The supplied account session has expired"), (status = 404, description = "Widget unavailable"), (status = 412, description = "Room information changed; repeat discovery before requesting content")), security((), ("bearer" = [])))]
pub(crate) async fn view(
    State(state): State<AppState>,
    WidgetViewer(user): WidgetViewer,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<View>, ApiError> {
    let opened = opened(
        &state,
        &id,
        header(&headers, "x-widget-session")?,
        header(&headers, "x-widget-parent")?,
        user.as_ref(),
        &Proof::headers(&headers, &state.limits),
    )
    .await?;
    let Room {
        widget,
        channel,
        mut participate,
        ..
    } = match opened {
        Opened::Server(room) => *room,
        Opened::Room(shown) => {
            check_revision(&headers, &shown.viewing_revision())?;
            let room_messages = match shown.kind {
                ChannelKind::Text => frames::frame_messages(&state, &shown).await?,
                ChannelKind::Voice | ChannelKind::Forum => vec![],
            };
            let place = super::visitors::GuestPlace::Room(&shown.frame.publication);
            let participate = shown.participate
                && super::visitors::paused_until(&state.db, &place, &headers, state.clock.unix())
                    .await?
                    .is_none();
            return Ok(Json(View {
                room: RoomMetadata::from_frame(&shown),
                name: shown.name,
                participate,
                video_off: false,
                screen_share_off: false,
                messages: vec![],
                room_messages,
                onboarding: shown.onboarding,
                quick_join: false,
                users: vec![],
            }));
        }
    };
    check_room_revision(&headers, &channel)?;
    if participate && user.is_none() && channel.kind() == ChannelKind::Text {
        participate =
            guest_chat::paused_until(&state.db, &widget.server, &headers, state.clock.unix())
                .await?
                .is_none();
    }
    let messages = if channel.kind() == ChannelKind::Text {
        messages::read_channel(
            &state.db,
            &channel,
            user.as_ref(),
            &messages::PageQuery::default(),
        )
        .await?
    } else {
        vec![]
    };
    let users = if channel.kind() == ChannelKind::Voice && channel.shows_membership_notices() {
        state
            .hub
            .rooms_in(&widget.server, Some(channel.id()))
            .into_iter()
            .flat_map(|(_, u)| u)
            .collect()
    } else {
        vec![]
    };
    let (video_off, screen_share_off) = match channel.kind() {
        ChannelKind::Voice => {
            let choices = channel.switches(&Settings::cached(&state.db).await);
            (
                choices.part::<Video>().is_none(),
                choices.part::<ScreenShare>().is_none(),
            )
        }
        ChannelKind::Text | ChannelKind::Forum => (false, false),
    };
    Ok(Json(View {
        room: RoomMetadata::from_channel(&channel),
        name: channel.name().into(),
        participate,
        video_off,
        screen_share_off,
        messages,
        room_messages: vec![],
        onboarding: None,
        quick_join: user.is_some()
            && channel.kind() == ChannelKind::Text
            && widget.config.mode == Mode::PublicChat
            && widget.config.composer
            && channel.server().lite().join_mode == super::join_modes::JoinMode::Name
            && On::<WidgetChat>::at_site(&Settings::cached(&state.db).await).is_some(),
        users,
    }))
}

/// Preview readable messages in the widget's configured text channel.
///
/// Uses the same widget session and viewer credentials as the room. Omitted ids leave plain links.
#[utoipa::path(post, path = "/api/v1/widgets/{id}/locations", tag = "Widgets", params(("id" = String, Path, description = "Widget id"), ("X-Widget-Room-Revision" = Option<String>, Header, description = "Channel ID and shared sensitive label from room discovery, formatted as id.0 or id.1")), request_body = messages::LocateBatchReq, responses((status = 200, description = "Readable message previews in this channel", body = Vec<messages::MessageLocation>), (status = 400, description = "More than 50 ids"), (status = 401, description = "The supplied account session has expired"), (status = 404, description = "Widget unavailable"), (status = 412, description = "Room information changed; repeat discovery before requesting previews"), (status = 429, description = "Too many requests")), security((), ("bearer" = [])))]
pub(crate) async fn locations(
    State(state): State<AppState>,
    WidgetViewer(user): WidgetViewer,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(req): Json<messages::LocateBatchReq>,
) -> Result<Json<Vec<messages::MessageLocation>>, ApiError> {
    let proof = Proof::headers(&headers, &state.limits);
    let widget = scoped(
        &state,
        &id,
        header(&headers, "x-widget-session")?,
        header(&headers, "x-widget-parent")?,
    )
    .await?;
    // Nothing of a P2P server is previewed.
    let WidgetPlace::Server(widget) = widget else {
        return Err(not_found());
    };
    let (_, channel) = authorized_channel(&state, widget, user.as_ref(), &proof).await?;
    check_room_revision(&headers, &channel)?;
    if channel.kind() != ChannelKind::Text && channel.kind() != ChannelKind::Forum {
        return Err(not_found());
    }
    messages::locations(
        &state,
        &state.db,
        user.as_ref(),
        &proof,
        req,
        Some(&channel),
    )
    .await
}

/// Send text through an interactive chat widget.
///
/// Send the same widget session, parent origin and authentication headers as for reading. Guests also present their X-Guest-Session after their first send.
#[utoipa::path(post, path = "/api/v1/widgets/{id}/messages", operation_id = "widget_post", tag = "Widgets", params(("id" = String, Path, description = "Widget id")), request_body = guest_chat::GuestText, responses((status = 200, description = "Posted channel message", body = WidgetPost), (status = 401, description = "The supplied account session has expired"), (status = 404, description = "Widget unavailable")), security((), ("bearer" = [])))]
pub(crate) async fn post(
    State(state): State<AppState>,
    WidgetViewer(user): WidgetViewer,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(text): Json<guest_chat::GuestText>,
) -> Result<Json<WidgetPost>, ApiError> {
    let opened = opened(
        &state,
        &id,
        header(&headers, "x-widget-session")?,
        header(&headers, "x-widget-parent")?,
        user.as_ref(),
        &Proof::headers(&headers, &state.limits),
    )
    .await?;
    let r = match opened {
        Opened::Server(r) => r,
        Opened::Room(shown) => return frame_post(&state, *shown, text, &headers).await,
    };
    if !r.participate || r.channel.kind() != ChannelKind::Text || text.thread_root_id.is_some() {
        return Err(not_found());
    }
    let path = Path(r.channel.id());
    let (message, session) = match user {
        None => {
            let Json(p) = guest_chat::post(State(state), path, headers, Json(text)).await?;
            (p.message, Some(p.session))
        }
        Some(u) => {
            let message =
                messages::post_frame(&state, &r.channel, &u, text.content, text.reply_to).await?;
            (message, None)
        }
    };
    Ok(Json(WidgetPost {
        message: Some(message),
        session,
    }))
}

/// A guest's text through a frame of a published P2P server, in the frame's channel, as the
/// P2P server's guest text.
async fn frame_post(
    state: &AppState,
    shown: FrameRoom,
    text: guest_chat::GuestText,
    headers: &HeaderMap,
) -> Result<Json<WidgetPost>, ApiError> {
    let guest_chat::GuestText {
        content,
        reply_to,
        thread_root_id,
    } = text;
    if shown.kind != ChannelKind::Text
        || !shown.participate
        || reply_to.is_some()
        || thread_root_id.is_some()
    {
        return Err(not_found());
    }
    let settings = Settings::cached(&state.db).await;
    let on = settings.guest_chat().ok_or_else(not_found)?;
    let right = shown.room.guest_send(&on)?;
    let posted =
        super::room_guests::send(state, right, &shown.frame.ch, &content, None, headers).await?;
    Ok(Json(WidgetPost {
        message: None,
        session: Some(posted.session),
    }))
}

/// Result of sending text from the widget.
#[derive(Serialize, ToSchema)]
pub struct WidgetPost {
    /// Posted channel message; null for a frame of a published P2P server, whose frame reads its
    /// channel again.
    message: Option<Message>,
    /// Server-scoped guest credential for later sends, absent for accounts.
    session: Option<String>,
}

/// Redeem the server password for this voice room.
///
/// Send the widget session and parent origin. An accepted server password has the same expiry and use limits as in the main client.
#[utoipa::path(post, path = "/api/v1/widgets/{id}/guest-access", operation_id = "widget_guest_access", tag = "Widgets", params(("id" = String, Path, description = "Widget id")), request_body = servers::GuestAccessReq, responses((status = 200, description = "Server password grant", body = servers::GuestGrant), (status = 404, description = "Widget unavailable")))]
pub(crate) async fn guest_access(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    req: Json<servers::GuestAccessReq>,
) -> Result<Json<servers::GuestGrant>, ApiError> {
    let w = scoped(
        &state,
        &id,
        header(&headers, "x-widget-session")?,
        header(&headers, "x-widget-parent")?,
    )
    .await?;
    let WidgetPlace::Server(w) = w else {
        return Err(not_found());
    };
    if w.config.mode != Mode::Voice {
        return Err(not_found());
    }
    servers::guest_access(State(state), MaybeAuthed(None), Path(w.server), req).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::test_util::{add_member, done, mem_user, site_sets, temp_state};

    #[tokio::test]
    async fn a_presented_widget_login_must_identify_a_live_account() {
        let (state, path) = temp_state("widget_credentials").await;
        let (mut parts, _) = axum::http::Request::new(()).into_parts();
        let guest = WidgetViewer::from_request_parts(&mut parts, &state)
            .await
            .unwrap();
        assert!(guest.0.is_none());
        crate::db::NewUser::plain("cellist").add(&state.db).await;
        sqlx::query("INSERT INTO tokens(token, username, created_at) VALUES($1, 'cellist', 0)")
            .bind(crate::db::secret_key("cellist-widget"))
            .execute(&state.db)
            .await
            .unwrap();
        parts.headers.insert(
            header::AUTHORIZATION,
            "Bearer cellist-widget".parse().unwrap(),
        );
        let WidgetViewer(account) = WidgetViewer::from_request_parts(&mut parts, &state)
            .await
            .unwrap();
        assert_eq!(account.map(|u| u.username), Some("cellist".to_string()));
        sqlx::query("DELETE FROM tokens WHERE username = 'cellist'")
            .execute(&state.db)
            .await
            .unwrap();
        for credential in ["Bearer cellist-widget", "Basic cellist"] {
            parts
                .headers
                .insert(header::AUTHORIZATION, credential.parse().unwrap());
            assert!(matches!(
                WidgetViewer::from_request_parts(&mut parts, &state).await,
                Err(ApiError(axum::http::StatusCode::UNAUTHORIZED, ref error, _)) if error == "Unauthorized"
            ));
        }
        done(state, path).await;
    }

    #[tokio::test]
    async fn a_widget_read_can_be_pinned_to_the_discovered_shared_label() {
        let (state, path) = temp_state("widget_shared_label").await;
        let id: i64 = sqlx::query_scalar(
            "SELECT id FROM channels WHERE server='rchat' AND kind='text' ORDER BY id LIMIT 1",
        )
        .fetch_one(&state.db)
        .await
        .unwrap();
        let viewer = mem_user("manager", true);
        let channel = resolve_channel(&state.db, id, Some(&viewer), &Proof::none())
            .await
            .unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-widget-room-revision",
            channel.viewing_revision().parse().unwrap(),
        );
        assert!(check_room_revision(&headers, &channel).is_ok());
        sqlx::query("UPDATE channels SET sensitive=1 WHERE id=$1")
            .bind(id)
            .execute(&state.db)
            .await
            .unwrap();
        let marked = resolve_channel(&state.db, id, Some(&viewer), &Proof::none())
            .await
            .unwrap();
        assert_eq!(
            check_room_revision(&headers, &marked).unwrap_err().0,
            StatusCode::PRECONDITION_FAILED
        );
        assert!(check_room_revision(&HeaderMap::new(), &marked).is_ok());
        headers.insert(
            "x-widget-room-revision",
            marked.viewing_revision().parse().unwrap(),
        );
        assert!(check_room_revision(&headers, &marked).is_ok());
        done(state, path).await;
    }

    #[tokio::test]
    async fn voice_card_requests_check_the_pinned_label_before_the_room_kind() {
        let (state, path) = temp_state("widget_voice_cards").await;
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO channels(server, name, kind, created_at) VALUES('rchat', 'lounge', 'voice', 0) RETURNING id",
        )
        .fetch_one(&state.db)
        .await
        .unwrap();
        sqlx::query("INSERT INTO widgets(id,server,channel_id,mode,enabled,composer,origins,revision) VALUES('voicecards','rchat',$1,'voice',1,0,'[]','revision')")
            .bind(id)
            .execute(&state.db)
            .await
            .unwrap();
        let parent = "https://parent.example";
        let Json(session) = open(
            State(state.clone()),
            Path("voicecards".into()),
            HeaderMap::new(),
            Json(Open {
                parent: parent.into(),
                read_key: None,
            }),
        )
        .await
        .unwrap();
        let cards = |pin: Option<String>| {
            let mut headers = HeaderMap::new();
            headers.insert("x-widget-session", session.ticket.parse().unwrap());
            headers.insert("x-widget-parent", parent.parse().unwrap());
            if let Some(pin) = pin {
                headers.insert("x-widget-room-revision", pin.parse().unwrap());
            }
            locations(
                State(state.clone()),
                WidgetViewer(Some(mem_user("manager", true))),
                Path("voicecards".into()),
                headers,
                Json(serde_json::from_value(serde_json::json!({ "ids": [1] })).unwrap()),
            )
        };
        let status = |r: Result<Json<Vec<messages::MessageLocation>>, ApiError>| match r {
            Ok(_) => StatusCode::OK,
            Err(e) => e.0,
        };
        assert_eq!(
            status(cards(Some(format!("{id}.1"))).await),
            StatusCode::PRECONDITION_FAILED
        );
        assert_eq!(
            status(cards(Some(format!("{id}.0"))).await),
            StatusCode::NOT_FOUND
        );
        assert_eq!(status(cards(None).await), StatusCode::NOT_FOUND);
        done(state, path).await;
    }

    #[tokio::test]
    async fn manager_pages_include_enabled_and_disabled_widgets_once() {
        let (state, path) = temp_state("widget_pages").await;
        let mut tx = state.db.begin().await.unwrap();
        for i in (1..=52).rev() {
            sqlx::query("INSERT INTO widgets(id,server,channel_id,mode,enabled,composer,origins,revision) SELECT $1,server,id,'public_read',$2,0,'[]','revision' FROM channels WHERE server='rchat' AND kind='text' LIMIT 1")
                .bind(format!("{i:032x}")).bind(i % 2).execute(&mut *tx).await.unwrap();
        }
        tx.commit().await.unwrap();
        let page = |cursor, limit| {
            list(
                State(state.clone()),
                Authed(mem_user("manager", true)),
                Path("rchat".into()),
                Query(WidgetListQuery { cursor, limit }),
            )
        };
        let Paged(first, next) = page(None, Some(500)).await.unwrap();
        assert_eq!(first.len(), 50);
        assert_eq!(first.iter().filter(|w| !w.config.enabled).count(), 25);
        let Paged(rest, end) = page(Some(next.unwrap()), None).await.unwrap();
        assert_eq!(end, None);
        let ids: Vec<_> = first.into_iter().chain(rest).map(|w| w.id).collect();
        assert_eq!(
            ids,
            (1..=52).map(|i| format!("{i:032x}")).collect::<Vec<_>>()
        );
        done(state, path).await;
    }

    #[test]
    fn parent_lists_are_literal_origins_even_when_loaded_from_storage() {
        let origins = vec![
            "https://EXAMPLE.org:443/".to_owned(),
            "https://example.org".to_owned(),
        ];
        assert_eq!(
            allowed_origins(&origins, 2).unwrap(),
            ["https://example.org"]
        );
        assert!(allowed_origins(&origins, 1).is_err());
        assert_eq!(origin("http://[::1]:3000").unwrap(), "http://[::1]:3000");
        for bad in [
            "https://*.example.org",
            "https://host;other",
            "https://a,b",
            "https://a/dir",
            "https://a\n",
            "https://name@host",
            "data:text/plain,hello",
        ] {
            assert!(origin(bad).is_err(), "{bad}");
            let stored = serde_json::to_string(&[bad]).unwrap();
            assert!(stored_origins(&stored, HOSTED_ORIGINS).is_err(), "{bad}");
        }
        assert!(stored_origins("null", HOSTED_ORIGINS).is_err());
    }

    #[test]
    fn tickets_expire_on_the_issuing_clock_and_bind_the_canonical_parent() {
        let core = Core {
            id: "abc",
            mode: Mode::PublicRead,
            enabled: true,
            origins: &[],
            revision: "one",
        };
        let ticket = core.issue(HOST, 100);
        assert!(core.valid_ticket(&ticket, HOST, 86499));
        assert!(!core.valid_ticket(&ticket, HOST, 86500));
        assert!(!core.valid_ticket(&ticket, "https://other.example", 101));
        assert!(!core.valid_ticket(&format!("0{ticket}"), HOST, 101));
        assert!(!core.valid_ticket(&format!("{ticket}00"), HOST, 101));
        let changed = Core {
            revision: "two",
            ..core
        };
        assert!(!changed.valid_ticket(&ticket, HOST, 101));
    }

    const HOST: &str = "https://host.example";

    type Reply<T> = Result<T, (u16, String)>;

    fn failed(ApiError(status, message, _): ApiError) -> (u16, String) {
        (status.as_u16(), message)
    }

    fn code<T>(reply: &Reply<T>) -> u16 {
        match reply {
            Ok(_) => 200,
            Err((status, _)) => *status,
        }
    }

    async fn exec(db: &Db, sql: &str) {
        sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
            .execute(db)
            .await
            .expect(sql);
    }

    async fn id_of(db: &Db, sql: &str) -> i64 {
        sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
            .fetch_one(db)
            .await
            .expect(sql)
            .try_get(0)
            .expect(sql)
    }

    /// The built-in server with a manager, a member and an account from outside, its text
    /// channel and a voice channel, with widgets, widget chat and guest text on.
    async fn world(tag: &str) -> (AppState, std::path::PathBuf, i64, i64) {
        let (state, path) = temp_state(tag).await;
        let db = &state.db;
        for name in ["manager", "member", "outsider"] {
            crate::db::NewUser::plain(name).hash("x").add(db).await;
        }
        add_member(db, "rchat", "manager", 1, 0, 0).await;
        add_member(db, "rchat", "member", 0, 0, 0).await;
        site_sets(
            &state,
            serde_json::json!({
                "widgets": true,
                "widget_chat": true,
                "widget_read_links": true,
                "guests_enabled": true,
                "guest_chat_enabled": true,
                "guest_voice_enabled": true,
            }),
        )
        .await;
        exec(
            db,
            "UPDATE servers SET guest_chat_opt_in = 1, guest_voice_opt_in = 1 WHERE name = 'rchat'",
        )
        .await;
        let text = id_of(
            db,
            "SELECT id FROM channels WHERE server = 'rchat' AND kind = 'text' ORDER BY id LIMIT 1",
        )
        .await;
        let voice = id_of(db, "INSERT INTO channels(server, name, kind, created_at) VALUES('rchat', 'lounge', 'voice', 0) RETURNING id").await;
        (state, path, text, voice)
    }

    fn config(channel_id: i64, mode: &str, origins: &[&str]) -> serde_json::Value {
        serde_json::json!({
            "channel_id": channel_id,
            "mode": mode,
            "enabled": true,
            "composer": true,
            "origins": origins,
        })
    }

    async fn saved(
        state: &AppState,
        by: &str,
        id: Option<&str>,
        body: serde_json::Value,
    ) -> Reply<Widget> {
        let config: WidgetConfig = serde_json::from_value(body).expect("config");
        save(
            state,
            &mem_user(by, false),
            "rchat",
            id.map(String::from),
            config,
        )
        .await
        .map(|Json(w)| w)
        .map_err(failed)
    }

    async fn made(state: &AppState, body: serde_json::Value) -> Widget {
        saved(state, "manager", None, body).await.expect("widget")
    }

    async fn ticket(
        state: &AppState,
        id: &str,
        parent: &str,
        read_key: Option<String>,
        site: Option<&str>,
    ) -> Reply<String> {
        let mut headers = HeaderMap::new();
        if let Some(site) = site {
            headers.insert("sec-fetch-site", site.parse().expect("site"));
        }
        open(
            State(state.clone()),
            Path(id.to_string()),
            headers,
            Json(Open {
                parent: parent.to_string(),
                read_key,
            }),
        )
        .await
        .map(|Json(session)| session.ticket)
        .map_err(failed)
    }

    fn scope(ticket: &str, parent: &str, extra: &[(&str, &str)]) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("x-widget-session", ticket.parse().expect("ticket"));
        headers.insert("x-widget-parent", parent.parse().expect("parent"));
        for (k, v) in extra {
            headers.insert(
                axum::http::HeaderName::from_bytes(k.as_bytes()).expect("name"),
                v.parse().expect("header"),
            );
        }
        headers
    }

    fn viewer(name: Option<&str>) -> WidgetViewer {
        WidgetViewer(name.map(|n| mem_user(n, false)))
    }

    async fn room_of(state: &AppState, id: &str, headers: HeaderMap, who: Option<&str>) -> u16 {
        code(
            &metadata(
                State(state.clone()),
                viewer(who),
                Path(id.to_string()),
                headers,
            )
            .await
            .map_err(failed),
        )
    }

    async fn view_of(
        state: &AppState,
        id: &str,
        headers: HeaderMap,
        who: Option<&str>,
    ) -> Reply<View> {
        view(
            State(state.clone()),
            viewer(who),
            Path(id.to_string()),
            headers,
        )
        .await
        .map(|Json(v)| v)
        .map_err(failed)
    }

    async fn post_as(
        state: &AppState,
        id: &str,
        headers: HeaderMap,
        who: Option<&str>,
        body: serde_json::Value,
    ) -> Reply<WidgetPost> {
        let text: guest_chat::GuestText = serde_json::from_value(body).expect("text");
        post(
            State(state.clone()),
            viewer(who),
            Path(id.to_string()),
            headers,
            Json(text),
        )
        .await
        .map(|Json(p)| p)
        .map_err(failed)
    }

    fn say(text: &str) -> serde_json::Value {
        serde_json::json!({ "content": text })
    }

    #[tokio::test]
    async fn forum_widget_pages_activity_and_keeps_composer_and_other_channels_out() {
        use serde_json::{Value, json};

        let (state, path, text, _) = world("forum_widget").await;
        let db = &state.db;
        let channel = id_of(db, "INSERT INTO channels(server, name, kind, subkind, created_at) VALUES('rchat','questions','text','forum',0) RETURNING id").await;
        let mut roots = vec![];
        for i in 0..21 {
            let id = id_of(db, &format!("INSERT INTO messages(channel_id,author,content,created_at) VALUES({channel},'member','body',100) RETURNING id")).await;
            exec(db, &format!("INSERT INTO forum_posts(message_id,channel_id,author,title,created_at,last_activity_at) VALUES({id},{channel},'member','Question {i}',100,100)")).await;
            roots.push(id);
        }
        let root = roots[0];
        exec(
            db,
            &format!(
                "UPDATE forum_posts SET last_activity_at=200, reply_count=1 WHERE message_id={root}"
            ),
        )
        .await;
        exec(db, &format!("INSERT INTO messages(channel_id,thread_root_id,author,content,created_at) VALUES({channel},{root},'manager','answer',200)")).await;
        let widget = made(&state, config(channel, "public_chat", &[HOST])).await;
        assert!(!widget.config.composer);
        let t = ticket(&state, &widget.id, HOST, None, None).await.unwrap();
        let headers = || scope(&t, HOST, &[]);
        let view = view_of(&state, &widget.id, headers(), Some("member"))
            .await
            .unwrap();
        assert!(!view.participate && !view.quick_join && view.messages.is_empty());
        for who in [None, Some("member")] {
            assert_eq!(
                code(&post_as(&state, &widget.id, headers(), who, say("no")).await),
                404
            );
        }
        let get = |ch: i64, headers: HeaderMap, query: Value| {
            forum::widget_forum_posts(
                State(state.clone()),
                viewer(Some("member")),
                Path((widget.id.clone(), ch.to_string())),
                headers,
                Query(serde_json::from_value(query).unwrap()),
            )
        };
        let body = |response: axum::response::Response| async move {
            let raw = axum::body::to_bytes(response.into_body(), 1 << 20)
                .await
                .unwrap();
            serde_json::from_slice::<Value>(&raw).unwrap()
        };
        let page = get(channel, headers(), json!({})).await.unwrap();
        let tag = page.headers()[header::ETAG].to_str().unwrap().to_owned();
        let first = body(page).await;
        assert_eq!(first["posts"].as_array().unwrap().len(), 20);
        assert_eq!(first["posts"][0]["title"], "Question 0");
        assert_eq!(first["messages"], json!([]));
        let second = body(
            get(channel, headers(), json!({"cursor":first["next_cursor"]}))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(second["posts"].as_array().unwrap().len(), 1);
        assert_eq!(second["posts"][0]["title"], "Question 1");
        let detail = body(
            get(channel, headers(), json!({"post":root.to_string()}))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(detail["messages"][0]["content"], "body");
        assert_eq!(detail["messages"][1]["content"], "answer");
        assert_eq!(
            get(text, headers(), json!({})).await.unwrap_err().0,
            StatusCode::NOT_FOUND
        );
        let cached = || scope(&t, HOST, &[("if-none-match", &tag)]);
        assert_eq!(
            get(channel, cached(), json!({})).await.unwrap().status(),
            StatusCode::NOT_MODIFIED
        );
        exec(
            db,
            &format!("UPDATE channels SET sensitive=1 WHERE id={channel}"),
        )
        .await;
        assert_eq!(
            get(
                channel,
                scope(
                    &t,
                    HOST,
                    &[("x-widget-room-revision", &format!("{channel}.0"))]
                ),
                json!({})
            )
            .await
            .unwrap_err()
            .0,
            StatusCode::PRECONDITION_FAILED
        );
        exec(db, "UPDATE widgets SET enabled=0").await;
        assert_eq!(
            get(channel, cached(), json!({})).await.unwrap_err().0,
            StatusCode::NOT_FOUND
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn widget_create_restricts_manager_writes_without_disabling_existing_widgets() {
        use crate::api::ReasonKind;
        use crate::api::access_profiles::content::tests::{assign, exception};
        let (state, path, text, _) = world("widget_profile").await;
        let body = config(text, "public_chat", &[HOST]);
        let existing = made(&state, body.clone()).await;
        assign(&state.db, "manager", &[("widget_create", "false")]).await;
        for id in [None, Some(existing.id.clone())] {
            let result = save(
                &state,
                &mem_user("manager", false),
                "rchat",
                id,
                serde_json::from_value(body.clone()).unwrap(),
            )
            .await;
            let err = result.err().unwrap();
            assert_eq!(err.status(), StatusCode::NOT_FOUND);
            assert_eq!(err.reason().unwrap().kind, ReasonKind::OffAccount);
            assert_eq!(
                err.reason().unwrap().control.as_deref(),
                Some("widget_create")
            );
        }
        assert!(enabled(&state.db, &existing.id).await.is_ok());
        exception(&state.db, "manager", "widget_create", "true").await;
        assert!(
            saved(&state, "manager", Some(&existing.id), body)
                .await
                .is_ok()
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn a_widget_shows_one_channel_of_its_kind_to_its_audience() {
        let (state, path, text, voice) = world("widget_save_rules").await;
        let db = &state.db;
        let bad = |body: serde_json::Value, what: &'static str| {
            let state = state.clone();
            async move {
                assert_eq!(
                    code(&saved(&state, "manager", None, body).await),
                    400,
                    "{what}"
                );
            }
        };
        bad(
            config(text, "voice", &[HOST]),
            "a voice mode on a text channel",
        )
        .await;
        bad(
            config(voice, "public_chat", &[HOST]),
            "a chat mode on a voice channel",
        )
        .await;
        bad(
            config(voice, "public_read", &[HOST]),
            "a reading mode on a voice channel",
        )
        .await;
        bad(
            config(voice, "read_link", &[HOST]),
            "a read link on a voice channel",
        )
        .await;
        bad(config(text, "members", &[]), "members without origins").await;
        bad(
            config(text, "read_link", &[]),
            "a read link without origins",
        )
        .await;
        bad(
            config(text, "public_chat", &["https://host.example/page"]),
            "an origin with a path",
        )
        .await;
        bad(
            config(text, "public_chat", &["ftp://host.example"]),
            "not HTTP",
        )
        .await;
        let many: Vec<String> = (0..33).map(|i| format!("https://h{i}.example")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        bad(config(text, "public_chat", &many), "more than 32 origins").await;
        made(&state, config(voice, "members", &[HOST])).await;
        made(&state, config(voice, "voice", &[])).await;
        let public = made(&state, config(text, "public_chat", &[])).await;
        assert!(public.config.origins.is_empty());
        let listed = made(
            &state,
            config(
                text,
                "public_read",
                &["https://B.example", "https://b.example/"],
            ),
        )
        .await;
        assert_eq!(listed.config.origins, ["https://b.example"]);
        assert_ne!(
            code(&saved(&state, "member", None, config(text, "public_chat", &[])).await),
            200,
            "only managers"
        );

        let hidden = id_of(db, "INSERT INTO channels(server, name, restrict_view, created_at) VALUES('rchat', 'staff', 1, 0) RETURNING id").await;
        bad(
            config(hidden, "public_read", &[HOST]),
            "a public mode on a hidden channel",
        )
        .await;
        bad(
            config(hidden, "voice", &[]),
            "a hidden channel without origins",
        )
        .await;
        made(&state, config(hidden, "members", &[HOST])).await;
        exec(
            db,
            "UPDATE servers SET public_read = 0 WHERE name = 'rchat'",
        )
        .await;
        bad(
            config(text, "public_chat", &[HOST]),
            "a public mode on a server nobody outside reads",
        )
        .await;
        bad(
            config(voice, "voice", &[]),
            "no origins on a server nobody outside reads",
        )
        .await;
        exec(
            db,
            "UPDATE servers SET public_read = NULL WHERE name = 'rchat'",
        )
        .await;

        site_sets(&state, serde_json::json!({ "widget_read_links": false })).await;
        bad(config(text, "read_link", &[HOST]), "read links are off").await;
        site_sets(&state, serde_json::json!({ "widgets": false })).await;
        for enabled in [true, false] {
            let mut body = config(text, "public_chat", &[]);
            body["enabled"] = enabled.into();
            assert_eq!(code(&saved(&state, "manager", None, body).await), 404);
        }
        done(state, path).await;
    }

    #[tokio::test]
    async fn a_voice_widget_receives_the_channels_camera_and_screen_choices() {
        let (state, path, _, voice) = world("widget_voice_media").await;
        let widget = made(&state, config(voice, "voice", &[HOST])).await;
        let t = ticket(&state, &widget.id, HOST, None, None)
            .await
            .expect("ticket");
        let read = || view_of(&state, &widget.id, scope(&t, HOST, &[]), None);
        let initial = read().await.expect("guest view");
        assert!(initial.participate && !initial.video_off && !initial.screen_share_off);
        sqlx::query("INSERT INTO channel_features(channel_id,server,feature,enabled) VALUES($1,'rchat','screen_share',0)")
            .bind(voice).execute(&state.db).await.expect("channel choice");
        let screen_off = read().await.expect("screen disabled");
        assert!(screen_off.participate && !screen_off.video_off && screen_off.screen_share_off);
        site_sets(&state, serde_json::json!({ "video": false })).await;
        let both_off = read().await.expect("camera disabled");
        assert!(both_off.participate && both_off.video_off && both_off.screen_share_off);
        done(state, path).await;
    }

    #[tokio::test]
    async fn a_widget_session_belongs_to_its_parent_and_its_revision() {
        let (state, path, text, _) = world("widget_sessions").await;
        let db = &state.db;
        let w = made(&state, config(text, "public_chat", &[HOST])).await;
        let id = w.id.as_str();
        assert_eq!(
            code(&ticket(&state, id, "https://other.example", None, None).await),
            404,
            "another parent"
        );
        assert_eq!(
            code(&ticket(&state, id, "not an origin", None, None).await),
            404
        );
        assert_eq!(
            code(&ticket(&state, id, HOST, None, Some("cross-site")).await),
            404,
            "not from the widget page"
        );
        assert_eq!(
            code(&ticket(&state, "0".repeat(32).as_str(), HOST, None, None).await),
            404
        );
        let t = ticket(&state, id, HOST, None, Some("same-origin"))
            .await
            .expect("ticket");
        assert_eq!(room_of(&state, id, scope(&t, HOST, &[]), None).await, 200);
        assert_eq!(
            room_of(&state, id, scope(&t, "https://other.example", &[]), None).await,
            404,
            "the ticket names its parent"
        );
        assert_eq!(
            room_of(&state, id, scope("1.ab", HOST, &[]), None).await,
            404
        );
        let until = state.clock.unix() - 1;
        let tag = signature(&w.revision, &format!("widget {id} {until} {HOST}"))
            .finalize()
            .into_bytes();
        let expired = format!("{until}.{}", hex::encode(tag));
        assert_eq!(
            room_of(&state, id, scope(&expired, HOST, &[]), None).await,
            404,
            "an expired ticket"
        );
        let other = made(&state, config(text, "public_chat", &[HOST])).await;
        assert_eq!(
            room_of(&state, &other.id, scope(&t, HOST, &[]), None).await,
            404,
            "another widget"
        );
        assert_eq!(
            framing(State(state.clone()), Path(id.to_string()))
                .await
                .map(|Json(f)| f)
                .map_err(failed),
            Ok("'self' https://host.example".to_string())
        );

        saved(
            &state,
            "manager",
            Some(id),
            config(text, "public_chat", &[HOST]),
        )
        .await
        .expect("saved again");
        assert_eq!(
            room_of(&state, id, scope(&t, HOST, &[]), None).await,
            404,
            "saving replaces the revision"
        );
        let t = ticket(&state, id, HOST, None, None)
            .await
            .expect("a new ticket");
        assert_eq!(room_of(&state, id, scope(&t, HOST, &[]), None).await, 200);
        let mut off = config(text, "public_chat", &[HOST]);
        off["enabled"] = false.into();
        saved(&state, "manager", Some(id), off)
            .await
            .expect("disabled");
        assert_eq!(
            code(&ticket(&state, id, HOST, None, None).await),
            404,
            "a disabled widget"
        );
        assert_eq!(
            code(
                &framing(State(state.clone()), Path(id.to_string()))
                    .await
                    .map_err(failed)
            ),
            404
        );

        let public = made(&state, config(text, "public_read", &[])).await;
        assert_eq!(
            framing(State(state.clone()), Path(public.id.clone()))
                .await
                .map(|Json(f)| f)
                .map_err(failed),
            Ok("*".to_string())
        );
        let t = ticket(&state, &public.id, "https://anywhere.example", None, None)
            .await
            .expect("any parent");
        assert_eq!(
            room_of(
                &state,
                &public.id,
                scope(&t, "https://anywhere.example", &[]),
                None
            )
            .await,
            200
        );
        exec(
            db,
            &format!("UPDATE channels SET restrict_view = 1 WHERE id = {text}"),
        )
        .await;
        assert_eq!(
            code(
                &framing(State(state.clone()), Path(public.id.clone()))
                    .await
                    .map_err(failed)
            ),
            404
        );
        assert_eq!(
            room_of(
                &state,
                &public.id,
                scope(&t, "https://anywhere.example", &[]),
                None
            )
            .await,
            404
        );
        exec(
            db,
            &format!("UPDATE channels SET restrict_view = 0 WHERE id = {text}"),
        )
        .await;

        let link = made(&state, config(text, "read_link", &[HOST])).await;
        let key = link.read_key.clone().expect("a read key for managers");
        assert_eq!(
            code(&ticket(&state, &link.id, HOST, None, None).await),
            404,
            "no key"
        );
        assert_eq!(
            code(&ticket(&state, &link.id, HOST, Some("00".repeat(32)), None).await),
            404,
            "a wrong key"
        );
        let t = ticket(&state, &link.id, HOST, Some(key.clone()), None)
            .await
            .expect("the key");
        assert_eq!(
            room_of(&state, &link.id, scope(&t, HOST, &[]), None).await,
            200
        );
        site_sets(&state, serde_json::json!({ "widget_read_links": false })).await;
        assert_eq!(
            room_of(&state, &link.id, scope(&t, HOST, &[]), None).await,
            404,
            "read links turned off"
        );
        assert_eq!(
            code(&ticket(&state, &link.id, HOST, Some(key), None).await),
            404
        );
        site_sets(&state, serde_json::json!({ "widgets": false })).await;
        assert_eq!(
            room_of(&state, &public.id, scope(&t, HOST, &[]), None).await,
            404,
            "widgets turned off"
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn frames_follow_the_reading_rules_of_their_channel() {
        let (state, path, text, voice) = world("widget_audience").await;
        let db = &state.db;
        let public = made(&state, config(text, "public_read", &[])).await;
        let t = ticket(&state, &public.id, HOST, None, None)
            .await
            .expect("ticket");
        let headers = || scope(&t, HOST, &[]);
        assert_eq!(room_of(&state, &public.id, headers(), None).await, 200);
        exec(
            db,
            "UPDATE servers SET public_read = 0 WHERE name = 'rchat'",
        )
        .await;
        assert_eq!(
            room_of(&state, &public.id, headers(), None).await,
            404,
            "the server closed to readers"
        );
        assert_eq!(
            room_of(&state, &public.id, headers(), Some("member")).await,
            404,
            "a public mode stays public"
        );
        exec(
            db,
            "UPDATE servers SET public_read = NULL WHERE name = 'rchat'",
        )
        .await;
        site_sets(&state, serde_json::json!({ "guests_enabled": false })).await;
        assert_eq!(
            room_of(&state, &public.id, headers(), None).await,
            404,
            "guests turned off"
        );
        site_sets(&state, serde_json::json!({ "guests_enabled": true })).await;

        for channel in [text, voice] {
            let members = made(&state, config(channel, "members", &[HOST])).await;
            let t = ticket(&state, &members.id, HOST, None, None)
                .await
                .expect("ticket");
            let headers = || scope(&t, HOST, &[]);
            assert_eq!(
                room_of(&state, &members.id, headers(), None).await,
                404,
                "a guest"
            );
            assert_eq!(
                room_of(&state, &members.id, headers(), Some("outsider")).await,
                404,
                "not a member"
            );
            assert_eq!(
                room_of(&state, &members.id, headers(), Some("member")).await,
                200
            );
        }
        let hidden = id_of(db, "INSERT INTO channels(server, name, restrict_view, created_at) VALUES('rchat', 'staff', 1, 0) RETURNING id").await;
        exec(db, &format!("INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history) VALUES({hidden}, 'u:manager', 1, 1, 1)")).await;
        let staff = made(&state, config(hidden, "members", &[HOST])).await;
        let t = ticket(&state, &staff.id, HOST, None, None)
            .await
            .expect("ticket");
        assert_eq!(
            room_of(&state, &staff.id, scope(&t, HOST, &[]), Some("member")).await,
            404,
            "a member who can't see it"
        );
        assert_eq!(
            room_of(&state, &staff.id, scope(&t, HOST, &[]), Some("manager")).await,
            200
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn guards_block_frame_posts_of_members_and_guests() {
        let (state, path, text, _) = world("widget_guard").await;
        crate::automations::saved(
            &state,
            "rchat",
            "manager",
            crate::automations::words_guard(&["nitro"], "No ads", serde_json::json!([])),
        )
        .await;
        let w = made(&state, config(text, "public_chat", &[HOST])).await;
        let t = ticket(&state, &w.id, HOST, None, None)
            .await
            .expect("ticket");
        for who in [Some("member"), None] {
            let sent = post_as(&state, &w.id, scope(&t, HOST, &[]), who, say("free nitro")).await;
            assert_eq!(
                sent.map(|_| ()),
                Err((400, "Blocked by a server rule".to_string())),
                "{who:?}"
            );
            post_as(&state, &w.id, scope(&t, HOST, &[]), who, say("hello"))
                .await
                .expect("a post no guard matches");
        }
        assert_eq!(
            id_of(
                &state.db,
                "SELECT COUNT(*) FROM messages WHERE content LIKE '%nitro%'"
            )
            .await,
            0
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn frames_take_text_only_where_mode_composer_and_switches_allow() {
        let (state, path, text, _) = world("widget_posts").await;
        let db = &state.db;
        let frame = |mode: &'static str, composer: bool| {
            let state = state.clone();
            async move {
                let mut body = config(text, mode, &[HOST]);
                body["composer"] = composer.into();
                let w = made(&state, body).await;
                let t = ticket(
                    &state,
                    &w.id,
                    HOST,
                    mode.eq("read_link")
                        .then(|| w.read_key.clone().expect("key")),
                    None,
                )
                .await
                .expect("ticket");
                (w.id, t)
            }
        };
        let participate = |id: String, t: String, who: Option<&'static str>| {
            let state = state.clone();
            async move {
                view_of(&state, &id, scope(&t, HOST, &[]), who)
                    .await
                    .map(|v| v.participate)
            }
        };
        for (mode, composer) in [
            ("public_read", true),
            ("read_link", true),
            ("public_chat", false),
        ] {
            let (id, t) = frame(mode, composer).await;
            assert_eq!(
                participate(id.clone(), t.clone(), None).await,
                Ok(false),
                "{mode} {composer}"
            );
            assert_eq!(
                code(&post_as(&state, &id, scope(&t, HOST, &[]), None, say("hi")).await),
                404,
                "{mode} {composer}"
            );
        }
        let (chat, t) = frame("public_chat", true).await;
        let headers = |extra: &[(&str, &str)]| scope(&t, HOST, extra);
        for (site, server, open) in [
            (false, false, false),
            (true, false, false),
            (false, true, false),
            (true, true, true),
        ] {
            site_sets(&state, serde_json::json!({ "guest_chat_enabled": site })).await;
            exec(
                db,
                &format!(
                    "UPDATE servers SET guest_chat_opt_in = {} WHERE name = 'rchat'",
                    i64::from(server)
                ),
            )
            .await;
            assert_eq!(
                participate(chat.clone(), t.clone(), None).await,
                Ok(open),
                "site {site}, server {server}"
            );
            let sent = post_as(&state, &chat, headers(&[]), None, say("from the frame")).await;
            assert_eq!(
                code(&sent),
                if open { 200 } else { 404 },
                "site {site}, server {server}"
            );
        }
        let first = post_as(&state, &chat, headers(&[]), None, say("first"))
            .await
            .expect("guest post");
        let session = first.session.clone().expect("a guest session");
        let again = post_as(
            &state,
            &chat,
            headers(&[("x-guest-session", &session)]),
            None,
            say("again"),
        )
        .await
        .expect("again");
        assert_eq!(
            again.message.as_ref().expect("message").author.username,
            first.message.as_ref().expect("message").author.username
        );
        assert!(crate::ws::is_guest(
            &first.message.as_ref().expect("message").author.username
        ));
        let root = first.message.as_ref().expect("message").id;
        assert_eq!(
            code(
                &post_as(
                    &state,
                    &chat,
                    headers(&[]),
                    None,
                    serde_json::json!({ "content": "x", "thread_root_id": root })
                )
                .await
            ),
            404,
            "no threads in a frame"
        );
        let account = post_as(
            &state,
            &chat,
            headers(&[]),
            Some("member"),
            say("as a member"),
        )
        .await
        .expect("member");
        assert_eq!(
            account.message.as_ref().expect("message").author.username,
            "member"
        );
        assert!(account.session.is_none());
        exec(
            db,
            &format!("UPDATE channels SET member_posts=0 WHERE id={text}"),
        )
        .await;
        for viewer in [None, Some("member")] {
            assert_eq!(
                participate(chat.clone(), t.clone(), viewer).await,
                Ok(false)
            );
            assert_eq!(
                code(&post_as(&state, &chat, headers(&[]), viewer, say("closed")).await),
                404
            );
        }
        exec(
            db,
            &format!("UPDATE channels SET member_posts=1 WHERE id={text}"),
        )
        .await;
        assert_eq!(
            code(&post_as(&state, &chat, headers(&[]), Some("outsider"), say("x")).await),
            404,
            "an account that can't send here"
        );
        let Json(_) = guest_chat::pause(
            State(state.clone()),
            Authed(mem_user("manager", false)),
            Path(first.message.as_ref().expect("message").id),
        )
        .await
        .expect("pause");
        assert_eq!(
            participate(chat.clone(), t.clone(), None).await,
            Ok(false),
            "a new guest from the same address"
        );
        let elsewhere = std::net::IpAddr::from([10, 0, 0, 2]);
        assert_eq!(
            crate::api::budget::as_client(elsewhere, participate(chat.clone(), t.clone(), None))
                .await,
            Ok(true),
            "a guest from another address"
        );
        let paused = view_of(
            &state,
            &chat,
            headers(&[("x-guest-session", &session)]),
            None,
        )
        .await
        .expect("view");
        assert!(!paused.participate, "the paused guest");
        site_sets(&state, serde_json::json!({ "widget_chat": false })).await;
        assert_eq!(
            participate(chat.clone(), t.clone(), Some("member")).await,
            Ok(false),
            "widget chat off"
        );
        assert_eq!(
            code(&post_as(&state, &chat, headers(&[]), Some("member"), say("x")).await),
            404
        );
        site_sets(&state, serde_json::json!({ "widget_chat": true })).await;
        let (members, mt) = frame("members", true).await;
        let sent = post_as(
            &state,
            &members,
            scope(&mt, HOST, &[]),
            Some("member"),
            say("members only"),
        )
        .await
        .expect("member");
        assert_eq!(
            sent.message.as_ref().expect("message").author.username,
            "member"
        );
        assert_eq!(
            code(&post_as(&state, &members, scope(&mt, HOST, &[]), None, say("x")).await),
            404,
            "a guest in a members frame"
        );
        exec(
            db,
            &format!("UPDATE channels SET restrict_send = 1 WHERE id = {text}"),
        )
        .await;
        assert_eq!(
            participate(chat.clone(), t.clone(), None).await,
            Ok(false),
            "a read-only channel"
        );
        assert_eq!(
            code(&post_as(&state, &chat, headers(&[]), None, say("x")).await),
            404
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn voice_frames_take_passwords_and_follow_guest_voice() {
        let (state, path, text, voice) = world("widget_voice").await;
        let db = &state.db;
        let chat = made(&state, config(text, "public_chat", &[HOST])).await;
        let t = ticket(&state, &chat.id, HOST, None, None)
            .await
            .expect("ticket");
        let body =
            || Json(serde_json::from_value(serde_json::json!({ "password": "x" })).expect("body"));
        assert_eq!(
            code(
                &guest_access(
                    State(state.clone()),
                    Path(chat.id.clone()),
                    scope(&t, HOST, &[]),
                    body()
                )
                .await
                .map_err(failed)
            ),
            404,
            "a chat frame"
        );
        let locate = |id: String, t: String, ids: Vec<i64>| {
            let state = state.clone();
            async move {
                let req = serde_json::from_value(serde_json::json!({ "ids": ids })).expect("ids");
                locations(
                    State(state),
                    viewer(None),
                    Path(id),
                    scope(&t, HOST, &[]),
                    Json(req),
                )
                .await
                .map(|Json(found)| found.len())
                .map_err(failed)
            }
        };
        let here = id_of(db, &format!("INSERT INTO messages(channel_id, author, content, created_at) VALUES({text}, 'member', 'here', 1) RETURNING id")).await;
        let other = id_of(db, "INSERT INTO channels(server, name, created_at) VALUES('rchat', 'other', 0) RETURNING id").await;
        let away = id_of(db, &format!("INSERT INTO messages(channel_id, author, content, created_at) VALUES({other}, 'member', 'away', 1) RETURNING id")).await;
        assert_eq!(
            locate(chat.id.clone(), t.clone(), vec![here, away]).await,
            Ok(1),
            "only its own channel"
        );

        let room = made(&state, config(voice, "voice", &[])).await;
        let t = ticket(&state, &room.id, HOST, None, None)
            .await
            .expect("ticket");
        assert_eq!(
            code(&locate(room.id.clone(), t.clone(), vec![here]).await),
            404,
            "a voice frame has no cards"
        );
        let participate = || async {
            view_of(&state, &room.id, scope(&t, HOST, &[]), None)
                .await
                .map(|v| v.participate)
        };
        assert_eq!(participate().await, Ok(true));
        assert_eq!(
            code(&post_as(&state, &room.id, scope(&t, HOST, &[]), None, say("x")).await),
            404,
            "no text in voice"
        );
        for (site, server) in [(false, true), (true, false), (false, false)] {
            site_sets(&state, serde_json::json!({ "guest_voice_enabled": site })).await;
            exec(
                db,
                &format!(
                    "UPDATE servers SET guest_voice_opt_in = {} WHERE name = 'rchat'",
                    i64::from(server)
                ),
            )
            .await;
            assert_eq!(
                participate().await,
                Ok(false),
                "site {site}, server {server}"
            );
            assert_eq!(
                view_of(&state, &room.id, scope(&t, HOST, &[]), Some("member"))
                    .await
                    .map(|v| v.participate),
                Ok(true),
                "members keep their own rights"
            );
        }

        let hash = crate::api::auth::hash_password("vault password")
            .await
            .expect("hash");
        sqlx::query("INSERT INTO servers(name, display_name, creator, password_hash, guest_voice_opt_in, created_at) VALUES('vault', 'Vault', 'manager', $1, 1, 0)")
            .bind(hash)
            .execute(db)
            .await
            .expect("vault");
        site_sets(&state, serde_json::json!({ "guest_voice_enabled": true })).await;
        add_member(db, "vault", "manager", 1, 0, 0).await;
        let vault_voice = id_of(db, "INSERT INTO channels(server, name, kind, created_at) VALUES('vault', 'booth', 'voice', 0) RETURNING id").await;
        let vault_config: WidgetConfig =
            serde_json::from_value(config(vault_voice, "voice", &[HOST])).expect("config");
        let Json(locked) = save(
            &state,
            &mem_user("manager", false),
            "vault",
            None,
            vault_config,
        )
        .await
        .expect("vault widget");
        let t = ticket(&state, &locked.id, HOST, None, None)
            .await
            .expect("ticket");
        assert_eq!(
            room_of(&state, &locked.id, scope(&t, HOST, &[]), None).await,
            404,
            "no password yet"
        );
        let wrong = guest_access(
            State(state.clone()),
            Path(locked.id.clone()),
            scope(&t, HOST, &[]),
            body(),
        )
        .await;
        assert!(wrong.is_err(), "a wrong password");
        let right = Json(
            serde_json::from_value(serde_json::json!({ "password": "vault password" }))
                .expect("body"),
        );
        let Json(granted) = guest_access(
            State(state.clone()),
            Path(locked.id.clone()),
            scope(&t, HOST, &[]),
            right,
        )
        .await
        .expect("the password");
        let grant = serde_json::to_value(&granted).expect("grant")["grant"]
            .as_str()
            .expect("a grant")
            .to_string();
        assert_eq!(
            room_of(
                &state,
                &locked.id,
                scope(&t, HOST, &[("x-guest-grant", &grant)]),
                None
            )
            .await,
            200
        );
        assert_eq!(
            view_of(
                &state,
                &locked.id,
                scope(&t, HOST, &[("x-guest-grant", &grant)]),
                None
            )
            .await
            .map(|v| v.participate),
            Ok(true)
        );
        done(state, path).await;
    }
}
