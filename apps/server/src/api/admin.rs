use crate::api::PublicSettingsExt as _;
use crate::api::SettingsExt as _;
use std::collections::HashMap;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use sqlx::Row;

use crate::api::access::subjects::{Level, ProfileChoices};
use crate::api::access::{ReportMode, not_found, report_scope, staff_message};
use crate::api::account_deletion;
use crate::api::admin_users::protection_counts::{self, AdminListedAccount};
use crate::api::controls::{ConfigRecords, Control, ROWS_SQL};
use crate::api::features::{Feature, Registration};
use crate::api::policy::{
    Builtin, CALLS, DEFAULT_SERVERS, DmCreation, FRIEND_REQUESTS, INCOMING_WEBHOOKS,
    PUBLIC_READING, Policy, SERVER_CREATORS, SERVER_SEARCH, ServerCreation, ServerJoining,
    TEMP_PASSWORD_HOURS, TempChange,
};
use crate::api::reports::forms::{self, Form, ReportForms};
use crate::api::staff_audit;
use crate::api::{
    ApiError, Authed, OkResp, Paged, ProfanitySwitch, ProfanityTarget, PublicSettings,
    STRICT_FILE_NAMES, ServerSummaryLite, UserRef, brand, check_profanity, decode_cursor,
    encode_cursor, ok, reports, upload_expiry,
};
use crate::db::{Db, User, get_user, purge_messages, recount_members, user_row};
use crate::state::AppState;
use crate::ws::WsEvent;

/// Counts of the instance and the state of its relay.
#[derive(Serialize, utoipa::ToSchema)]
#[schema(as = AdminOverview)]
pub struct Overview {
    /// Servers on the instance.
    pub server_count: i64,
    /// Accounts on the instance.
    pub user_count: i64,
    /// Accounts whose password is still a temporary one.
    pub temporary_count: i64,
    /// The STUN and TURN relay.
    pub relay: RelayStatus,
}

/// The relay this instance advertises to P2P clients.
#[derive(Serialize, utoipa::ToSchema)]
pub struct RelayStatus {
    /// Whether the instance advertises a relay.
    pub enabled: bool,
    /// Whether it relays media (TURN) and not only finds addresses (STUN).
    pub turn: bool,
    /// The relay port.
    pub port: Option<u16>,
    /// Open relay allocations, when this process runs the relay.
    pub allocations: Option<usize>,
}

fn relay_status(state: &AppState) -> RelayStatus {
    let advert = state.instance.ice.relay.as_ref();
    let local = crate::relay::status();
    RelayStatus {
        enabled: advert.is_some(),
        turn: advert.is_some_and(|r| r.turn),
        port: advert.map(|r| r.port),
        allocations: local.map(|s| s.allocations),
    }
}

#[derive(Deserialize, utoipa::IntoParams)]
pub struct AdminQuery {
    /// Rows to skip, when no `cursor` is given.
    offset: Option<i64>,
    /// Page size, 1 to 50 (default 50).
    limit: Option<i64>,
    /// Text to find in names and display names.
    q: Option<String>,
    /// The `X-Next-Cursor` of the page before.
    cursor: Option<String>,
    /// For the list of accounts: `temporary` (the password is a temporary one) or `expired`
    /// (a temporary one that has expired).
    filter: Option<String>,
    /// For the list of accounts: a required key and its state, such as `totp:overdue`.
    protection: Option<String>,
}

struct AdminPage {
    offset: i64,
    limit: i64,
    q: String,
    after: Option<String>,
}

impl AdminQuery {
    fn page(&self) -> Result<AdminPage, ApiError> {
        let AdminQuery {
            offset,
            limit,
            q,
            cursor,
            filter: _,
            protection: _,
        } = self;
        let after = match cursor.as_deref().filter(|c| !c.trim().is_empty()) {
            Some(raw) => Some(decode_cursor(raw, 1)?.remove(0)),
            None => None,
        };
        Ok(AdminPage {
            offset: offset.unwrap_or(0).clamp(0, crate::api::OFFSET_MAX),
            limit: limit.unwrap_or(50).clamp(1, 50),
            q: q.as_deref().unwrap_or("").trim().to_lowercase(),
            after,
        })
    }
}

async fn name_page(
    db: &crate::db::Db,
    sql: &str,
    first: &str,
    page: &AdminPage,
    extra: &[&str],
) -> Result<(Vec<sqlx::any::AnyRow>, Option<String>), ApiError> {
    let AdminPage {
        offset,
        limit,
        q: _,
        after,
    } = page;
    let mut query = match after {
        Some(after) => sqlx::query(sqlx::AssertSqlSafe(format!(
            "{sql} AND {first} > $2 ORDER BY {first} LIMIT $3"
        )))
        .bind(first_bind(page))
        .bind(after)
        .bind(limit + 1),
        None => sqlx::query(sqlx::AssertSqlSafe(format!(
            "{sql} ORDER BY {first} LIMIT $2 OFFSET $3"
        )))
        .bind(first_bind(page))
        .bind(limit + 1)
        .bind(offset),
    };
    for value in extra {
        query = query.bind(*value);
    }
    let mut rows = query.fetch_all(db).await?;
    let more = rows.len() as i64 > *limit;
    rows.truncate(*limit as usize);
    let next = match (more, rows.last()) {
        (true, Some(r)) => Some(encode_cursor(&[&r.try_get::<String, _>(0)?])),
        _ => None,
    };
    Ok((rows, next))
}

fn first_bind(page: &AdminPage) -> String {
    like_pattern(&page.q, is_fuzzy(&page.q))
}

pub fn fuzzy_match(q: &str, name: &str) -> bool {
    let (q, name) = (q.to_lowercase(), name.to_lowercase());
    let mut rest = name.as_str();
    name.contains(&q)
        || q.chars().all(|c| match rest.find(c) {
            Some(i) => {
                rest = &rest[i + c.len_utf8()..];
                true
            }
            None => false,
        })
}

/// Whether a row found by a `like_pattern` search matches `q` by name or display name. A fuzzy
/// pattern only narrows the rows, so those are checked again here.
pub(crate) fn name_hit(q: &str, fuzzy: bool, name: &str, display_name: &str) -> bool {
    !fuzzy || fuzzy_match(q, name) || fuzzy_match(q, display_name)
}

pub(crate) fn is_fuzzy(q: &str) -> bool {
    !q.is_empty() && q.chars().count() <= 8
}

pub(crate) fn like_pattern(q: &str, fuzzy: bool) -> String {
    let mut p = String::from("%");
    for c in q.chars() {
        if matches!(c, '%' | '_' | '\\') {
            p.push('\\');
        }
        p.push(c);
        if fuzzy {
            p.push('%');
        }
    }
    if !fuzzy {
        p.push('%');
    }
    p
}

/// Request body of `POST /api/v1/admin/ban`.
#[derive(Deserialize, utoipa::ToSchema)]
#[schema(as = AdminBanReq)]
pub struct BanReq {
    /// The account to ban, case-insensitive.
    username: String,
}

/// The profanity filter targets to change. A target left out stays as it is.
#[derive(Clone, Copy, Deserialize, Default, utoipa::ToSchema)]
pub struct ProfanityTargetsPatch {
    /// Whether the filter checks messages.
    messages: Option<bool>,
    /// Whether the filter checks links.
    links: Option<bool>,
    /// Whether the filter checks usernames.
    usernames: Option<bool>,
    /// Whether the filter checks server names.
    server_names: Option<bool>,
    /// Whether the filter checks channel names.
    channel_names: Option<bool>,
    /// Whether the filter checks role names.
    role_names: Option<bool>,
    /// Whether the filter checks file names.
    file_names: Option<bool>,
    /// Whether the filter checks bios.
    bios: Option<bool>,
    /// Whether the filter checks channel topics.
    channel_topics: Option<bool>,
    /// Whether the filter checks category names.
    category_names: Option<bool>,
}

impl ProfanityTargetsPatch {
    fn get(&self, switch: ProfanitySwitch) -> Option<bool> {
        let ProfanityTargetsPatch {
            messages,
            links,
            usernames,
            server_names,
            channel_names,
            role_names,
            file_names,
            bios,
            channel_topics,
            category_names,
        } = *self;
        match switch {
            ProfanitySwitch::Messages => messages,
            ProfanitySwitch::Links => links,
            ProfanitySwitch::Usernames => usernames,
            ProfanitySwitch::ServerNames => server_names,
            ProfanitySwitch::ChannelNames => channel_names,
            ProfanitySwitch::RoleNames => role_names,
            ProfanitySwitch::FileNames => file_names,
            ProfanitySwitch::Bios => bios,
            ProfanitySwitch::ChannelTopics => channel_topics,
            ProfanitySwitch::CategoryNames => category_names,
        }
    }
}

/// An overdue site admin can repair the requirements only if there is no admin who
/// can already use the site. Other admin endpoints use the regular account extractor.
pub(crate) struct RepairAdmin {
    pub(crate) user: User,
    limited: Option<ApiError>,
}

impl axum::extract::FromRequestParts<AppState> for RepairAdmin {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &AppState,
    ) -> Result<Self, ApiError> {
        use super::two_factor::requirements::{access, admin_facts, controls, refusal};
        let super::SetupUser(user) = super::SetupUser::from_request_parts(parts, state).await?;
        let evaluation = access(&state.db, &user, state.clock.unix())
            .await
            .map_err(super::auth_unavailable)?;
        let limited = refusal(&evaluation);
        if let Some(error) = limited {
            if user.staff().is_none() {
                return Err(error);
            }
            let settings = super::Settings::cached(&state.db).await;
            let rules = controls(&settings);
            let mut conn = state.db.acquire().await?;
            let admins = admin_facts(&mut conn, settings.password_login, &state.sso.config).await?;
            if admins
                .iter()
                .any(|a| rchat_identity::protections::usable_admin(&rules, a, &[]))
            {
                return Err(error);
            }
            return Ok(Self {
                user,
                limited: Some(error),
            });
        }
        Ok(Self {
            user,
            limited: None,
        })
    }
}

pub(crate) async fn repair_config(
    state: State<AppState>,
    admin: RepairAdmin,
) -> Result<Json<ConfigView>, ApiError> {
    get_config(state, Authed(admin.user)).await
}

pub(crate) async fn repair_settings(
    State(state): State<AppState>,
    admin: RepairAdmin,
    Json(req): Json<SettingsPatch>,
) -> Result<Json<PublicSettings>, ApiError> {
    match admin.limited {
        None => patch_settings(State(state), Authed(admin.user), Json(req)).await,
        Some(error) => apply_settings(state, admin.user, req, Some(error)).await,
    }
}

/// Request body of `PATCH /api/v1/admin/settings`: the settings to change. A field left out stays
/// as it is.
#[derive(Deserialize, utoipa::ToSchema)]
pub struct SettingsPatch {
    /// Master switch of the profanity filter. Off by default (`PROFANITY_FILTER`). When on, content
    /// matching a target in `profanity_targets` is rejected with 400 `Content blocked by profanity
    /// filter`.
    profanity_filter: Option<bool>,
    /// Which texts the filter checks while `profanity_filter` is on.
    #[serde(default)]
    profanity_targets: ProfanityTargetsPatch,
    /// While the filter checks `file_names`: file names, and file names in the paths of links in
    /// any checked text, are also read whole, like message text. Off by default
    /// (`PROFANITY_STRICT_FILE_NAMES`): a known extension is read apart from the name before it.
    #[serde(default)]
    profanity_strict_file_names: Option<bool>,
    /// Link previews: the server fetches page metadata for links in messages.
    asset_previews: Option<bool>,
    /// File uploads through `POST /api/v1/media`.
    asset_uploads: Option<bool>,
    /// Peer-to-peer attachments: files hosted by the sender's browser, without a size limit. With
    /// this and `asset_uploads` off the instance is text only: messages carrying any attachment are
    /// rejected and existing ones are no longer offered.
    p2p_attachments: Option<bool>,
    /// Guest access: reading servers without an account.
    guests_enabled: Option<bool>,
    /// Outgoing webhooks: servers may have the instance POST signed event payloads to URLs their
    /// managers choose. Off by default (`OUTGOING_WEBHOOKS`); while off, nothing is queued or sent
    /// and outgoing webhooks cannot be created.
    #[serde(default)]
    outgoing_webhooks: Option<bool>,
    /// Allow each person to enable background notifications on their devices.
    push: Option<bool>,
    /// Permit remote notifications through this operator's configured Apple and Google mobile applications.
    push_mobile: Option<bool>,
    /// Whether devices may opt into a message preview.
    push_allow_previews: Option<bool>,
    /// Permit generic wake requests from an opted-in account's authenticated peer contacts.
    push_peer_wakes: Option<bool>,
    /// Maximum signed wake requests per peer per minute.
    push_per_peer_minute: Option<i64>,
    /// Allowed public HTTPS browser relay origins, separated by commas. Empty allows any public relay.
    push_services: Option<String>,
    /// Optional mailto or HTTPS operator contact for a Web Push relay.
    push_vapid_subject: Option<String>,
    /// Per-kind JSON delivery overrides. Each value has ttl in seconds and urgency.
    push_delivery_policies: Option<String>,
    /// Default lifetime of an alert, in seconds.
    push_alert_ttl: Option<i64>,
    /// Lifetime of an incoming call notification, in seconds.
    push_ring_ttl: Option<i64>,
    /// Total padded Web Push record size, in bytes.
    push_payload_bytes: Option<i64>,
    /// Maximum notifications an account can send to its devices in one minute.
    push_per_account_minute: Option<i64>,
    /// Maximum device registrations per account.
    push_devices_per_account: Option<i64>,
    /// Reports to a server's moderators.
    server_reports: Option<bool>,
    /// Reports to the instance.
    instance_reports: Option<bool>,
    /// Embeddable widgets.
    widgets: Option<bool>,
    /// Sending from widgets, and Quick join.
    widget_chat: Option<bool>,
    /// Server managers may choose a custom code for their server link.
    vanity_links: Option<bool>,
    /// Custom invite codes unavailable to server managers, with optional trailing *.
    vanity_codes_blocked: Option<Vec<String>>,
    /// Site permission for servers to opt in to guest chat.
    guest_chat_enabled: Option<bool>,
    /// Site permission for servers to opt in to guest voice.
    guest_voice_enabled: Option<bool>,
    /// Read-only widget links.
    widget_read_links: Option<bool>,
    /// Widgets for P2P servers through the instance's bridge. Off by default.
    widget_bridge: Option<bool>,
    /// End-to-end encryption. Off by default.
    e2ee: Option<bool>,
    /// The compliance archive in new encrypted spaces. Off by default.
    e2ee_compliance: Option<bool>,
    /// Setting and resetting backup phrases.
    backup_phrase: Option<bool>,
    /// Setting up authenticator codes.
    two_factor: Option<bool>,
    /// Let accounts connect applications.
    oauth_provider: Option<bool>,
    /// Allow individually approved applications to request site administration permission.
    application_admin_scope: Option<bool>,
    /// Let people grant applications access to selected encrypted chats.
    application_encrypted_access: Option<bool>,
    /// Allow local accounts to adopt client metadata from HTTPS addresses.
    application_metadata_documents: Option<bool>,
    /// Who can approve sign-in to RChat from another device.
    device_sign_in: Option<super::policy::DeviceSignIn>,
    /// Who can create proxy applications for protected sites.
    proxy_apps: Option<super::policy::ProxyApps>,
    /// Everyone, nobody or the people and role holders on the registrants list.
    application_registration: Option<ServerCreation>,
    /// Usernames and server:role pairs for limited application registration.
    application_registrants: Option<Vec<String>>,
    /// Creating and using personal tokens.
    personal_tokens: Option<bool>,
    /// Allow personal tokens without an expiry.
    personal_tokens_never_expire: Option<bool>,
    /// Uploads of P2P backups (`PUT /api/v1/me/p2p_backup/{ik}`). Off: uploads answer 404; stored
    /// backups can still be read and deleted.
    p2p_backup: Option<bool>,
    /// P2P servers in server search. Off by default.
    p2p_listings: Option<bool>,
    /// Changing display names.
    display_names: Option<bool>,
    /// The tour for new accounts.
    onboarding: Option<bool>,
    /// Default for password sign-in and password creation. Access profiles and
    /// individual account settings may override this value.
    password_login: Option<bool>,
    /// Calls through the instance's media server when it runs (`sfu` in `GET /api/v1/instance`).
    /// Off by default.
    sfu: Option<bool>,
    /// Peer-to-peer servers and conversations in the app this instance serves. Off: the app hides
    /// them, and `POST /api/v1/identity/p2p_binding` and P2P backup uploads answer 404. Data on
    /// devices and stored backups are kept.
    p2p: Option<bool>,
    /// Adding other instances in the web app this instance serves. Only that app reads it: the
    /// desktop and mobile apps and other web apps ignore it, and it gates no endpoint.
    client_other_instances: Option<bool>,
    /// Server profiles: a name, avatar, banner and description per server.
    server_profiles: Option<bool>,
    /// The documentation site at `/docs`.
    docs: Option<bool>,
    /// Downloading channel and DM histories for offline use.
    bulk: Option<bool>,
    /// Scheduled messages this site sends for people later.
    scheduled_messages: Option<bool>,
    /// Running requests from the docs as the app's accounts.
    interactive_docs: Option<bool>,
    /// Member lists: who is in a server, their presence and mention suggestions.
    member_lists: Option<bool>,
    /// Uploaded profile pictures.
    profile_pictures: Option<bool>,
    /// Animated profile and server pictures.
    animated_profile_pictures: Option<bool>,
    /// The GIF picker.
    gifs: Option<bool>,
    /// Custom embed cards may be attached to new messages.
    custom_embeds: Option<bool>,
    /// Start threads and add replies.
    threads: Option<bool>,
    /// Start threads and add replies in direct messages.
    dm_threads: Option<bool>,
    /// Quote another message when replying.
    replies: Option<bool>,
    /// Copy messages to another channel or direct message.
    forwarding: Option<bool>,
    /// Allow publishing from announcement channels and following between servers.
    following: Option<bool>,
    /// Server onboarding: rules, questions and waiting for people who join a server.
    server_onboarding: Option<bool>,
    /// Automations of servers.
    automations: Option<bool>,
    /// Schedule stages and request reminders in rooms.
    room_events: Option<bool>,
    /// Hosted apps and shared records in servers.
    workspace_apps: Option<bool>,
    /// Owner-approved links between apps on this site.
    app_links: Option<bool>,
    /// Allow approved remote accounts to use server apps through their own instance.
    apps_remote: Option<bool>,
    /// Reminders this site holds for people.
    reminders: Option<bool>,
    /// Fun effects in the app: seasonal rain, confetti and easter eggs.
    fun_effects: Option<bool>,
    /// Moving to another device through this site.
    device_move: Option<bool>,
    /// Whether the API asks for a proof-of-work trust token.
    pow: Option<bool>,
    /// Whether browsers solve the puzzle before the site's pages load.
    pow_pages: Option<bool>,
    /// Add emoji reactions to messages.
    reactions: Option<bool>,
    /// Pin messages to a channel or direct message.
    pins: Option<bool>,
    /// Create polls and vote in them.
    polls: Option<bool>,
    /// Notify a channel with @everyone or @here.
    mention_everyone: Option<bool>,
    /// Edit the text of a sent message.
    edits: Option<bool>,
    /// Show who is typing.
    typing: Option<bool>,
    /// Share a camera in calls and voice channels.
    video: Option<bool>,
    /// Share a screen and its audio in calls and voice channels.
    screen_share: Option<bool>,
    /// Find messages by their text, author, channel or date.
    message_search: Option<bool>,
    /// Allow hosted profile posts, subject to account permissions and visibility rules.
    profile_posts: Option<bool>,
    /// Allow guests to read eligible public posts when the author permits guest viewing.
    /// Guests cannot publish or interact with posts.
    guest_posts: Option<bool>,
    /// Allow authors to choose a public audience for profile posts.
    public_posts: Option<bool>,
    /// Allow media attachments on profile posts.
    post_media: Option<bool>,
    /// Offer RSS feeds of public posts that guests may read.
    post_rss: Option<bool>,
    /// Allow accounts to follow authors of profile posts.
    post_follows: Option<bool>,
    /// Allow replies to profile posts.
    post_replies: Option<bool>,
    /// Allow accounts to boost posts within the original audience.
    post_boosts: Option<bool>,
    /// Allow accounts to mark profile posts as favorites.
    post_favorites: Option<bool>,
    /// Offer timelines of profile posts the viewer may read.
    social_feed: Option<bool>,
    /// Allow viewers to choose personalized ordering for their timelines.
    social_ranking: Option<bool>,
    /// Allow recommendations from authors who opt in to discovery.
    recommendations: Option<bool>,
    /// Allow ActivityPub on this site. Off by default. Accounts must opt in, and
    /// authors must explicitly choose each eligible public post to share.
    activitypub: Option<bool>,
    /// Allow video on profile posts when `post_media` is on.
    post_video: Option<bool>,
    /// Allow audio on profile posts when `post_media` is on.
    post_audio: Option<bool>,
    /// Allow tags and topics on profile posts.
    post_tags: Option<bool>,
    /// Allow searching visible profile posts. Topic discovery also requires `post_tags`.
    post_search: Option<bool>,
    /// Allow polls in profile posts.
    post_polls: Option<bool>,
    /// Allow notifications about profile posts and interactions.
    post_notices: Option<bool>,
    /// Allow private bookmarks of profile posts.
    post_bookmarks: Option<bool>,
    /// Who may create an account with a password: `open`, `sso` (only through single sign-on) or
    /// `closed`. `POST /api/v1/auth/register` answers 404 unless it is `open` and `password_login`
    /// is on.
    registration: Option<Registration>,
    /// Longest upload expiry a server may choose, in days: 1 to 365, or 0 for no cap (servers may
    /// then also keep files until they are removed). Longer choices are shortened to it. 0 by
    /// default (`UPLOAD_EXPIRY_MAX_DAYS`).
    upload_expiry_max_days: Option<i64>,
    /// Maximum live follows into each channel. Zero sets no site limit.
    follows_per_channel: Option<i64>,
    /// Maximum publishes per channel with followers each minute. Zero sets no limit.
    follow_publishes_per_minute: Option<i64>,
    /// How many sources one server can follow. Zero sets no limit.
    follows_per_server: Option<i64>,
    /// How many channels may follow one announcement channel. Zero sets no limit.
    followers_per_channel: Option<i64>,
    /// How many copies and edits arrive in one channel each minute. Zero sets no limit.
    follow_deliveries_per_minute: Option<i64>,
    /// How many announcement deliveries may wait across this site. Zero sets no limit.
    follow_queue_max: Option<i64>,
    /// Who may create servers: `everyone`, `nobody` or `some` (listed accounts and role holders;
    /// the list is not public). `POST /api/v1/servers` answers 404 to everyone else. Existing
    /// servers are not affected.
    server_creation: Option<ServerCreation>,
    /// Usernames that may create servers while `server_creation` is `listed`.
    server_creators: Option<Vec<String>>,
    /// How people get into servers by themselves: `everyone`, `invites` (only with a server
    /// password or a ticket: without one, every name gets the answers of a password-protected
    /// server) or `nobody` (joining and guest access requests answer 404). Members stay. Reading
    /// follows it: under `invites` and `nobody` a server without a password is closed to everyone
    /// who is not a member, like a password-protected one, and server search leaves it out. Under
    /// `nobody` a request without a password is not asked for one: it gets the 404 of a wrong
    /// password.
    server_joining: Option<ServerJoining>,
    /// Exchange calls with other instances. When off, queued items wait.
    fed: Option<bool>,
    /// Only exchange calls with instances allowed for the service.
    fed_allowlist: Option<bool>,
    /// Request and serve invite previews across instances.
    fed_invites: Option<bool>,
    /// Request and serve profiles across instances, subject to each person's privacy settings.
    fed_profiles: Option<bool>,
    /// Accept reports from other instances. Sending reports is independent.
    fed_reports: Option<bool>,
    /// Search for and list public servers across instances.
    fed_directory: Option<bool>,
    /// Which instances may send members to participating servers.
    fed_servers_in: Option<rchat_wire::FedServerMode>,
    /// Which instances our accounts may join servers on.
    fed_servers_out: Option<rchat_wire::FedServerMode>,
    /// Which instances may share server copies with this instance.
    fed_servers_hold: Option<rchat_wire::FedServerMode>,
    /// Server search. Off: `GET /api/v1/server_search` answers 404.
    server_search: Option<bool>,
    /// Who may start a direct conversation: `everyone`, `friends` (only with a friend) or `nobody`.
    /// `POST /api/v1/dms` answers 404 for a conversation it would have to create; conversations
    /// that exist, and the self DM, keep working.
    dm_creation: Option<DmCreation>,
    /// New friend requests. Off: `POST /api/v1/friends/requests` answers 404, except that it still
    /// accepts a request the other user sent. Pending requests can be accepted or denied, and
    /// friends stay.
    friend_requests: Option<bool>,
    /// Whether servers can be read by people who aren't members: a server is readable by its name
    /// when its own `public_read` is `true`, or `null` while the server has no password and
    /// `server_joining` is `everyone`. Off: no server is, whatever its option says, and `PATCH
    /// /api/v1/servers/{name}` refuses `public_read: true` with reason `off_site`.
    public_reading: Option<bool>,
    /// Keys of the servers new accounts join, in order.
    default_servers: Option<Vec<String>>,
    /// Voice channels and DM calls that run through the instance. Off: joining a voice channel and
    /// starting or accepting a call are refused with a WebSocket `error` frame whose `reason` is
    /// `off_site` with control `calls`, and running calls end. Voice channels stay. P2P calls
    /// follow `p2p` instead.
    calls: Option<bool>,
    /// Incoming webhooks. Off: creating one, resetting its token and every request to a webhook URL
    /// (`/api/v1/webhooks/{id}/{token}`) answer 404 `Not found` with reason `off_site` and control
    /// `incoming_webhooks`. Existing webhooks stay, are still listed, and work again when it is
    /// back on.
    incoming_webhooks: Option<bool>,
    /// Who may see an account's profile (its description, banner color and creation time):
    /// `everyone`, `public_servers` (everyone, for an account in a server anyone can read; others
    /// as `shared`) or `shared` (people who share a server, a direct conversation the account wrote
    /// in or a friendship with it). `shared` by default (`PROFILE_VISIBILITY`). Never `friends`,
    /// which only an account chooses for itself (`profile` in `GET /api/v1/me/privacy`).
    profile_visibility: Option<Level>,
    /// What an account's own `profile` choice does: `any` (it applies, wider or narrower than
    /// `profile_visibility`), `narrower` (only a narrower one applies; a wider one acts as no
    /// choice) or `site` (every account follows `profile_visibility`; choices are kept). `any` by
    /// default (`PROFILE_CHOICES`).
    profile_choices: Option<ProfileChoices>,
    /// What an account that signed in with a temporary password must do: `required` (its sessions
    /// can only change the password, read the account and sign out; everything else answers 403
    /// `Change your password first`) or `encouraged` (it works as usual until the temporary
    /// password expires, then as under `required`). `required` by default (`TEMP_PASSWORD_CHANGE`).
    password_change: Option<TempChange>,
    /// How much of each sign-in address to retain.
    session_addresses: Option<super::sessions::AddressPolicy>,
    /// How many hours a new temporary password signs in for: 1 to 720, or 0 for no expiry. 72 by
    /// default (`TEMP_PASSWORD_HOURS`). A temporary password keeps the expiry it was issued with.
    temp_password_hours: Option<i64>,
    /// Days a device can skip the authenticator code: 0 to 90, 0 for never. 30 by default
    /// (`TWO_FACTOR_REMEMBER_DAYS`).
    two_factor_remember_days: Option<i64>,
    /// Who must use authenticator codes: `off`, `admins` or `everyone`.
    protection_totp: Option<super::policy::ProtectionScope>,
    /// Hours to set up authenticator codes once required, 0 to 720.
    protection_totp_grace_hours: Option<i64>,
    /// Who must save a backup phrase: `off`, `admins` or `everyone`.
    protection_backup_phrase: Option<super::policy::ProtectionScope>,
    /// Hours to save a backup phrase once required, 0 to 720.
    protection_backup_phrase_grace_hours: Option<i64>,
    /// The name of this instance.
    instance_name: Option<String>,
    /// The name the app shows for itself.
    app_name: Option<String>,
    /// The short name of the app, for home screens.
    app_short_name: Option<String>,
    /// The text of the About section.
    brand_about: Option<String>,
    /// The links of the About section.
    brand_links: Option<Vec<brand::Link>>,
    /// A note shown on the sign-in page.
    login_note: Option<String>,
    /// The instances the app suggests when adding one.
    instance_suggestions: Option<brand::Suggestions>,
}

/// The stored form of `word` for the choice control `key`. A word the control does not take is
/// refused as an invalid value of `key`.
fn stored_choice(key: &str, word: &str) -> Result<String, ApiError> {
    Control::find(key)
        .ok_or_else(not_found)?
        .parse(word)
        .map_err(|expected| ApiError::invalid(format!("{key}: {expected}"), key))
}

/// The site admin making a request to an admin route, decided by `SiteAdmin::of`. Everyone
/// else gets the uniform 404, the answer of a route that is not there.
pub struct SiteAdmin(User);

impl SiteAdmin {
    /// `user` when it is the site admin.
    pub fn of(user: User) -> Result<SiteAdmin, ApiError> {
        match user.staff() {
            Some(_) => Ok(SiteAdmin(user)),
            None => Err(not_found()),
        }
    }

    pub fn user(&self) -> &User {
        &self.0
    }

    pub fn into_user(self) -> User {
        self.0
    }

    pub fn staff(&self) -> crate::db::Staff<'_> {
        self.0.staff().expect("a site admin holds instance powers")
    }
}

/// Get the instance settings
///
/// The instance-wide feature switches clients need to adapt their UI: profanity filter, its
/// targets and how it reads file names, link previews, uploads, P2P attachments, guest access,
/// outgoing webhooks, reports, widgets, encryption, backup phrases, P2P backups, display names,
/// onboarding, password sign-in and sign-up, the media server, P2P, whether the web app this instance
/// serves offers other instances, who may create servers, how people join them, whether
/// they can be searched, who may start direct conversations, whether friend requests are
/// on, whether servers can be readable by people who aren't members, the servers a guest
/// starts in (`guest_servers`), whether the built-in server is kept, who may see profiles and
/// what accounts may choose for their own. The profile post, timeline and ActivityPub
/// switches describe site permissions. Account preferences and post visibility still apply.
/// A switched-off feature's endpoints answer 404, except that
/// uploads, P2P attachments and outgoing webhooks answer 403, guests get 401 while guest
/// access is off, and `client_other_instances` gates no endpoint. No authentication. Values
/// may lag a change by up to 5 seconds per server process; live changes also arrive as the
/// `settings_changed` WebSocket event. General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/settings", tag = "Instance", responses((status = 200, description = "Site-wide switches: profanity filter (master switch `profanity_filter` plus per-target `profanity_targets` and `profanity_strict_file_names`), link previews, uploads, P2P attachments, guest access, outgoing webhooks, reports, widgets, encryption, backup phrases, P2P backups, display names, onboarding, password sign-in, the media server, P2P, other instances in this instance's web app, `registration`, `server_creation`, `server_joining`, `server_search`, `dm_creation`, `friend_requests`, `public_reading`, `guest_servers`, `builtin_server`, `profile_visibility` and `profile_choices`", body = PublicSettings), (status = 429, description = "Too many requests in the general bucket", body = crate::api::ApiErrorBody)), security(()))]
pub(crate) async fn get_settings(State(state): State<AppState>) -> Json<PublicSettings> {
    let site = PublicSettings::cached(&state.db).await;
    Json(crate::infrastructure::domains::public_settings(&state, site).await)
}

/// Change the instance settings
///
/// Changes the switches and choices given and leaves the others as they are. Each change is
/// noted in the instance audit log and reaches every connection as `settings_changed`. A
/// setting pinned by the server or managed in the config file is refused. Enabling
/// recommendations or ActivityPub leaves each account's consent unchanged.
/// Turning `e2ee` on makes the encryption delivery keys when they are missing
/// (`e2ee_ds_key` of `GET /api/v1/instance`). General rate-limit bucket.
#[utoipa::path(patch, path = "/api/v1/admin/settings", tag = "Admin", operation_id = "admin_patch_settings", request_body = SettingsPatch, responses((status = 200, description = "The settings after the change", body = PublicSettings), (status = 400, description = "A value a setting does not take, a name the profanity filter refuses, a setting the server configuration pins, `e2ee_compliance` turned on while no compliance service runs (`The compliance service is not running`, reason `service`), or malformed JSON (plain-text framework error)", body = crate::api::ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = crate::api::ApiErrorBody), (status = 404, description = "`Not found`: the caller is not a site administrator", body = crate::api::ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn patch_settings(
    State(state): State<AppState>,
    Authed(user): Authed,
    Json(req): Json<SettingsPatch>,
) -> Result<Json<PublicSettings>, ApiError> {
    apply_settings(state, user, req, None).await
}

async fn apply_settings(
    state: AppState,
    user: User,
    req: SettingsPatch,
    limited: Option<ApiError>,
) -> Result<Json<PublicSettings>, ApiError> {
    let user = SiteAdmin::of(user)?.into_user();
    let SettingsPatch {
        profanity_filter,
        profanity_targets,
        profanity_strict_file_names,
        asset_previews,
        asset_uploads,
        p2p_attachments,
        guests_enabled,
        outgoing_webhooks,
        push,
        push_allow_previews,
        push_mobile,
        push_peer_wakes,
        push_per_peer_minute,
        push_services,
        push_vapid_subject,
        push_delivery_policies,
        push_alert_ttl,
        push_ring_ttl,
        push_payload_bytes,
        push_per_account_minute,
        push_devices_per_account,
        server_reports,
        instance_reports,
        widgets,
        widget_chat,
        vanity_links,
        vanity_codes_blocked,
        guest_chat_enabled,
        guest_voice_enabled,
        widget_read_links,
        widget_bridge,
        e2ee,
        e2ee_compliance,
        backup_phrase,
        two_factor,
        oauth_provider,
        application_admin_scope,
        application_encrypted_access,
        application_metadata_documents,
        personal_tokens,
        personal_tokens_never_expire,
        p2p_backup,
        p2p_listings,
        display_names,
        onboarding,
        password_login,
        sfu,
        p2p,
        client_other_instances,
        server_profiles,
        docs,
        bulk,
        scheduled_messages,
        interactive_docs,
        member_lists,
        profile_pictures,
        animated_profile_pictures,
        gifs,
        custom_embeds,
        threads,
        dm_threads,
        replies,
        forwarding,
        following,
        server_onboarding,
        automations,
        room_events,
        workspace_apps,
        app_links,
        apps_remote,
        reminders,
        fun_effects,
        device_move,
        pow,
        pow_pages,
        reactions,
        pins,
        polls,
        mention_everyone,
        edits,
        typing,
        video,
        screen_share,
        message_search,
        profile_posts,
        guest_posts,
        public_posts,
        post_media,
        post_rss,
        post_follows,
        post_replies,
        post_boosts,
        post_favorites,
        social_feed,
        social_ranking,
        recommendations,
        activitypub,
        post_video,
        post_audio,
        post_tags,
        post_search,
        post_polls,
        post_notices,
        post_bookmarks,
        registration,
        upload_expiry_max_days,
        follows_per_channel,
        follow_publishes_per_minute,
        follows_per_server,
        followers_per_channel,
        follow_deliveries_per_minute,
        follow_queue_max,
        server_creation,
        device_sign_in,
        proxy_apps,
        application_registration,
        application_registrants,
        server_creators,
        server_joining,
        fed,
        fed_allowlist,
        fed_invites,
        fed_profiles,
        fed_reports,
        fed_directory,
        fed_servers_in,
        fed_servers_out,
        fed_servers_hold,
        server_search,
        dm_creation,
        friend_requests,
        public_reading,
        default_servers,
        calls,
        incoming_webhooks,
        profile_visibility,
        profile_choices,
        password_change,
        session_addresses,
        temp_password_hours,
        two_factor_remember_days,
        protection_totp,
        protection_totp_grace_hours,
        protection_backup_phrase,
        protection_backup_phrase_grace_hours,
        instance_name,
        app_name,
        app_short_name,
        brand_about,
        brand_links,
        login_note,
        instance_suggestions,
    } = req;
    let mut branded: Vec<(&str, String)> = Vec::new();
    for (key, text) in [
        (brand::INSTANCE_NAME, instance_name),
        (brand::APP_NAME, app_name),
        (brand::SHORT_NAME, app_short_name),
        (brand::ABOUT, brand_about),
        (brand::LOGIN_NOTE, login_note),
    ] {
        if let Some(text) = text {
            branded.push((key, brand_value(&state, key, &text).await?));
        }
    }
    if let Some(links) = brand_links {
        for link in &links {
            check_profanity(&state.db, ProfanityTarget::ServerNames, &link.label).await?;
        }
        let stored = brand::clean_links(links).map_err(|expected| {
            ApiError::invalid(format!("{}: {expected}", brand::LINKS), brand::LINKS)
        })?;
        branded.push((brand::LINKS, stored));
    }
    if let Some(suggestions) = instance_suggestions {
        for suggestion in &suggestions.list {
            check_profanity(&state.db, ProfanityTarget::ServerNames, &suggestion.label).await?;
        }
        let stored = brand::clean_suggestions(suggestions).map_err(|expected| {
            ApiError::invalid(
                format!("{}: {expected}", brand::SUGGESTIONS),
                brand::SUGGESTIONS,
            )
        })?;
        branded.push((brand::SUGGESTIONS, stored));
    }
    {
        use rchat_settings::items as st;
        for (value, item, field) in [
            (
                temp_password_hours,
                &st::TEMP_PASSWORD_HOURS,
                TEMP_PASSWORD_HOURS,
            ),
            (
                two_factor_remember_days,
                &st::TWO_FACTOR_REMEMBER_DAYS,
                super::REMEMBER_DAYS,
            ),
            (
                protection_totp_grace_hours,
                &st::PROTECTION_TOTP_GRACE_HOURS,
                super::policy::ProtectionScope::TOTP_GRACE,
            ),
            (
                protection_backup_phrase_grace_hours,
                &st::PROTECTION_BACKUP_PHRASE_GRACE_HOURS,
                super::policy::ProtectionScope::PHRASE_GRACE,
            ),
            (
                follows_per_server,
                &st::FOLLOWS_PER_SERVER,
                "follows_per_server",
            ),
            (
                followers_per_channel,
                &st::FOLLOWERS_PER_CHANNEL,
                "followers_per_channel",
            ),
            (
                follow_deliveries_per_minute,
                &st::FOLLOW_DELIVERIES_PER_MINUTE,
                "follow_deliveries_per_minute",
            ),
            (follow_queue_max, &st::FOLLOW_QUEUE_MAX, "follow_queue_max"),
            (
                follow_publishes_per_minute,
                &st::FOLLOW_PUBLISHES_PER_MINUTE,
                "follow_publishes_per_minute",
            ),
            (
                follows_per_channel,
                &st::FOLLOWS_PER_CHANNEL,
                "follows_per_channel",
            ),
            (
                upload_expiry_max_days,
                &st::UPLOAD_EXPIRY_MAX_DAYS,
                "upload_expiry_max_days",
            ),
        ] {
            let (least, most) = (item.min(), item.max());
            if value.is_some_and(|n| !(least..=most).contains(&n)) {
                return Err(ApiError::invalid(
                    format!("Choose a value from {least} to {most}"),
                    field,
                ));
            }
        }
    }
    let names = |key: &'static str, entries: Vec<String>| {
        if entries
            .iter()
            .any(|e| e.trim().is_empty() || e.contains(','))
        {
            return Err(ApiError::invalid(
                format!(
                    "{key}: expected up to {} usernames or server:role entries",
                    crate::api::controls::NAMES_MAX
                ),
                key,
            ));
        }
        Control::find(key)
            .ok_or_else(not_found)?
            .parse(&entries.join(","))
            .map_err(|expected| ApiError::invalid(format!("{key}: {expected}"), key))
    };
    let creators = server_creators
        .map(|entries| names(SERVER_CREATORS, entries))
        .transpose()?;
    let registrants = application_registrants
        .map(|entries| names(super::policy::APPLICATION_REGISTRANTS, entries))
        .transpose()?;
    let blocked_codes = vanity_codes_blocked
        .map(|entries| {
            let key = "vanity_codes_blocked";
            if entries
                .iter()
                .any(|entry| entry.trim().is_empty() || entry.contains(','))
            {
                return Err(ApiError::invalid(
                    "Enter one invite code or prefix per entry",
                    key,
                ));
            }
            Control::find(key)
                .ok_or_else(not_found)?
                .parse(&entries.join(","))
                .map_err(|why| ApiError::invalid(why, key))
        })
        .transpose()?;
    let defaults = match default_servers {
        Some(entries) => {
            let stored = match entries
                .iter()
                .any(|e| e.trim().is_empty() || e.contains(','))
            {
                true => None,
                false => crate::api::controls::parse_servers(&entries.join(",")),
            };
            Some(stored.ok_or_else(|| {
                ApiError::invalid(
                    format!(
                        "{DEFAULT_SERVERS}: expected up to {} server names",
                        crate::api::controls::SERVERS_MAX
                    ),
                    DEFAULT_SERVERS,
                )
            })?)
        }
        None => None,
    };
    let visibility = profile_visibility
        .map(|level| stored_choice(Level::KEY, level.as_str()))
        .transpose()?;
    let choices = profile_choices
        .map(|choices| stored_choice(ProfileChoices::KEY, choices.as_str()))
        .transpose()?;
    macro_rules! named {
        ($($field:ident),+ $(,)?) => {
            [$((stringify!($field), $field)),+]
        };
    }
    let features: [(&str, Option<bool>); Feature::ALL.len()] = named![
        server_reports,
        instance_reports,
        widgets,
        widget_chat,
        vanity_links,
        guest_chat_enabled,
        guest_voice_enabled,
        widget_read_links,
        widget_bridge,
        e2ee,
        e2ee_compliance,
        backup_phrase,
        two_factor,
        oauth_provider,
        application_admin_scope,
        application_encrypted_access,
        application_metadata_documents,
        personal_tokens,
        personal_tokens_never_expire,
        p2p_backup,
        p2p_listings,
        display_names,
        onboarding,
        password_login,
        sfu,
        p2p,
        client_other_instances,
        fed,
        fed_allowlist,
        fed_invites,
        fed_profiles,
        fed_reports,
        fed_directory,
        server_profiles,
        docs,
        bulk,
        scheduled_messages,
        interactive_docs,
        member_lists,
        profile_pictures,
        animated_profile_pictures,
        gifs,
        custom_embeds,
        threads,
        dm_threads,
        replies,
        forwarding,
        following,
        server_onboarding,
        automations,
        workspace_apps,
        app_links,
        apps_remote,
        room_events,
        reminders,
        fun_effects,
        device_move,
        pow,
        pow_pages,
        reactions,
        pins,
        polls,
        mention_everyone,
        edits,
        typing,
        video,
        screen_share,
        message_search,
        push,
        profile_posts,
        guest_posts,
        public_posts,
        post_media,
        post_rss,
        post_follows,
        post_replies,
        post_boosts,
        post_favorites,
        social_feed,
        social_ranking,
        recommendations,
        activitypub,
        post_video,
        post_audio,
        post_tags,
        post_search,
        post_polls,
        post_notices,
        post_bookmarks,
    ];
    for (feature, (key, _)) in Feature::ALL.iter().zip(&features) {
        debug_assert_eq!(feature.key(), *key);
    }
    let switches = [
        ("profanity_filter", profanity_filter),
        (STRICT_FILE_NAMES, profanity_strict_file_names),
        ("asset_previews", asset_previews),
        ("asset_uploads", asset_uploads),
        ("p2p_attachments", p2p_attachments),
        ("guests_enabled", guests_enabled),
        ("outgoing_webhooks", outgoing_webhooks),
        (SERVER_SEARCH, server_search),
        (FRIEND_REQUESTS, friend_requests),
        (PUBLIC_READING, public_reading),
        (CALLS, calls),
        (INCOMING_WEBHOOKS, incoming_webhooks),
    ]
    .into_iter()
    .chain(
        ProfanitySwitch::ALL
            .into_iter()
            .map(|t| (t.key(), profanity_targets.get(t))),
    )
    .chain(features)
    .filter_map(|(key, on)| on.map(|on| (key, u8::from(on).to_string())));
    let mut push_controls = Vec::new();
    for (key, value) in [
        (
            "push_allow_previews",
            push_allow_previews.map(|n| n.to_string()),
        ),
        ("push_peer_wakes", push_peer_wakes.map(|v| v.to_string())),
        (
            "push_per_peer_minute",
            push_per_peer_minute.map(|v| v.to_string()),
        ),
        ("push_mobile", push_mobile.map(|n| n.to_string())),
        ("push_services", push_services),
        ("push_vapid_subject", push_vapid_subject),
        ("push_delivery_policies", push_delivery_policies),
        ("push_alert_ttl", push_alert_ttl.map(|n| n.to_string())),
        ("push_ring_ttl", push_ring_ttl.map(|n| n.to_string())),
        (
            "push_payload_bytes",
            push_payload_bytes.map(|n| n.to_string()),
        ),
        (
            "push_per_account_minute",
            push_per_account_minute.map(|n| n.to_string()),
        ),
        (
            "push_devices_per_account",
            push_devices_per_account.map(|n| n.to_string()),
        ),
    ] {
        if let Some(value) = value {
            let parsed = Control::find(key)
                .ok_or_else(not_found)?
                .parse(&value)
                .map_err(|why| ApiError::invalid(why, key))?;
            push_controls.push((key, parsed));
        }
    }
    let pairs: Vec<(&str, String)> = switches
        .chain(push_controls)
        .chain(registration.map(|r| (Registration::KEY, r.as_str().to_string())))
        .chain(follows_per_channel.map(|n| ("follows_per_channel", n.to_string())))
        .chain(follow_publishes_per_minute.map(|n| ("follow_publishes_per_minute", n.to_string())))
        .chain(follows_per_server.map(|n| ("follows_per_server", n.to_string())))
        .chain(followers_per_channel.map(|n| ("followers_per_channel", n.to_string())))
        .chain(
            follow_deliveries_per_minute.map(|n| ("follow_deliveries_per_minute", n.to_string())),
        )
        .chain(follow_queue_max.map(|n| ("follow_queue_max", n.to_string())))
        .chain(upload_expiry_max_days.map(|d| (upload_expiry::CAP_KEY, d.to_string())))
        .chain(server_creation.map(|c| (ServerCreation::KEY, c.as_str().to_string())))
        .chain(blocked_codes.map(|list| ("vanity_codes_blocked", list)))
        .chain(proxy_apps.map(|v| (super::policy::ProxyApps::KEY, v.as_str().to_string())))
        .chain(device_sign_in.map(|v| (super::policy::DeviceSignIn::KEY, v.as_str().to_string())))
        .chain(application_registration.map(|c| {
            (
                super::policy::APPLICATION_REGISTRATION,
                c.as_str().to_string(),
            )
        }))
        .chain(registrants.map(|list| (super::policy::APPLICATION_REGISTRANTS, list)))
        .chain(creators.map(|list| (SERVER_CREATORS, list)))
        .chain(defaults.map(|list| (DEFAULT_SERVERS, list)))
        .chain(server_joining.map(|j| (ServerJoining::KEY, j.as_str().to_string())))
        .chain(fed_servers_in.map(|v| ("fed_servers_in", v.as_str().to_string())))
        .chain(fed_servers_out.map(|v| ("fed_servers_out", v.as_str().to_string())))
        .chain(fed_servers_hold.map(|v| ("fed_servers_hold", v.as_str().to_string())))
        .chain(dm_creation.map(|d| (DmCreation::KEY, d.as_str().to_string())))
        .chain(visibility.map(|level| (Level::KEY, level)))
        .chain(choices.map(|choices| (ProfileChoices::KEY, choices)))
        .chain(session_addresses.map(|mode| ("session_addresses", mode.as_str().to_string())))
        .chain(password_change.map(|c| (TempChange::KEY, c.as_str().to_string())))
        .chain(temp_password_hours.map(|h| (TEMP_PASSWORD_HOURS, h.to_string())))
        .chain(two_factor_remember_days.map(|d| (super::REMEMBER_DAYS, d.to_string())))
        .chain(
            protection_totp.map(|s| (super::policy::ProtectionScope::TOTP, s.as_str().to_string())),
        )
        .chain(
            protection_totp_grace_hours
                .map(|h| (super::policy::ProtectionScope::TOTP_GRACE, h.to_string())),
        )
        .chain(protection_backup_phrase.map(|s| {
            (
                super::policy::ProtectionScope::PHRASE,
                s.as_str().to_string(),
            )
        }))
        .chain(
            protection_backup_phrase_grace_hours
                .map(|h| (super::policy::ProtectionScope::PHRASE_GRACE, h.to_string())),
        )
        .chain(branded)
        .collect();
    let limited = match limited {
        Some(error) => {
            let keys: Vec<_> = pairs.iter().map(|(key, _)| *key).collect();
            if keys.is_empty() || !rchat_identity::protections::only_protection_keys(&keys) {
                return Err(error);
            }
            Some(error)
        }
        None => None,
    };
    let edit = SettingsEdit::new(&state.db, pairs).await?;
    crate::e2ee::before_switch(&state.db, e2ee, e2ee_compliance).await?;
    let mut tx = state.db.begin().await?;
    crate::api::two_factor::requirements::hold_site_admins(&mut tx).await?;
    let before = control_rows(&mut tx).await?;
    if let Some(error) = limited {
        // Recheck under the same lock as the write in case another admin recovered.
        use super::two_factor::requirements::{admin_facts, controls_of_rows};
        let rules = controls_of_rows(&before);
        let password_login = before
            .get(rchat_settings::items::AUTH_PASSWORD_LOGIN.key())
            .is_none_or(|v| v != "0");
        let admins = admin_facts(&mut tx, password_login, &state.sso.config).await?;
        if !admins.iter().any(|a| a.account.uid == user.uid)
            || admins
                .iter()
                .any(|a| rchat_identity::protections::usable_admin(&rules, a, &[]))
        {
            return Err(error);
        }
    }
    let rebranded = edit
        .apply(
            &mut tx,
            &before,
            SettingsEditor::Admin(&user),
            &state.sso.config,
            state.clock.unix(),
        )
        .await?;
    if session_addresses.is_some() {
        super::sessions::apply_address_policy(&mut tx).await?;
    }
    tx.commit().await?;
    let settings = PublicSettings::load(&state.db).await;
    if upload_expiry_max_days.is_some() {
        upload_expiry::retime_pending(&state.db, &state.limits).await?;
    }
    state.hub.broadcast(WsEvent::SettingsChanged {
        settings: settings.clone(),
    });
    if following.is_some() {
        super::follows::switches_changed(&state, None, None).await?;
    }
    if rebranded {
        brand::announce(&state).await;
    }
    Ok(Json(settings))
}

/// `text` as the brand control `key` stores it, through the name filter. A value the control
/// does not take is refused as an invalid value of `key`.
async fn brand_value(state: &AppState, key: &str, text: &str) -> Result<String, ApiError> {
    let stored = Control::find(key)
        .ok_or_else(not_found)?
        .parse(text)
        .map_err(|expected| ApiError::invalid(format!("{key}: {expected}"), key))?;
    check_profanity(&state.db, ProfanityTarget::ServerNames, &stored).await?;
    Ok(stored)
}

enum SettingsEditor<'a> {
    Admin(&'a User),
    Console,
}

impl SettingsEditor<'_> {
    async fn record(
        &self,
        conn: &mut sqlx::AnyConnection,
        action: &str,
        target: Option<&str>,
        detail: serde_json::Value,
        t: i64,
    ) -> Result<(), ApiError> {
        match self {
            Self::Admin(user) => {
                super::instance_audit::record_in(conn, &user.username, action, target, detail, t)
                    .await
            }
            Self::Console => {
                Ok(super::instance_audit::record_cli(conn, action, target, detail, t).await?)
            }
        }
    }
}

struct SettingsEdit<'a> {
    pairs: Vec<(&'a str, String)>,
    touched: Vec<&'static Control>,
}

impl<'a> SettingsEdit<'a> {
    async fn new(db: &Db, pairs: Vec<(&'a str, String)>) -> Result<Self, ApiError> {
        let records = ConfigRecords::load(db).await?;
        let touched: Vec<&Control> = Control::all()
            .iter()
            .filter(|c| pairs.iter().any(|(key, _)| c.keys().contains(key)))
            .collect();
        for control in &touched {
            records.editable(control)?;
        }
        Ok(Self { pairs, touched })
    }

    async fn apply(
        self,
        conn: &mut sqlx::AnyConnection,
        before: &HashMap<String, String>,
        actor: SettingsEditor<'_>,
        sso: &crate::sso::config::SsoConfig,
        t: i64,
    ) -> Result<bool, ApiError> {
        let mut after = before.clone();
        let Self { pairs, touched } = self;
        // A reload can acquire the lock between parsing a request and its write.
        let records = ConfigRecords::load_on(conn).await?;
        for control in &touched {
            records.editable(control)?;
        }
        let changes_sign_in = pairs.iter().any(|(key, _)| {
            matches!(
                *key,
                "password_login"
                    | "password_change"
                    | "two_factor"
                    | "backup_phrase"
                    | "protection_totp"
                    | "protection_backup_phrase"
            )
        });
        let had_admin =
            changes_sign_in && super::site_admins::guard_requirement_change(conn, sso).await?;
        for (key, value) in pairs {
            sqlx::query(
                "INSERT INTO settings(key, value) VALUES($1, $2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            )
            .bind(key)
            .bind(&value)
            .execute(&mut *conn)
            .await?;
            if key == upload_expiry::CAP_KEY {
                upload_expiry::queue_retime(conn, &value).await?;
            }
            after.insert(key.to_string(), value);
        }
        {
            use crate::api::two_factor::requirements::{check_change, controls_of_rows};
            let password_login = after
                .get(rchat_settings::items::AUTH_PASSWORD_LOGIN.key())
                .is_none_or(|v| v != "0");
            check_change(
                conn,
                &controls_of_rows(before),
                &controls_of_rows(&after),
                password_login,
                sso,
            )
            .await?;
        }
        if had_admin && !super::site_admins::guard_requirement_change(conn, sso).await? {
            return Err(ApiError::invalid(
                rchat_identity::protections::NO_ADMIN_LEFT,
                "password_login",
            ));
        }
        if before
            .get("application_admin_scope")
            .is_some_and(|v| v == "1")
            && after
                .get("application_admin_scope")
                .is_none_or(|v| v != "1")
        {
            super::oauth::admin_scope::remove_all(conn, t).await?;
        }
        if ["application_encrypted_access", "e2ee", "oauth_provider"]
            .into_iter()
            .any(|key| {
                before.get(key) != after.get(key) && after.get(key).is_some_and(|v| v == "0")
            })
        {
            crate::e2ee::application::disable(conn, None, None, t).await?;
        }
        let mut rebranded = false;
        for control in touched {
            let shown = |rows: &HashMap<String, String>| {
                control.shown(control.read(rows).as_deref().unwrap_or(control.default))
            };
            let (from, to) = (shown(before), shown(&after));
            if from != to {
                let (action, detail) = match brand::KEYS.contains(&control.key) {
                    true => {
                        rebranded = true;
                        ("branding.change", serde_json::json!({"key": control.key}))
                    }
                    false => (
                        "settings.change",
                        serde_json::json!({"key": control.key, "from": from, "to": to}),
                    ),
                };
                actor
                    .record(conn, action, Some(control.key), detail, t)
                    .await?;
                let on = control.read(&after).as_deref() == Some("1");
                if let Some(action) = crate::e2ee::switch_action(control.key, on) {
                    actor
                        .record(conn, action, None, serde_json::json!({}), t)
                        .await?;
                }
            }
        }
        Ok(rebranded)
    }
}

pub(super) async fn set_registration(
    db: &Db,
    sso: &crate::sso::config::SsoConfig,
    mode: Registration,
) -> Result<(), ApiError> {
    let edit = SettingsEdit::new(db, vec![(Registration::KEY, mode.as_str().to_owned())]).await?;
    let mut tx = db.begin().await?;
    super::two_factor::requirements::hold_site_admins(&mut tx).await?;
    let before = control_rows(&mut tx).await?;
    edit.apply(
        &mut tx,
        &before,
        SettingsEditor::Console,
        sso,
        crate::db::now(),
    )
    .await?;
    tx.commit().await?;
    PublicSettings::load(db).await;
    Ok(())
}

/// The `settings` rows of every control, by key.
async fn control_rows(conn: &mut sqlx::AnyConnection) -> sqlx::Result<HashMap<String, String>> {
    let mut rows = HashMap::new();
    for row in sqlx::query(sqlx::AssertSqlSafe(ROWS_SQL.as_str()))
        .fetch_all(&mut *conn)
        .await?
    {
        rows.insert(row.try_get::<String, _>(0)?, row.try_get::<String, _>(1)?);
    }
    Ok(rows)
}

/// One control in the config view: its stored value, what the server config said at the last
/// start that set it, whether the stored value says the same, and whether the config pins it.
#[derive(Serialize, utoipa::ToSchema)]
#[schema(as = ConfigControl)]
pub struct ControlRow {
    /// The name of the control in the settings.
    pub key: &'static str,
    /// The name of the control in the server configuration.
    pub env: &'static str,
    /// The stored value.
    pub value: String,
    /// What the server configuration said at the last start that set it.
    pub config: Option<String>,
    /// Whether the stored value says the same as the server configuration.
    pub same: bool,
    /// Whether the server configuration pins it, so it can not be changed here.
    pub pinned: bool,
    /// The governing source: file, pinned, env, page or default.
    #[serde(default)]
    pub source: &'static str,
}

/// One limit in the config view. Limits change only in the server config, at a start.
#[derive(Serialize, utoipa::ToSchema)]
#[schema(as = ConfigLimit)]
pub struct LimitRow {
    /// The name of the limit in the server configuration.
    pub env: &'static str,
    /// The value in use; null when the limit is off.
    pub value: Option<i64>,
    /// The default; null when the limit is off by default.
    pub default: Option<i64>,
    /// The range it takes, as `low-high`; empty when any value is taken.
    pub range: String,
    /// Lower values configured for individual access profiles.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub profiles: Vec<super::config_file::ConfigProfileLimit>,
}

/// Controls, limits and the state of the database.
#[derive(Serialize, utoipa::ToSchema)]
#[schema(as = AdminConfig)]
pub struct ConfigView {
    /// Whether a provider or SCIM provisioning can assign access profiles.
    #[serde(default)]
    pub sso_rules_enabled: bool,
    /// Origins of public browser relay services used by this site's current devices, the first
    /// 200 by name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub push_services_used: Vec<String>,
    /// Public mobile application identifiers provisioned by the operator, whether or not mobile delivery is currently enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mobile_push_applications: Option<crate::api::push::MobileApplications>,
    /// The database this process uses.
    database: crate::db::status::DatabaseStatus,
    /// Every control.
    pub controls: Vec<ControlRow>,
    /// Every limit.
    pub limits: Vec<LimitRow>,
    /// The access file on this copy and current database locks.
    #[serde(default)]
    pub file: super::config_file::ConfigFileView,
}

/// Memberships affected by turning off the instance's server onboarding switch.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct GatedCounts {
    /// Memberships still waiting to finish joining.
    pub pending: i64,
    /// Memberships held by a moderator, even with onboarding off.
    pub held: i64,
    /// Memberships waiting for agreement to updated rules.
    pub rules_locked: i64,
}

/// Count memberships subject to server onboarding
///
/// Instance-wide counts for the confirmation before disabling server onboarding.
/// Only a site administrator can read them. General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/admin/onboarding/counts", tag = "Admin",
    responses((status = 200, description = "Memberships by gate", body = GatedCounts),
              (status = 401, description = "Missing or unknown bearer token", body = crate::api::ApiErrorBody),
              (status = 404, description = "The caller is not a site administrator", body = crate::api::ApiErrorBody),
              (status = 429, description = "Too many requests", body = crate::api::ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn gated_counts(
    State(state): State<AppState>,
    Authed(user): Authed,
) -> Result<Json<GatedCounts>, ApiError> {
    SiteAdmin::of(user)?;
    let row = sqlx::query("SELECT COUNT(CASE WHEN gate = 1 THEN 1 END), COUNT(CASE WHEN gate = 2 THEN 1 END), COUNT(CASE WHEN gate = 3 THEN 1 END) FROM members WHERE gate IN (1, 2, 3)")
        .fetch_one(&state.db).await?;
    Ok(Json(GatedCounts {
        pending: row.try_get(0)?,
        held: row.try_get(1)?,
        rules_locked: row.try_get(2)?,
    }))
}

/// Get the configuration view
///
/// Every control with its stored value and what the server configuration said at the last start
/// that set it, every limit with its value, default and range, and the state of the database.
/// General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/admin/config", tag = "Admin", operation_id = "admin_config", responses((status = 200, description = "Controls, limits and the database state", body = ConfigView), (status = 401, description = "Missing or unknown bearer token", body = crate::api::ApiErrorBody), (status = 404, description = "`Not found`: the caller is not a site administrator", body = crate::api::ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn get_config(
    State(state): State<AppState>,
    Authed(user): Authed,
) -> Result<Json<ConfigView>, ApiError> {
    SiteAdmin::of(user)?;
    let records = ConfigRecords::load(&state.db).await?;
    let stored = control_rows(&mut *state.db.acquire().await?).await?;
    let controls = Control::all()
        .iter()
        .map(|c| {
            let value = c.read(&stored);
            let value = value.as_deref().unwrap_or(c.default);
            let config = records.config(c);
            ControlRow {
                key: c.key,
                env: c.env,
                value: c.shown(value),
                config: config.map(|env| c.shown(env)),
                same: config.is_some_and(|env| c.same(value, env)),
                pinned: records.pins(c),
                source: records.source(c, value),
            }
        })
        .collect();
    let defaults = crate::limits::Limits::default().rows();
    let mut profile_limits = super::config_file::profile_limits(&state.db).await?;
    let limits = state
        .limits
        .rows()
        .into_iter()
        .zip(defaults)
        .map(|((setting, value), (_, default))| LimitRow {
            env: setting.env,
            profiles: profile_limits.remove(setting.env).unwrap_or_default(),
            value,
            default,
            range: setting
                .range()
                .map_or(String::new(), |(lo, hi)| format!("{lo}-{hi}")),
        })
        .collect();
    let now = state.clock.unix();
    let (born, used) = state.limits.session_cutoffs(now);
    let push_services_used=sqlx::query_scalar("SELECT DISTINCT s.service FROM push_subscriptions s JOIN tokens t ON t.token=s.session_key WHERE s.transport='web' AND (s.expires_at IS NULL OR s.expires_at>$1) AND t.created_at>=$2 AND (t.created_at>=$3 OR t.last_used_at>=$3) ORDER BY s.service LIMIT 200")
        .bind(now).bind(born).bind(used).fetch_all(&state.db).await?;
    Ok(Json(ConfigView {
        sso_rules_enabled: super::sso_rules::enabled(&state),
        file: super::config_file::view(&state).await?,
        push_services_used,
        mobile_push_applications: Some(state.push.mobile.applications(true)),
        controls,
        limits,
        database: crate::db::status::database_status(&state).await?,
    }))
}

/// Get the report forms
///
/// The whole forms document, turned-off categories included.
#[utoipa::path(get, path = "/api/v1/admin/report_forms", tag = "Admin", operation_id = "admin_get_report_forms", responses((status = 200, description = "The forms and their revision", body = ReportForms), (status = 401, description = "Missing or unknown bearer token", body = crate::api::ApiErrorBody), (status = 404, description = "`Not found`: the caller is not a site administrator", body = crate::api::ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn get_report_forms(
    State(state): State<AppState>,
    Authed(user): Authed,
) -> Result<Json<ReportForms>, ApiError> {
    SiteAdmin::of(user)?;
    Ok(Json(Policy::load(&state.db).await.report_forms.clone()))
}

/// Request body of `PUT /api/v1/admin/report_forms`: every category, in list order, and the
/// revision the editor loaded.
#[derive(Deserialize, utoipa::ToSchema)]
pub struct ReportFormsReq {
    /// The revision the editor loaded. One that is not the stored revision is refused with 409.
    #[serde(default)]
    rev: Option<i64>,
    /// Every category, in list order.
    forms: Vec<Form>,
}

/// Replace the report forms
///
/// Replaces the forms. A change takes the next revision and is noted in the instance audit
/// log; the same forms again change nothing. A `rev` that is not the stored one is a 409.
#[utoipa::path(put, path = "/api/v1/admin/report_forms", tag = "Admin", operation_id = "admin_put_report_forms", request_body = ReportFormsReq, responses((status = 200, description = "The stored forms", body = ReportForms), (status = 400, description = "A form the rules of report forms refuse, or malformed JSON (plain-text framework error)", body = crate::api::ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = crate::api::ApiErrorBody), (status = 404, description = "`Not found`: the caller is not a site administrator", body = crate::api::ApiErrorBody), (status = 409, description = "`rev` is not the stored revision: someone else changed the forms", body = crate::api::ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn put_report_forms(
    State(state): State<AppState>,
    Authed(user): Authed,
    Json(ReportFormsReq { rev, forms }): Json<ReportFormsReq>,
) -> Result<Json<ReportForms>, ApiError> {
    let user = SiteAdmin::of(user)?.into_user();
    let control = Control::find(forms::KEY).ok_or_else(not_found)?;
    let mut tx = state.db.begin().await?;
    super::two_factor::requirements::hold_site_admins(&mut tx).await?;
    ConfigRecords::load_on(&mut tx).await?.editable(control)?;
    let stored: Option<String> = sqlx::query("SELECT value FROM settings WHERE key = $1")
        .bind(forms::KEY)
        .fetch_optional(&mut *tx)
        .await?
        .map(|r| r.try_get(0))
        .transpose()?;
    let before = stored
        .as_deref()
        .and_then(ReportForms::from_stored)
        .unwrap_or_default();
    let changed = || ApiError::conflict(StatusCode::CONFLICT, "The forms changed. Load them again");
    if rev.is_some_and(|rev| rev != before.rev) {
        return Err(changed());
    }
    let after = ReportForms {
        rev: before.rev + 1,
        forms,
    };
    after.check().map_err(|wrong| reports::refused(&wrong))?;
    if stored.is_some() && after.forms == before.forms {
        return Ok(Json(before));
    }
    let written = match &stored {
        Some(stored) => {
            sqlx::query("UPDATE settings SET value = $1 WHERE key = $2 AND value = $3")
                .bind(after.stored())
                .bind(forms::KEY)
                .bind(stored)
                .execute(&mut *tx)
                .await?
        }
        None => {
            sqlx::query(
                "INSERT INTO settings(key, value) VALUES($1, $2) ON CONFLICT(key) DO NOTHING",
            )
            .bind(forms::KEY)
            .bind(after.stored())
            .execute(&mut *tx)
            .await?
        }
    };
    if written.rows_affected() == 0 {
        return Err(changed());
    }
    crate::api::instance_audit::record_in(
        &mut tx,
        &user.username,
        "report_forms.change",
        None,
        serde_json::json!({"rev": after.rev}),
        state.clock.unix(),
    )
    .await?;
    tx.commit().await?;
    Policy::load(&state.db).await;
    let settings = PublicSettings::load(&state.db).await;
    state.hub.broadcast(WsEvent::SettingsChanged { settings });
    Ok(Json(after))
}

/// List reports as the instance
///
/// The reports to the instance or, with `scope=server&server=<name>`, a server's reports,
/// read-only: `GET /api/v1/servers/{name}/reports` for the instance.
#[utoipa::path(get, path = "/api/v1/admin/reports", tag = "Admin", operation_id = "admin_list_reports", params(reports::AdminScope, reports::ReportQuery), responses((status = 200, description = "A page of reports", body = Vec<reports::ReportRow>, headers(("x-next-cursor" = String, description = "Cursor for the next page; absent on the last page"))), (status = 400, description = "`Invalid tz`, `Invalid day`, an invalid cursor (JSON), or a value of the wrong type (plain-text framework error)", body = crate::api::ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = crate::api::ApiErrorBody), (status = 404, description = "`Not found`: the caller is not a site administrator, or `scope=server` names no server", body = crate::api::ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn list_reports(
    State(state): State<AppState>,
    Authed(user): Authed,
    Query(which): Query<reports::AdminScope>,
    Query(q): Query<reports::ReportQuery>,
) -> Result<Paged<reports::ReportRow>, ApiError> {
    let db = &state.read();
    let scope = reports::admin_scope(db, &SiteAdmin::of(user.clone())?, &which).await?;
    reports::list_in(db, &scope, &q).await
}

/// List report groups as the instance
///
/// The groups of those reports. `by=server` works for the reports to the instance.
#[utoipa::path(get, path = "/api/v1/admin/reports/groups", tag = "Admin", operation_id = "admin_report_groups", params(reports::AdminScope, reports::ReportQuery), responses((status = 200, description = "A page of groups", body = Vec<reports::ReportGroup>, headers(("x-next-cursor" = String, description = "Cursor for the next page; absent on the last page"))), (status = 400, description = "`Unknown grouping`, `Invalid tz`, `Invalid day`, an invalid cursor (JSON), or a value of the wrong type (plain-text framework error)", body = crate::api::ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = crate::api::ApiErrorBody), (status = 404, description = "`Not found`: the caller is not a site administrator, or `scope=server` names no server", body = crate::api::ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn report_groups(
    State(state): State<AppState>,
    Authed(user): Authed,
    Query(which): Query<reports::AdminScope>,
    Query(q): Query<reports::ReportQuery>,
) -> Result<Paged<reports::ReportGroup>, ApiError> {
    let db = &state.read();
    let scope = reports::admin_scope(db, &SiteAdmin::of(user.clone())?, &which).await?;
    reports::groups_in(db, &scope, &q).await
}

/// Count open reports as the instance
///
/// How many of those reports are open.
#[utoipa::path(get, path = "/api/v1/admin/reports/open", tag = "Admin", operation_id = "admin_reports_open", params(reports::AdminScope), responses((status = 200, description = "The count", body = reports::Open), (status = 401, description = "Missing or unknown bearer token", body = crate::api::ApiErrorBody), (status = 404, description = "`Not found`: the caller is not a site administrator, or `scope=server` names no server", body = crate::api::ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn reports_open(
    State(state): State<AppState>,
    Authed(user): Authed,
    Query(which): Query<reports::AdminScope>,
) -> Result<Json<reports::Open>, ApiError> {
    let db = &state.read();
    let scope = reports::admin_scope(db, &SiteAdmin::of(user.clone())?, &which).await?;
    Ok(Json(reports::Open {
        open: reports::open_count(db, &scope).await?,
    }))
}

/// Export reports as the instance
///
/// The reports to the instance (or, with `scope=server&server=<name>`, a server's) as a file:
/// `GET /api/v1/servers/{name}/reports/export` for the instance.
#[utoipa::path(get, path = "/api/v1/admin/reports/export", tag = "Admin", operation_id = "admin_export_reports", params(reports::AdminScope, reports::export::ExportQuery, reports::ReportQuery), responses((status = 200, description = "The file, as an attachment: `text/csv` or, with `format=json`, `application/json`", content_type = "text/csv", body = String), (status = 400, description = "`Invalid tz`, `Invalid day` (JSON), or a value of the wrong type (plain-text framework error)", body = crate::api::ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = crate::api::ApiErrorBody), (status = 404, description = "`Not found`: the caller is not a site administrator, or `scope=server` names no server", body = crate::api::ApiErrorBody), (status = 429, description = "`Too many exports. Try again later.` with a `Retry-After` header: more than 10 exports this hour. Or too many requests in the strict bucket", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn export_reports(
    State(state): State<AppState>,
    Authed(user): Authed,
    Query(which): Query<reports::AdminScope>,
    Query(reports::export::ExportQuery { format }): Query<reports::export::ExportQuery>,
    Query(q): Query<reports::ReportQuery>,
) -> Result<axum::response::Response, ApiError> {
    let scope = reports::admin_scope(&state.read(), &SiteAdmin::of(user.clone())?, &which).await?;
    reports::export::export_in(&state, &scope, &user, &q, format.unwrap_or_default()).await
}

/// Close the reports about one target
///
/// Closes every report to the instance about one target: `POST
/// /api/v1/servers/{name}/reports/resolve` for the instance.
#[utoipa::path(post, path = "/api/v1/admin/reports/resolve", tag = "Admin", operation_id = "admin_resolve_reports", request_body = reports::BulkResolve, responses((status = 200, description = "How many reports were closed", body = reports::Resolved), (status = 400, description = "A target or status the request does not take, or malformed JSON (plain-text framework error)", body = crate::api::ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = crate::api::ApiErrorBody), (status = 404, description = "`Not found`: the caller is not a site administrator", body = crate::api::ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn resolve_reports(
    State(state): State<AppState>,
    Authed(user): Authed,
    Json(req): Json<reports::BulkResolve>,
) -> Result<Json<reports::Resolved>, ApiError> {
    let user = SiteAdmin::of(user)?.into_user();
    let scope = report_scope(&state.db, &user, None, ReportMode::Write).await?;
    reports::resolve_in(&state, &scope, &user, req)
        .await
        .map(Json)
}

/// List muted reporters of the instance
///
/// The accounts whose reports to the instance are muted.
#[utoipa::path(get, path = "/api/v1/admin/report_mutes", tag = "Admin", operation_id = "admin_list_report_mutes", params(reports::MutesQuery), responses((status = 200, description = "A page of muted accounts", body = Vec<reports::MutedReporter>, headers(("x-next-cursor" = String, description = "Cursor for the next page; absent on the last page"))), (status = 400, description = "An invalid cursor", body = crate::api::ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = crate::api::ApiErrorBody), (status = 404, description = "`Not found`: the caller is not a site administrator", body = crate::api::ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn list_report_mutes(
    State(state): State<AppState>,
    Authed(user): Authed,
    Query(q): Query<reports::MutesQuery>,
) -> Result<Paged<reports::MutedReporter>, ApiError> {
    let user = SiteAdmin::of(user)?.into_user();
    let db = &state.read();
    let scope = report_scope(db, &user, None, ReportMode::Read).await?;
    reports::mutes_in(db, &scope, q.cursor.as_deref()).await
}

/// Mute a reporter for the instance
///
/// Mutes the reports of an account to the instance. A name without an account is a 404.
#[utoipa::path(put, path = "/api/v1/admin/report_mutes/{username}", tag = "Admin", operation_id = "admin_mute_reporter", params(("username" = String, Path, description = "Username, case-insensitive")), responses((status = 200, description = "Their reports are muted", body = OkResp), (status = 401, description = "Missing or unknown bearer token", body = crate::api::ApiErrorBody), (status = 404, description = "`Not found`: the caller is not a site administrator, or no account by that name", body = crate::api::ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn mute_reporter(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(username): Path<String>,
) -> Result<Json<OkResp>, ApiError> {
    let user = SiteAdmin::of(user)?.into_user();
    let db = &state.db;
    let scope = report_scope(db, &user, None, ReportMode::Write).await?;
    let target = username.to_lowercase();
    if !reports::reporter_known(db, &scope, &target).await? {
        return Err(not_found());
    }
    reports::mute_in(
        db,
        &scope,
        &user.username,
        &target,
        true,
        state.clock.unix(),
    )
    .await?;
    Ok(ok())
}

/// Unmute a reporter for the instance
///
/// Lets an account report to the instance again.
#[utoipa::path(delete, path = "/api/v1/admin/report_mutes/{username}", tag = "Admin", operation_id = "admin_unmute_reporter", params(("username" = String, Path, description = "Username, case-insensitive")), responses((status = 200, description = "Their reports count again", body = OkResp), (status = 401, description = "Missing or unknown bearer token", body = crate::api::ApiErrorBody), (status = 404, description = "`Not found`: the caller is not a site administrator", body = crate::api::ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn unmute_reporter(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(username): Path<String>,
) -> Result<Json<OkResp>, ApiError> {
    let user = SiteAdmin::of(user)?.into_user();
    let db = &state.db;
    let scope = report_scope(db, &user, None, ReportMode::Write).await?;
    reports::mute_in(
        db,
        &scope,
        &user.username,
        &username.to_lowercase(),
        false,
        state.clock.unix(),
    )
    .await?;
    Ok(ok())
}

/// Request body of `POST /api/v1/admin/servers`.
#[derive(Deserialize, utoipa::ToSchema)]
pub struct AdminServerReq {
    /// The server's name, with the rules of `POST /api/v1/servers`.
    name: String,
    /// The account that gets the server: its admin with every permission.
    owner: String,
    /// Optional join password, 8 characters or more. Only for `join: password`.
    password: Option<String>,
    /// How the server starts, as in `POST /api/v1/servers`.
    #[serde(flatten)]
    options: crate::api::servers::ServerOptions,
}

/// Create a server for an account
///
/// Creates a server for `owner`, whatever `server_creation` says: the operator's way to make
/// servers while people can't. The server has no creator, like one whose creator left.
#[utoipa::path(post, path = "/api/v1/admin/servers", tag = "Admin", operation_id = "admin_create_server", request_body = AdminServerReq, responses((status = 200, description = "The new server", body = crate::api::servers::CreatedServer), (status = 400, description = "`No such account`, `Server name is taken`, a name or option `POST /api/v1/servers` refuses, or malformed JSON (plain-text framework error)", body = crate::api::ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = crate::api::ApiErrorBody), (status = 404, description = "`Not found`: the caller is not a site administrator", body = crate::api::ApiErrorBody), (status = 409, description = "`That name is not available yet`: a server of that name is still being removed", body = crate::api::ApiErrorBody), (status = 429, description = "Too many requests in the strict bucket", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn create_server_for(
    State(state): State<AppState>,
    Authed(user): Authed,
    Json(req): Json<AdminServerReq>,
) -> Result<Json<crate::api::servers::CreatedServer>, ApiError> {
    let user = SiteAdmin::of(user)?.into_user();
    let AdminServerReq {
        name,
        owner,
        password,
        options,
    } = req;
    let Some(owner) = get_user(&state.db, &owner).await? else {
        return Err(ApiError::invalid("No such account", "owner"));
    };
    crate::api::servers::found_for(&state, &user, &name, password.as_deref(), options, &owner).await
}

/// Get the instance overview
///
/// How many servers and accounts the instance has, how many accounts still have a temporary
/// password, and the state of the relay. General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/admin/overview", tag = "Admin", operation_id = "admin_overview", responses((status = 200, description = "Counts and the relay state", body = Overview), (status = 401, description = "Missing or unknown bearer token", body = crate::api::ApiErrorBody), (status = 404, description = "`Not found`: the caller is not a site administrator", body = crate::api::ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn overview(
    State(state): State<AppState>,
    Authed(user): Authed,
) -> Result<Json<Overview>, ApiError> {
    SiteAdmin::of(user)?;
    let server_count: i64 =
        sqlx::query("SELECT COUNT(*) FROM servers WHERE COALESCE(password_hash, '') <> '!purging'")
            .fetch_one(&state.db)
            .await?
            .try_get(0)?;
    let user_count: i64 =
        sqlx::query("SELECT COUNT(*) FROM users WHERE password_hash <> '!purging'")
            .fetch_one(&state.db)
            .await?
            .try_get(0)?;
    let temporary_count: i64 = sqlx::query("SELECT COUNT(*) FROM temp_passwords tp JOIN users u ON u.username = tp.username WHERE u.password_hash <> '!purging'")
        .fetch_one(&state.db)
        .await?
        .try_get(0)?;
    Ok(Json(Overview {
        server_count,
        user_count,
        temporary_count,
        relay: relay_status(&state),
    }))
}

/// List accounts
///
/// Accounts by username, as pages of `limit` (default and max 50). `q` filters by username or
/// display name. Use `filter` for temporary passwords or `protection` for a required key and its
/// state (`met`, `grace`, `overdue`). Page with `cursor` from
/// the `X-Next-Cursor` response header. General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/admin/users", tag = "Admin", operation_id = "admin_list_users", params(AdminQuery), responses((status = 200, description = "A page of accounts", body = Vec<AdminListedAccount>, headers(("x-next-cursor" = String, description = "Cursor for the next page; absent on the last page"))), (status = 400, description = "An invalid cursor, an unknown `filter` or `protection`, or a value of the wrong type (plain-text framework error)", body = crate::api::ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = crate::api::ApiErrorBody), (status = 404, description = "`Not found`: the caller is not a site administrator", body = crate::api::ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn list_users(
    State(state): State<AppState>,
    Authed(user): Authed,
    Query(query): Query<AdminQuery>,
) -> Result<Paged<AdminListedAccount>, ApiError> {
    SiteAdmin::of(user)?;
    let page = query.page()?;
    let q = page.q.clone();
    let fuzzy = is_fuzzy(&q);
    let t = state.clock.unix();
    let rules =
        super::two_factor::requirements::controls(&super::Settings::cached(&state.db).await);
    let (mut sql, bindings) =
        protection_counts::list_sql(&rules, &state.sso.config, t, query.protection.as_deref())?;
    match query.filter.as_deref().map(str::trim) {
        None | Some("") => {}
        Some("temporary") => sql.push_str(" AND tp.username IS NOT NULL"),
        Some("expired") => sql.push_str(&format!(" AND tp.expires_at <= {t}")),
        Some(_) => {
            return Err(ApiError::invalid(
                "filter: expected temporary or expired",
                "filter",
            ));
        }
    }
    let (rows, next) = state
        .replica(async |db| name_page(db, &sql, "users.username", &page, &bindings).await)
        .await?;
    let mut users = Vec::with_capacity(rows.len());
    for r in &rows {
        let username: String = r.try_get(0)?;
        let display_name: String = r.try_get(1)?;
        if !name_hit(&q, fuzzy, &username, &display_name) {
            continue;
        }
        let user = UserRef {
            username,
            display_name,
            avatar_kind: crate::db::avatar_kind(&r.try_get::<String, _>(2)?)?,
            avatar_color: r.try_get(3)?,
            avatar_image: r.try_get("avatar_image")?,
            reply_preference: crate::db::reply_preference(r)?,
        };
        users.push(protection_counts::listed(r, user, &rules, t)?);
    }
    Ok(Paged(users, next))
}

/// List servers
///
/// Every server by name, as pages of `limit` (default and max 50). `q` filters by name or
/// display name. Page with `cursor` from the `X-Next-Cursor` response header. General
/// rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/admin/servers", tag = "Admin", operation_id = "admin_list_servers", params(AdminQuery), responses((status = 200, description = "A page of servers", body = Vec<ServerSummaryLite>, headers(("x-next-cursor" = String, description = "Cursor for the next page; absent on the last page"))), (status = 400, description = "An invalid cursor, or a value of the wrong type (plain-text framework error)", body = crate::api::ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = crate::api::ApiErrorBody), (status = 404, description = "`Not found`: the caller is not a site administrator", body = crate::api::ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn list_servers(
    State(state): State<AppState>,
    Authed(user): Authed,
    Query(query): Query<AdminQuery>,
) -> Result<Paged<ServerSummaryLite>, ApiError> {
    SiteAdmin::of(user)?;
    let page = query.page()?;
    let q = page.q.clone();
    let fuzzy = is_fuzzy(&q);
    let (rows, next) = state.replica(async |db| name_page(
        db,
        &format!("SELECT {} FROM servers WHERE (lower(name) LIKE $1 ESCAPE '\\' OR lower(display_name) LIKE $1 ESCAPE '\\') AND COALESCE(password_hash, '') <> '!purging'", crate::api::access::LITE_COLUMNS),
        "name",
        &page,
        &[],
    )
    .await).await?;
    let mut servers = Vec::with_capacity(rows.len());
    for r in &rows {
        let name: String = r.try_get(0)?;
        let display_name: String = r.try_get(1)?;
        if !name_hit(&q, fuzzy, &name, &display_name) {
            continue;
        }
        servers.push(r);
    }
    Ok(Paged(
        crate::api::access::lite_page(&state.read(), servers).await?,
        next,
    ))
}

/// Delete a server
///
/// Removes the server with its channels, messages and members. Its members get
/// `server_deleted`. The built-in default server stays while the instance keeps it (400).
/// General rate-limit bucket.
#[utoipa::path(delete, path = "/api/v1/admin/servers/{name}", tag = "Admin", operation_id = "admin_delete_server", params(("name" = String, Path, description = "Server name, case-insensitive")), responses((status = 200, description = "The server is gone", body = OkResp), (status = 400, description = "The built-in default server, which stays", body = crate::api::ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = crate::api::ApiErrorBody), (status = 404, description = "`Not found`: the caller is not a site administrator, or no such server", body = crate::api::ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn delete_server(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
) -> Result<Json<OkResp>, ApiError> {
    SiteAdmin::of(user)?;
    let name = name.to_lowercase();
    if is_default_builtin(&state, &name).await {
        return Err(ApiError::conflict(
            StatusCode::BAD_REQUEST,
            DEFAULT_SERVER_STAYS,
        ));
    }
    match remove_server(&state, &name).await? {
        true => Ok(ok()),
        false => Err(crate::api::access::missing(
            crate::api::access::Missing::Server,
        )),
    }
}

pub(crate) const DEFAULT_SERVER_STAYS: &str =
    "The rchat server is a default server. Take it off the default servers first";

/// Whether `name` (a server's key) is the built-in server while it is a default server, which
/// can't be deleted.
pub(crate) async fn is_default_builtin(state: &AppState, name: &str) -> bool {
    crate::api::servers::is_builtin(&state.db, name).await
        && Policy::load(&state.db)
            .await
            .default_servers
            .iter()
            .any(|server| server == name)
}

pub(crate) const PURGING_HASH: &str = crate::db::PURGING_HASH;

pub(crate) const PURGE_LEASE: i64 = 300;
pub const PURGE_SWEEP_SECS: u64 = 120;
const LEASE_RENEW: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PurgeKind {
    Server,
    User,
    Ban,
}

impl PurgeKind {
    fn tag(self) -> &'static str {
        match self {
            PurgeKind::Server => "server",
            PurgeKind::User => "user",
            PurgeKind::Ban => "ban",
        }
    }

    fn tags(self) -> [&'static str; 2] {
        match self {
            PurgeKind::Server => [PurgeKind::Server.tag(), PurgeKind::Server.tag()],
            PurgeKind::User | PurgeKind::Ban => [PurgeKind::User.tag(), PurgeKind::Ban.tag()],
        }
    }

    fn parse(tag: &str) -> Option<PurgeKind> {
        match tag {
            "server" => Some(PurgeKind::Server),
            "user" => Some(PurgeKind::User),
            "ban" => Some(PurgeKind::Ban),
            _ => None,
        }
    }
}

/// What a purge is of, as a log line names it: the kind and the server, or a tag in place of
/// an account's name.
struct Purged<'a>(PurgeKind, &'a str);

impl std::fmt::Display for Purged<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Purged(kind, key) = self;
        match kind {
            PurgeKind::Server => write!(f, "{} {key}", kind.tag()),
            PurgeKind::User | PurgeKind::Ban => {
                write!(f, "{} {}", kind.tag(), crate::log::Personal(key))
            }
        }
    }
}

async fn note_purge(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    kind: PurgeKind,
    key: &str,
    created_at: i64,
    claimed_at: i64,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO pending_purges(kind, key, created_at, claimed_at) VALUES($1, $2, $3, $4) ON CONFLICT(kind, key) DO NOTHING",
    )
    .bind(kind.tag())
    .bind(key)
    .bind(created_at)
    .bind(claimed_at)
    .execute(&mut **tx)
    .await
    .map(|_| ())
}

/// A server hidden inside a transaction, with what is left to do once it is committed.
pub(crate) struct RemovedServer {
    name: String,
    builtin_gone: bool,
}

impl RemovedServer {
    /// Tells everyone that the server is gone and starts its purge.
    pub(crate) async fn finish(self, state: &AppState) {
        let RemovedServer { name, builtin_gone } = self;
        let settings = PublicSettings::load(&state.db).await;
        debug_assert!(!builtin_gone || settings.builtin_server == Builtin::Removed);
        state
            .hub
            .broadcast(WsEvent::ServerDeleted { name: name.clone() });
        if builtin_gone {
            state.hub.broadcast(WsEvent::SettingsChanged { settings });
        }
        spawn_purge(state, PurgeKind::Server, &name);
    }
}

pub(crate) async fn remove_server(state: &AppState, name: &str) -> Result<bool, ApiError> {
    let mut tx = crate::db::begin_write(&state.db).await?;
    let Some(removed) = remove_server_in(&mut tx, name, state.clock.unix()).await? else {
        return Ok(false);
    };
    tx.commit().await?;
    removed.finish(state).await;
    Ok(true)
}

/// Hides the server `name` and drops its memberships in `tx`. `None` when there is no such
/// server or it is being deleted already.
pub(crate) async fn remove_server_in(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    name: &str,
    at: i64,
) -> Result<Option<RemovedServer>, ApiError> {
    let hidden = sqlx::query("UPDATE servers SET password_hash = $1 WHERE name = $2 AND COALESCE(password_hash, '') <> $1")
        .bind(PURGING_HASH)
        .bind(name)
        .execute(&mut **tx)
        .await?
        .rows_affected();
    if hidden == 0 {
        return Ok(None);
    }
    crate::fed::servers::outbox::server_deleted(tx, name, at).await?;
    for table in [
        "guest_grants",
        "members",
        "user_roles",
        "interactions",
        "server_bans",
        "member_timeouts",
        "member_profiles",
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM {table} WHERE server = $1"
        )))
        .bind(name)
        .execute(&mut **tx)
        .await?;
    }
    crate::api::applications::servers::remove_server(tx, name, at).await?;
    crate::api::policy::move_creator_roles(tx, name, None).await?;
    crate::api::policy::move_default_server(tx, name, None).await?;
    let builtin_gone = name == crate::db::BUILTIN_SERVER
        && sqlx::query("UPDATE settings SET value = 'removed' WHERE key = $1 AND value = 'kept'")
            .bind(crate::db::BUILTIN_STATE)
            .execute(&mut **tx)
            .await?
            .rows_affected()
            > 0;
    note_purge(tx, PurgeKind::Server, name, at, at).await?;
    Ok(Some(RemovedServer {
        name: name.to_string(),
        builtin_gone,
    }))
}

/// An account hidden inside a transaction, with what is left to do once it is committed.
pub(crate) struct HiddenUser {
    key: String,
    kind: PurgeKind,
    /// The servers the account was in. `None` when it was hidden before.
    servers: Option<Vec<String>>,
    /// Whether anything changed: the account was hidden, or its name was banned.
    pub changed: bool,
    /// The P2P backups and synced identities the instance held for the account and removed
    /// when it hid it.
    p2p: (i64, i64),
    /// The encryption devices hiding it revoked.
    e2ee: Vec<String>,
}

impl HiddenUser {
    /// Whether the account was hidden here, which starts its purge.
    pub(crate) fn starts_purge(&self) -> bool {
        self.servers.is_some()
    }

    /// How many P2P backups and synced identities hiding the account removed.
    pub(crate) fn p2p_held(&self) -> (i64, i64) {
        self.p2p
    }

    async fn recount(&self, state: &AppState) {
        for server in self.servers.iter().flatten() {
            if let Err(e) = recount_members(&state.db, server).await {
                tracing::warn!("member count of {server} not updated: {e}");
            }
        }
    }

    /// Tells the account's encrypted DM partners that its devices are gone, and takes them out
    /// of its groups at once.
    pub(crate) async fn devices_gone(&self, state: &AppState) {
        if self.e2ee.is_empty() {
            return;
        }
        let devices: Vec<(String, &str)> =
            self.e2ee.iter().map(|d| (d.clone(), "revoked")).collect();
        if let Err(e) = crate::e2ee::sessions::announce(state, &self.key, &devices).await {
            tracing::warn!(
                "encryption devices of {} not removed yet: {e:?}",
                crate::log::Personal(&self.key)
            );
        }
    }

    /// Finishes what the transaction began: the member counts, and for an account hidden in
    /// it the sign-out, the word to its servers and the purge.
    pub(crate) async fn finish(self, state: &AppState) {
        self.recount(state).await;
        self.devices_gone(state).await;
        if let Some((kind, key)) = self.announce(state) {
            spawn_purge(state, kind, &key);
        }
    }

    /// Signs an account hidden here out everywhere and tells its servers that it left: the
    /// purge that is left to run, or `None` when it was hidden before.
    fn announce(self, state: &AppState) -> Option<(PurgeKind, String)> {
        let HiddenUser {
            key,
            kind,
            servers,
            changed: _,
            p2p: _,
            e2ee: _,
        } = self;
        let servers = servers?;
        state.hub.broadcast(WsEvent::TokensRevoked {
            username: key.clone(),
        });
        remove_user_events(state, key.clone(), servers);
        Some((kind, key))
    }
}

/// Hides the account `key` in a transaction of its own and recounts its servers, without the
/// sign-out and the purge: the servers it was in, or `None` when it was hidden before.
#[cfg(test)]
pub(crate) async fn hide_user_rows(
    state: &AppState,
    key: &str,
    kind: PurgeKind,
) -> Result<Option<Vec<String>>, ApiError> {
    let mut tx = state.db.begin().await?;
    let hidden = hide_user_in(&mut tx, key, kind, state.clock.unix()).await?;
    tx.commit().await?;
    hidden.recount(state).await;
    Ok(hidden.servers)
}

/// Hides the account `key` in `tx`, for a deletion or a ban.
pub(crate) async fn hide_user_in(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    key: &str,
    kind: PurgeKind,
    at: i64,
) -> Result<HiddenUser, ApiError> {
    // A directory delete or a moderation action can reach this path too.
    // Check the lock on the row that the update would actually hide.
    let hidden = sqlx::query(
        "UPDATE users SET password_hash = $1 WHERE username = $2 AND password_hash <> $1 AND policy_locked=0 AND site_admin_locked=0",
    )
    .bind(PURGING_HASH)
    .bind(key)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    if hidden == 0 {
        if super::config_file::account_locked(tx, key).await? {
            return Err(ApiError::invalid("Set in the config file", "username"));
        }
        let pending = user_row(&mut **tx, key)
            .await?
            .is_some_and(|u| u.password_hash == PURGING_HASH);
        if !pending {
            return Err(crate::api::access::missing(
                crate::api::access::Missing::User,
            ));
        }
        let changed = match kind {
            PurgeKind::Ban => {
                let banned = crate::db::ban_name(tx, key).await?;
                sqlx::query("UPDATE pending_purges SET kind = $1 WHERE kind = $2 AND key = $3")
                    .bind(PurgeKind::Ban.tag())
                    .bind(PurgeKind::User.tag())
                    .bind(key)
                    .execute(&mut **tx)
                    .await?;
                banned
            }
            PurgeKind::Server | PurgeKind::User => false,
        };
        return Ok(HiddenUser {
            key: key.to_string(),
            kind,
            servers: None,
            changed,
            p2p: (0, 0),
            e2ee: Vec::new(),
        });
    }
    let servers = member_servers(tx, key).await?;
    let p2p = crate::db::p2p_counts(tx, key).await?;
    forget_links(tx, key, at).await?;
    if kind == PurgeKind::Ban {
        crate::db::ban_name(tx, key).await?;
    }
    let e2ee = crate::e2ee::sessions::revoke_all(tx, key, "deleted", at).await?;
    account_deletion::cancel_in(tx, key).await?;
    note_purge(tx, kind, key, at, at).await?;
    Ok(HiddenUser {
        key: key.to_string(),
        kind,
        servers: Some(servers),
        changed: true,
        p2p,
        e2ee,
    })
}

/// Bans the account `key` from the instance in `tx`.
pub(crate) async fn ban_in(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    key: &str,
    at: i64,
) -> Result<HiddenUser, ApiError> {
    super::site_admins::ordinary_target(tx, key).await?;
    hide_user_in(tx, key, PurgeKind::Ban, at).await
}

/// Hides the account `key` for the site admin `admin`, noting in the same transaction what its
/// purge removes of the P2P data the instance holds when this starts it.
async fn hide_user(
    state: &AppState,
    admin: &SiteAdmin,
    key: &str,
    kind: PurgeKind,
) -> Result<(), ApiError> {
    let admin = admin.user().username.as_str();
    let mut tx = crate::db::begin_write(&state.db).await?;
    super::site_admins::ordinary_target(&mut tx, key).await?;
    let hidden = hide_user_in(&mut tx, key, kind, state.clock.unix()).await?;
    if hidden.starts_purge() {
        staff_audit::p2p_purge_in(&mut tx, admin, key, hidden.p2p_held(), state.clock.unix())
            .await?;
    }
    tx.commit().await?;
    hidden.finish(state).await;
    Ok(())
}

fn spawn_purge(state: &AppState, kind: PurgeKind, key: &str) {
    let (state, key) = (state.clone(), key.to_string());
    tokio::spawn(async move {
        if let Err(e) = finish_purge(&state, kind, &key).await {
            tracing::warn!(
                "purge of {} paused, the sweeper resumes it: {e}",
                Purged(kind, &key)
            );
        }
    });
}

struct Lease {
    renew: Option<tokio::task::JoinHandle<()>>,
    job: (Db, PurgeKind, String),
}

impl Lease {
    fn start(
        db: &Db,
        clock: &crate::clock::Clock,
        kind: PurgeKind,
        key: &str,
        every: Duration,
    ) -> Lease {
        let job = (db.clone(), kind, key.to_string());
        let (db, clock, key) = (db.clone(), clock.clone(), key.to_string());
        let renew = tokio::spawn(async move {
            let mut ticks = tokio::time::interval(every);
            ticks.tick().await;
            loop {
                ticks.tick().await;
                if let Err(e) = stamp_purge(&db, kind, &key, clock.unix()).await {
                    tracing::warn!(
                        "renewing the {} purge lease failed: {e}",
                        Purged(kind, &key)
                    );
                }
            }
        });
        Lease {
            renew: Some(renew),
            job,
        }
    }

    async fn end(mut self, finished: bool) {
        let Some(renew) = self.renew.take() else {
            return;
        };
        renew.abort();
        let _ = renew.await;
        if !finished {
            let (db, kind, key) = &self.job;
            release_purge(db, *kind, key).await;
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let Some(renew) = self.renew.take() else {
            return;
        };
        renew.abort();
        let (db, kind, key) = self.job.clone();
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                let _ = renew.await;
                release_purge(&db, kind, &key).await;
            });
        }
    }
}

pub(crate) async fn finish_purge(state: &AppState, kind: PurgeKind, key: &str) -> sqlx::Result<()> {
    let lease = Lease::start(&state.db, &state.clock, kind, key, LEASE_RENEW);
    let out = run_purge(state, kind, key).await;
    lease.end(out.is_ok()).await;
    out
}

async fn run_purge(state: &AppState, kind: PurgeKind, key: &str) -> sqlx::Result<()> {
    match kind {
        PurgeKind::Server => {
            purge_messages(
                &state.db,
                "channel_id IN (SELECT id FROM channels WHERE server = $1)",
                key,
            )
            .await?;
            crate::api::audit::purge_server(&state.db, key).await?;
            reports::purge_server(&state.db, key).await?;
            let mut tx = crate::db::purge::begin(&state.db, crate::db::purge::Long::Purge).await?;
            sqlx::query("DELETE FROM servers WHERE name = $1 AND password_hash = $2")
                .bind(key)
                .bind(PURGING_HASH)
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM seal_jobs WHERE place = $1")
                .bind(format!("s:{key}"))
                .execute(&mut *tx)
                .await?;
            clear_purge(&mut tx, kind, key).await?;
            tx.commit().await
        }
        PurgeKind::User | PurgeKind::Ban => {
            let pepper = crate::db::pepper(&state.db).await?;
            purge_messages(&state.db, "author = $1", key).await?;
            purge_messages(
                &state.db,
                "dm_id IN (SELECT id FROM dms WHERE user_a = $1 UNION ALL SELECT id FROM dms WHERE user_b = $1)",
                key,
            )
            .await?;
            let mut tx = crate::db::purge::begin(&state.db, crate::db::purge::Long::Purge).await?;
            sqlx::query("UPDATE users SET password_hash = password_hash WHERE username = $1")
                .bind(key)
                .execute(&mut *tx)
                .await?;
            let row = user_row(&mut *tx, key).await?;
            let purging = row.as_ref().is_none_or(|u| u.password_hash == PURGING_HASH);
            let gone = match purging {
                true => {
                    let gone = crate::api::friends::gone_of(&mut tx, key).await?;
                    let polls = crate::api::polls::forget_voter(
                        &mut tx,
                        &pepper,
                        key,
                        row.as_ref().map(|u| u.created_at),
                    )
                    .await?;
                    drop_user_rows(&state.db, &mut tx, key, state.clock.unix()).await?;
                    Some((gone, polls))
                }
                false => None,
            };
            clear_purge(&mut tx, kind, key).await?;
            tx.commit().await?;
            if let Some((gone, polls)) = gone {
                Policy::forget(&state.db);
                Policy::load(&state.db).await;
                for id in polls {
                    crate::api::polls::schedule_update(state, id);
                }
                crate::api::friends::announce_gone(state, key, gone).await;
            }
            Ok(())
        }
    }
}

async fn clear_purge(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    kind: PurgeKind,
    key: &str,
) -> sqlx::Result<()> {
    let kinds = kind.tags();
    sqlx::query("DELETE FROM pending_purges WHERE kind IN ($1, $2) AND key = $3")
        .bind(kinds[0])
        .bind(kinds[1])
        .bind(key)
        .execute(&mut **tx)
        .await
        .map(|_| ())
}

async fn claim_purge(state: &AppState, kind: PurgeKind, key: &str, t: i64) -> sqlx::Result<bool> {
    Ok(sqlx::query(
        "UPDATE pending_purges SET claimed_at = $1 WHERE kind = $2 AND key = $3 AND claimed_at < $4 AND self_requested = 0",
    )
    .bind(t)
    .bind(kind.tag())
    .bind(key)
    .bind(t - PURGE_LEASE)
    .execute(&state.db)
    .await?
    .rows_affected()
        == 1)
}

async fn stamp_purge(db: &Db, kind: PurgeKind, key: &str, at: i64) -> sqlx::Result<u64> {
    let [a, b] = kind.tags();
    Ok(
        sqlx::query(
            "UPDATE pending_purges SET claimed_at = $1 WHERE kind IN ($2, $3) AND key = $4",
        )
        .bind(at)
        .bind(a)
        .bind(b)
        .bind(key)
        .execute(db)
        .await?
        .rows_affected(),
    )
}

async fn release_purge(db: &Db, kind: PurgeKind, key: &str) {
    let released = stamp_purge(db, kind, key, 0).await;
    if let Err(e) = released {
        tracing::warn!("releasing the {} purge failed: {e}", Purged(kind, key));
    }
}

pub async fn resume_purges(state: &AppState) -> sqlx::Result<u64> {
    let t = state.clock.unix();
    let rows = sqlx::query(
        "SELECT kind, key, self_requested, created_at FROM pending_purges WHERE claimed_at < $1 AND (self_requested = 0 OR created_at <= $2) ORDER BY created_at LIMIT 100",
    )
    .bind(t - PURGE_LEASE)
    .bind(t - account_deletion::GRACE_SECS)
    .fetch_all(&state.db)
    .await?;
    let mut done = 0;
    for r in &rows {
        let (tag, key, own): (String, String, i64) = (r.try_get(0)?, r.try_get(1)?, r.try_get(2)?);
        let Some(kind) = PurgeKind::parse(&tag) else {
            continue;
        };
        let claimed = match own != 0 {
            true => begin_own(state, &key, r.try_get(3)?)
                .await
                .map_err(|e| e.error().to_string()),
            false => claim_purge(state, kind, &key, state.clock.unix())
                .await
                .map_err(|e| e.to_string()),
        };
        match claimed {
            Ok(true) => {}
            Ok(false) => continue,
            Err(e) => {
                tracing::warn!("claiming the {} purge failed: {e}", Purged(kind, &key));
                continue;
            }
        }
        match finish_purge(state, kind, &key).await {
            Ok(()) => done += 1,
            Err(e) => {
                tracing::warn!(
                    "purge of {} failed, retrying on the next sweep: {e}",
                    Purged(kind, &key)
                );
            }
        }
    }
    Ok(done)
}

/// Starts the deletion requested at `asked` only if it is still due and allowed.
async fn begin_own(state: &AppState, key: &str, asked: i64) -> Result<bool, ApiError> {
    let mut tx = state.db.begin().await?;
    super::two_factor::requirements::hold_site_admins(&mut tx).await?;
    sqlx::query("UPDATE users SET password_hash = password_hash WHERE username = $1")
        .bind(key)
        .execute(&mut *tx)
        .await?;
    let cutoff = state.clock.unix() - account_deletion::GRACE_SECS;
    if !crate::db::accounts::take_due_deletion(&mut tx, key, asked, cutoff).await? {
        return Ok(false);
    }
    let kept = match user_row(&mut *tx, key).await? {
        Some(user) if user.password_hash != PURGING_HASH => {
            account_deletion::refused(
                &mut tx,
                &state.sso.config,
                &user,
                state.limits.site_admins_min,
            )
            .await?
        }
        Some(_) | None => true,
    };
    if kept {
        tx.commit().await?;
        return Ok(false);
    }
    let hidden = hide_user_in(&mut tx, key, PurgeKind::User, state.clock.unix()).await?;
    tx.commit().await?;
    hidden.recount(state).await;
    hidden.devices_gone(state).await;
    Ok(hidden.announce(state).is_some())
}

async fn drop_sso_rows(tx: &mut sqlx::Transaction<'_, sqlx::Any>, key: &str) -> sqlx::Result<()> {
    for sql in [
        "DELETE FROM sso_links WHERE username = $1",
        "DELETE FROM scim_users WHERE username = $1",
        "DELETE FROM scim_group_members WHERE username = $1",
        "DELETE FROM sso_user_groups WHERE username = $1",
        "DELETE FROM sso_grants WHERE username = $1",
    ] {
        sqlx::query(sql).bind(key).execute(&mut **tx).await?;
    }
    Ok(())
}

/// Remove deleted account names from historical automation refusal details. Run history is kept
/// for the automation, but a target that no longer names an account must not remain recoverable
/// through `skipped[].target`.
async fn scrub_automation_targets(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    key: &str,
) -> sqlx::Result<()> {
    let rows = sqlx::query("SELECT id, detail FROM automation_runs")
        .fetch_all(&mut **tx)
        .await?;
    for row in rows {
        let id: i64 = row.try_get(0)?;
        let raw: String = row.try_get(1)?;
        let Ok(mut detail) = serde_json::from_str::<serde_json::Value>(&raw) else {
            continue;
        };
        let Some(skipped) = detail
            .get_mut("skipped")
            .and_then(serde_json::Value::as_array_mut)
        else {
            continue;
        };
        let mut changed = false;
        for item in skipped {
            if item.get("target").and_then(serde_json::Value::as_str) == Some(key)
                && let Some(object) = item.as_object_mut()
            {
                object.remove("target");
                changed = true;
            }
        }
        if changed {
            sqlx::query("UPDATE automation_runs SET detail = $1 WHERE id = $2")
                .bind(detail.to_string())
                .bind(id)
                .execute(&mut **tx)
                .await?;
        }
    }
    Ok(())
}

/// Ends the links, memberships and choices of the account `key` that hiding it and purging it
/// both remove: its sessions, P2P data, server memberships and the rows naming it as a maker.
async fn forget_links(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    key: &str,
    at: i64,
) -> sqlx::Result<()> {
    drop_sso_rows(tx, key).await?;
    scrub_automation_targets(tx, key).await?;
    crate::api::apps::placement::queue_erasure(tx, key).await?;
    crate::fed::servers::outbox::account_deleted(tx, key, at).await?;
    // The account's live links end before their maker is forgotten.
    sqlx::query("DELETE FROM guest_grants WHERE password_id IN (SELECT id FROM server_passwords WHERE created_by = $1 AND code_lookup IS NOT NULL AND code IS NULL AND revoked_at IS NULL)")
        .bind(key)
        .execute(&mut **tx)
        .await?;
    sqlx::query("UPDATE server_passwords SET revoked_at = $2, link_code = '', link_code_sealed = NULL WHERE created_by = $1 AND code_lookup IS NOT NULL AND code IS NULL AND revoked_at IS NULL")
        .bind(key)
        .bind(at)
        .execute(&mut **tx)
        .await?;
    for sql in [
        "DELETE FROM tokens WHERE username = $1",
        "DELETE FROM p2p_backups WHERE username = $1",
        "DELETE FROM p2p_backup_seq WHERE username = $1",
        "DELETE FROM p2p_listings WHERE username = $1",
        "DELETE FROM p2p_hook_posts WHERE hook_id IN (SELECT id FROM p2p_hooks WHERE username = $1)",
        "DELETE FROM p2p_hooks WHERE username = $1",
        "DELETE FROM p2p_out_deliveries WHERE hook_id IN (SELECT id FROM p2p_out_hooks WHERE username = $1)",
        "DELETE FROM p2p_out_hooks WHERE username = $1",
        "DELETE FROM p2p_identities WHERE username = $1",
        "DELETE FROM config_shares WHERE owner = $1",
        "DELETE FROM members WHERE username = $1",
        "DELETE FROM user_roles WHERE username = $1",
        "DELETE FROM presence_choices WHERE username = $1",
        "DELETE FROM interactions WHERE username = $1",
        "DELETE FROM server_bans WHERE username = $1",
        "DELETE FROM member_timeouts WHERE username = $1",
        "DELETE FROM member_profiles WHERE username = $1",
        "DELETE FROM member_notes WHERE username = $1",
        "UPDATE member_notes SET author = NULL WHERE author = $1",
        "DELETE FROM member_onboarding WHERE username = $1",
        "DELETE FROM member_channels WHERE username = $1",
        "UPDATE member_onboarding SET held_by = NULL WHERE held_by = $1",
        "UPDATE member_onboarding SET approved_by = NULL WHERE approved_by = $1",
        "UPDATE server_onboarding SET owner = NULL WHERE owner = $1",
        "UPDATE server_onboarding SET updated_by = NULL WHERE updated_by = $1",
        "UPDATE servers SET automations_version = automations_version + 1 WHERE name IN (SELECT server FROM automations WHERE owner = $1)",
        "UPDATE automations SET owner = NULL, status = 'paused_owner', status_detail = 'Its owner is gone' WHERE owner = $1",
        "UPDATE automations SET created_by = NULL WHERE created_by = $1",
        "UPDATE automations SET updated_by = NULL WHERE updated_by = $1",
        "DELETE FROM automation_jobs WHERE username = $1",
        "UPDATE automation_posts SET answers = NULL WHERE answers = $1",
        "DELETE FROM here_pings WHERE username = $1",
        "DELETE FROM bulk_delete_jobs WHERE username = $1",
        "DELETE FROM scheduled_messages WHERE username = $1",
        // A reused name must not inherit a mailbox or be added back to the old
        // account's correspondence by a reply. This marker does not reserve the name.
        "INSERT INTO letter_name_holds(username,until) VALUES($1,0) ON CONFLICT(username) DO NOTHING",
        // Leave shared objects and remote delivery receipts with their holders.
        // A recipient name in letter_delivered may belong to a different instance.
        "DELETE FROM letter_bcc WHERE id IN (SELECT id FROM letter_box WHERE username = $1 AND reasons = 'author')",
        "DELETE FROM letter_box WHERE username = $1",
        "DELETE FROM letter_ann_box WHERE username = $1",
        "DELETE FROM letter_gaps WHERE username = $1",
        "DELETE FROM letter_pulls WHERE username = $1",
        "DELETE FROM letter_threads WHERE username = $1",
        "DELETE FROM letter_left WHERE username = $1",
        "DELETE FROM letter_pending WHERE username = $1",
        "DELETE FROM letter_thread_labels WHERE username = $1",
        "DELETE FROM letter_labels WHERE username = $1",
        "DELETE FROM letter_drafts WHERE username = $1",
        "DELETE FROM letter_rules WHERE username = $1",
        "DELETE FROM letter_outbox WHERE username = $1",
        "DELETE FROM letter_known WHERE username = $1 OR address = $1",
        "DELETE FROM letter_blocks WHERE username = $1",
        "DELETE FROM letter_notes WHERE username = $1",
        "DELETE FROM letter_usage WHERE username = $1",
        "DELETE FROM notices WHERE username = $1",
        "UPDATE app_records SET author = '' WHERE author = $1",
        "UPDATE app_doc_versions SET author = '' WHERE author = $1",
        "UPDATE room_events SET interested = interested - 1 WHERE id IN (SELECT event_id FROM room_event_interest WHERE username = $1) AND interested > 0",
        "DELETE FROM room_event_interest WHERE username = $1",
        "DELETE FROM room_event_pings WHERE username = $1",
        "UPDATE room_events SET created_by = NULL WHERE created_by = $1",
        "DELETE FROM reminders WHERE username = $1",
        "DELETE FROM move_grants WHERE username = $1",
        "DELETE FROM role_memory WHERE username = $1",
        "UPDATE servers SET role_memory_by = NULL WHERE role_memory_by = $1",
        "UPDATE tickets SET opener = NULL WHERE opener = $1",
        "UPDATE tickets SET claimed_by = NULL WHERE claimed_by = $1",
        "UPDATE tickets SET closed_by = NULL WHERE closed_by = $1",
        "UPDATE server_passwords SET created_by = NULL WHERE created_by = $1",
        "UPDATE members SET invited_by = NULL WHERE invited_by = $1",
        "UPDATE webhooks SET creator = NULL, creator_mentions = 0 WHERE creator = $1",
        "UPDATE outgoing_webhooks SET creator = NULL WHERE creator = $1",
        "UPDATE servers SET creator = NULL WHERE creator = $1",
        "UPDATE servers SET upload_expiry_by = NULL WHERE upload_expiry_by = $1",
    ] {
        sqlx::query(sql).bind(key).execute(&mut **tx).await?;
    }
    for sql in [
        "DELETE FROM channel_perms WHERE subject = $1",
        "DELETE FROM category_perms WHERE subject = $1",
    ] {
        sqlx::query(sql)
            .bind(format!("u:{key}"))
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}

async fn drop_user_rows(
    db: &Db,
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    key: &str,
    at: i64,
) -> sqlx::Result<()> {
    crate::e2ee::sessions::purge(tx, key, at).await?;
    super::oauth::backchannel::remove_account(tx, key, at).await?;
    forget_links(tx, key, at).await?;
    super::applications::members::account_state(tx, key, false, at).await?;
    super::forum::interactions::forget(db, tx, key, None).await?;
    crate::activitypub::forget(tx, key).await?;
    for sql in [
        "DELETE FROM thread_follows WHERE username = $1",
        "DELETE FROM messages WHERE author = $1",
        "UPDATE messages SET fwd_author = NULL WHERE fwd_author = $1",
        "DELETE FROM dms WHERE user_a = $1",
        "DELETE FROM dms WHERE user_b = $1",
        "DELETE FROM pings WHERE username = $1",
        "DELETE FROM pings WHERE actor = $1",
        "DELETE FROM group_pings_read WHERE username = $1",
        "DELETE FROM reactions WHERE username = $1",
        "UPDATE poll_options SET added_by = NULL WHERE added_by = $1",
        "UPDATE polls SET closed_by = NULL WHERE closed_by = $1",
        "UPDATE messages SET pinned_by = NULL WHERE pinned_by = $1",
        "DELETE FROM channel_moderators WHERE subject = 'u:' || $1",
        "UPDATE forum_posts SET closed_by = NULL WHERE closed_by = $1",
        "UPDATE forum_posts SET locked_by = NULL WHERE locked_by = $1",
        "UPDATE forum_posts SET archived_by = NULL WHERE archived_by = $1",
        "UPDATE forum_posts SET answered_by = NULL WHERE answered_by = $1",
        "UPDATE post_revisions SET editor = NULL WHERE editor = $1",
        "UPDATE post_revisions SET hidden_by = NULL WHERE hidden_by = $1",
        "UPDATE post_wiki_heads SET editor = NULL WHERE editor = $1",
        "UPDATE server_bans SET banned_by = NULL WHERE banned_by = $1",
        "UPDATE member_timeouts SET set_by = NULL WHERE set_by = $1",
        "UPDATE media SET uploader = NULL WHERE uploader = $1",
        "UPDATE media SET charged_to = NULL WHERE charged_to = $1",
        "DELETE FROM read_state WHERE username = $1",
        "DELETE FROM blocks WHERE blocker = $1",
        "DELETE FROM blocks WHERE blocked = $1",
        "DELETE FROM friends WHERE username = $1",
        "DELETE FROM friends WHERE friend = $1",
        "DELETE FROM friend_requests WHERE sender = $1",
        "DELETE FROM friend_requests WHERE recipient = $1",
        "DELETE FROM friend_pings WHERE username = $1",
        "DELETE FROM friend_pings WHERE actor = $1",
        "DELETE FROM privacy WHERE username = $1",
        "DELETE FROM temp_passwords WHERE username = $1",
        "UPDATE temp_passwords SET issued_by = NULL WHERE issued_by = $1",
        "DELETE FROM registration_uses WHERE uid = (SELECT uid FROM users WHERE username = $1)",
        "DELETE FROM profile_jobs WHERE uid = (SELECT uid FROM users WHERE username = $1)",
        "UPDATE profile_jobs SET actor = NULL WHERE actor = $1",
        "DELETE FROM user_policy WHERE uid = (SELECT uid FROM users WHERE username = $1)",
        "UPDATE user_policy SET set_by = NULL WHERE set_by = $1",
        "UPDATE profiles SET created_by = NULL WHERE created_by = $1",
        "UPDATE registration_codes SET created_by = NULL WHERE created_by = $1",
        "UPDATE users SET site_admin_by = NULL WHERE site_admin_by = $1",
        "DELETE FROM account_factors WHERE uid = (SELECT uid FROM users WHERE username = $1)",
        "DELETE FROM recovery_codes WHERE uid = (SELECT uid FROM users WHERE username = $1)",
        "DELETE FROM auth_pending WHERE uid = (SELECT uid FROM users WHERE username = $1)",
        "DELETE FROM second_factor_failures WHERE uid = (SELECT uid FROM users WHERE username = $1)",
        "DELETE FROM trusted_devices WHERE uid = (SELECT uid FROM users WHERE username = $1)",
        "DELETE FROM protection_grace WHERE uid = (SELECT uid FROM users WHERE username = $1)",
        "DELETE FROM application_members WHERE uid = (SELECT uid FROM users WHERE username = $1)",
        "UPDATE applications SET activity_rows=activity_rows-(SELECT COUNT(*) FROM grant_activity e JOIN grants g ON g.id=e.grant_id JOIN users u ON g.uid=u.uid WHERE u.username=$1 AND g.app_id=applications.id) WHERE id IN (SELECT g.app_id FROM grants g JOIN users u ON g.uid=u.uid WHERE u.username=$1)",
        "DELETE FROM grants WHERE uid = (SELECT uid FROM users WHERE username = $1)",
        "DELETE FROM users WHERE username = $1",
    ] {
        sqlx::query(sql).bind(key).execute(&mut **tx).await?;
    }
    crate::api::bulk_delete::forget_author(tx, key).await?;
    crate::api::audit::forget_user(tx, key).await?;
    reports::forget_user(db, tx, key).await?;
    crate::api::policy::forget_creator(tx, key).await?;
    crate::api::instance_audit::forget_user(tx, key).await
}

/// Ban an account from the instance
///
/// Removes the account like `DELETE /api/v1/admin/users/{username}` and keeps its username from
/// being registered again. Refused for the caller's own account (400). General rate-limit
/// bucket.
#[utoipa::path(post, path = "/api/v1/admin/ban", tag = "Admin", operation_id = "admin_ban_user", request_body = BanReq, responses((status = 200, description = "The account is banned", body = OkResp), (status = 400, description = "`Cannot ban yourself`, or malformed JSON (plain-text framework error)", body = crate::api::ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = crate::api::ApiErrorBody), (status = 404, description = "`Not found`: the caller is not a site administrator, or no account by that name", body = crate::api::ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn ban_user(
    State(state): State<AppState>,
    Authed(user): Authed,
    Json(req): Json<BanReq>,
) -> Result<Json<OkResp>, ApiError> {
    let admin = SiteAdmin::of(user)?;
    let BanReq { username } = req;
    let key = username.to_lowercase();
    if key == admin.user().username {
        return Err(ApiError::invalid(BAN_SELF, "username"));
    }
    hide_user(&state, &admin, &key, PurgeKind::Ban).await?;
    Ok(ok())
}

pub(crate) const BAN_SELF: &str = "Cannot ban yourself";

async fn member_servers(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    username: &str,
) -> sqlx::Result<Vec<String>> {
    let rows = sqlx::query("SELECT server FROM members WHERE username = $1")
        .bind(username)
        .fetch_all(&mut **tx)
        .await?;
    let servers = rows
        .iter()
        .map(|r| r.try_get(0))
        .collect::<sqlx::Result<Vec<_>>>()?;
    Ok(servers)
}

fn remove_user_events(state: &AppState, username: String, servers: Vec<String>) {
    state.hub.broadcast(WsEvent::Banned {
        username: username.clone(),
    });
    for server in servers {
        state.hub.broadcast(WsEvent::MemberLeft {
            server,
            username: username.clone(),
        });
    }
}

/// Delete an account
///
/// Removes the account, its sessions, memberships and messages. The username can be registered
/// again. Refused for the caller's own account (400). General rate-limit bucket.
#[utoipa::path(delete, path = "/api/v1/admin/users/{username}", tag = "Admin", operation_id = "admin_delete_user", params(("username" = String, Path, description = "Username, case-insensitive")), responses((status = 200, description = "The account is gone", body = OkResp), (status = 400, description = "`Cannot delete yourself`", body = crate::api::ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = crate::api::ApiErrorBody), (status = 404, description = "`Not found`: the caller is not a site administrator, or no account by that name", body = crate::api::ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn delete_user(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(username): Path<String>,
) -> Result<Json<OkResp>, ApiError> {
    let admin = SiteAdmin::of(user)?;
    let key = username.to_lowercase();
    if key == admin.user().username {
        return Err(ApiError::invalid("Cannot delete yourself", "username"));
    }
    hide_user(&state, &admin, &key, PurgeKind::User).await?;
    Ok(ok())
}

/// Answer of `DELETE /api/v1/admin/users/{username}/recovery`.
#[derive(Serialize, utoipa::ToSchema)]
pub struct PhraseRemoved {
    /// Whether the account had a backup phrase.
    pub removed: bool,
}

/// Remove the backup phrase of an account
///
/// Removes the account's backup phrase, so it can no longer recover with it, and notes it in
/// the instance audit log. Refused for the caller's own account (400). General rate-limit
/// bucket.
#[utoipa::path(delete, path = "/api/v1/admin/users/{username}/recovery", tag = "Admin", operation_id = "admin_remove_phrase", params(("username" = String, Path, description = "Username, case-insensitive")), responses((status = 200, description = "Whether a phrase was removed", body = PhraseRemoved), (status = 400, description = "`Cannot remove your own backup phrase here`", body = crate::api::ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = crate::api::ApiErrorBody), (status = 404, description = "`Not found`: the caller is not a site administrator", body = crate::api::ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn remove_phrase(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(username): Path<String>,
) -> Result<Json<PhraseRemoved>, ApiError> {
    let user = SiteAdmin::of(user)?.into_user();
    let key = username.to_lowercase();
    if key == user.username {
        return Err(ApiError::invalid(
            "Cannot remove your own backup phrase here",
            "username",
        ));
    }
    if key.contains('\0') {
        return Ok(Json(PhraseRemoved { removed: false }));
    }
    let mut tx = crate::db::begin_write(&state.db).await?;
    super::two_factor::requirements::hold_site_admins(&mut tx).await?;
    let admin = sqlx::query(
        "SELECT 1 FROM users WHERE username=$1 AND is_site_admin<>0 AND password_hash<>'!purging'",
    )
    .bind(&key)
    .fetch_optional(&mut *tx)
    .await?
    .is_some();
    let had_admin =
        admin && super::site_admins::guard_requirement_change(&mut tx, &state.sso.config).await?;
    let removed =
        crate::api::recovery::clear_phrase(&mut tx, &key, crate::api::recovery::Clearing::Live)
            .await?;
    if removed {
        if had_admin
            && !super::site_admins::guard_requirement_change(&mut tx, &state.sso.config).await?
        {
            return Err(ApiError::invalid(
                rchat_identity::protections::NO_ADMIN_LEFT,
                "username",
            ));
        }
        crate::automations::members::rights_of_account(&mut tx, &key).await?;
        crate::api::instance_audit::record_in(
            &mut tx,
            &user.username,
            "user.remove_phrase",
            Some(&key),
            serde_json::json!({}),
            state.clock.unix(),
        )
        .await?;
    }
    tx.commit().await?;
    Ok(Json(PhraseRemoved { removed }))
}

/// List the servers an account created
///
/// The servers whose creator is the account, by name, as pages of `limit` (default and max 50).
/// Page with `cursor` from the `X-Next-Cursor` response header. General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/admin/users/{username}/servers", tag = "Admin", operation_id = "admin_user_servers", params(("username" = String, Path, description = "Username, case-insensitive"), AdminQuery), responses((status = 200, description = "A page of servers", body = Vec<ServerSummaryLite>, headers(("x-next-cursor" = String, description = "Cursor for the next page; absent on the last page"))), (status = 400, description = "An invalid cursor, or a value of the wrong type (plain-text framework error)", body = crate::api::ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = crate::api::ApiErrorBody), (status = 404, description = "`Not found`: the caller is not a site administrator", body = crate::api::ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn user_servers(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(username): Path<String>,
    Query(query): Query<AdminQuery>,
) -> Result<Paged<ServerSummaryLite>, ApiError> {
    SiteAdmin::of(user)?;
    let page = query.page()?;
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {} FROM servers WHERE creator = $1 AND name > $2 AND COALESCE(password_hash, '') <> '!purging' ORDER BY name LIMIT $3 OFFSET $4",
        crate::api::access::LITE_COLUMNS
    )))
    .bind(username.to_lowercase())
    .bind(page.after.clone().unwrap_or_default())
    .bind(page.limit + 1)
    .bind(match page.after {
        Some(_) => 0,
        None => page.offset,
    })
    .fetch_all(&state.read())
    .await?;
    let more = rows.len() as i64 > page.limit;
    let rows = rows.iter().take(page.limit as usize).collect();
    let servers = crate::api::access::lite_page(&state.read(), rows).await?;
    let next = match (more, servers.last()) {
        (true, Some(s)) => Some(encode_cursor(&[&s.name])),
        _ => None,
    };
    Ok(Paged(servers, next))
}

/// Delete a message as the instance
///
/// Deletes one message of a server channel or DM. A message in a private channel the caller has
/// not opened answers as that channel does. Its channel gets `message_deleted`, and the
/// server's audit log notes it. General rate-limit bucket.
#[utoipa::path(delete, path = "/api/v1/admin/messages/{id}", tag = "Admin", operation_id = "admin_delete_message", params(("id" = i64, Path, description = "Message id")), responses((status = 200, description = "The message is gone", body = OkResp), (status = 401, description = "Missing or unknown bearer token", body = crate::api::ApiErrorBody), (status = 403, description = "`Confirm to open this channel`: a private channel that `POST /api/v1/admin/channels/{id}/staff_view` has not opened", body = crate::api::ApiErrorBody), (status = 404, description = "`Not found`: the caller is not a site administrator, or no such message", body = crate::api::ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn delete_message(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
) -> Result<Json<OkResp>, ApiError> {
    let admin = SiteAdmin::of(user)?;
    let scope = staff_message(&state.db, admin.staff(), id).await?;
    let channel = match scope.scope().channel_id() {
        Some(cid) => crate::api::audit::channel_ref(&state.db, cid).await?,
        None => None,
    };
    let mut tx = state.db.begin().await?;
    if let Some(cid) = scope.scope().channel_id() {
        Box::pin(crate::automations::produce::message_deleted(
            &mut tx,
            &state,
            cid,
            id,
            scope.scope().author(),
            crate::automations::produce::DeletedBy::Staff,
        ))
        .await?;
    }
    sqlx::query("DELETE FROM messages WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    if let (Some(server), Some(channel)) = (&scope.scope().server(), &channel) {
        crate::api::audit::record(
            &mut tx,
            crate::api::audit::message_entry(
                server,
                &crate::api::audit::Actor::staff(admin.staff()),
                crate::api::audit::Action::MessageDelete,
                id,
                scope.scope().author(),
                channel,
            ),
        )
        .await?;
    }
    tx.commit().await?;
    let msg = scope.scope();
    let (channel_id, dm_id, thread_root_id, kind, server, dm_users) = (
        msg.channel_id(),
        msg.dm_id(),
        msg.thread_root_id(),
        msg.kind().to_string(),
        msg.server().map(str::to_string),
        msg.dm_users().map(<[String]>::to_vec),
    );
    state.hub.broadcast(WsEvent::MessageDeleted {
        at: crate::ws::At {
            server,
            channel_id,
            dm_id,
            dm_users,
        },
        id,
        thread_root_id,
        notice: Some(crate::api::access::is_membership_notice(&kind)),
    });
    Ok(ok())
}

#[cfg(test)]
mod social_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_site_admin_holds_instance_powers() {
        let root = crate::api::test_util::mem_user("root", true);
        let bob = crate::api::test_util::mem_user("bob", false);
        assert!(root.staff().is_some_and(|s| s.user().username == "root"));
        assert!(bob.staff().is_none());
        assert!(root.plain().staff().is_none());
        assert_eq!(root.plain().username, "root");
        assert!(SiteAdmin::of(root).is_ok_and(|a| a.staff().user().username == "root"));
        let refused = SiteAdmin::of(bob).err().expect("refused");
        assert_eq!(
            (
                refused.status(),
                refused.error(),
                refused.reason().is_none()
            ),
            (StatusCode::NOT_FOUND, "Not found", true)
        );
    }
    use crate::api::Settings;
    use crate::api::auth::{AuthResp, RegisterReq, register};
    use crate::api::test_util::{done, temp_state};
    use crate::db::{Db, get_user, now};
    use serde_json::json;

    async fn reg(state: &AppState, name: &str) -> Result<Json<AuthResp>, ApiError> {
        let req: RegisterReq = serde_json::from_value(json!({
            "username": name,
            "password": "a",
            "avatar_kind": "identicon"
        }))
        .expect("register req");
        register(State(state.clone()), Default::default(), Json(req)).await
    }

    #[test]
    fn purge_log_lines_never_name_an_account() {
        let server = Purged(PurgeKind::Server, "club").to_string();
        assert_eq!(server, format!("{} club", PurgeKind::Server.tag()));
        for kind in [PurgeKind::User, PurgeKind::Ban] {
            let line = Purged(kind, "alice").to_string();
            assert!(!line.contains("alice"), "{line}");
            assert!(line.contains("user#"), "{line}");
        }
    }

    #[tokio::test]
    async fn purge_drops_private_letters() {
        use crate::db::letters::{self, SendInput, drafts};
        for (state, db) in crate::api::test_util::each_db("purge_letters").await {
            for name in ["root", "bob", "carol"] {
                let _ = reg(&state, name).await.unwrap();
            }
            let input = SendInput {
                to: vec!["carol".into()],
                cc: vec![],
                bcc: vec!["root".into()],
                subject: "Original".into(),
                body: "Only for the original recipients".into(),
                files: vec![],
            };
            let first = letters::create(&state.db, "bob", &input, None, 1)
                .await
                .unwrap();
            let draft = drafts::Draft {
                id: "scheduled".into(),
                input,
                parent: Some(first.id.clone()),
                send_at: Some(120),
                updated_at: 2,
            };
            drafts::save(&state.db, "bob", &draft, None, 10)
                .await
                .unwrap();
            let owner = get_user(&state.db, "root").await.unwrap().unwrap();
            let _ = delete_user(State(state.clone()), Authed(owner), Path("bob".into()))
                .await
                .unwrap();
            settle(&state.db).await;
            let _ = reg(&state, "bob").await.unwrap();
            assert!(
                letters::thread(&state.db, "bob", &first.cid, 3)
                    .await
                    .unwrap()
                    .is_none()
            );
            assert!(drafts::list(&state.db, "bob").await.unwrap().is_empty());
            assert_eq!(
                count(
                    &state.db,
                    "SELECT COUNT(*) FROM letter_box WHERE username='bob'"
                )
                .await,
                0
            );
            assert_eq!(count(&state.db, "SELECT COUNT(*) FROM letter_bcc").await, 0);
            let copy = letters::thread(&state.db, "carol", &first.cid, 3)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                copy.messages[0].body.as_deref(),
                Some("Only for the original recipients")
            );
            assert!(copy.messages[0].bcc.is_empty());
            let reply = SendInput {
                to: vec!["bob".into()],
                cc: vec![],
                bcc: vec![],
                subject: "Reply".into(),
                body: "Do not send the private history".into(),
                files: vec![],
            };
            assert!(matches!(
                letters::create(&state.db, "carol", &reply, Some(&first.id), 4).await,
                Err(sqlx::Error::Protocol(reason)) if reason == "new_recipient_account"
            ));
            assert!(
                letters::thread(&state.db, "bob", &first.cid, 5)
                    .await
                    .unwrap()
                    .is_none()
            );
            letters::create(&state.db, "carol", &reply, None, 6)
                .await
                .unwrap();
            db.done(state).await;
        }
    }

    #[tokio::test]
    async fn purge_drops_sso_rows() {
        for (state, db) in crate::api::test_util::each_db("purge_sso_rows").await {
            for name in ["root", "bob", "carol", "dora"] {
                let _ = reg(&state, name).await.unwrap();
            }
            sqlx::query("INSERT INTO scim_groups(id,display_name,created_at,updated_at) VALUES('group','Group',1,1)").execute(&state.db).await.unwrap();
            for user in ["bob", "carol", "dora"] {
                for stmt in [
                    "INSERT INTO sso_links(issuer,subject,provider,username,linked_at,last_login_at) VALUES('issuer',$1,'idp',$1,1,1)",
                    "INSERT INTO scim_users(id,username,user_name_key,created_at,updated_at) VALUES($1,$1,$1,1,1)",
                    "INSERT INTO scim_group_members(group_id,username) VALUES('group',$1)",
                    "INSERT INTO sso_user_groups(username,source,grp) VALUES($1,'idp','group')",
                    "INSERT INTO sso_grants(username,server,created_at) VALUES($1,'rchat',1)",
                ] {
                    sqlx::query(stmt)
                        .bind(user)
                        .execute(&state.db)
                        .await
                        .unwrap();
                }
            }
            let root = crate::db::get_user(&state.db, "root")
                .await
                .unwrap()
                .unwrap();
            let _ = delete_user(State(state.clone()), Authed(root), Path("bob".into()))
                .await
                .unwrap();
            settle(&state.db).await;
            sqlx::query("UPDATE users SET password_hash = $1 WHERE username = 'dora'")
                .bind(PURGING_HASH)
                .execute(&state.db)
                .await
                .unwrap();
            for stmt in [
                "INSERT INTO webhooks(server, channel_id, name, token_hash, creator, creator_mentions, created_at) SELECT 'rchat', id, 'Hook', 'x', 'dora', 1, 1 FROM channels WHERE server = 'rchat' ORDER BY id LIMIT 1",
                "INSERT INTO outgoing_webhooks(server, name, url, events, secret, creator, created_at) VALUES('rchat', 'Out', 'https://example.invalid/', '[]', '', 'dora', 1)",
                "INSERT INTO bulk_delete_jobs(username, scope, created_at) VALUES('dora', 'all', 1)",
            ] {
                sqlx::query(stmt).execute(&state.db).await.unwrap();
            }
            sqlx::query("INSERT INTO pending_purges(kind,key,created_at,claimed_at) VALUES('user','dora',1,0)").execute(&state.db).await.unwrap();
            assert_eq!(resume_purges(&state).await.unwrap(), 1);
            settle(&state.db).await;
            for sql in [
                "SELECT COUNT(*) FROM webhooks WHERE creator IS NOT NULL OR creator_mentions <> 0",
                "SELECT COUNT(*) FROM outgoing_webhooks WHERE creator IS NOT NULL",
                "SELECT COUNT(*) FROM bulk_delete_jobs WHERE username = 'dora'",
            ] {
                assert_eq!(count(&state.db, sql).await, 0, "{sql}");
            }
            assert_eq!(count(&state.db, "SELECT COUNT(*) FROM webhooks").await, 1);
            for table in [
                "sso_links",
                "scim_users",
                "scim_group_members",
                "sso_user_groups",
                "sso_grants",
            ] {
                assert_eq!(
                    count(
                        &state.db,
                        &format!("SELECT COUNT(*) FROM {table} WHERE username='carol'")
                    )
                    .await,
                    1
                );
                assert_eq!(
                    count(
                        &state.db,
                        &format!("SELECT COUNT(*) FROM {table} WHERE username IN ('bob','dora')")
                    )
                    .await,
                    0
                );
            }
            db.done(state).await;
        }
    }
    async fn settle(db: &Db) {
        for _ in 0..200 {
            if count(db, "SELECT COUNT(*) FROM pending_purges").await == 0 {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
        panic!("purge did not finish");
    }

    fn drained(rx: &mut tokio::sync::broadcast::Receiver<WsEvent>) -> Vec<WsEvent> {
        std::iter::from_fn(|| rx.try_recv().ok()).collect()
    }

    #[test]
    fn a_word_a_choice_control_does_not_take_is_an_invalid_value_of_it() {
        for (key, word, text) in [
            (
                ProfileChoices::KEY,
                "wider",
                "profile_choices: expected any, narrower or site",
            ),
            (
                Level::KEY,
                "nobody",
                "profile_visibility: expected everyone, public_servers or shared",
            ),
        ] {
            let ApiError(code, error, reason) = stored_choice(key, word).expect_err(word);
            assert_eq!((code, error.as_str()), (StatusCode::BAD_REQUEST, text));
            let crate::api::Reason {
                kind,
                control,
                value: _,
                retry_after,
                field,
                until: _,
                channel: _,
                problems: _,
                device: _,
                epoch: _,
                detail: _,
                rule_message: _,
                second_factor: _,
                setup: _,
            } = *reason.expect("a reason");
            assert_eq!(
                (kind, control, retry_after, field.as_deref()),
                (crate::api::ReasonKind::Invalid, None, None, Some(key)),
                "{key}"
            );
        }
        assert_eq!(
            stored_choice(ProfileChoices::KEY, "Site").ok().as_deref(),
            Some("site")
        );
    }

    async fn count(db: &Db, sql: &str) -> i64 {
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .fetch_one(db)
            .await
            .expect("count query")
            .try_get(0)
            .expect("count value")
    }

    /// The site admin deletes alice, who made `club` (bob is a member), banned carol from it,
    /// timed bob out, uploaded a file, owned a webhook that posted one and was among the online
    /// members bob's `@here` pinged. Then someone registers `alice` again and joins `club`.
    async fn a_newcomer_takes_a_deleted_creators_name(state: AppState) -> AppState {
        use crate::api::servers::{create_server, get_server, join_server, list_members};
        use crate::api::test_util::mem_user;
        use crate::api::{MaybeAuthed, Member};
        use axum::extract::{Query, RawQuery};
        use axum::http::HeaderMap;
        let db = &state.db;
        let root = || Authed(mem_user("root", true));
        for name in ["root", "alice", "bob", "dora", "erin"] {
            let _ = reg(&state, name).await.expect("register");
        }
        let user = |name: &'static str| {
            let db = db.clone();
            async move { get_user(&db, name).await.expect("user").expect("exists") }
        };
        for (maker, server) in [("alice", "Club"), ("dora", "Den"), ("erin", "Eyrie")] {
            let made = create_server(
                State(state.clone()),
                Authed(user(maker).await),
                Json(serde_json::from_value(json!({ "name": server })).expect("req")),
            )
            .await
            .expect("create")
            .0
            .server;
            assert_eq!(made.creator.as_deref(), Some(maker));
        }
        let _ = join_server(
            State(state.clone()),
            Authed(user("bob").await),
            Path("club".to_string()),
            None,
        )
        .await
        .expect("bob joins");
        for sql in [
            "INSERT INTO server_bans(server, username, banned_by, created_at) VALUES('club', 'carol', 'alice', 1)",
            "INSERT INTO member_timeouts(server, username, until, reason, set_by, created_at) VALUES('club', 'bob', 99999999999, NULL, 'alice', 1)",
            "INSERT INTO media(id, filename, mime, size, uploader, uploaded_at) VALUES('own', 'a.txt', 'text/plain', 1, 'alice', 99999999999)",
            "INSERT INTO media(id, filename, mime, size, uploader, uploaded_at, charged_to, charged_server) VALUES('hook', 'h.txt', 'text/plain', 1, '@webhook:1', 99999999999, 'alice', 'club')",
        ] {
            sqlx::query(sql).execute(db).await.expect(sql);
        }
        let t = now() - 100;
        for sql in [
            format!("INSERT INTO messages(channel_id, author, content, created_at) SELECT id, 'bob', '@here hi', {t} FROM channels WHERE server = 'club'"),
            format!("INSERT INTO group_pings(message_id, channel_id, server, kind, actor, created_at) SELECT id, channel_id, 'club', 'here', 'bob', {t} FROM messages WHERE content = '@here hi'"),
            "INSERT INTO here_pings(ping_id, username) SELECT g.id, u.username FROM group_pings g, users u WHERE u.username IN ('alice', 'dora', 'erin', 'root')".to_string(),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(sql.clone()))
                .execute(db)
                .await
                .expect(&sql);
        }
        let pinged = |name: &'static str| {
            let db = db.clone();
            async move {
                count(
                    &db,
                    &format!("SELECT COUNT(*) FROM here_pings WHERE username = '{name}'"),
                )
                .await
            }
        };
        let creator = |server: &'static str| {
            let db = db.clone();
            async move {
                sqlx::query("SELECT creator FROM servers WHERE name = $1")
                    .bind(server)
                    .fetch_one(&db)
                    .await
                    .expect("server")
                    .try_get::<Option<String>, _>(0)
                    .expect("creator")
            }
        };

        let _ = delete_user(State(state.clone()), root(), Path("alice".to_string()))
            .await
            .expect("delete alice");
        assert_eq!(
            creator("club").await,
            None,
            "the creator goes with the account, before the purge finishes"
        );
        assert_eq!(pinged("alice").await, 0, "so do the @here pings to it");
        settle(db).await;
        assert!(get_user(db, "alice").await.expect("q").is_none());
        assert_eq!(pinged("alice").await, 0);
        let _ = reg(&state, "alice").await.expect("the name is free again");
        let newcomer = user("alice").await;
        let joined = join_server(
            State(state.clone()),
            Authed(newcomer.clone()),
            Path("club".to_string()),
            None,
        )
        .await
        .expect("the newcomer joins")
        .0;
        assert_eq!(joined.creator, None, "the joined server names no creator");
        let detail = get_server(
            State(state.clone()),
            MaybeAuthed(Some(user("bob").await)),
            HeaderMap::new(),
            Path("club".to_string()),
        )
        .await
        .expect("detail")
        .0;
        assert_eq!(detail.creator, None, "the server detail names no creator");
        let members: Vec<Member> = list_members(
            State(state.clone()),
            MaybeAuthed(Some(user("bob").await)),
            HeaderMap::new(),
            Path("club".to_string()),
            RawQuery(None),
        )
        .await
        .expect("members")
        .0;
        let listed = members
            .iter()
            .find(|m| m.user.username == "alice")
            .expect("the newcomer is a member");
        assert!(
            !listed.is_creator && !listed.is_admin,
            "no Creator badge in the member list"
        );
        let profile = crate::api::users::profile(
            State(state.clone()),
            MaybeAuthed(Some(user("bob").await)),
            HeaderMap::new(),
            Path("alice".to_string()),
            Query(serde_json::from_value(json!({ "server": "club" })).expect("query")),
        )
        .await
        .expect("profile")
        .0;
        let card = profile.member.expect("the newcomer's membership");
        assert!(!card.is_creator, "no Creator badge on the profile card");
        let mine = crate::api::servers::my_servers_page(db, "alice", 0, None, 50)
            .await
            .expect("the newcomer's servers");
        assert!(
            mine.items.iter().all(|s| s.creator.is_none()),
            "the newcomer's own server list names no creator"
        );
        let made = user_servers(
            State(state.clone()),
            root(),
            Path("alice".to_string()),
            Query(serde_json::from_value(json!({})).expect("query")),
        )
        .await
        .expect("the site admin's list")
        .0;
        assert!(
            made.is_empty(),
            "the site admin's list shows no server made by the newcomer"
        );
        for (what, sql) in [
            (
                "who banned",
                "SELECT COUNT(*) FROM server_bans WHERE banned_by = 'alice'",
            ),
            (
                "who set a timeout",
                "SELECT COUNT(*) FROM member_timeouts WHERE set_by = 'alice'",
            ),
            (
                "an upload",
                "SELECT COUNT(*) FROM media WHERE uploader = 'alice'",
            ),
            (
                "a webhook's upload",
                "SELECT COUNT(*) FROM media WHERE charged_to = 'alice'",
            ),
        ] {
            assert_eq!(count(db, sql).await, 0, "{what} is not the newcomer's");
        }
        assert_eq!(
            count(
                db,
                "SELECT COUNT(*) FROM server_bans WHERE server = 'club' AND username = 'carol'"
            )
            .await,
            1,
            "the ban itself stays"
        );
        assert_eq!(
            count(db, "SELECT COUNT(*) FROM media WHERE id = 'hook' AND uploader = '@webhook:1' AND charged_server = 'club'").await,
            1,
            "the webhook's file stays its webhook's"
        );
        sqlx::query(
            "UPDATE members SET joined_at = 0 WHERE server = 'club' AND username = 'alice'",
        )
        .execute(db)
        .await
        .expect("joined before the ping");
        let unseen = crate::api::pings::group_unseen(db, "alice", &[])
            .await
            .expect("unseen");
        assert!(
            unseen.is_empty(),
            "no @here ping addressed to the deleted account reaches the newcomer"
        );
        assert_eq!(pinged("root").await, 1, "other members' pings stay");

        let _ = ban_user(
            State(state.clone()),
            root(),
            Json(serde_json::from_value(json!({ "username": "dora" })).expect("ban")),
        )
        .await
        .expect("a site-wide ban");
        assert_eq!(creator("den").await, None, "a site-wide ban clears it too");
        settle(db).await;
        assert_eq!(creator("den").await, None);
        assert_eq!(pinged("dora").await, 0);

        // A delete an older build began: the account is hidden, its purge is still pending and
        // the server still names it.
        sqlx::query("UPDATE users SET password_hash = $1 WHERE username = 'erin'")
            .bind(PURGING_HASH)
            .execute(db)
            .await
            .expect("hidden");
        sqlx::query("INSERT INTO pending_purges(kind, key, created_at, claimed_at) VALUES('user', 'erin', 1, 0)")
            .execute(db)
            .await
            .expect("pending");
        assert_eq!(creator("eyrie").await.as_deref(), Some("erin"));
        assert_eq!(pinged("erin").await, 1);
        resume_purges(&state)
            .await
            .expect("the purge resumed at start");
        settle(db).await;
        assert!(get_user(db, "erin").await.expect("q").is_none());
        assert_eq!(
            creator("eyrie").await,
            None,
            "the resumed purge clears it with the account"
        );
        assert_eq!(pinged("erin").await, 0, "and its @here pings");
        state
    }

    #[tokio::test]
    async fn a_deleted_creators_name_gives_a_newcomer_nothing() {
        let (state, path) = temp_state("creator_cleared").await;
        done(a_newcomer_takes_a_deleted_creators_name(state).await, path).await;
        if let Some((state, temp)) = crate::api::test_util::pg_state("creator_cleared").await {
            crate::api::test_util::pg_done(
                a_newcomer_takes_a_deleted_creators_name(state).await,
                temp,
            )
            .await;
        }
    }

    #[tokio::test]
    async fn ban_cascade() {
        let (state, path) = temp_state("ban").await;
        let _ = reg(&state, "alice").await.expect("register alice");
        let _ = reg(&state, "bob").await.expect("register bob");
        let db = &state.db;
        sqlx::query(
            "INSERT INTO servers(name, display_name, creator, created_at) VALUES('bobs', 'Bobs', 'bob', $1)",
        )
        .bind(now())
        .execute(db)
        .await
        .expect("insert server");
        sqlx::query("INSERT INTO members(server, username, joined_at) VALUES('bobs', 'bob', 1)")
            .execute(db)
            .await
            .expect("bob joins bobs");
        let cid: i64 = sqlx::query("SELECT id FROM channels WHERE server = 'rchat'")
            .fetch_one(db)
            .await
            .expect("general channel")
            .try_get(0)
            .expect("channel id");
        sqlx::query("INSERT INTO messages(channel_id, author, content, created_at) VALUES($1, 'bob', 'hi', $2)")
            .bind(cid)
            .bind(now())
            .execute(db)
            .await
            .expect("bob message");
        let dm: i64 =
            sqlx::query("INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob') RETURNING id")
                .fetch_one(db)
                .await
                .expect("open dm")
                .try_get(0)
                .expect("dm id");
        sqlx::query("INSERT INTO messages(dm_id, author, content, created_at) VALUES($1, 'alice', 'yo', $2)")
            .bind(dm)
            .bind(now())
            .execute(db)
            .await
            .expect("dm message");
        for sql in [
            "INSERT INTO server_passwords(server, hash, lookup, created_by, created_at) VALUES('rchat', '!lookup', 'l', 'bob', 1)",
            "INSERT INTO read_state(username, scope, last_read) VALUES('bob', 'c1', 1)",
            "INSERT INTO messages(channel_id, author, content, pinned_at, pinned_by, created_at) VALUES((SELECT id FROM channels WHERE server = 'rchat'), 'alice', 'pinned', 1, 'bob', 1)",
        ] {
            sqlx::query(sql).execute(db).await.expect(sql);
        }
        let alice = get_user(db, "alice")
            .await
            .expect("query alice")
            .expect("alice");
        let mut rx = state.hub.subscribe();
        let _ = ban_user(
            State(state.clone()),
            Authed(alice),
            Json(BanReq {
                username: "Bob".to_string(),
            }),
        )
        .await
        .expect("ban");
        let events = drained(&mut rx);
        assert!(matches!(&events[0], WsEvent::TokensRevoked { username } if username == "bob"));
        assert!(matches!(&events[1], WsEvent::Banned { username } if username == "bob"));
        let mut left: Vec<String> = events[2..]
            .iter()
            .filter_map(|ev| match ev {
                WsEvent::MemberLeft { server, username } if username == "bob" => {
                    Some(server.clone())
                }
                _ => None,
            })
            .collect();
        left.sort();
        assert_eq!(left, ["bobs", "rchat"]);
        assert_eq!(
            count(db, "SELECT COUNT(*) FROM tokens WHERE username = 'bob'").await,
            0
        );
        assert_eq!(
            count(db, "SELECT COUNT(*) FROM members WHERE username = 'bob'").await,
            0
        );
        settle(db).await;
        assert!(
            drained(&mut rx)
                .iter()
                .all(|ev| !matches!(ev, WsEvent::Banned { .. } | WsEvent::MemberLeft { .. }))
        );
        assert_eq!(count(db, "SELECT COUNT(*) FROM pending_purges").await, 0);
        assert_eq!(
            count(db, "SELECT COUNT(*) FROM users WHERE username = 'bob'").await,
            0
        );
        assert_eq!(
            count(db, "SELECT COUNT(*) FROM tokens WHERE username = 'bob'").await,
            0
        );
        assert_eq!(
            count(db, "SELECT COUNT(*) FROM members WHERE username = 'bob'").await,
            0
        );
        assert_eq!(
            count(
                db,
                "SELECT COUNT(*) FROM dms WHERE user_a = 'bob' OR user_b = 'bob'"
            )
            .await,
            0
        );
        for sql in [
            "SELECT COUNT(*) FROM server_passwords WHERE created_by = 'bob'",
            "SELECT COUNT(*) FROM read_state WHERE username = 'bob'",
            "SELECT COUNT(*) FROM messages WHERE pinned_by = 'bob'",
        ] {
            assert_eq!(count(db, sql).await, 0, "{sql}");
        }
        assert_eq!(
            count(
                db,
                "SELECT COUNT(*) FROM server_passwords WHERE lookup = 'l' AND created_by IS NULL"
            )
            .await,
            1
        );
        assert_eq!(
            count(db, "SELECT COUNT(*) FROM messages WHERE author = 'bob'").await,
            0
        );
        assert_eq!(
            count(db, "SELECT COUNT(*) FROM messages WHERE dm_id IS NOT NULL").await,
            0
        );
        assert_eq!(
            count(
                db,
                "SELECT COUNT(*) FROM banned_usernames WHERE username = 'bob'"
            )
            .await,
            1
        );
        assert_eq!(
            count(db, "SELECT COUNT(*) FROM servers WHERE name = 'bobs'").await,
            1
        );
        let again = reg(&state, "bob").await;
        match again {
            Err(ApiError(StatusCode::BAD_REQUEST, msg, _)) => assert_eq!(msg, "Username is banned"),
            _ => panic!("expected banned re-register rejection"),
        }
        done(state, path).await;
    }

    async fn delete_during_account_hide(state: &AppState) {
        let db = &state.db;
        for stmt in [
            "INSERT INTO servers(name, display_name, creator, created_at) VALUES('club', 'Club', 'alice', 1)",
            "INSERT INTO members(server, username, joined_at) VALUES('club', 'alice', 1), ('club', 'bob', 1)",
            "INSERT INTO roles(server, name, color, perms) VALUES('club', 'crew', '#ffffff', 0)",
            "INSERT INTO user_roles(server, username, role_id) SELECT 'club', 'bob', id FROM roles WHERE server = 'club'",
            "INSERT INTO interactions(server, username, last_at) VALUES('club', 'bob', 1)",
            "INSERT INTO server_bans(server, username, banned_by, created_at) VALUES('club', 'bob', 'alice', 1)",
        ] {
            sqlx::query(stmt).execute(db).await.expect(stmt);
        }
        let mut tx = db.begin().await.expect("tx");
        sqlx::query("DELETE FROM members WHERE username = 'bob'")
            .execute(&mut *tx)
            .await
            .expect("the hide removes the memberships first");
        let delete = {
            let state = state.clone();
            tokio::spawn(async move { remove_server(&state, "club").await })
        };
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        for stmt in [
            "DELETE FROM user_roles WHERE username = 'bob'",
            "DELETE FROM interactions WHERE username = 'bob'",
            "DELETE FROM server_bans WHERE username = 'bob'",
        ] {
            sqlx::query(stmt)
                .execute(&mut *tx)
                .await
                .expect("then the roles, interactions and bans, while the delete waits");
        }
        tx.commit().await.expect("commit");
        match delete.await.expect("task") {
            Ok(removed) => assert!(removed),
            Err(ApiError(code, msg, _)) => panic!("{code}: {msg}"),
        }
        for table in ["members", "user_roles", "interactions", "server_bans"] {
            assert_eq!(
                count(
                    db,
                    &format!("SELECT COUNT(*) FROM {table} WHERE server = 'club'")
                )
                .await,
                0,
                "{table}"
            );
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn deleting_a_server_while_an_account_is_hidden_does_not_deadlock() {
        let (state, path) = temp_state("delete_hide_race").await;
        delete_during_account_hide(&state).await;
        done(state, path).await;
        if let Some((state, pg)) = crate::api::test_util::pg_state("delete_hide_race").await {
            delete_during_account_hide(&state).await;
            crate::api::test_util::pg_done(state, pg).await;
        }
    }

    #[tokio::test]
    async fn server_deletion_hides_first_and_finishes_after_interruption() {
        let (state, path) = temp_state("delete_server").await;
        let _ = reg(&state, "alice").await.expect("register alice");
        let db = &state.db;
        let mut rx = state.hub.subscribe();
        sqlx::query(
            "INSERT INTO servers(name, display_name, creator, created_at) VALUES('club', 'Club', 'alice', 1)",
        )
        .execute(db)
        .await
        .expect("server");
        sqlx::query("INSERT INTO members(server, username, joined_at) VALUES('club', 'alice', 1)")
            .execute(db)
            .await
            .expect("member");
        let cid: i64 = sqlx::query(
            "INSERT INTO channels(server, name, created_at) VALUES('club', 'general', 1) RETURNING id",
        )
        .fetch_one(db)
        .await
        .expect("channel")
        .try_get(0)
        .expect("channel id");
        sqlx::query("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 600) INSERT INTO messages(channel_id, author, content, created_at) SELECT $1, 'alice', 'x', i FROM n")
            .bind(cid)
            .execute(db)
            .await
            .expect("messages");
        let mut tx = db.begin().await.expect("tx");
        sqlx::query("UPDATE servers SET password_hash = $1 WHERE name = 'club'")
            .bind(PURGING_HASH)
            .execute(&mut *tx)
            .await
            .expect("hide");
        sqlx::query("DELETE FROM members WHERE server = 'club'")
            .execute(&mut *tx)
            .await
            .expect("members");
        note_purge(&mut tx, PurgeKind::Server, "club", state.clock.unix(), 0)
            .await
            .expect("note");
        tx.commit().await.expect("commit");
        assert!(matches!(
            crate::api::access::resolve_server(
                db,
                "club",
                Some(&crate::api::test_util::mem_user("root", true)),
                &crate::api::access::Proof::none()
            )
            .await,
            Err(ApiError(StatusCode::NOT_FOUND, _, _))
        ));
        assert_eq!(
            count(db, "SELECT COUNT(*) FROM messages WHERE channel_id IN (SELECT id FROM channels WHERE server = 'club')").await,
            600
        );
        assert_eq!(resume_purges(&state).await.expect("resume"), 1);
        assert_eq!(
            count(db, "SELECT COUNT(*) FROM servers WHERE name = 'club'").await,
            0
        );
        assert_eq!(count(db, "SELECT COUNT(*) FROM pending_purges").await, 0);
        assert_eq!(resume_purges(&state).await.expect("idle"), 0);

        sqlx::query(
            "INSERT INTO servers(name, display_name, creator, created_at) VALUES('club2', 'Club2', 'alice', 1)",
        )
        .execute(db)
        .await
        .expect("server2");
        while rx.try_recv().is_ok() {}
        assert!(remove_server(&state, "club2").await.expect("remove"));
        assert!(matches!(
            rx.try_recv(),
            Ok(WsEvent::ServerDeleted { name }) if name == "club2"
        ));
        assert!(matches!(
            crate::api::access::resolve_server(
                db,
                "club2",
                Some(&crate::api::test_util::mem_user("root", true)),
                &crate::api::access::Proof::none()
            )
            .await,
            Err(ApiError(StatusCode::NOT_FOUND, _, _))
        ));
        assert!(!remove_server(&state, "club2").await.expect("gone"));
        assert!(!remove_server(&state, "nope").await.expect("missing"));
        assert!(rx.try_recv().is_err());
        settle(db).await;
        assert_eq!(
            count(db, "SELECT COUNT(*) FROM servers WHERE name = 'club2'").await,
            0
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn a_purging_user_is_hidden_everywhere() {
        use crate::api::MaybeAuthed;
        use crate::api::auth::{LoginReq, login};
        use crate::api::dms::{DmOrder, dm_page, dms_by_ids, open_dm};
        use crate::api::messages::{recent_channel_messages, search, unreads};
        use crate::api::users::profile;
        use axum::extract::RawQuery;
        use axum::http::HeaderMap;

        let (state, path) = temp_state("purging_hidden").await;
        let _ = reg(&state, "alice").await.expect("register alice");
        let bob_token = reg(&state, "bob")
            .await
            .expect("register bob")
            .0
            .token
            .into_inner();
        let _ = reg(&state, "carol").await.expect("register carol");
        let db = &state.db;
        let cid: i64 = sqlx::query("SELECT id FROM channels WHERE server = 'rchat'")
            .fetch_one(db)
            .await
            .expect("general")
            .try_get(0)
            .expect("channel id");
        let mut posted = Vec::new();
        for author in ["alice", "bob"] {
            let id: i64 = sqlx::query("INSERT INTO messages(channel_id, author, content, created_at) VALUES($1, $2, 'needle', $3) RETURNING id")
                .bind(cid)
                .bind(author)
                .bind(now())
                .fetch_one(db)
                .await
                .expect("message")
                .try_get(0)
                .expect("id");
            posted.push(id);
        }
        let [alice_msg, bob_msg] = posted[..] else {
            panic!("two messages");
        };
        let dm: i64 =
            sqlx::query("INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob') RETURNING id")
                .fetch_one(db)
                .await
                .expect("dm")
                .try_get(0)
                .expect("dm id");
        sqlx::query(
            "INSERT INTO messages(dm_id, author, content, created_at) VALUES($1, 'bob', 'hey', $2)",
        )
        .bind(dm)
        .bind(now())
        .execute(db)
        .await
        .expect("dm message");
        let alice = get_user(db, "alice").await.expect("q").expect("alice");
        let before = overview(State(state.clone()), Authed(alice.clone()))
            .await
            .expect("overview")
            .0;

        let servers = hide_user_rows(&state, "bob", PurgeKind::User)
            .await
            .expect("hide")
            .expect("hidden now");
        assert_eq!(servers, ["rchat"]);

        assert!(get_user(db, "bob").await.expect("q").is_none());
        assert!(user_row(db, "bob").await.expect("q").is_some());
        assert!(
            crate::api::user_for_token(&state, &bob_token)
                .await
                .expect("lookup")
                .is_none()
        );
        assert!(matches!(
            crate::ws::current(
                &state,
                WsEvent::Banned {
                    username: "bob".to_string()
                }
            )
            .await,
            Some(WsEvent::Banned { .. })
        ));
        assert!(matches!(
            crate::ws::current(
                &state,
                WsEvent::MemberLeft {
                    server: "rchat".to_string(),
                    username: "bob".to_string()
                }
            )
            .await,
            Some(WsEvent::MemberLeft { .. })
        ));
        let login_req: LoginReq =
            serde_json::from_value(json!({"username": "bob", "password": "a"})).expect("login");
        assert!(matches!(
            login(State(state.clone()), Default::default(), Json(login_req)).await,
            Err(ApiError(StatusCode::UNAUTHORIZED, _, _))
        ));
        let card = profile(
            State(state.clone()),
            MaybeAuthed(Some(alice.clone())),
            HeaderMap::new(),
            Path("bob".to_string()),
            Query(serde_json::from_value(json!({"server": "rchat"})).expect("pq")),
        )
        .await;
        assert!(matches!(card, Err(ApiError(StatusCode::NOT_FOUND, _, _))));
        let opened = open_dm(
            State(state.clone()),
            Authed(alice.clone()),
            Json(serde_json::from_value(json!({"username": "bob"})).expect("open")),
        )
        .await;
        assert!(matches!(opened, Err(ApiError(StatusCode::NOT_FOUND, _, _))));
        let listed = dm_page(db, "alice", DmOrder::default(), 0, None, 50)
            .await
            .expect("dms")
            .items;
        assert!(listed.iter().all(|d| d.other.username != "bob"));
        assert!(
            dms_by_ids(db, "alice", &[dm])
                .await
                .expect("ids")
                .is_empty()
        );
        let unread = unreads(
            State(state.clone()),
            Authed(alice.clone()),
            Query(serde_json::from_value(json!({"all": true})).expect("uq")),
        )
        .await
        .expect("unreads")
        .0;
        assert!(unread.items.iter().all(|u| u.scope != format!("d{dm}")));
        assert_eq!(
            count(db, "SELECT COUNT(*) FROM members WHERE username = 'bob'").await,
            0
        );
        assert!(
            crate::api::messages::load_message(db, bob_msg, crate::api::messages::Quotes::Skip)
                .await
                .expect("load")
                .is_none()
        );
        assert!(
            crate::api::messages::load_message(db, alice_msg, crate::api::messages::Quotes::Skip)
                .await
                .expect("load")
                .is_some()
        );
        let root = crate::api::test_util::mem_user("root", true);
        assert!(matches!(
            crate::api::access::staff_message(db, root.staff().expect("staff"), bob_msg).await,
            Err(ApiError(StatusCode::NOT_FOUND, _, _))
        ));
        let carol = get_user(db, "carol").await.expect("q").expect("carol");
        let carol_unread = unreads(
            State(state.clone()),
            Authed(carol),
            Query(serde_json::from_value(json!({"all": true})).expect("uq")),
        )
        .await
        .expect("unreads")
        .0;
        let general = carol_unread
            .items
            .iter()
            .find(|u| u.scope == format!("c{cid}"))
            .expect("general unread");
        assert_eq!(general.latest, alice_msg);
        let history =
            recent_channel_messages(db, crate::api::access::keys::ChannelKey::fixture(cid), 50)
                .await
                .expect("history");
        assert!(history.iter().all(|m| m.author.username != "bob"));
        assert!(history.iter().any(|m| m.author.username == "alice"));
        let Paged(found, _) = search(
            State(state.clone()),
            MaybeAuthed(Some(alice.clone())),
            HeaderMap::new(),
            RawQuery(Some("q=needle".to_string())),
        )
        .await
        .expect("search");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].message.author.username, "alice");
        let Paged(users, _) = list_users(
            State(state.clone()),
            Authed(alice.clone()),
            Query(AdminQuery {
                offset: None,
                limit: None,
                q: None,
                cursor: None,
                filter: None,
                protection: None,
            }),
        )
        .await
        .expect("users");
        assert!(users.iter().all(|u| u.user.username != "bob"));
        let after = overview(State(state.clone()), Authed(alice.clone()))
            .await
            .expect("overview")
            .0;
        assert_eq!(after.user_count, before.user_count - 1);
        match reg(&state, "bob").await {
            Err(ApiError(StatusCode::BAD_REQUEST, msg, _)) => assert_eq!(msg, "Username is taken"),
            _ => panic!("expected the name to stay taken"),
        }
        sqlx::query("UPDATE pending_purges SET claimed_at = 0")
            .execute(db)
            .await
            .expect("expire lease");
        assert_eq!(resume_purges(&state).await.expect("resume"), 1);
        assert!(user_row(db, "bob").await.expect("q").is_none());
        assert_eq!(
            count(
                db,
                "SELECT COUNT(*) FROM messages WHERE author = 'bob' OR dm_id IS NOT NULL"
            )
            .await,
            0
        );
        let _ = reg(&state, "bob").await.expect("name free after the purge");
        done(state, path).await;
    }

    #[tokio::test]
    async fn purging_an_author_keeps_forwards_and_anonymizes_them() {
        use crate::api::messages::{
            Quotes, SendReq, load_message, send_channel_message, send_thread_message,
        };

        let (state, path) = temp_state("purge_forwards").await;
        for name in ["root", "alice", "bob", "carol"] {
            let _ = reg(&state, name).await.expect("register");
        }
        let db = &state.db;
        let cid: i64 = sqlx::query("SELECT id FROM channels WHERE server = 'rchat'")
            .fetch_one(db)
            .await
            .expect("general")
            .try_get(0)
            .expect("channel id");
        sqlx::query("INSERT INTO members(server, username, joined_at) SELECT 'rchat', username, 0 FROM users WHERE username IN ('alice', 'bob', 'carol') AND NOT EXISTS(SELECT 1 FROM members WHERE server = 'rchat' AND members.username = users.username)")
            .execute(db)
            .await
            .expect("members");
        let source: i64 = sqlx::query("INSERT INTO messages(channel_id, author, content, created_at) VALUES($1, 'bob', 'bob wrote this', 5) RETURNING id")
            .bind(cid)
            .fetch_one(db)
            .await
            .expect("source")
            .try_get(0)
            .expect("id");
        let who = |name: &'static str| async move {
            Authed(get_user(db, name).await.expect("q").expect("user"))
        };
        let req = |id: i64| -> SendReq {
            serde_json::from_value(json!({"content": "", "forward_of": id})).expect("send req")
        };
        let copy = send_channel_message(
            State(state.clone()),
            Path(cid),
            who("alice").await,
            Json(req(source)),
        )
        .await
        .expect("forward")
        .0;
        let reply: SendReq =
            serde_json::from_value(json!({"content": "carol replies"})).expect("send req");
        let reply = send_thread_message(
            State(state.clone()),
            Path(copy.id),
            who("carol").await,
            Json(reply),
        )
        .await
        .expect("thread reply")
        .0;
        let author_of = |id: i64| async move {
            load_message(db, id, Quotes::Skip)
                .await
                .expect("load")
                .expect("still there")
                .forward
                .expect("still a forward")
                .author
                .map(|a| a.username)
        };
        assert_eq!(author_of(copy.id).await.as_deref(), Some("bob"));

        let _ = hide_user_rows(&state, "bob", PurgeKind::User)
            .await
            .expect("hide")
            .expect("hidden now");
        assert_eq!(
            author_of(copy.id).await,
            None,
            "a pending purge hides the original author"
        );
        let again = send_channel_message(
            State(state.clone()),
            Path(cid),
            who("carol").await,
            Json(req(copy.id)),
        )
        .await
        .expect("forward the forward")
        .0;
        let again_ref = again.forward.expect("forward ref");
        assert!(again_ref.author.is_none(), "never the forwarder's name");
        assert_eq!(again_ref.created_at, 5);

        sqlx::query("UPDATE pending_purges SET claimed_at = 0")
            .execute(db)
            .await
            .expect("expire lease");
        assert_eq!(resume_purges(&state).await.expect("resume"), 1);
        assert_eq!(
            count(db, "SELECT COUNT(*) FROM messages WHERE author = 'bob'").await,
            0
        );
        assert_eq!(
            count(db, "SELECT COUNT(*) FROM messages WHERE fwd_author = 'bob'").await,
            0
        );
        let kept = load_message(db, copy.id, Quotes::Skip)
            .await
            .expect("load")
            .expect("the copy stays");
        assert_eq!(kept.content, "bob wrote this");
        assert_eq!(kept.reply_count, 1);
        assert!(
            load_message(db, reply.id, Quotes::Skip)
                .await
                .expect("load")
                .is_some(),
            "thread replies to the copy stay"
        );
        let _ = reg(&state, "bob").await.expect("name free after the purge");
        assert_eq!(
            author_of(copy.id).await,
            None,
            "a new account with the name never inherits the forward"
        );
        assert_eq!(author_of(again.id).await, None);
        done(state, path).await;
    }

    #[tokio::test]
    async fn banning_a_pending_delete_keeps_the_name_reserved() {
        let (state, path) = temp_state("ban_pending").await;
        let _ = reg(&state, "alice").await.expect("register alice");
        let _ = reg(&state, "bob").await.expect("register bob");
        let db = &state.db;
        let alice = get_user(db, "alice").await.expect("q").expect("alice");
        assert!(
            hide_user_rows(&state, "bob", PurgeKind::User)
                .await
                .expect("hide")
                .is_some()
        );
        let mut rx = state.hub.subscribe();
        let _ = ban_user(
            State(state.clone()),
            Authed(alice.clone()),
            Json(BanReq {
                username: "bob".to_string(),
            }),
        )
        .await
        .expect("ban a pending delete");
        assert!(rx.try_recv().is_err());
        assert_eq!(
            count(
                db,
                "SELECT COUNT(*) FROM banned_usernames WHERE username = 'bob'"
            )
            .await,
            1
        );
        assert_eq!(
            count(
                db,
                "SELECT COUNT(*) FROM pending_purges WHERE kind = 'ban' AND key = 'bob'"
            )
            .await,
            1
        );
        let _ = delete_user(
            State(state.clone()),
            Authed(alice.clone()),
            Path("bob".to_string()),
        )
        .await
        .expect("delete stays idempotent");
        match reg(&state, "bob").await {
            Err(ApiError(StatusCode::BAD_REQUEST, msg, _)) => assert_eq!(msg, "Username is banned"),
            _ => panic!("expected banned"),
        }
        let missing = ban_user(
            State(state.clone()),
            Authed(alice),
            Json(BanReq {
                username: "nobody".to_string(),
            }),
        )
        .await;
        assert!(matches!(
            missing,
            Err(ApiError(StatusCode::NOT_FOUND, _, _))
        ));
        finish_purge(&state, PurgeKind::User, "bob")
            .await
            .expect("the in-flight delete finishes");
        assert_eq!(count(db, "SELECT COUNT(*) FROM pending_purges").await, 0);
        assert!(user_row(db, "bob").await.expect("q").is_none());
        match reg(&state, "bob").await {
            Err(ApiError(StatusCode::BAD_REQUEST, msg, _)) => assert_eq!(msg, "Username is banned"),
            _ => panic!("expected banned after the purge"),
        }
        done(state, path).await;
    }

    #[tokio::test]
    async fn release_covers_a_user_purge_turned_ban() {
        let (state, path) = temp_state("release_kinds").await;
        let db = &state.db;
        sqlx::query("INSERT INTO pending_purges(kind, key, created_at, claimed_at) VALUES('ban', 'bob', 1, $1)")
            .bind(now())
            .execute(db)
            .await
            .expect("job");
        release_purge(db, PurgeKind::User, "bob").await;
        assert_eq!(
            count(
                db,
                "SELECT claimed_at FROM pending_purges WHERE key = 'bob'"
            )
            .await,
            0
        );
        assert_eq!(
            stamp_purge(db, PurgeKind::User, "bob", 7)
                .await
                .expect("stamp"),
            1
        );
        assert_eq!(
            count(
                db,
                "SELECT claimed_at FROM pending_purges WHERE key = 'bob'"
            )
            .await,
            7
        );
        assert!(PURGE_LEASE < 600 && (PURGE_SWEEP_SECS as i64) < PURGE_LEASE);
        assert!((LEASE_RENEW.as_secs() as i64) * 2 < PURGE_LEASE);
        done(state, path).await;
    }

    #[tokio::test]
    async fn a_lease_is_claimed_once_and_released_when_the_purge_dies() {
        let (state, path) = temp_state("lease_guard").await;
        let db = &state.db;
        sqlx::query("INSERT INTO pending_purges(kind, key, created_at, claimed_at) VALUES('user', 'bob', 1, 1)")
            .execute(db)
            .await
            .expect("job");
        let claimed = |at| claim_purge(&state, PurgeKind::User, "bob", at);
        assert!(claimed(now()).await.expect("claim"));
        assert!(!claimed(now()).await.expect("second claim"));
        assert!(
            !claimed(now() + PURGE_LEASE - 1)
                .await
                .expect("inside the lease")
        );
        let stamp = "SELECT claimed_at FROM pending_purges WHERE key = 'bob'";
        sqlx::query("UPDATE pending_purges SET claimed_at = 1")
            .execute(db)
            .await
            .expect("reset");
        let (held, clock) = (db.clone(), state.clock.clone());
        let died = tokio::spawn(async move {
            let every = Duration::from_millis(20);
            let _lease = Lease::start(&held, &clock, PurgeKind::User, "bob", every);
            tokio::time::sleep(Duration::from_millis(120)).await;
            panic!("purge blew up");
        })
        .await;
        assert!(died.is_err());
        let mut released = false;
        for _ in 0..50 {
            tokio::time::sleep(Duration::from_millis(10)).await;
            if count(db, stamp).await == 0 {
                released = true;
                break;
            }
        }
        assert!(released, "the lease was released after the panic");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(count(db, stamp).await, 0, "the renewer stopped");
        let every = Duration::from_millis(20);
        let lease = Lease::start(db, &state.clock, PurgeKind::User, "bob", every);
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(count(db, stamp).await > 1, "the renewer stamps the lease");
        lease.end(false).await;
        assert_eq!(count(db, stamp).await, 0);
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(count(db, stamp).await, 0);
        done(state, path).await;
    }

    #[tokio::test]
    async fn a_purge_selected_before_rescheduling_leaves_the_new_request_alone() {
        use crate::api::account_deletion::GRACE_SECS;
        use crate::db::{NewUser, accounts};

        for (state, temp) in crate::api::test_util::each_db("purge_reschedule").await {
            let state = state.with_clock(crate::clock::Clock::fixed(1_800_000_000));
            let db = &state.db;
            NewUser::plain("bob").add(db).await;
            let first = state.clock.unix();
            let mut tx = db.begin().await.unwrap();
            accounts::ask_deletion(&mut tx, "bob", first).await.unwrap();
            tx.commit().await.unwrap();

            state.clock.advance(GRACE_SECS);
            let replacement = state.clock.unix();
            let mut tx = db.begin().await.unwrap();
            assert!(account_deletion::cancel_in(&mut tx, "bob").await.unwrap());
            accounts::ask_deletion(&mut tx, "bob", replacement)
                .await
                .unwrap();
            tx.commit().await.unwrap();

            assert!(!begin_own(&state, "bob", first).await.unwrap());
            assert!(
                !claim_purge(&state, PurgeKind::User, "bob", replacement)
                    .await
                    .unwrap()
            );
            assert!(get_user(db, "bob").await.unwrap().is_some());
            assert_eq!(
                account_deletion::due(db, "bob").await.unwrap(),
                Some(replacement + GRACE_SECS)
            );

            state.clock.advance(GRACE_SECS - 1);
            assert!(!begin_own(&state, "bob", replacement).await.unwrap());
            state.clock.advance(1);
            assert!(!begin_own(&state, "bob", first).await.unwrap());
            assert_eq!(resume_purges(&state).await.unwrap(), 1);
            assert!(user_row(db, "bob").await.unwrap().is_none());
            temp.done(state).await;
        }
    }

    #[tokio::test]
    async fn resume_skips_claimed_jobs_and_survives_a_failing_one() {
        let (state, path) = temp_state("resume_failing").await;
        let db = &state.db;
        for (name, created, claimed) in [("bad", 1, 0), ("good", 2, 0), ("busy", 3, now())] {
            sqlx::query("INSERT INTO servers(name, display_name, password_hash, created_at) VALUES($1, $1, '!purging', 1)")
                .bind(name)
                .execute(db)
                .await
                .expect("server");
            sqlx::query("INSERT INTO pending_purges(kind, key, created_at, claimed_at) VALUES('server', $1, $2, $3)")
                .bind(name)
                .bind(created)
                .bind(claimed)
                .execute(db)
                .await
                .expect("job");
        }
        sqlx::query("CREATE TRIGGER fail_bad BEFORE DELETE ON servers WHEN old.name = 'bad' BEGIN SELECT RAISE(ABORT, 'boom'); END")
            .execute(db)
            .await
            .expect("trigger");
        assert_eq!(resume_purges(&state).await.expect("resume"), 1);
        let left = |name: &'static str| {
            let db = db.clone();
            async move {
                count(
                    &db,
                    &format!("SELECT COUNT(*) FROM servers WHERE name = '{name}'"),
                )
                .await
            }
        };
        assert_eq!(left("good").await, 0);
        assert_eq!(left("bad").await, 1);
        assert_eq!(left("busy").await, 1);
        assert_eq!(
            count(
                db,
                "SELECT claimed_at FROM pending_purges WHERE key = 'bad'"
            )
            .await,
            0
        );
        assert_eq!(
            count(db, "SELECT COUNT(*) FROM pending_purges WHERE key = 'good'").await,
            0
        );
        sqlx::query("DROP TRIGGER fail_bad")
            .execute(db)
            .await
            .expect("drop trigger");
        assert_eq!(resume_purges(&state).await.expect("retry"), 1);
        assert_eq!(left("bad").await, 0);
        assert_eq!(left("busy").await, 1);
        done(state, path).await;
    }

    #[tokio::test]
    async fn feature_switches_change_live_and_settings_changed_carries_them() {
        let (state, path) = crate::api::test_util::temp_state_config("feature_switches", &[]).await;
        let mut rx = state.hub.subscribe();
        let root = || Authed(crate::api::test_util::mem_user("root", true));
        let patch = |body: serde_json::Value| -> SettingsPatch {
            serde_json::from_value(body).expect("patch")
        };
        let fresh = get_settings(State(state.clone())).await.0;
        let wire = serde_json::to_value(fresh.clone()).expect("json");
        for f in Feature::ALL {
            assert_eq!(fresh.on(f), f.default_on(), "{f:?}");
            assert_eq!(wire[f.key()], json!(f.default_on()), "{f:?}");
        }
        assert_eq!(wire["registration"], json!("open"));
        assert_eq!(wire["fed_servers_in"], "any");
        assert_eq!(wire["fed_servers_out"], "any");
        assert_eq!(wire["fed_servers_hold"], "off");

        let mut flipped = serde_json::Map::new();
        for f in Feature::ALL {
            flipped.insert(f.key().to_string(), json!(!f.default_on()));
        }
        flipped.insert("registration".to_string(), json!("sso"));
        flipped.insert("fed_servers_hold".to_string(), json!("listed"));
        let flipped = serde_json::Value::Object(flipped);
        sqlx::query("INSERT INTO settings(key, value) VALUES('e2ee_compliance_key', 'pk')")
            .execute(&state.db)
            .await
            .expect("a compliance service");
        let refused = patch_settings(
            State(state.clone()),
            Authed(crate::api::test_util::mem_user("alice", false)),
            Json(patch(flipped.clone())),
        )
        .await;
        assert!(
            matches!(refused, Err(ApiError(StatusCode::NOT_FOUND, ref m, _)) if m == "Not found")
        );
        assert!(rx.try_recv().is_err(), "a refused patch sends nothing");
        let got = patch_settings(State(state.clone()), root(), Json(patch(flipped)))
            .await
            .expect("patch")
            .0;
        let event = match rx.try_recv().expect("settings_changed") {
            ev @ WsEvent::SettingsChanged { settings: _ } => {
                serde_json::to_value(ev).expect("json")
            }
            _ => panic!("expected settings_changed"),
        };
        assert_eq!(event["type"], json!("settings_changed"));
        Settings::forget(&state.db);
        let stored = Settings::load(&state.db).await;
        for (what, s) in [("response", got.settings), ("stored", stored)] {
            for f in Feature::ALL {
                assert_eq!(s.on(f), !f.default_on(), "{what} {f:?}");
            }
            assert_eq!(s.registration, Registration::Sso, "{what}");
            assert_eq!(
                s.fed_servers_hold,
                rchat_wire::FedServerMode::Listed,
                "{what}"
            );
        }
        for f in Feature::ALL {
            assert_eq!(event["settings"][f.key()], json!(!f.default_on()), "{f:?}");
        }
        assert_eq!(event["settings"]["registration"], json!("sso"));
        assert_eq!(event["settings"]["fed_servers_hold"], "listed");

        let one = patch_settings(
            State(state.clone()),
            root(),
            Json(patch(json!({"p2p": true, "registration": "closed"}))),
        )
        .await
        .expect("one switch")
        .0;
        assert!(one.p2p && one.registration == Registration::Closed);
        assert!(!one.server_reports && one.e2ee, "the others stay");
        assert!(
            serde_json::from_value::<SettingsPatch>(json!({"registration": "invite"})).is_err()
        );
        assert!(
            serde_json::from_value::<SettingsPatch>(json!({"fed_servers_hold": true})).is_err()
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn page_changes_are_audited_with_the_old_and_new_value() {
        let (state, path) = temp_state("settings_audit").await;
        let root = || Authed(crate::api::test_util::mem_user("root", true));
        let patch = |body: serde_json::Value| -> Json<SettingsPatch> {
            Json(serde_json::from_value(body).expect("patch"))
        };
        let audit = || async {
            let rows =
                sqlx::query("SELECT actor, action, target, detail FROM instance_audit ORDER BY id")
                    .fetch_all(&state.db)
                    .await
                    .expect("audit");
            rows.iter()
                .map(|r| {
                    let detail: String = r.try_get(3).expect("detail");
                    json!({
                        "actor": r.try_get::<Option<String>, _>(0).expect("actor"),
                        "action": r.try_get::<String, _>(1).expect("action"),
                        "target": r.try_get::<Option<String>, _>(2).expect("target"),
                        "detail": serde_json::from_str::<serde_json::Value>(&detail).expect("json"),
                    })
                })
                .collect::<Vec<_>>()
        };
        let refused = patch_settings(
            State(state.clone()),
            Authed(crate::api::test_util::mem_user("alice", false)),
            patch(json!({"p2p": false})),
        )
        .await;
        assert!(refused.is_err());
        assert_eq!(audit().await, Vec::<serde_json::Value>::new());

        let _ = patch_settings(
            State(state.clone()),
            root(),
            patch(json!({
                "p2p": false,
                "e2ee": false,
                "registration": "closed",
                "profanity_targets": {"bios": false, "links": true},
            })),
        )
        .await
        .expect("patch");
        let row = |key: &str, from: &str, to: &str| {
            json!({
                "actor": "root",
                "action": "settings.change",
                "target": key,
                "detail": {"key": key, "from": from, "to": to},
            })
        };
        assert_eq!(
            audit().await,
            [
                row("registration", "open", "closed"),
                row("p2p", "on", "off"),
                row(
                    "profanity_targets",
                    "all",
                    "messages,links,usernames,server_names,channel_names,role_names,file_names,channel_topics,category_names"
                ),
            ],
            "one row per control that changed, none for e2ee, which stayed off"
        );
        let _ = patch_settings(State(state.clone()), root(), patch(json!({"p2p": false})))
            .await
            .expect("the same value");
        assert_eq!(audit().await.len(), 3, "no change, no row");
        let text = serde_json::to_string(&audit().await).expect("text");
        assert!(text.is_ascii());

        crate::api::instance_audit::record(
            &state.db,
            "root",
            "settings.config",
            Some("p2p"),
            json!({"key": "p2p", "from": "off", "to": "on", "by": "config"}),
        )
        .await
        .expect("a row an account made");
        let mut conn = state.db.acquire().await.expect("conn");
        crate::api::instance_audit::forget_user(&mut conn, "root")
            .await
            .expect("the account is deleted");
        crate::api::instance_audit::record_config(
            &mut conn,
            "settings.config",
            Some("p2p"),
            json!({"key": "p2p", "from": "on", "to": "off"}),
            now(),
        )
        .await
        .expect("a row the server config made");
        drop(conn);
        let rows = audit().await;
        let (config, deleted) = rows.split_last().expect("rows");
        assert_eq!(deleted.len(), 4);
        for row in deleted {
            assert!(row["actor"].is_null(), "{row}");
            assert!(
                row["detail"].get("by").is_none(),
                "a deleted account's row never carries the config mark: {row}"
            );
        }
        assert_eq!(
            config,
            &json!({
                "actor": null,
                "action": "settings.config",
                "target": "p2p",
                "detail": {"key": "p2p", "from": "on", "to": "off", "by": "config"},
            })
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn deleting_a_server_or_an_account_cleans_the_reports() {
        let (state, path) = temp_state("reports_cleanup").await;
        let db = &state.db;
        let _ = reg(&state, "root").await.expect("site administrator");
        let _ = reg(&state, "bob").await.expect("bob");
        let _ = reg(&state, "carol").await.expect("carol");
        sqlx::query("INSERT INTO servers(name, display_name, creator, created_at) VALUES('club', 'Club', 'bob', 1)")
            .execute(db)
            .await
            .expect("server");
        for kind in ["server", "instance"] {
            sqlx::query("INSERT INTO reports(kind, server, server_name, target_kind, target_key, target_user, reporter, form, form_label, reason, snapshot, created_at, updated_at) VALUES($1, 'club', 'Club', 'user', 'u:carol', 'carol', 'bob', 'user', 'Report a user', 'spam', '{\"user\": {\"username\": \"carol\"}}', 5, 5)")
                .bind(kind)
                .execute(db)
                .await
                .expect("report");
        }
        let root = || Authed(crate::api::test_util::mem_user("root", true));
        let _ = delete_server(State(state.clone()), root(), Path("club".to_string()))
            .await
            .expect("delete the server");
        settle(db).await;
        assert_eq!(
            count(db, "SELECT COUNT(*) FROM reports WHERE kind = 'server'").await,
            0,
            "reports to the server's moderators go with the server"
        );
        assert_eq!(
            count(db, "SELECT COUNT(*) FROM reports WHERE kind = 'instance' AND server IS NULL AND server_name = 'Club' AND reporter = 'bob' AND target_user = 'carol'").await,
            1,
            "reports to the instance stay"
        );
        for name in ["bob", "carol"] {
            let _ = delete_user(State(state.clone()), root(), Path(name.to_string()))
                .await
                .expect("delete the account");
            settle(db).await;
        }
        assert_eq!(
            count(db, "SELECT COUNT(*) FROM reports WHERE reporter IS NULL AND target_user IS NULL AND target_key LIKE 'd:%' AND snapshot NOT LIKE '%carol%'").await,
            1,
            "and name neither the reporter nor the reported account any more"
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn the_admin_saves_the_report_forms() {
        use crate::api::reports::forms::{ReportForms, get_forms};
        use axum::http::{HeaderMap, header};
        let (state, path) = temp_state("report_forms_put").await;
        let mut rx = state.hub.subscribe();
        let root = || Authed(crate::api::test_util::mem_user("root", true));
        let alice = || Authed(crate::api::test_util::mem_user("alice", false));
        let body = |doc: &serde_json::Value| -> Json<ReportFormsReq> {
            Json(serde_json::from_value(doc.clone()).expect("body"))
        };
        let public = || async {
            let res = get_forms(State(state.clone()), alice(), HeaderMap::new())
                .await
                .expect("forms");
            let etag = res.headers()[header::ETAG]
                .to_str()
                .expect("etag")
                .to_string();
            let bytes = axum::body::to_bytes(res.into_body(), 1 << 20)
                .await
                .expect("body");
            let doc: serde_json::Value = serde_json::from_slice(&bytes).expect("json");
            let ids: Vec<String> = doc["forms"]
                .as_array()
                .expect("forms")
                .iter()
                .map(|f| f["id"].as_str().expect("id").to_string())
                .collect();
            (etag, ids)
        };
        let audit = || async { audit_rows(&state.db).await };

        for refused in [
            get_report_forms(State(state.clone()), alice())
                .await
                .map(|_| ()),
            put_report_forms(
                State(state.clone()),
                alice(),
                body(&serde_json::to_value(ReportForms::defaults()).expect("json")),
            )
            .await
            .map(|_| ()),
        ] {
            assert!(
                matches!(refused, Err(ApiError(StatusCode::NOT_FOUND, ref m, _)) if m == "Not found"),
                "the same answer as any unknown path"
            );
        }
        let before = get_report_forms(State(state.clone()), root())
            .await
            .expect("forms")
            .0;
        assert_eq!(before, ReportForms::defaults());
        assert_eq!(public().await.0, "\"1\"");

        let mut doc = serde_json::to_value(&before).expect("json");
        let same = put_report_forms(State(state.clone()), root(), body(&doc))
            .await
            .expect("the same forms")
            .0;
        assert_eq!(same.rev, 1, "nothing changed");
        assert!(audit().await.is_empty() && rx.try_recv().is_err());

        doc["forms"][1]["enabled"] = json!(false);
        doc["forms"].as_array_mut().expect("forms").push(json!({
            "id": "appeal",
            "label": "Appeal a ban",
            "line": "Ask for another look.",
            "base": "none",
            "fields": [{"id": "why", "kind": "long_text", "label": "Why", "required": true}],
        }));
        let saved = put_report_forms(State(state.clone()), root(), body(&doc))
            .await
            .expect("saved")
            .0;
        assert_eq!((saved.rev, saved.forms.len()), (2, 6));
        assert!(matches!(
            rx.try_recv(),
            Ok(WsEvent::SettingsChanged { settings: _ })
        ));
        assert_eq!(
            audit().await,
            [(
                Some("root".to_string()),
                "report_forms.change".to_string(),
                None,
                json!({"rev": 2}).to_string()
            )]
        );
        let (etag, ids) = public().await;
        assert_eq!(etag, "\"2\"", "the ETag follows the revision");
        assert_eq!(
            ids,
            ["user", "server", "general", "message", "appeal"],
            "a turned-off category is not in the public read"
        );
        let whole = get_report_forms(State(state.clone()), root())
            .await
            .expect("forms")
            .0;
        assert_eq!(whole, saved);
        assert!(!whole.forms[1].enabled, "the admin reads it");

        let stale = put_report_forms(State(state.clone()), root(), body(&doc)).await;
        assert!(
            matches!(stale, Err(ApiError(StatusCode::CONFLICT, ref m, _)) if m == "The forms changed. Load them again"),
            "an editor that loaded rev 1: {stale:?}"
        );
        assert_eq!(audit().await.len(), 1);
        doc["rev"] = json!(2);

        doc["forms"][5]["fields"][0]["max"] = json!(2001);
        let refused = put_report_forms(State(state.clone()), root(), body(&doc)).await;
        assert!(
            matches!(refused, Err(ApiError(StatusCode::BAD_REQUEST, ref m, _)) if m == "appeal.why: max must be 1 to 2000"),
            "{refused:?}"
        );
        assert_eq!(audit().await.len(), 1);
        assert_eq!(public().await.0, "\"2\"");

        doc["forms"][5]["fields"][0]["max"] = json!(500);
        let unchecked = json!({"forms": doc["forms"].clone()});
        let saved = put_report_forms(State(state.clone()), root(), body(&unchecked))
            .await
            .expect("no rev, no check")
            .0;
        assert_eq!(saved.rev, 3);

        sqlx::query("INSERT INTO settings(key, value) VALUES('env:pinned', 'p2p,report_forms')")
            .execute(&state.db)
            .await
            .expect("pinned by the server config");
        doc["rev"] = json!(3);
        doc["forms"][5]["fields"][0]["max"] = json!(400);
        let refused = put_report_forms(State(state.clone()), root(), body(&doc)).await;
        assert!(
            matches!(refused, Err(ApiError(StatusCode::BAD_REQUEST, ref m, _)) if m == "Set in the server config: REPORT_FORMS_FILE"),
            "{refused:?}"
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn a_pinned_control_is_refused_with_its_env_name() {
        let env = [
            ("FEATURE_P2P", "off"),
            ("PROFANITY_TARGETS", "messages"),
            ("E2EE", "on"),
            ("SETTINGS_PINNED", "FEATURE_P2P,PROFANITY_TARGETS"),
        ];
        let (state, path) = crate::api::test_util::temp_state_env("pinned_patch", &env).await;
        let mut rx = state.hub.subscribe();
        let root = || Authed(crate::api::test_util::mem_user("root", true));
        let patch = |body: serde_json::Value| -> Json<SettingsPatch> {
            Json(serde_json::from_value(body).expect("patch"))
        };
        for (body, env) in [
            (json!({"p2p": true}), "FEATURE_P2P"),
            (json!({"e2ee": false, "p2p": false}), "FEATURE_P2P"),
            (
                json!({"e2ee": false, "profanity_targets": {"bios": true}}),
                "PROFANITY_TARGETS",
            ),
        ] {
            let refused = patch_settings(State(state.clone()), root(), patch(body.clone())).await;
            let want = format!("Set in the server config: {env}");
            assert!(
                matches!(refused, Err(ApiError(StatusCode::BAD_REQUEST, ref m, _)) if *m == want),
                "{body}"
            );
        }
        assert!(rx.try_recv().is_err(), "a refused patch sends nothing");
        Settings::forget(&state.db);
        let kept = Settings::load(&state.db).await;
        assert!(!kept.p2p && kept.e2ee && !kept.profanity_targets.bios);
        assert!(kept.profanity_targets.messages, "nothing was written");

        let got = patch_settings(
            State(state.clone()),
            root(),
            patch(json!({"e2ee": false, "profanity_filter": false})),
        )
        .await
        .expect("unpinned controls change")
        .0;
        assert!(!got.e2ee && !got.profanity_filter && !got.p2p);
        assert!(matches!(
            rx.try_recv(),
            Ok(WsEvent::SettingsChanged { settings: _ })
        ));

        sqlx::query("UPDATE settings SET value = 'p2p,e2ee' WHERE key = 'env:pinned'")
            .execute(&state.db)
            .await
            .expect("the newest start pins another one");
        let refused =
            patch_settings(State(state.clone()), root(), patch(json!({"e2ee": true}))).await;
        assert!(
            matches!(refused, Err(ApiError(StatusCode::BAD_REQUEST, ref m, _)) if m == "Set in the server config: E2EE"),
            "every copy reads the stored pins"
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn the_upload_cap_follows_pins_and_is_audited_like_every_control() {
        let root = || Authed(crate::api::test_util::mem_user("root", true));
        let patch = |body: serde_json::Value| -> Json<SettingsPatch> {
            Json(serde_json::from_value(body).expect("patch"))
        };
        let pinned = [
            ("UPLOAD_EXPIRY_MAX_DAYS", "30"),
            ("SETTINGS_PINNED", "UPLOAD_EXPIRY_MAX_DAYS"),
        ];
        let (state, path) = crate::api::test_util::temp_state_env("cap_pinned", &pinned).await;
        assert_eq!(
            Settings::load(&state.db).await.upload_expiry_max_days,
            30,
            "the env sets it"
        );
        let refused = patch_settings(
            State(state.clone()),
            root(),
            patch(json!({"upload_expiry_max_days": 7})),
        )
        .await;
        assert!(
            matches!(refused, Err(ApiError(StatusCode::BAD_REQUEST, ref m, _)) if m == "Set in the server config: UPLOAD_EXPIRY_MAX_DAYS")
        );
        Settings::forget(&state.db);
        assert_eq!(Settings::load(&state.db).await.upload_expiry_max_days, 30);
        done(state, path).await;

        let (state, path) = temp_state("cap_audit").await;
        let got = patch_settings(
            State(state.clone()),
            root(),
            patch(json!({"upload_expiry_max_days": 7})),
        )
        .await
        .expect("patch")
        .0;
        assert_eq!(got.upload_expiry_max_days, 7);
        let rows = sqlx::query("SELECT actor, action, target, detail FROM instance_audit")
            .fetch_all(&state.db)
            .await
            .expect("audit");
        assert_eq!(rows.len(), 1);
        assert_eq!(
            (
                rows[0].try_get::<String, _>(0).expect("actor"),
                rows[0].try_get::<String, _>(1).expect("action"),
                rows[0].try_get::<String, _>(2).expect("target"),
                rows[0].try_get::<String, _>(3).expect("detail"),
            ),
            (
                "root".to_string(),
                "settings.change".to_string(),
                "upload_expiry_max_days".to_string(),
                json!({"key": "upload_expiry_max_days", "from": "0", "to": "7"}).to_string(),
            )
        );
        let view = get_config(State(state.clone()), root())
            .await
            .expect("config")
            .0;
        let view = serde_json::to_value(view).expect("json");
        let row = view["controls"]
            .as_array()
            .expect("controls")
            .iter()
            .find(|c| c["key"] == "upload_expiry_max_days")
            .expect("listed")
            .clone();
        assert_eq!(
            row,
            json!({"key": "upload_expiry_max_days", "env": "UPLOAD_EXPIRY_MAX_DAYS", "value": "7", "config": null, "same": false, "source": "page", "pinned": false})
        );
        Settings::forget(&state.db);
        done(state, path).await;
    }

    #[tokio::test]
    async fn the_config_view_lists_controls_and_limits_for_the_admin_only() {
        use crate::api::controls::Control;
        use crate::limits::Limits;
        let env = [
            ("FEATURE_P2P", "off"),
            ("AUTH_REGISTRATION", "closed"),
            ("PROFANITY_TARGETS", "messages,links"),
            ("SETTINGS_PINNED", "FEATURE_P2P"),
            ("PASSWORD_PEPPER", "pepper-in-env"),
            ("RELAY_SECRET", "relay-in-env"),
        ];
        let (state, path) = crate::api::test_util::temp_state_env("config_view", &env).await;
        let state = state.with_limits(std::sync::Arc::new(Limits {
            upload_max_mib: 100,
            database_max_connections: Some(4),
            ..Limits::default()
        }));
        let root = || Authed(crate::api::test_util::mem_user("root", true));
        let refused = get_config(
            State(state.clone()),
            Authed(crate::api::test_util::mem_user("alice", false)),
        )
        .await;
        assert!(
            matches!(refused, Err(ApiError(StatusCode::NOT_FOUND, ref m, _)) if m == "Not found"),
            "the same answer as any unknown path"
        );
        let patch: SettingsPatch =
            serde_json::from_value(json!({"registration": "sso"})).expect("patch");
        let _ = patch_settings(State(state.clone()), root(), Json(patch))
            .await
            .expect("page change");

        let view = get_config(State(state.clone()), root())
            .await
            .expect("config")
            .0;
        let view = serde_json::to_value(view).expect("json");
        let controls = view["controls"].as_array().expect("controls");
        let listed: Vec<(&str, &str)> = controls
            .iter()
            .map(|c| {
                (
                    c["key"].as_str().expect("key"),
                    c["env"].as_str().expect("env"),
                )
            })
            .collect();
        let all: Vec<(&str, &str)> = Control::all().iter().map(|c| (c.key, c.env)).collect();
        assert_eq!(listed, all, "every control, in order");
        let control = |key: &str| {
            controls
                .iter()
                .find(|c| c["key"] == key)
                .unwrap_or_else(|| panic!("{key} is listed"))
                .clone()
        };
        assert_eq!(
            control("p2p"),
            json!({"key": "p2p", "env": "FEATURE_P2P", "value": "off", "config": "off", "same": true, "source": "pinned", "pinned": true})
        );
        assert_eq!(
            control("registration"),
            json!({"key": "registration", "env": "AUTH_REGISTRATION", "value": "sso", "config": "closed", "same": false, "source": "page", "pinned": false})
        );
        assert_eq!(
            control("sfu"),
            json!({"key": "sfu", "env": "FEATURE_SFU", "value": "off", "config": null, "same": false, "source": "default", "pinned": false})
        );
        assert_eq!(
            control("profanity_targets"),
            json!({"key": "profanity_targets", "env": "PROFANITY_TARGETS", "value": "messages,links", "config": "messages,links", "same": true, "source": "env", "pinned": false})
        );

        let limits = view["limits"].as_array().expect("limits");
        assert_eq!(limits.len(), Limits::default().rows().len());
        let limit = |env: &str| {
            limits
                .iter()
                .find(|l| l["env"] == env)
                .unwrap_or_else(|| panic!("{env} is listed"))
                .clone()
        };
        assert_eq!(
            limit("UPLOAD_MAX_MIB"),
            json!({"env": "UPLOAD_MAX_MIB", "value": 100, "default": 25, "range": "1-512"})
        );
        assert_eq!(
            limit("DATABASE_MAX_CONNECTIONS"),
            json!({"env": "DATABASE_MAX_CONNECTIONS", "value": 4, "default": null, "range": "1-1000"})
        );
        assert_eq!(
            limit("MESSAGE_SEARCH_PER_MINUTE"),
            json!({"env": "MESSAGE_SEARCH_PER_MINUTE", "value": 30, "default": 30, "range": "1-1000"})
        );
        assert_eq!(
            limit("MESSAGE_SEARCH_AT_ONCE"),
            json!({"env": "MESSAGE_SEARCH_AT_ONCE", "value": 1, "default": 1, "range": "1-100"})
        );
        assert_eq!(
            limit("MESSAGE_SEARCH_CONCURRENT_LIMIT"),
            json!({"env": "MESSAGE_SEARCH_CONCURRENT_LIMIT", "value": null, "default": null, "range": "1-1000"})
        );

        let text = view.to_string();
        assert!(text.is_ascii());
        let lower = text.to_lowercase();
        for secret in [
            "pepper",
            "secret",
            "signing",
            "database_url",
            "redis_url",
            "s3_",
            "relay-in-env",
        ] {
            assert!(!lower.contains(secret), "{secret} is never listed");
        }
        fn names(value: &serde_json::Value, out: &mut Vec<String>) {
            match value {
                serde_json::Value::Object(map) => {
                    for (key, inner) in map {
                        match (key.as_str(), inner) {
                            ("env" | "key", serde_json::Value::String(name)) => {
                                out.push(name.to_lowercase())
                            }
                            _ => names(inner, out),
                        }
                    }
                }
                serde_json::Value::Array(list) => list.iter().for_each(|inner| names(inner, out)),
                serde_json::Value::Null
                | serde_json::Value::Bool(_)
                | serde_json::Value::Number(_)
                | serde_json::Value::String(_) => {}
            }
        }
        let mut listed = Vec::new();
        names(&view, &mut listed);
        assert!(listed.len() > 50);
        for name in listed {
            assert!(
                !name.ends_with("token") && !name.ends_with("token_file"),
                "{name} is never listed"
            );
        }
        for key in [
            "password_pepper",
            "relay_secret",
            "p2p_secret",
            "instance_signing_key",
        ] {
            let value = crate::crypt::secrets::secret_setting(&state.db, key)
                .await
                .expect(key);
            assert!(!value.is_empty() && !text.contains(value.as_str()), "{key}");
        }
        done(state, path).await;
    }

    #[tokio::test]
    async fn the_config_view_compares_report_forms_by_content() {
        let (state, path) = temp_state("config_forms_same").await;
        async fn forms(state: &AppState) -> serde_json::Value {
            let root = Authed(crate::api::test_util::mem_user("root", true));
            let view = get_config(State(state.clone()), root)
                .await
                .expect("config")
                .0;
            serde_json::to_value(view).expect("json")["controls"]
                .as_array()
                .expect("controls")
                .iter()
                .find(|c| c["key"] == "report_forms")
                .expect("listed")
                .clone()
        }
        let mut stored = ReportForms::defaults();
        stored.rev = 2;
        for (key, value) in [
            ("env:report_forms", ReportForms::defaults().stored()),
            ("report_forms", stored.stored()),
        ] {
            sqlx::query(
                "INSERT INTO settings(key, value) VALUES($1, $2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            )
            .bind(key)
            .bind(value)
            .execute(&state.db)
            .await
            .expect(key);
        }
        assert_eq!(
            forms(&state).await,
            json!({"key": "report_forms", "env": "REPORT_FORMS_FILE", "value": "rev 2, 5 categories", "config": "rev 1, 5 categories", "same": true, "source": "env", "pinned": false}),
            "the same forms at another revision"
        );
        stored.forms[1].label = "Bug".to_string();
        sqlx::query("UPDATE settings SET value = $1 WHERE key = 'report_forms'")
            .bind(stored.stored())
            .execute(&state.db)
            .await
            .expect("edited");
        assert_eq!(forms(&state).await["same"], json!(false), "edited forms");
        done(state, path).await;
    }

    #[tokio::test]
    async fn a_change_on_one_copy_reaches_the_other_before_the_ttl() {
        use crate::instance::{Instance, InstanceConfig};
        let bus = crate::hub::tests::MemBus::new();
        let path = crate::db::temp_db_path("settings_bus");
        let a_db = crate::db::open_started(Some(&format!("sqlite://{}?mode=rwc", path.display())))
            .await
            .expect("one copy");
        let b_db = crate::db::open_started(Some(&format!("sqlite://{}?mode=rw", path.display())))
            .await
            .expect("another copy");
        assert_ne!(
            crate::db::pool_key(&a_db),
            crate::db::pool_key(&b_db),
            "each copy has its own cache"
        );
        let instance = Instance::load(&a_db, &InstanceConfig::default())
            .await
            .expect("instance");
        let a = AppState::new(a_db, bus.join(), None, None, instance.clone());
        let b = AppState::new(b_db, bus.join(), None, None, instance);
        Settings::follow(&a);
        Settings::follow(&b);
        assert!(Settings::cached(&b.db).await.p2p);
        let started = tokio::time::Instant::now();
        let patch: SettingsPatch =
            serde_json::from_value(json!({"p2p": false, "registration": "closed"})).expect("patch");
        let _ = patch_settings(
            State(a.clone()),
            Authed(crate::api::test_util::mem_user("root", true)),
            Json(patch),
        )
        .await
        .expect("patch");
        let mut seen = Settings::cached(&b.db).await;
        while seen.p2p && started.elapsed() < Duration::from_secs(2) {
            tokio::time::sleep(Duration::from_millis(10)).await;
            seen = Settings::cached(&b.db).await;
        }
        assert!(
            !seen.p2p && seen.registration == Registration::Closed,
            "the other copy follows settings_changed inside the 5 s cache time"
        );
        crate::db::close(&a.db).await;
        crate::db::close(&b.db).await;
    }

    #[tokio::test]
    async fn a_deleted_account_leaves_the_list_of_server_creators() {
        use crate::api::policy::{Creator, Policy, effective};
        use crate::api::servers::{CreateServerReq, create_server};
        let (state, path) = temp_state("creators_forget").await;
        let db = &state.db;
        for name in ["root", "bob", "carol", "dave"] {
            let _ = reg(&state, name).await.expect(name);
        }
        let patch: SettingsPatch = serde_json::from_value(json!({
            "server_creation": "some",
            "server_creators": ["Bob", "carol", "lobby:Staff", "bob:Staff", "dave"],
        }))
        .expect("patch");
        let _ = patch_settings(State(state.clone()), authed(db, "root").await, Json(patch))
            .await
            .expect("some people");
        let may = |name: &'static str| async move {
            let user = get_user(db, name).await.expect("user").expect("exists");
            effective(db, Some(&user))
                .await
                .can_create_servers()
                .await
                .expect("effective")
        };
        let stored = || async {
            sqlx::query("SELECT value FROM settings WHERE key = 'server_creators'")
                .fetch_one(db)
                .await
                .expect("row")
                .try_get::<String, _>(0)
                .expect("value")
        };
        assert!(may("bob").await && may("carol").await);
        assert!(!may("root").await, "the admin is not on the list");

        let _ = delete_user(
            State(state.clone()),
            authed(db, "root").await,
            Path("Bob".to_string()),
        )
        .await
        .expect("delete bob");
        settle(db).await;
        assert_eq!(
            stored().await,
            "carol,lobby:Staff,bob:Staff,dave",
            "the account's entry is gone, the role entries stay"
        );
        assert!(
            !Policy::cached(db)
                .await
                .server_creators
                .contains(&Creator::User("bob".to_string())),
            "this copy forgets it at once"
        );

        let _ = reg(&state, "bob")
            .await
            .expect("someone takes the freed name");
        assert!(!may("bob").await, "the newcomer got nothing from the name");
        let req: CreateServerReq = serde_json::from_value(json!({"name": "Mine"})).expect("req");
        let refused = create_server(State(state.clone()), authed(db, "bob").await, Json(req)).await;
        assert!(
            matches!(refused, Err(ApiError(StatusCode::NOT_FOUND, ref m, _)) if m == "Not found")
        );
        assert!(may("carol").await && may("dave").await, "the others stay");

        let _ = ban_user(
            State(state.clone()),
            authed(db, "root").await,
            Json(BanReq {
                username: "carol".to_string(),
            }),
        )
        .await
        .expect("ban carol");
        settle(db).await;
        assert_eq!(
            stored().await,
            "lobby:Staff,bob:Staff,dave",
            "a ban does the same"
        );
        assert!(may("dave").await);
        done(state, path).await;
    }

    #[tokio::test]
    async fn a_renamed_or_deleted_server_takes_its_role_entries_along() {
        use crate::api::policy::effective;
        use crate::api::servers::{CreateServerReq, ServerPatch, create_server, update_server};
        let (state, path) = temp_state("creators_server_gone").await;
        let db = &state.db;
        for name in ["root", "alice", "carol", "dave"] {
            let _ = reg(&state, name).await.expect(name);
        }
        for (owner, name) in [("alice", "Lobby"), ("dave", "Den")] {
            let req: CreateServerReq =
                serde_json::from_value(json!({ "name": name })).expect("req");
            let _ = create_server(State(state.clone()), authed(db, owner).await, Json(req))
                .await
                .expect("create");
        }
        let staff = |server: &'static str, who: &'static str| async move {
            sqlx::query("INSERT INTO roles(server, name, color) VALUES($1, 'Staff', '#000000')")
                .bind(server)
                .execute(db)
                .await
                .expect("role");
            sqlx::query("INSERT INTO members(server, username, joined_at) VALUES($1, $2, 0) ON CONFLICT(server, username) DO NOTHING")
                .bind(server)
                .bind(who)
                .execute(db)
                .await
                .expect("member");
            sqlx::query("INSERT INTO user_roles(server, username, role_id) SELECT $1, $2, id FROM roles WHERE server = $1 AND name = 'Staff' ON CONFLICT(server, username, role_id) DO NOTHING")
                .bind(server)
                .bind(who)
                .execute(db)
                .await
                .expect("holds it");
        };
        staff("lobby", "carol").await;
        let patch: SettingsPatch = serde_json::from_value(json!({
            "server_creation": "some",
            "server_creators": ["Lobby:Staff", "lobby:Later", "alice", "lobby"],
        }))
        .expect("patch");
        let _ = patch_settings(State(state.clone()), authed(db, "root").await, Json(patch))
            .await
            .expect("some people");
        let may = |name: &'static str| async move {
            let user = get_user(db, name).await.expect("user").expect("exists");
            effective(db, Some(&user))
                .await
                .can_create_servers()
                .await
                .expect("effective")
        };
        let stored = || async {
            sqlx::query("SELECT value FROM settings WHERE key = 'server_creators'")
                .fetch_one(db)
                .await
                .expect("row")
                .try_get::<String, _>(0)
                .expect("value")
        };
        let rename = async |by: &str, server: &str, name: &str| {
            let patch: ServerPatch = serde_json::from_value(json!({ "name": name })).expect("req");
            update_server(
                State(state.clone()),
                authed(db, by).await,
                Path(server.to_string()),
                Json(patch),
            )
            .await
            .map(|_| ())
        };
        assert!(may("carol").await && !may("dave").await);

        rename("alice", "lobby", "Lounge").await.expect("rename");
        assert_eq!(
            stored().await,
            "lounge:Staff,lounge:Later,alice,lobby",
            "its role entries follow the server; the account named lobby is not one"
        );
        assert!(may("carol").await, "the same people keep the grant");
        rename("dave", "den", "Lobby")
            .await
            .expect("the freed name is taken");
        staff("lobby", "dave").await;
        assert!(!may("dave").await, "the old name gives nothing");

        let _ = delete_server(
            State(state.clone()),
            authed(db, "root").await,
            Path("lounge".to_string()),
        )
        .await
        .expect("delete");
        settle(db).await;
        assert_eq!(
            stored().await,
            "alice,lobby",
            "a deleted server's entries go"
        );
        assert!(!may("carol").await);
        rename("dave", "lobby", "Lounge")
            .await
            .expect("that name too");
        staff("lounge", "dave").await;
        assert!(!may("dave").await);
        assert!(may("alice").await, "accounts on the list stay");
        done(state, path).await;
    }

    #[tokio::test]
    async fn a_deleted_account_leaves_the_details_of_the_instance_audit() {
        let (state, path) = temp_state("audit_details_forget").await;
        let db = &state.db;
        for name in ["root", "bob", "dave"] {
            let _ = reg(&state, name).await.expect(name);
        }
        let set = |body: serde_json::Value| async {
            let patch: SettingsPatch = serde_json::from_value(body).expect("patch");
            let _ = patch_settings(State(state.clone()), authed(db, "root").await, Json(patch))
                .await
                .expect("patch");
        };
        set(json!({"server_creators": ["bob", "Dave", "lobby:dave"]})).await;
        set(json!({"server_creators": ["dave"]})).await;
        for (name, owner) in [("Club", "dave"), ("Den", "bob")] {
            let req: AdminServerReq =
                serde_json::from_value(json!({"name": name, "owner": owner})).expect("req");
            let _ = create_server_for(State(state.clone()), authed(db, "root").await, Json(req))
                .await
                .expect("create");
        }
        let mut conn = db.acquire().await.expect("conn");
        crate::api::instance_audit::record_config(
            &mut conn,
            "settings.config",
            Some("server_creators"),
            json!({"key": "server_creators", "from": "dave", "to": "dave,bob"}),
            now(),
        )
        .await
        .expect("a start changed the list");
        drop(conn);

        let _ = delete_user(
            State(state.clone()),
            authed(db, "root").await,
            Path("dave".to_string()),
        )
        .await
        .expect("delete dave");
        settle(db).await;
        let details: Vec<(String, Option<String>, serde_json::Value)> = audit_rows(db)
            .await
            .into_iter()
            .map(|(_, action, target, detail)| {
                (action, target, serde_json::from_str(&detail).expect("json"))
            })
            .collect();
        assert_eq!(
            details,
            [
                (
                    "settings.change".to_string(),
                    Some("server_creators".to_string()),
                    json!({"key": "server_creators", "from": "", "to": "bob,lobby:dave"}),
                ),
                (
                    "settings.change".to_string(),
                    Some("server_creators".to_string()),
                    json!({"key": "server_creators", "from": "bob,lobby:dave", "to": ""}),
                ),
                (
                    "server.create".to_string(),
                    Some("club".to_string()),
                    json!({"owner": null}),
                ),
                (
                    "server.create".to_string(),
                    Some("den".to_string()),
                    json!({"owner": "bob"}),
                ),
                (
                    "settings.config".to_string(),
                    Some("server_creators".to_string()),
                    json!({"key": "server_creators", "from": "", "to": "bob", "by": "config"}),
                ),
            ],
            "the deleted name is gone from the lists and as an owner; the rest stays"
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn the_admin_creates_a_server_for_an_owner_whatever_the_switch_says() {
        use crate::api::access::perms::ALL_PERMS;
        let (state, path) = temp_state("admin_create_server").await;
        let db = &state.db;
        for name in ["bob", "root"] {
            crate::db::NewUser::plain(name)
                .admin(name == "root")
                .add(db)
                .await;
        }
        let root = || Authed(crate::api::test_util::mem_user("root", true));
        let req = |body: serde_json::Value| -> Json<AdminServerReq> {
            Json(serde_json::from_value(body).expect("req"))
        };
        let patch: SettingsPatch =
            serde_json::from_value(json!({"server_creation": "nobody"})).expect("patch");
        let _ = patch_settings(State(state.clone()), root(), Json(patch))
            .await
            .expect("creation off");
        let refused = create_server_for(
            State(state.clone()),
            Authed(crate::api::test_util::mem_user("bob", false)),
            req(json!({"name": "Club", "owner": "bob"})),
        )
        .await;
        assert!(
            matches!(refused, Err(ApiError(StatusCode::NOT_FOUND, ref m, _)) if m == "Not found"),
            "only the site admin, and the same 404 as an unknown path"
        );
        assert_eq!(
            count(db, "SELECT COUNT(*) FROM servers WHERE name = 'club'").await,
            0
        );

        let mut rx = state.hub.subscribe();
        let detail = create_server_for(
            State(state.clone()),
            root(),
            req(json!({"name": " Club ", "owner": "Bob"})),
        )
        .await
        .expect("create")
        .0
        .server;
        assert_eq!(
            (detail.name.as_str(), detail.display_name.as_str()),
            ("club", "Club")
        );
        assert_eq!(detail.creator, None);
        assert_eq!(detail.member_count, 1);
        assert_eq!(detail.channels.len(), 1);
        let row = sqlx::query("SELECT is_admin, perms, joined_via FROM members WHERE server = 'club' AND username = 'bob'")
            .fetch_one(db)
            .await
            .expect("the owner is a member");
        assert_eq!(
            (
                row.try_get::<i64, _>(0).expect("is_admin"),
                row.try_get::<i64, _>(1).expect("perms"),
                row.try_get::<Option<i64>, _>(2).expect("joined_via"),
            ),
            (1, ALL_PERMS, None),
            "an admin with every permission"
        );
        assert_eq!(
            count(db, "SELECT COUNT(*) FROM servers WHERE name = 'club' AND creator IS NULL AND password_hash IS NULL AND member_count = 1").await,
            1
        );
        assert_eq!(
            count(db, "SELECT COUNT(*) FROM members WHERE server = 'club'").await,
            1
        );
        let events = drained(&mut rx);
        assert!(
            events.iter().any(|ev| matches!(ev, WsEvent::ServerCreated { server } if server.name == "club" && server.creator.is_none())),
            "server_created without a creator"
        );
        assert!(
            events.iter().any(|ev| matches!(ev, WsEvent::MemberJoined { server, member } if server == "club" && member.user.username == "bob")),
            "the owner's apps hear member_joined"
        );
        let audit = sqlx::query(
            "SELECT actor, target, detail FROM instance_audit WHERE action = 'server.create'",
        )
        .fetch_all(db)
        .await
        .expect("audit");
        assert_eq!(audit.len(), 1);
        assert_eq!(
            (
                audit[0].try_get::<String, _>(0).expect("actor"),
                audit[0].try_get::<String, _>(1).expect("target"),
                audit[0].try_get::<String, _>(2).expect("detail"),
            ),
            (
                "root".to_string(),
                "club".to_string(),
                json!({"owner": "bob"}).to_string()
            )
        );

        let own = create_server_for(
            State(state.clone()),
            root(),
            req(json!({"name": "Vault", "owner": "root", "password": "long enough"})),
        )
        .await
        .expect("the admin as owner, with a password")
        .0
        .server;
        assert_eq!(own.creator, None);
        assert_eq!(
            count(db, "SELECT COUNT(*) FROM servers WHERE name = 'vault' AND creator IS NULL AND password_hash IS NOT NULL").await,
            1
        );
        for (body, error) in [
            (
                json!({"name": "Club", "owner": "bob"}),
                "Server name is taken",
            ),
            (json!({"name": "  ", "owner": "bob"}), "Name required"),
            (
                json!({"name": "Other", "owner": "nobody"}),
                "No such account",
            ),
            (
                json!({"name": "Other", "owner": "bob", "password": "short"}),
                "Use at least 8 characters, or leave it blank for a generated one",
            ),
        ] {
            let refused = create_server_for(State(state.clone()), root(), req(body.clone())).await;
            assert!(
                matches!(refused, Err(ApiError(StatusCode::BAD_REQUEST, ref m, _)) if m == error),
                "{body}: {:?}",
                refused.err().map(|ApiError(_, m, _)| m)
            );
        }
        assert_eq!(
            count(db, "SELECT COUNT(*) FROM servers WHERE name = 'other'").await,
            0
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn only_a_site_admin_turns_other_instances_off_and_clients_hear_it() {
        const KEY: &str = rchat_settings::items::FEATURE_CLIENT_OTHER_INSTANCES.key();
        let (state, path) =
            crate::api::test_util::temp_state_config("other_instances_switch", &[]).await;
        let mut rx = state.hub.subscribe();
        let root = || Authed(crate::api::test_util::mem_user("root", true));
        let patch = |on: bool| -> Json<SettingsPatch> {
            Json(serde_json::from_value(json!({ KEY: on })).expect("patch"))
        };
        let sent = |s: PublicSettings| serde_json::to_value(s).expect("json")[KEY].clone();
        assert_eq!(
            sent(get_settings(State(state.clone())).await.0),
            json!(true)
        );

        let refused = patch_settings(
            State(state.clone()),
            Authed(crate::api::test_util::mem_user("alice", false)),
            patch(false),
        )
        .await;
        assert!(
            matches!(refused, Err(ApiError(StatusCode::NOT_FOUND, ref m, _)) if m == "Not found")
        );
        assert!(rx.try_recv().is_err(), "a refused patch sends nothing");
        Settings::forget(&state.db);
        assert_eq!(
            sent(get_settings(State(state.clone())).await.0),
            json!(true)
        );

        for on in [false, true] {
            let got = patch_settings(State(state.clone()), root(), patch(on))
                .await
                .expect("patch")
                .0;
            assert_eq!(sent(got.clone()), json!(on));
            for f in Feature::ALL.into_iter().filter(|f| f.key() != KEY) {
                assert_eq!(got.on(f), f.default_on(), "{f:?} stays");
            }
            let event = match rx.try_recv().expect("settings_changed") {
                ev @ WsEvent::SettingsChanged { settings: _ } => {
                    serde_json::to_value(ev).expect("json")
                }
                _ => panic!("expected settings_changed"),
            };
            assert_eq!(event["type"], json!("settings_changed"));
            assert_eq!(event["settings"][KEY], json!(on));
            Settings::forget(&state.db);
            assert_eq!(sent(get_settings(State(state.clone())).await.0), json!(on));
        }
        done(state, path).await;
    }

    #[tokio::test]
    async fn admin_lists_walk_by_cursor() {
        let (state, path) = temp_state("admin_cursor").await;
        let db = &state.db;
        for n in 0..57 {
            crate::db::NewUser::plain(&format!("user{n:02}"))
                .add(db)
                .await;
            sqlx::query("INSERT INTO servers(name, display_name, creator, created_at) VALUES($1, $1, 'user00', 0)")
                .bind(format!("srv{n:02}"))
                .execute(db)
                .await
                .expect("server");
        }
        let root = || Authed(crate::api::test_util::mem_user("root", true));
        let query = |q: &str, cursor: Option<String>| AdminQuery {
            offset: None,
            limit: None,
            q: Some(q.to_string()),
            cursor,
            filter: None,
            protection: None,
        };
        let mut seen = Vec::new();
        let mut cursor = None;
        loop {
            let Paged(users, next) =
                list_users(State(state.clone()), root(), Query(query("user", cursor)))
                    .await
                    .expect("users");
            seen.extend(users.into_iter().map(|u| u.user.username));
            match next {
                Some(next) => cursor = Some(next),
                None => break,
            }
        }
        let want: Vec<String> = (0..57).map(|n| format!("user{n:02}")).collect();
        assert_eq!(seen, want);
        let Paged(first, next) = user_servers(
            State(state.clone()),
            root(),
            Path("user00".to_string()),
            Query(query("", None)),
        )
        .await
        .expect("owned");
        assert_eq!(first.len(), 50);
        let Paged(rest, end) = user_servers(
            State(state.clone()),
            root(),
            Path("user00".to_string()),
            Query(query("", next)),
        )
        .await
        .expect("owned rest");
        assert_eq!(rest.len(), 7);
        assert!(end.is_none());
        let Paged(servers, _) =
            list_servers(State(state.clone()), root(), Query(query("srv5", None)))
                .await
                .expect("servers");
        assert_eq!(servers.len(), 12);
        done(state, path).await;
    }

    async fn audit_rows(db: &Db) -> Vec<(Option<String>, String, Option<String>, String)> {
        sqlx::query("SELECT actor, action, target, detail FROM instance_audit ORDER BY id")
            .fetch_all(db)
            .await
            .expect("audit")
            .iter()
            .map(|r| {
                (
                    r.try_get(0).expect("actor"),
                    r.try_get(1).expect("action"),
                    r.try_get(2).expect("target"),
                    r.try_get(3).expect("detail"),
                )
            })
            .collect()
    }

    async fn authed(db: &Db, name: &str) -> Authed {
        Authed(get_user(db, name).await.expect("load").expect("user"))
    }

    fn phrase_of(user: &User) -> (Option<&str>, Option<i64>) {
        (user.recovery_pub.as_deref(), user.recovery_set_at)
    }

    #[tokio::test]
    async fn the_admin_removes_a_phrase_and_it_is_audited() {
        use crate::api::reauth::Session;
        use crate::api::recovery::{RecoverySet, set_phrase_at};
        use crate::api::test_util::PHRASE_KEY;
        let (state, path) = temp_state("admin_phrase").await;
        let db = &state.db;
        let _ = reg(&state, "root").await.expect("root");
        let bob_token = reg(&state, "bob").await.expect("bob").0.token.into_inner();
        let _ = reg(&state, "carol").await.expect("carol");
        sqlx::query("UPDATE users SET is_site_admin = 1 WHERE username = 'root'")
            .execute(db)
            .await
            .expect("admin");
        sqlx::query("UPDATE users SET recovery_pub = $1, recovery_set_at = 7, bio = 'hi' WHERE username IN ('bob', 'root')")
            .bind(PHRASE_KEY)
            .execute(db)
            .await
            .expect("phrases");
        let before = get_user(db, "bob").await.expect("load").expect("bob");
        let remove = |who: Authed, name: &str| {
            remove_phrase(State(state.clone()), who, Path(name.to_string()))
        };
        let ApiError(code, msg, _) = remove(authed(db, "carol").await, "bob")
            .await
            .err()
            .expect("not an admin");
        let ApiError(delete_code, delete_msg, _) = delete_user(
            State(state.clone()),
            authed(db, "carol").await,
            Path("bob".to_string()),
        )
        .await
        .err()
        .expect("not an admin");
        assert_eq!((code, msg.as_str()), (StatusCode::NOT_FOUND, "Not found"));
        assert_eq!((code, msg), (delete_code, delete_msg));
        let ApiError(code, msg, _) = remove(authed(db, "carol").await, "nobody")
            .await
            .err()
            .expect("not an admin");
        assert_eq!((code, msg.as_str()), (StatusCode::NOT_FOUND, "Not found"));
        assert!(audit_rows(db).await.is_empty());
        let Json(PhraseRemoved { removed }) = remove(authed(db, "root").await, "Bob")
            .await
            .expect("removed");
        assert!(removed);
        let after = get_user(db, "bob").await.expect("load").expect("bob");
        assert_eq!(phrase_of(&after), (None, None));
        let kept = |u: &User| {
            let User {
                uid,
                username,
                display_name,
                password_hash,
                password_kind,
                avatar_kind,
                avatar_color,
                avatar_image: _,
                banner_color,
                bio,
                bio_sealed,
                is_site_admin,
                appear_offline,
                created_at,
                recovery_pub: _,
                recovery_set_at: _,
                suspended_at: _,
                totp_at,
                sso_two_factor: _,
                sso_local_otp: _,
                principal: _,
                reply_preference,
                temp: _,
            } = u.clone();
            (
                (username, display_name, password_hash, password_kind),
                (avatar_kind, avatar_color, banner_color, bio, bio_sealed),
                (
                    is_site_admin,
                    appear_offline,
                    created_at,
                    reply_preference,
                    uid,
                    totp_at,
                ),
            )
        };
        assert_eq!(kept(&after), kept(&before));
        assert!(
            crate::api::session_for_token(&state, &bob_token)
                .await
                .expect("lookup")
                .is_some(),
            "bob stays signed in"
        );
        let Json(PhraseRemoved { removed }) = remove(authed(db, "root").await, "bob")
            .await
            .expect("again");
        assert!(!removed);
        let Json(PhraseRemoved { removed }) = remove(authed(db, "root").await, "nobody")
            .await
            .expect("unknown");
        assert!(!removed);
        let Json(PhraseRemoved { removed }) = remove(authed(db, "root").await, "ali\0ce")
            .await
            .expect("nul");
        assert!(!removed);
        for own in ["root", "ROOT"] {
            let ApiError(code, msg, _) = remove(authed(db, "root").await, own)
                .await
                .err()
                .expect("own");
            assert_eq!(
                (code, msg.as_str()),
                (
                    StatusCode::BAD_REQUEST,
                    "Cannot remove your own backup phrase here"
                )
            );
        }
        let root = get_user(db, "root").await.expect("load").expect("root");
        assert_eq!(phrase_of(&root), (Some(PHRASE_KEY), Some(7)));
        assert_eq!(
            audit_rows(db).await,
            vec![(
                Some("root".to_string()),
                "user.remove_phrase".to_string(),
                Some("bob".to_string()),
                "{}".to_string()
            )]
        );
        let at: i64 = sqlx::query("SELECT at FROM instance_audit")
            .fetch_one(db)
            .await
            .expect("at")
            .try_get(0)
            .expect("at value");
        assert!((now() - at).abs() < 60);
        let fresh = || Session {
            user: after.clone(),
            token: bob_token.clone(),
            created_at: now(),
        };
        let set = |how: serde_json::Value| -> RecoverySet {
            serde_json::from_value(json!({"key": PHRASE_KEY, "reauth": how})).expect("set")
        };
        let ApiError(code, msg, _) =
            set_phrase_at(&state, fresh(), set(json!({"fresh_session": true})), now())
                .await
                .err()
                .expect("a fresh session alone sets no phrase");
        assert_eq!(
            (code, msg.as_str()),
            (StatusCode::UNAUTHORIZED, "Confirm with your password")
        );
        assert_eq!(
            phrase_of(&get_user(db, "bob").await.expect("load").expect("bob")),
            (None, None)
        );
        let _ = set_phrase_at(&state, fresh(), set(json!({"password": "a"})), now())
            .await
            .expect("the password sets a phrase again");
        assert_eq!(
            phrase_of(&get_user(db, "bob").await.expect("load").expect("bob")).0,
            Some(PHRASE_KEY)
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn only_the_admin_lists_the_instance_audit_newest_first() {
        use crate::api::instance_audit::{AuditQuery, Entry, list, record};
        let (state, path) = temp_state("admin_instance_audit").await;
        let db = &state.db;
        let _ = reg(&state, "root").await.expect("root");
        let _ = reg(&state, "carol").await.expect("carol");
        sqlx::query("UPDATE users SET is_site_admin = 1 WHERE username = 'root'")
            .execute(db)
            .await
            .expect("admin");
        for n in 0..57 {
            record(
                db,
                "root",
                "test.action",
                Some(&format!("user{n:02}")),
                json!({"n": n}),
            )
            .await
            .expect("record");
        }
        record(db, "root", "test.none", None, json!({}))
            .await
            .expect("no target");
        let query = |cursor: Option<String>| -> AuditQuery {
            serde_json::from_value(json!({ "cursor": cursor })).expect("query")
        };
        let ApiError(code, msg, _) = list(
            State(state.clone()),
            authed(db, "carol").await,
            Query(query(None)),
        )
        .await
        .err()
        .expect("not an admin");
        assert_eq!((code, msg.as_str()), (StatusCode::NOT_FOUND, "Not found"));
        let Paged(first, next) = list(
            State(state.clone()),
            authed(db, "root").await,
            Query(query(None)),
        )
        .await
        .expect("first page");
        assert_eq!(first.len(), 50);
        let Entry {
            id: _,
            at: _,
            actor,
            action,
            target,
            detail,
        } = &first[0];
        assert_eq!(
            (actor.as_deref(), action.as_str(), target.as_deref(), detail),
            (Some("root"), "test.none", None, &json!({}))
        );
        assert_eq!(first[1].target.as_deref(), Some("user56"));
        assert_eq!(first[1].detail, json!({"n": 56}));
        let Paged(rest, end) = list(
            State(state.clone()),
            authed(db, "root").await,
            Query(query(next)),
        )
        .await
        .expect("second page");
        assert_eq!(rest.len(), 8);
        assert_eq!(rest[7].target.as_deref(), Some("user00"));
        assert!(end.is_none());
        let ids: Vec<i64> = first.iter().chain(rest.iter()).map(|e| e.id).collect();
        assert!(ids.windows(2).all(|w| w[0] > w[1]));
        let ApiError(code, _, _) = list(
            State(state.clone()),
            authed(db, "root").await,
            Query(query(Some("zz".to_string()))),
        )
        .await
        .err()
        .expect("bad cursor");
        assert_eq!(code, StatusCode::BAD_REQUEST);
        done(state, path).await;
    }

    #[tokio::test]
    async fn a_deleted_account_leaves_the_instance_audit() {
        use crate::api::instance_audit::record;
        let (state, path) = temp_state("admin_audit_forget").await;
        let db = &state.db;
        let _ = reg(&state, "root").await.expect("root");
        let _ = reg(&state, "bob").await.expect("bob");
        let _ = reg(&state, "carol").await.expect("carol");
        sqlx::query("UPDATE users SET is_site_admin = 1 WHERE username = 'root'")
            .execute(db)
            .await
            .expect("admin");
        record(db, "root", "user.remove_phrase", Some("bob"), json!({}))
            .await
            .expect("record");
        record(db, "bob", "test.action", Some("carol"), json!({}))
            .await
            .expect("record");
        record(db, "root", "sso.provider_update", Some("bob"), json!({}))
            .await
            .expect("a target that is not an account");
        let _ = delete_user(
            State(state.clone()),
            authed(db, "root").await,
            Path("bob".to_string()),
        )
        .await
        .expect("delete bob");
        settle(db).await;
        assert_eq!(
            audit_rows(db).await,
            vec![
                (
                    Some("root".to_string()),
                    "user.remove_phrase".to_string(),
                    None,
                    "{}".to_string()
                ),
                (
                    None,
                    "test.action".to_string(),
                    Some("carol".to_string()),
                    "{}".to_string()
                ),
                (
                    Some("root".to_string()),
                    "sso.provider_update".to_string(),
                    Some("bob".to_string()),
                    "{}".to_string()
                ),
            ]
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn encryption_switches_need_their_keys_and_each_flip_is_audited() {
        use base64::Engine;
        let (state, path) = temp_state("e2ee_switches").await;
        let root = || Authed(crate::api::test_util::mem_user("root", true));
        let patch = |body: serde_json::Value| -> Json<SettingsPatch> {
            Json(serde_json::from_value(body).expect("patch"))
        };
        let flips = || async {
            sqlx::query_as::<_, (Option<String>, String, Option<String>, String)>(
                "SELECT actor, action, target, detail FROM instance_audit WHERE action LIKE 'e2ee%' ORDER BY id",
            )
            .fetch_all(&state.db)
            .await
            .expect("audit")
        };
        let refused = patch_settings(
            State(state.clone()),
            root(),
            patch(json!({"e2ee_compliance": true, "p2p": false})),
        )
        .await
        .err()
        .expect("no compliance service");
        assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
        assert_eq!(refused.error(), "The compliance service is not running");
        let reason = refused.reason().expect("reason");
        assert_eq!(
            (reason.kind, reason.control.as_deref()),
            (crate::api::ReasonKind::Service, Some("e2ee_compliance"))
        );
        Settings::forget(&state.db);
        let kept = Settings::load(&state.db).await;
        assert!(
            !kept.e2ee_compliance && kept.p2p,
            "a refused patch changes nothing"
        );
        assert!(flips().await.is_empty());

        assert_eq!(crate::e2ee::ds_public(&state.db).await, None);
        let on = patch_settings(State(state.clone()), root(), patch(json!({"e2ee": true})))
            .await
            .expect("on")
            .0;
        assert!(on.e2ee);
        let public = crate::e2ee::ds_public(&state.db).await.expect("keys made");
        let keys = crate::e2ee::ds_keys(&state.db).await.expect("keys");
        assert_eq!(
            public,
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(keys.signer.public())
        );

        sqlx::query("INSERT INTO settings(key, value) VALUES('e2ee_compliance_key', 'pk')")
            .execute(&state.db)
            .await
            .expect("a compliance service");
        let on = patch_settings(
            State(state.clone()),
            root(),
            patch(json!({"e2ee_compliance": true})),
        )
        .await
        .expect("compliance on")
        .0;
        assert!(on.e2ee_compliance);
        assert_eq!(on.e2ee_compliance_key.as_deref(), Some("pk"));
        let _ = patch_settings(
            State(state.clone()),
            root(),
            patch(json!({"e2ee": true, "e2ee_compliance": true})),
        )
        .await
        .expect("the same values");
        let off = patch_settings(
            State(state.clone()),
            root(),
            patch(json!({"e2ee": false, "e2ee_compliance": false})),
        )
        .await
        .expect("both off")
        .0;
        assert!(!off.e2ee && !off.e2ee_compliance);
        assert_eq!(
            crate::e2ee::ds_public(&state.db).await,
            Some(public),
            "the keys stay"
        );
        let row = |action: &str| {
            (
                Some("root".to_owned()),
                action.to_owned(),
                None,
                "{}".to_owned(),
            )
        };
        assert_eq!(
            flips().await,
            [
                row("e2ee_switch_on"),
                row("e2ee_compliance_on"),
                row("e2ee_switch_off"),
                row("e2ee_compliance_off"),
            ]
        );
        done(state, path).await;
    }
}
