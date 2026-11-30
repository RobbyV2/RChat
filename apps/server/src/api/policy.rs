use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use tokio::time::Instant;

use serde::{Deserialize, Serialize};
use sqlx::Row;
use utoipa::ToSchema;

use crate::api::access::perms::{held_roles, role_named};
use crate::api::error::Control;
use crate::api::reports::forms::{self, ReportForms};
use crate::api::{ApiError, SETTINGS_TTL, Settings};
use crate::db::{Db, User, pool_key};

/// Who may create servers with `POST /api/v1/servers`: `everyone`, `nobody`, or `some` (the
/// accounts and role holders the instance lists). `can_create_servers` in `GET /api/v1/me`
/// says what it means for the caller.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ServerCreation {
    #[default]
    Everyone,
    Nobody,
    Some,
}

impl ServerCreation {
    pub const KEY: &str = rchat_settings::items::SERVER_CREATION.key();
    pub const ENV: &str = rchat_settings::items::SERVER_CREATION.env();

    pub fn as_str(self) -> &'static str {
        match self {
            ServerCreation::Everyone => "everyone",
            ServerCreation::Nobody => "nobody",
            ServerCreation::Some => "some",
        }
    }

    pub fn parse(value: &str) -> Option<ServerCreation> {
        match value {
            "everyone" => Some(ServerCreation::Everyone),
            "nobody" => Some(ServerCreation::Nobody),
            "some" => Some(ServerCreation::Some),
            _ => None,
        }
    }
}

/// How people get into servers by themselves: `everyone` may join any server they can open,
/// `invites` needs a server password or a ticket (a server without a password can't be joined
/// or opened by its name alone), `nobody` turns joining off (only members open servers).
/// Members stay in their servers either way.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ServerJoining {
    #[default]
    Everyone,
    Invites,
    Nobody,
}

impl ServerJoining {
    pub const KEY: &str = rchat_settings::items::SERVER_JOINING.key();
    pub const ENV: &str = rchat_settings::items::SERVER_JOINING.env();

    pub fn as_str(self) -> &'static str {
        match self {
            ServerJoining::Everyone => "everyone",
            ServerJoining::Invites => "invites",
            ServerJoining::Nobody => "nobody",
        }
    }

    pub fn parse(value: &str) -> Option<ServerJoining> {
        match value {
            "everyone" => Some(ServerJoining::Everyone),
            "invites" => Some(ServerJoining::Invites),
            "nobody" => Some(ServerJoining::Nobody),
            _ => None,
        }
    }
}

/// Who may start a direct conversation with `POST /api/v1/dms`: `everyone`, `friends` (only
/// with a friend) or `nobody`. Conversations that exist keep working, and so does the self DM.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum DmCreation {
    #[default]
    Everyone,
    Friends,
    Nobody,
}

impl DmCreation {
    pub const KEY: &str = rchat_settings::items::DM_CREATION.key();
    pub const ENV: &str = rchat_settings::items::DM_CREATION.env();

    pub fn as_str(self) -> &'static str {
        match self {
            DmCreation::Everyone => "everyone",
            DmCreation::Friends => "friends",
            DmCreation::Nobody => "nobody",
        }
    }

    pub fn parse(value: &str) -> Option<DmCreation> {
        match value {
            "everyone" => Some(DmCreation::Everyone),
            "friends" => Some(DmCreation::Friends),
            "nobody" => Some(DmCreation::Nobody),
            _ => None,
        }
    }
}

/// What an account that signed in with a temporary password must do: `required` (its sessions
/// can only change the password, read the account and sign out) or `encouraged` (it works as
/// usual until the temporary password expires, then as under `required`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum TempChange {
    #[default]
    Required,
    Encouraged,
}

impl TempChange {
    pub const KEY: &str = rchat_settings::items::TEMP_PASSWORD_CHANGE.key();
    pub const ENV: &str = rchat_settings::items::TEMP_PASSWORD_CHANGE.env();

    pub fn as_str(self) -> &'static str {
        match self {
            TempChange::Required => "required",
            TempChange::Encouraged => "encouraged",
        }
    }

    pub fn parse(value: &str) -> Option<TempChange> {
        match value {
            "required" => Some(TempChange::Required),
            "encouraged" => Some(TempChange::Encouraged),
            _ => None,
        }
    }
}

/// The control that says how many hours a temporary password signs in for; 0 is forever.
pub const TEMP_PASSWORD_HOURS: &str = rchat_settings::items::TEMP_PASSWORD_HOURS.key();
/// The longest a temporary password signs in for, in hours.
pub const TEMP_PASSWORD_HOURS_MAX: i64 = rchat_settings::items::TEMP_PASSWORD_HOURS.max();

/// Whether the instance still has the built-in server it started with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Builtin {
    #[default]
    Kept,
    Removed,
}

/// The control that lists the servers every new account joins, by key and in order.
pub const DEFAULT_SERVERS: &str = rchat_settings::items::DEFAULT_SERVERS.key();

/// The switch for voice channels and DM calls that run through the instance.
pub const CALLS: &str = rchat_settings::items::FEATURE_CALLS.key();

/// The switch for incoming webhooks: creating them and posting through them.
pub const INCOMING_WEBHOOKS: &str = rchat_settings::items::FEATURE_INCOMING_WEBHOOKS.key();

/// The switch for new friend requests.
pub const FRIEND_REQUESTS: &str = rchat_settings::items::FEATURE_FRIEND_REQUESTS.key();

/// The switch that lets server owners make servers readable by people who aren't members.
pub const PUBLIC_READING: &str = rchat_settings::items::PUBLIC_READING.key();

/// The switch for `GET /api/v1/server_search`.
pub const SERVER_SEARCH: &str = rchat_settings::items::SERVER_SEARCH.key();

/// The control that lists who may create servers while `server_creation` is `some`.
pub const SERVER_CREATORS: &str = rchat_settings::items::SERVER_CREATORS.key();

/// One entry of `server_creators`: an account (its username in lowercase), or the holders of
/// a role of a server (the `server:Role` entry as written). An entry with a `:` is always a
/// role, never a username.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Creator {
    User(String),
    Role(String),
}

impl Creator {
    pub fn parse(entry: &str) -> Creator {
        let entry = entry.trim();
        match entry.contains(':') {
            true => Creator::Role(entry.to_string()),
            false => Creator::User(entry.to_lowercase()),
        }
    }

    /// Whether this entry names the role `role` of the server `server`.
    fn names_role(&self, server: &str, role: &str) -> bool {
        match self {
            Creator::User(_) => false,
            Creator::Role(entry) => readings(entry).any(|(s, r)| s == server && r == role),
        }
    }
}

/// Every way to read a role entry: the server (in lowercase) before one of its colons and the
/// role after it, as written. Server and role names may both hold a `:`, so no colon is the
/// only place to split.
fn readings(entry: &str) -> impl Iterator<Item = (String, &str)> {
    entry
        .match_indices(':')
        .map(|(at, _)| (entry[..at].to_lowercase(), &entry[at + 1..]))
}

/// The readings of `entry` that name another server than `server`.
fn other_readings(entry: &str, server: &str) -> Vec<(String, String)> {
    readings(entry)
        .filter(|(s, _)| s != server)
        .map(|(s, role)| (s, role.to_string()))
        .collect()
}

/// The list of server creators `list` without the account `username`, or `None` when the
/// account is not on it. Role entries stay.
pub(crate) fn without_creator(list: &str, username: &str) -> Option<String> {
    let gone = Creator::User(username.to_lowercase());
    let entries: Vec<&str> = list.split(',').filter(|e| !e.trim().is_empty()).collect();
    let kept: Vec<&str> = entries
        .iter()
        .copied()
        .filter(|entry| Creator::parse(entry) != gone)
        .collect();
    (kept.len() != entries.len()).then(|| kept.join(","))
}

async fn stored_creators(conn: &mut sqlx::AnyConnection) -> sqlx::Result<Option<String>> {
    sqlx::query("SELECT value FROM settings WHERE key = $1")
        .bind(SERVER_CREATORS)
        .fetch_optional(&mut *conn)
        .await?
        .map(|r| r.try_get(0))
        .transpose()
}

async fn store_creators(conn: &mut sqlx::AnyConnection, list: &str) -> sqlx::Result<()> {
    sqlx::query("UPDATE settings SET value = $1 WHERE key = $2")
        .bind(list)
        .bind(SERVER_CREATORS)
        .execute(&mut *conn)
        .await
        .map(|_| ())
}

/// Takes the deleted account `username` off the stored list of server creators, so whoever
/// registers the name next gets nothing from it.
pub(crate) async fn forget_creator(
    conn: &mut sqlx::AnyConnection,
    username: &str,
) -> sqlx::Result<()> {
    let Some(list) = stored_creators(conn).await? else {
        return Ok(());
    };
    match without_creator(&list, username) {
        Some(kept) => store_creators(conn, &kept).await,
        None => Ok(()),
    }
}

/// Keeps the stored list of server creators true to the server `key` when its name stops being
/// its own: its role entries follow it to `renamed`, or go when it is deleted, so whoever takes
/// the old name next gets nothing from them. An entry that also names a role of another server
/// stays as it is.
pub(crate) async fn move_creator_roles(
    conn: &mut sqlx::AnyConnection,
    key: &str,
    renamed: Option<&str>,
) -> sqlx::Result<()> {
    let Some(list) = stored_creators(conn).await? else {
        return Ok(());
    };
    let (mut kept, mut changed) = (Vec::new(), false);
    for entry in list.split(',').filter(|e| !e.trim().is_empty()) {
        let own = readings(entry)
            .find(|(server, _)| server == key)
            .map(|(_, role)| role.to_string());
        let mut elsewhere = false;
        if own.is_some() {
            for (server, role) in other_readings(entry, key) {
                elsewhere |= role_named(&mut *conn, &server, &role).await?;
            }
        }
        match (own, elsewhere, renamed) {
            (None, _, _) | (Some(_), true, _) => kept.push(entry.to_string()),
            (Some(role), false, Some(new)) => {
                kept.push(format!("{new}:{role}"));
                changed = true;
            }
            (Some(_), false, None) => changed = true,
        }
    }
    if !changed {
        return Ok(());
    }
    let list = kept.join(",");
    let list = crate::api::controls::Control::find(SERVER_CREATORS)
        .and_then(|control| control.parse(&list).ok())
        .unwrap_or(list);
    store_creators(conn, &list).await
}

/// Keeps the stored list of default servers true to the server `key` when its name stops being
/// its own: its entry follows it to `renamed`, or goes when it is deleted, so whoever takes the
/// old name next gets no new accounts from it.
pub(crate) async fn move_default_server(
    conn: &mut sqlx::AnyConnection,
    key: &str,
    renamed: Option<&str>,
) -> sqlx::Result<()> {
    let stored: Option<String> = sqlx::query("SELECT value FROM settings WHERE key = $1")
        .bind(DEFAULT_SERVERS)
        .fetch_optional(&mut *conn)
        .await?
        .map(|r| r.try_get(0))
        .transpose()?;
    let Some(list) = stored else {
        return Ok(());
    };
    if !servers_of(&list).any(|entry| entry == key) {
        return Ok(());
    }
    let mut kept: Vec<&str> = Vec::new();
    for entry in servers_of(&list) {
        let entry = match (entry == key, renamed) {
            (false, _) => entry,
            (true, Some(new)) => new,
            (true, None) => continue,
        };
        if !kept.contains(&entry) {
            kept.push(entry);
        }
    }
    sqlx::query("UPDATE settings SET value = $1 WHERE key = $2")
        .bind(kept.join(","))
        .bind(DEFAULT_SERVERS)
        .execute(&mut *conn)
        .await
        .map(|_| ())
}

/// The entries of a stored list of servers.
fn servers_of(list: &str) -> impl Iterator<Item = &str> {
    list.split(',').map(str::trim).filter(|e| !e.is_empty())
}

/// The instance's lists, report forms and brand, which `Settings` (a `Copy` value sent to
/// every client) leaves out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Policy {
    pub server_creators: Vec<Creator>,
    pub report_forms: ReportForms,
    /// Keys of the servers every new account joins, in order.
    pub default_servers: Vec<String>,
    /// The default servers that people who aren't members can read right now.
    pub guest_servers: Vec<String>,
    /// The instance's brand: its name, the app's names and texts, and the uploaded images.
    pub brand: crate::api::brand::Stored,
}

/// What `Policy::read` finds: the creators, the stored forms, the default servers, the ones
/// of them anyone may read, and the brand.
type Stored = (
    String,
    Option<String>,
    Vec<String>,
    Vec<String>,
    crate::api::brand::Stored,
);

/// The lists of each database this process has open, with when they were read.
type PolicyCache = Mutex<HashMap<String, (Instant, Arc<Policy>)>>;

static POLICY_CACHE: LazyLock<PolicyCache> = LazyLock::new(Default::default);

impl Policy {
    /// Reads the lists. A read failure answers the last known ones, else empty ones.
    pub async fn load(db: &Db) -> Arc<Policy> {
        let rows = match Policy::read(db).await {
            Ok(rows) => rows,
            Err(e) => {
                tracing::warn!("settings could not be read, using the last known lists: {e}");
                return POLICY_CACHE
                    .lock()
                    .ok()
                    .and_then(|cache| cache.get(&pool_key(db)).map(|(_, policy)| policy.clone()))
                    .unwrap_or_default();
            }
        };
        let (creators, forms, default_servers, guest_servers, brand) = rows;
        let report_forms = match forms {
            Some(stored) => ReportForms::from_stored(&stored).unwrap_or_else(|| {
                tracing::warn!("the stored report forms can't be read, using the defaults");
                ReportForms::defaults()
            }),
            None => ReportForms::defaults(),
        };
        let policy = Arc::new(Policy {
            report_forms,
            server_creators: creators
                .split(',')
                .map(str::trim)
                .filter(|entry| !entry.is_empty())
                .map(Creator::parse)
                .collect(),
            default_servers,
            guest_servers,
            brand,
        });
        if let Ok(mut cache) = POLICY_CACHE.lock() {
            cache.insert(pool_key(db), (Instant::now(), policy.clone()));
        }
        policy
    }

    /// The stored list of server creators, the stored report forms, the default servers, and
    /// the default servers that people who aren't members can read.
    async fn read(db: &Db) -> sqlx::Result<Stored> {
        let mut stored = HashMap::new();
        let keys = [SERVER_CREATORS, DEFAULT_SERVERS, forms::KEY]
            .into_iter()
            .chain(crate::api::brand::KEYS);
        let sql = format!(
            "SELECT key, value FROM settings WHERE key IN ({})",
            crate::api::placeholders(1, 3 + crate::api::brand::KEYS.len())
        );
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
        for key in keys {
            query = query.bind(key);
        }
        for row in query.fetch_all(db).await? {
            stored.insert(row.try_get::<String, _>(0)?, row.try_get::<String, _>(1)?);
        }
        let creators = stored.remove(SERVER_CREATORS).unwrap_or_default();
        let forms = stored.remove(forms::KEY);
        let defaults = stored
            .remove(DEFAULT_SERVERS)
            .unwrap_or_else(|| crate::db::BUILTIN_SERVER.to_string());
        let default_servers: Vec<String> = servers_of(&defaults).map(str::to_string).collect();
        let guest_servers = crate::api::access::readable_by_name(db, &default_servers).await?;
        let assets = crate::api::brand::asset_versions(db).await?;
        let brand = crate::api::brand::Stored::of(&stored, assets);
        Ok((creators, forms, default_servers, guest_servers, brand))
    }

    pub async fn cached(db: &Db) -> Arc<Policy> {
        let hit = POLICY_CACHE.lock().ok().and_then(|cache| {
            cache
                .get(&pool_key(db))
                .filter(|(at, _)| at.elapsed() < SETTINGS_TTL)
                .map(|(_, policy)| policy.clone())
        });
        match hit {
            Some(policy) => policy,
            None => Policy::load(db).await,
        }
    }

    pub fn forget(db: &Db) {
        if let Ok(mut cache) = POLICY_CACHE.lock() {
            cache.remove(&pool_key(db));
        }
    }
}

/// The answer to a request that the control `control` refuses because it is off for the whole
/// site: `answer` with that reason. Every refusal by an instance control is built here or in
/// `left_out`.
pub(crate) fn refused(control: impl Into<Control>, answer: ApiError) -> ApiError {
    let control = control.into();
    tracing::debug!("refused by the {} setting", control.name());
    ApiError::off_site(answer.status(), answer.error(), control)
}

/// The answer to a request that the control `control` refuses because it leaves the caller
/// out while others may: `answer` with that reason.
pub(crate) fn left_out(control: impl Into<Control>, answer: ApiError) -> ApiError {
    let control = control.into();
    tracing::debug!("left out by the {} setting", control.name());
    ApiError::off_account(answer.status(), answer.error(), control)
}

/// Whether `entry`, which names a role of `server`, also reads as a role of another server.
/// Such an entry counts for nobody: which of the two the operator meant can't be told.
async fn two_roles(db: &Db, entry: &str, server: &str) -> sqlx::Result<bool> {
    for (other, role) in other_readings(entry, server) {
        if role_named(db, &other, &role).await? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// What the instance lets `user` do. Every check of an instance switch that depends on who
/// asks goes through here.
pub struct Effective<'a> {
    db: &'a Db,
    user: Option<&'a User>,
    settings: Settings,
}

pub async fn effective<'a>(db: &'a Db, user: Option<&'a User>) -> Effective<'a> {
    Effective {
        db,
        user,
        settings: Settings::cached(db).await,
    }
}

impl Effective<'_> {
    /// Who may create servers.
    pub fn server_creation(&self) -> ServerCreation {
        self.settings.server_creation
    }

    /// How the user may get into servers by themselves.
    pub fn server_joining(&self) -> ServerJoining {
        self.settings.server_joining
    }

    /// Whether servers may be readable by people who aren't members.
    pub fn public_reading(&self) -> bool {
        super::access::switches::On::<rchat_settings::features::PublicReading>::at_site(
            &self.settings,
        )
        .is_some()
    }

    /// Whether the user may search servers.
    pub fn server_search(&self) -> bool {
        super::access::switches::On::<rchat_settings::features::ServerSearch>::at_site(
            &self.settings,
        )
        .is_some()
    }

    /// Who the user may start a direct conversation with.
    pub fn dm_creation(&self) -> DmCreation {
        self.settings.dm_creation
    }

    /// Whether the user may join voice channels and start or accept DM calls that run through
    /// the instance.
    pub fn calls(&self) -> bool {
        super::access::switches::On::<rchat_settings::features::Calls>::at_site(&self.settings)
            .is_some()
    }

    /// Whether incoming webhooks may be created and may post.
    pub fn incoming_webhooks(&self) -> bool {
        super::access::switches::On::<rchat_settings::features::IncomingWebhooks>::at_site(
            &self.settings,
        )
        .is_some()
    }

    /// Whether the user may use peer-to-peer features, P2P calls included.
    pub fn p2p(&self) -> bool {
        super::access::switches::On::<rchat_settings::features::P2pFeature>::at_site(&self.settings)
            .is_some()
    }

    /// Whether the user may send new friend requests.
    pub fn friend_requests(&self) -> bool {
        super::access::switches::On::<rchat_settings::features::FriendRequests>::at_site(
            &self.settings,
        )
        .is_some()
    }

    /// Whether the user may create a server with `POST /api/v1/servers`. A site admin follows
    /// the same rule as everyone.
    pub async fn can_create_servers(&self) -> Result<bool, ApiError> {
        let Some(user) = self.user else {
            return Ok(false);
        };
        match self.settings.server_creation {
            ServerCreation::Everyone => Ok(true),
            ServerCreation::Nobody => Ok(false),
            ServerCreation::Some => {
                let policy = Policy::cached(self.db).await;
                let named = policy
                    .server_creators
                    .iter()
                    .any(|c| matches!(c, Creator::User(name) if *name == user.username));
                let by_role = policy
                    .server_creators
                    .iter()
                    .any(|c| matches!(c, Creator::Role(_)));
                if named || !by_role {
                    return Ok(named);
                }
                let held = held_roles(self.db, &user.username).await?;
                for creator in &policy.server_creators {
                    let Creator::Role(entry) = creator else {
                        continue;
                    };
                    for (server, role) in &held {
                        if creator.names_role(server, role)
                            && !two_roles(self.db, entry, server).await?
                        {
                            return Ok(true);
                        }
                    }
                }
                Ok(false)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use axum::Json;
    use axum::extract::State;
    use axum::http::StatusCode;
    use serde_json::json;

    use super::{Creator, Policy, ServerCreation, effective};
    use crate::api::admin::{SettingsPatch, patch_settings};
    use crate::api::auth::me_payload;
    use crate::api::servers::{CreateServerReq, create_server};
    use crate::api::test_util::{add_member, done, mem_user, temp_state};
    use crate::api::{ApiError, Authed, Settings};
    use crate::db::Db;
    use crate::state::AppState;

    async fn add_user(db: &Db, username: &str, site_admin: bool) {
        crate::db::NewUser::plain(username)
            .admin(site_admin)
            .add(db)
            .await;
    }

    async fn exec(db: &Db, sql: &str) {
        sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
            .execute(db)
            .await
            .expect(sql);
    }

    async fn set(state: &AppState, body: serde_json::Value) -> Result<(), ApiError> {
        let patch: SettingsPatch = serde_json::from_value(body).expect("patch");
        patch_settings(
            State(state.clone()),
            Authed(mem_user("root", true)),
            Json(patch),
        )
        .await
        .map(|_| ())
    }

    async fn create(state: &AppState, who: &str, name: &str) -> Result<(), ApiError> {
        let req: CreateServerReq = serde_json::from_value(json!({ "name": name })).expect("req");
        create_server(
            State(state.clone()),
            Authed(mem_user(who, who == "root")),
            Json(req),
        )
        .await
        .map(|_| ())
    }

    async fn may(state: &AppState, who: &str) -> bool {
        let user = mem_user(who, who == "root");
        let me = me_payload(&state.db, &user).await.expect("me");
        let asked = effective(&state.db, Some(&user))
            .await
            .can_create_servers()
            .await
            .expect("effective");
        assert_eq!(
            me.can_create_servers, asked,
            "{who}: me and the check agree"
        );
        asked
    }

    /// alice is nobody special, bob is listed, carol holds Staff in lobby, dave holds a Staff
    /// role in another server, `x:y` is an account whose name looks like a role entry, root is
    /// the site admin.
    async fn people(state: &AppState) {
        let db = &state.db;
        for name in ["alice", "bob", "carol", "dave", "x:y"] {
            add_user(db, name, false).await;
        }
        add_user(db, "root", true).await;
        for server in ["lobby", "other", "x"] {
            sqlx::query("INSERT INTO servers(name, display_name, creator, created_at) VALUES($1, $1, NULL, 0)")
                .bind(server)
                .execute(db)
                .await
                .expect("server");
        }
        add_member(db, "lobby", "carol", 0, 0, 0).await;
        add_member(db, "other", "dave", 0, 0, 0).await;
        exec(db, "INSERT INTO roles(server, name, color) VALUES('lobby', 'Staff', '#000000'), ('other', 'Staff', '#000000'), ('lobby', 'staff', '#000000')").await;
        exec(db, "INSERT INTO user_roles(server, username, role_id) SELECT 'lobby', 'carol', id FROM roles WHERE server = 'lobby' AND name = 'Staff'").await;
        exec(db, "INSERT INTO user_roles(server, username, role_id) SELECT 'other', 'dave', id FROM roles WHERE server = 'other'").await;
    }

    const EVERYONE: [&str; 6] = ["alice", "bob", "carol", "dave", "x:y", "root"];

    #[tokio::test]
    async fn each_creation_mode_for_a_plain_user_a_listed_user_and_a_role_holder() {
        let (state, path) = temp_state("server_creation").await;
        people(&state).await;
        assert_eq!(
            Settings::cached(&state.db).await.server_creation,
            ServerCreation::Everyone
        );
        for (n, who) in EVERYONE.into_iter().enumerate() {
            assert!(may(&state, who).await, "{who}: everyone");
            create(&state, who, &format!("open{n}")).await.expect(who);
        }

        set(&state, json!({"server_creation": "nobody"}))
            .await
            .expect("nobody");
        for (n, who) in EVERYONE.into_iter().enumerate() {
            assert!(!may(&state, who).await, "{who}: nobody");
            let refused = create(&state, who, &format!("closed{n}")).await;
            assert!(
                matches!(refused, Err(ApiError(StatusCode::NOT_FOUND, ref m, _)) if m == "Not found"),
                "{who}: the same 404 as an unknown path, the site admin included"
            );
        }

        set(
            &state,
            json!({"server_creation": "some", "server_creators": ["Bob", "lobby:Staff", "x:y"]}),
        )
        .await
        .expect("some");
        for (n, who) in EVERYONE.into_iter().enumerate() {
            let listed = matches!(who, "bob" | "carol");
            assert_eq!(may(&state, who).await, listed, "{who}: some");
            let made = create(&state, who, &format!("some{n}")).await;
            match listed {
                true => made.expect(who),
                false => assert!(
                    matches!(made, Err(ApiError(StatusCode::NOT_FOUND, ref m, _)) if m == "Not found"),
                    "{who}"
                ),
            }
        }
        assert_eq!(
            Policy::cached(&state.db).await.server_creators,
            [
                Creator::User("bob".to_string()),
                Creator::Role("lobby:Staff".to_string()),
                Creator::Role("x:y".to_string()),
            ]
        );
        assert!(
            !effective(&state.db, None)
                .await
                .can_create_servers()
                .await
                .expect("guest"),
            "guests never create servers"
        );

        set(
            &state,
            json!({"server_creation": "some", "server_creators": []}),
        )
        .await
        .expect("nobody listed");
        for who in EVERYONE {
            assert!(!may(&state, who).await, "{who}: an empty list");
        }
        done(state, path).await;
    }

    /// A server without a creator, a role in it, and an account that holds the role.
    async fn role_holder(db: &Db, server: &str, role: &str, who: &str) {
        sqlx::query("INSERT INTO servers(name, display_name, creator, created_at) VALUES($1, $1, NULL, 0) ON CONFLICT(name) DO NOTHING")
            .bind(server)
            .execute(db)
            .await
            .expect("server");
        sqlx::query("INSERT INTO roles(server, name, color) VALUES($1, $2, '#000000')")
            .bind(server)
            .bind(role)
            .execute(db)
            .await
            .expect("role");
        add_user(db, who, false).await;
        add_member(db, server, who, 0, 0, 0).await;
        sqlx::query("INSERT INTO user_roles(server, username, role_id) SELECT $1, $2, id FROM roles WHERE server = $1 AND name = $3")
            .bind(server)
            .bind(who)
            .bind(role)
            .execute(db)
            .await
            .expect("holds it");
    }

    #[tokio::test]
    async fn a_role_entry_matches_whatever_colons_the_names_have() {
        let (state, path) = temp_state("creator_roles").await;
        let db = &state.db;
        role_holder(db, "team:a", "Staff", "frank").await;
        role_holder(db, "team:a", "staff", "heidi").await;
        role_holder(db, "plain", "Staff", "grace").await;
        set(
            &state,
            json!({"server_creation": "some", "server_creators": ["Team:a:Staff"]}),
        )
        .await
        .expect("one entry");
        assert!(may(&state, "frank").await, "a server name with a colon");
        assert!(
            !may(&state, "heidi").await,
            "the role is matched as written"
        );
        assert!(!may(&state, "grace").await);

        role_holder(db, "crew", "b:Mods", "ivan").await;
        set(&state, json!({"server_creators": ["CREW:b:Mods"]}))
            .await
            .expect("another entry");
        assert!(may(&state, "ivan").await, "a role name with a colon");
        assert!(!may(&state, "frank").await);
        done(state, path).await;
    }

    #[tokio::test]
    async fn an_entry_that_names_two_roles_grants_nobody() {
        let (state, path) = temp_state("creator_two_readings").await;
        let db = &state.db;
        role_holder(db, "team:a", "Staff", "frank").await;
        set(
            &state,
            json!({"server_creation": "some", "server_creators": ["team:a:Staff"]}),
        )
        .await
        .expect("one entry");
        assert!(may(&state, "frank").await, "one reading names a role");

        role_holder(db, "team", "a:Staff", "erin").await;
        for who in ["frank", "erin"] {
            assert!(
                !may(&state, who).await,
                "{who}: the entry now also reads as another server's role, so it counts for neither"
            );
        }
        exec(db, "DELETE FROM roles WHERE server = 'team'").await;
        assert!(may(&state, "frank").await, "one reading again");
        done(state, path).await;
    }

    #[tokio::test]
    async fn the_joining_switches_are_public_and_change_live() {
        use crate::api::admin::get_settings;
        use crate::api::policy::ServerJoining;
        let (state, path) = temp_state("joining_settings").await;
        let wire = || async {
            serde_json::to_value(get_settings(State(state.clone())).await.0).expect("json")
        };
        let fresh = wire().await;
        assert_eq!(fresh["server_joining"], json!("everyone"));
        assert_eq!(fresh["server_search"], json!(true));
        let mut rx = state.hub.subscribe();
        set(
            &state,
            json!({"server_joining": "invites", "server_search": false}),
        )
        .await
        .expect("patch");
        let event = serde_json::to_value(rx.try_recv().expect("settings_changed")).expect("json");
        assert_eq!(event["settings"]["server_joining"], json!("invites"));
        assert_eq!(event["settings"]["server_search"], json!(false));
        let user = mem_user("alice", false);
        for who in [Some(&user), None] {
            let allowed = effective(&state.db, who).await;
            assert_eq!(allowed.server_joining(), ServerJoining::Invites);
            assert!(!allowed.server_search());
        }
        set(&state, json!({"server_joining": "nobody"}))
            .await
            .expect("nobody");
        assert_eq!(wire().await["server_joining"], json!("nobody"));
        assert!(
            serde_json::from_value::<SettingsPatch>(json!({"server_joining": "friends"})).is_err()
        );
        let denied = Settings::DENY;
        assert_eq!(denied.server_joining, ServerJoining::Nobody);
        assert!(!denied.server_search);
        let older: Settings = serde_json::from_value(json!({
            "profanity_filter": true,
            "asset_previews": true,
            "asset_uploads": true,
            "guests_enabled": true,
        }))
        .expect("a copy from before the switches");
        assert_eq!(older.server_joining, ServerJoining::Everyone);
        assert!(older.server_search);
        done(state, path).await;
    }

    async fn sign_up(state: &AppState, name: &str) {
        let req: crate::api::auth::RegisterReq = serde_json::from_value(
            json!({"username": name, "password": "pw", "avatar_kind": "identicon"}),
        )
        .expect("req");
        let _ = crate::api::auth::register(State(state.clone()), Json(req))
            .await
            .expect("sign-up");
    }

    async fn texts(db: &Db, sql: &str) -> Vec<String> {
        use sqlx::Row;
        sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
            .fetch_all(db)
            .await
            .expect(sql)
            .iter()
            .map(|r| r.try_get(0).expect("text"))
            .collect()
    }

    async fn stored_defaults(db: &Db) -> String {
        texts(
            db,
            "SELECT value FROM settings WHERE key = 'default_servers'",
        )
        .await
        .concat()
    }

    /// Two servers of bob's: `lobby` without a password and `vault` with one.
    async fn lobby_and_vault(state: &AppState) {
        add_user(&state.db, "root", true).await;
        add_user(&state.db, "bob", false).await;
        create(state, "bob", "Lobby").await.expect("lobby");
        let req: CreateServerReq =
            serde_json::from_value(json!({"name": "Vault", "password": "vault-pass-1"}))
                .expect("req");
        let _ = create_server(
            State(state.clone()),
            Authed(mem_user("bob", false)),
            Json(req),
        )
        .await
        .expect("vault");
    }

    #[tokio::test]
    async fn sign_up_skips_full_default_servers_and_stops_at_the_account_cap() {
        let (state, path) = temp_state("default_join_caps").await;
        let db = &state.db;
        lobby_and_vault(&state).await;
        set(
            &state,
            json!({"default_servers": ["Vault", "Lobby", "rchat"]}),
        )
        .await
        .expect("patch");
        let member_of = |name: &'static str| async move {
            texts(
                db,
                &format!("SELECT server FROM members WHERE username = '{name}' ORDER BY server"),
            )
            .await
        };
        let full = state
            .clone()
            .with_limits(std::sync::Arc::new(crate::limits::Limits {
                server_members_max: 1,
                ..crate::limits::Limits::default()
            }));
        sign_up(&full, "Gus").await;
        assert_eq!(
            member_of("gus").await,
            ["rchat"],
            "vault and lobby are full with their creator"
        );
        let two = state
            .clone()
            .with_limits(std::sync::Arc::new(crate::limits::Limits {
                servers_per_account: 2,
                ..crate::limits::Limits::default()
            }));
        sign_up(&two, "Hal").await;
        assert_eq!(member_of("hal").await, ["lobby", "vault"]);
        done(state, path).await;
    }

    #[tokio::test]
    async fn new_accounts_join_the_default_servers_in_order() {
        use crate::ws::WsEvent;
        let (state, path) = temp_state("default_join").await;
        let db = &state.db;
        lobby_and_vault(&state).await;
        let joined = |state: &AppState, name: &'static str| {
            let state = state.clone();
            async move {
                let mut rx = state.hub.subscribe();
                sign_up(&state, name).await;
                let mut servers = Vec::new();
                while let Ok(event) = rx.try_recv() {
                    if let WsEvent::MemberJoined { server, member } = event {
                        assert_eq!(member.user.username, name.to_lowercase());
                        servers.push(server);
                    }
                }
                servers
            }
        };
        let member_of = |name: &'static str| async move {
            texts(
                db,
                &format!("SELECT server FROM members WHERE username = '{name}' ORDER BY server"),
            )
            .await
        };
        assert_eq!(joined(&state, "Ann").await, ["rchat"], "the default list");

        set(
            &state,
            json!({"default_servers": ["Vault", "nowhere", "Lobby", "rchat", "lobby"]}),
        )
        .await
        .expect("patch");
        assert_eq!(stored_defaults(db).await, "vault,nowhere,lobby,rchat");
        let before = texts(
            db,
            "SELECT CAST(member_count AS TEXT) FROM servers ORDER BY name",
        )
        .await;
        assert_eq!(
            joined(&state, "Dana").await,
            ["vault", "lobby", "rchat"],
            "in the list's order, a missing server skipped, a password server joined"
        );
        assert_eq!(member_of("dana").await, ["lobby", "rchat", "vault"]);
        let after = texts(
            db,
            "SELECT CAST(member_count AS TEXT) FROM servers ORDER BY name",
        )
        .await;
        let up: Vec<i64> = before
            .iter()
            .zip(&after)
            .map(|(b, a)| a.parse::<i64>().expect("n") - b.parse::<i64>().expect("n"))
            .collect();
        assert_eq!(up, [1, 1, 1]);
        assert_eq!(
            member_of("ann").await,
            ["rchat"],
            "changing the list never touches existing members"
        );

        exec(
            db,
            "INSERT INTO server_bans(server, username, banned_by, created_at) VALUES('lobby', 'erin', 'bob', 1)",
        )
        .await;
        exec(
            db,
            "UPDATE servers SET password_hash = '!purging' WHERE name = 'vault'",
        )
        .await;
        assert_eq!(
            joined(&state, "Erin").await,
            ["rchat"],
            "a server that bans the name and one being deleted are skipped"
        );
        assert_eq!(member_of("erin").await, ["rchat"]);

        set(&state, json!({"default_servers": []}))
            .await
            .expect("patch");
        assert_eq!(stored_defaults(db).await, "");
        assert_eq!(joined(&state, "Finn").await, [] as [&str; 0]);
        assert_eq!(member_of("finn").await, [] as [&str; 0]);
        assert_eq!(
            texts(db, "SELECT user_b FROM dms WHERE user_a = 'finn'").await,
            ["finn"],
            "the self DM is still made"
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn the_default_servers_are_validated_and_audited() {
        let (state, path) = temp_state("default_patch").await;
        let db = &state.db;
        add_user(db, "root", true).await;
        let eleven: Vec<String> = (0..11).map(|n| format!("s{n}")).collect();
        for bad in [
            json!({"default_servers": eleven}),
            json!({"default_servers": ["a,b"]}),
            json!({"default_servers": [" "]}),
            json!({"default_servers": ["a".repeat(101)]}),
        ] {
            let ApiError(status, error, reason) =
                set(&state, bad.clone()).await.expect_err("refused");
            assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
            assert_eq!(error, "default_servers: expected up to 10 server names");
            assert_eq!(
                reason.and_then(|r| r.field).as_deref(),
                Some("default_servers")
            );
        }
        assert_eq!(stored_defaults(db).await, "rchat");
        set(&state, json!({"default_servers": ["None", "Lobby"]}))
            .await
            .expect("a server may be called none");
        assert_eq!(stored_defaults(db).await, "none,lobby");
        set(&state, json!({"default_servers": []}))
            .await
            .expect("patch");
        let audit = texts(
            db,
            "SELECT detail FROM instance_audit WHERE action = 'settings.change' ORDER BY id",
        )
        .await;
        let audit: Vec<serde_json::Value> = audit
            .iter()
            .map(|d| serde_json::from_str(d).expect("json"))
            .collect();
        assert_eq!(
            audit,
            [
                json!({"key": "default_servers", "from": "rchat", "to": "none,lobby"}),
                json!({"key": "default_servers", "from": "none,lobby", "to": "none"}),
            ]
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn guests_start_in_the_default_servers_anyone_reads() {
        use crate::api::admin::get_settings;
        let (state, path) = temp_state("guest_servers").await;
        let db = &state.db;
        lobby_and_vault(&state).await;
        let wire = || async {
            Policy::forget(&state.db);
            serde_json::to_value(get_settings(State(state.clone())).await.0).expect("json")
        };
        assert_eq!(wire().await["guest_servers"], json!(["rchat"]));
        assert_eq!(wire().await["builtin_server"], json!("kept"));
        let mut rx = state.hub.subscribe();
        set(
            &state,
            json!({"default_servers": ["rchat", "vault", "lobby", "gone"]}),
        )
        .await
        .expect("patch");
        let event = serde_json::to_value(rx.try_recv().expect("settings_changed")).expect("json");
        assert_eq!(event["type"], json!("settings_changed"));
        assert_eq!(
            event["settings"]["guest_servers"],
            json!(["rchat", "lobby"])
        );
        assert_eq!(event["settings"]["public_reading"], json!(true));
        let sent = wire().await;
        assert_eq!(
            sent["guest_servers"],
            json!(["rchat", "lobby"]),
            "never a server with a password, a missing one, or the full list"
        );
        assert!(sent.get("default_servers").is_none());
        assert!(!sent.to_string().contains("vault"));

        set(&state, json!({"server_joining": "invites"}))
            .await
            .expect("patch");
        assert_eq!(
            wire().await["guest_servers"],
            json!([]),
            "nothing a guest couldn't open"
        );
        exec(
            db,
            "UPDATE servers SET public_read = 1 WHERE name = 'vault'",
        )
        .await;
        assert_eq!(
            wire().await["guest_servers"],
            json!(["vault"]),
            "its owner made it readable"
        );
        set(&state, json!({"public_reading": false}))
            .await
            .expect("patch");
        assert_eq!(wire().await["guest_servers"], json!([]));
        set(
            &state,
            json!({"public_reading": true, "server_joining": "everyone"}),
        )
        .await
        .expect("patch");
        assert_eq!(
            wire().await["guest_servers"],
            json!(["rchat", "vault", "lobby"])
        );
        exec(
            db,
            "UPDATE servers SET public_read = 0 WHERE name = 'rchat'",
        )
        .await;
        assert_eq!(wire().await["guest_servers"], json!(["vault", "lobby"]));

        let older: crate::api::PublicSettings = serde_json::from_value(json!({
            "profanity_filter": true,
            "asset_previews": true,
            "asset_uploads": true,
            "guests_enabled": true,
        }))
        .expect("a copy from before the list");
        assert!(older.guest_servers.is_empty());
        assert_eq!(older.builtin_server, super::Builtin::Kept);
        done(state, path).await;
    }

    #[tokio::test]
    async fn the_guest_list_follows_owners_changing_who_reads() {
        use crate::api::PublicSettings;
        use crate::api::servers::{ServerPatch, update_server};
        use crate::ws::WsEvent;
        use axum::extract::Path;
        let (state, path) = temp_state("guest_list_live").await;
        let db = &state.db;
        lobby_and_vault(&state).await;
        create(&state, "bob", "Other").await.expect("other");
        set(&state, json!({"default_servers": ["lobby", "vault"]}))
            .await
            .expect("patch");
        assert_eq!(PublicSettings::cached(db).await.guest_servers, ["lobby"]);
        let mut rx = state.hub.subscribe();
        let mut change = async |server: &str, body: serde_json::Value| {
            let patch: ServerPatch = serde_json::from_value(body).expect("patch");
            let _ = update_server(
                State(state.clone()),
                Authed(mem_user("bob", false)),
                Path(server.to_string()),
                Json(patch),
            )
            .await
            .expect("change");
            let mut sent = Vec::new();
            while let Ok(event) = rx.try_recv() {
                if let WsEvent::SettingsChanged { settings } = event {
                    sent.push(settings.guest_servers.clone());
                }
            }
            (sent, PublicSettings::cached(db).await.guest_servers)
        };
        let none: Vec<Vec<String>> = Vec::new();
        assert_eq!(
            change("lobby", json!({"password": "lobby-pass-1"})).await,
            (vec![Vec::<String>::new()], Vec::<String>::new()),
            "a password hides it from guests at once"
        );
        assert_eq!(
            change("vault", json!({"public_read": true})).await,
            (vec![vec!["vault".to_string()]], vec!["vault".to_string()]),
            "its owner made it readable"
        );
        assert_eq!(
            change("vault", json!({"banner_color": "#112233"})).await,
            (none.clone(), vec!["vault".to_string()]),
            "nothing about reading changed"
        );
        assert_eq!(
            change("other", json!({"public_read": false})).await,
            (none.clone(), vec!["vault".to_string()]),
            "not a default server"
        );
        assert_eq!(
            change("vault", json!({"public_read": null})).await,
            (vec![Vec::<String>::new()], Vec::<String>::new())
        );
        assert_eq!(
            change("lobby", json!({"password": ""})).await,
            (vec![vec!["lobby".to_string()]], vec!["lobby".to_string()])
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn the_default_list_follows_renames_and_deletions() {
        use crate::api::servers::{ServerPatch, delete_server, update_server};
        use axum::extract::Path;
        let (state, path) = temp_state("default_moves").await;
        let db = &state.db;
        lobby_and_vault(&state).await;
        set(
            &state,
            json!({"default_servers": ["vault", "lobby", "rchat"]}),
        )
        .await
        .expect("patch");
        let patch: ServerPatch = serde_json::from_value(json!({"name": "Den"})).expect("patch");
        let _ = update_server(
            State(state.clone()),
            Authed(mem_user("bob", false)),
            Path("lobby".to_string()),
            Json(patch),
        )
        .await
        .expect("rename");
        assert_eq!(stored_defaults(db).await, "vault,den,rchat");
        assert_eq!(
            Policy::cached(db).await.default_servers,
            ["vault", "den", "rchat"]
        );
        let _ = delete_server(
            State(state.clone()),
            Authed(mem_user("bob", false)),
            Path("vault".to_string()),
        )
        .await
        .expect("delete");
        assert_eq!(stored_defaults(db).await, "den,rchat");
        assert_eq!(Policy::cached(db).await.default_servers, ["den", "rchat"]);
        add_user(db, "carol", false).await;
        create(&state, "carol", "Lobby")
            .await
            .expect("the old name is free");
        assert_eq!(
            stored_defaults(db).await,
            "den,rchat",
            "whoever takes the old name gets no new accounts"
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn the_builtin_server_is_renamed_in_place_and_removed_off_the_default_list() {
        use crate::api::servers::{ServerPatch, is_builtin, update_server};
        use crate::ws::WsEvent;
        use axum::extract::Path;
        let (state, path) = temp_state("builtin").await;
        let db = &state.db;
        add_user(db, "root", true).await;
        let root = || Authed(mem_user("root", true));
        let patch = |body: serde_json::Value| {
            let state = state.clone();
            async move {
                let patch: ServerPatch = serde_json::from_value(body).expect("patch");
                update_server(
                    State(state),
                    Authed(mem_user("root", true)),
                    Path("rchat".to_string()),
                    Json(patch),
                )
                .await
            }
        };
        let renamed = patch(json!({"name": "Town Square"}))
            .await
            .expect("rename")
            .0;
        assert_eq!(
            (
                renamed.server.name.as_str(),
                renamed.server.display_name.as_str()
            ),
            ("rchat", "Town Square"),
            "its key and URL stay"
        );
        assert_eq!(
            texts(db, "SELECT name || '/' || display_name FROM servers").await,
            ["rchat/Town Square"]
        );
        for body in [
            json!({"password": "a-long-password"}),
            json!({"protected": true}),
        ] {
            let ApiError(status, error, _) = patch(body).await.err().expect("refused");
            assert_eq!(
                (status, error.as_str()),
                (StatusCode::FORBIDDEN, "The rchat server is protected")
            );
        }
        let delete = || {
            crate::api::admin::delete_server(
                State(state.clone()),
                root(),
                Path("RChat".to_string()),
            )
        };
        let ApiError(status, error, _) = delete().await.err().expect("a default server");
        assert_eq!(
            (status, error.as_str()),
            (
                StatusCode::BAD_REQUEST,
                "The rchat server is a default server. Take it off the default servers first"
            )
        );
        assert!(is_builtin(db, "rchat").await);
        set(&state, json!({"default_servers": []}))
            .await
            .expect("patch");
        let mut rx = state.hub.subscribe();
        let _ = delete().await.expect("deleted");
        let mut events = Vec::new();
        while let Ok(event) = rx.try_recv() {
            match event {
                WsEvent::ServerDeleted { name } => events.push(format!("deleted {name}")),
                WsEvent::SettingsChanged { settings } => events.push(format!(
                    "settings {:?} {:?}",
                    settings.builtin_server, settings.guest_servers
                )),
                _ => {}
            }
        }
        assert_eq!(events, ["deleted rchat", "settings Removed []"]);
        assert_eq!(
            texts(
                db,
                "SELECT value FROM settings WHERE key = 'builtin_server'"
            )
            .await,
            ["removed"]
        );
        assert!(!is_builtin(db, "rchat").await);
        assert!(!is_builtin(db, "lobby").await);
        done(state, path).await;
    }

    #[tokio::test]
    async fn all_of_p2p_turns_off_in_one_change() {
        let (state, path) = temp_state("p2p_all_off").await;
        let db = &state.db;
        add_user(db, "root", true).await;
        let mut rx = state.hub.subscribe();
        set(
            &state,
            json!({"p2p": false, "p2p_attachments": false, "p2p_backup": false}),
        )
        .await
        .expect("patch");
        let event = serde_json::to_value(rx.try_recv().expect("settings_changed")).expect("json");
        for key in ["p2p", "p2p_attachments", "p2p_backup"] {
            assert_eq!(event["settings"][key], json!(false), "{key}");
        }
        assert!(rx.try_recv().is_err(), "one event for the one change");
        assert_eq!(
            texts(
                db,
                "SELECT target FROM instance_audit WHERE action = 'settings.change' ORDER BY target",
            )
            .await,
            ["p2p", "p2p_attachments", "p2p_backup"]
        );
        assert!(!effective(db, None).await.p2p());
        done(state, path).await;
    }

    #[tokio::test]
    async fn public_reading_is_public_and_changes_live() {
        use crate::api::admin::get_settings;
        let (state, path) = temp_state("reading_setting").await;
        let wire = || async {
            serde_json::to_value(get_settings(State(state.clone())).await.0).expect("json")
        };
        assert_eq!(wire().await["public_reading"], json!(true));
        let mut rx = state.hub.subscribe();
        set(&state, json!({"public_reading": false}))
            .await
            .expect("patch");
        let event = serde_json::to_value(rx.try_recv().expect("settings_changed")).expect("json");
        assert_eq!(event["settings"]["public_reading"], json!(false));
        assert_eq!(wire().await["public_reading"], json!(false));
        assert!(
            !effective(&state.db, None).await.public_reading(),
            "the gate reads it through the same place"
        );
        const { assert!(!Settings::DENY.public_reading) };
        let older: Settings = serde_json::from_value(json!({
            "profanity_filter": true,
            "asset_previews": true,
            "asset_uploads": true,
            "guests_enabled": true,
        }))
        .expect("a copy from before the switch");
        assert!(older.public_reading);
        done(state, path).await;
    }

    #[tokio::test]
    async fn the_dm_and_friend_switches_are_public_and_change_live() {
        use crate::api::admin::get_settings;
        use crate::api::policy::DmCreation;
        let (state, path) = temp_state("dm_settings").await;
        let wire = || async {
            serde_json::to_value(get_settings(State(state.clone())).await.0).expect("json")
        };
        let fresh = wire().await;
        assert_eq!(fresh["dm_creation"], json!("everyone"));
        assert_eq!(fresh["friend_requests"], json!(true));
        let mut rx = state.hub.subscribe();
        set(
            &state,
            json!({"dm_creation": "friends", "friend_requests": false}),
        )
        .await
        .expect("patch");
        let event = serde_json::to_value(rx.try_recv().expect("settings_changed")).expect("json");
        assert_eq!(event["settings"]["dm_creation"], json!("friends"));
        assert_eq!(event["settings"]["friend_requests"], json!(false));
        let user = mem_user("alice", false);
        let allowed = effective(&state.db, Some(&user)).await;
        assert_eq!(allowed.dm_creation(), DmCreation::Friends);
        assert!(!allowed.friend_requests());
        set(&state, json!({"dm_creation": "nobody"}))
            .await
            .expect("nobody");
        assert_eq!(wire().await["dm_creation"], json!("nobody"));
        assert!(serde_json::from_value::<SettingsPatch>(json!({"dm_creation": "some"})).is_err());
        let denied = Settings::DENY;
        assert_eq!(denied.dm_creation, DmCreation::Nobody);
        assert!(!denied.friend_requests);
        let older: Settings = serde_json::from_value(json!({
            "profanity_filter": true,
            "asset_previews": true,
            "asset_uploads": true,
            "guests_enabled": true,
        }))
        .expect("a copy from before the switches");
        assert_eq!(older.dm_creation, DmCreation::Everyone);
        assert!(older.friend_requests);
        done(state, path).await;
    }

    #[tokio::test]
    async fn profile_visibility_is_public_and_changes_live() {
        use crate::api::access::subjects::Level;
        use crate::api::admin::get_settings;
        use crate::api::test_util::temp_state_env;
        let (state, path) = temp_state("visibility_setting").await;
        let wire = || async {
            serde_json::to_value(get_settings(State(state.clone())).await.0).expect("json")
        };
        assert_eq!(wire().await["profile_visibility"], json!("shared"));
        assert_eq!(
            Settings::cached(&state.db).await.profile_visibility,
            Level::Shared
        );
        let mut rx = state.hub.subscribe();
        set(&state, json!({"profile_visibility": "public_servers"}))
            .await
            .expect("patch");
        let event = serde_json::to_value(rx.try_recv().expect("settings_changed")).expect("json");
        assert_eq!(
            event["settings"]["profile_visibility"],
            json!("public_servers")
        );
        assert_eq!(
            Settings::cached(&state.db).await.profile_visibility,
            Level::PublicServers
        );
        set(&state, json!({"profile_visibility": "everyone"}))
            .await
            .expect("everyone");
        assert_eq!(wire().await["profile_visibility"], json!("everyone"));
        assert!(rx.try_recv().is_ok(), "the second change is told too");
        let ApiError(code, text, _) = set(&state, json!({"profile_visibility": "friends"}))
            .await
            .expect_err("only an account chooses friends");
        assert_eq!(
            (code, text.as_str()),
            (
                StatusCode::BAD_REQUEST,
                "profile_visibility: expected everyone, public_servers or shared"
            )
        );
        assert!(rx.try_recv().is_err(), "a refused change tells nobody");
        assert_eq!(wire().await["profile_visibility"], json!("everyone"));
        assert!(
            serde_json::from_value::<SettingsPatch>(json!({"profile_visibility": "public"}))
                .is_err()
        );
        assert_eq!(Settings::DENY.profile_visibility, Level::Shared);
        let older: Settings = serde_json::from_value(json!({
            "profanity_filter": true,
            "asset_previews": true,
            "asset_uploads": true,
            "guests_enabled": true,
        }))
        .expect("a copy from before the setting");
        assert_eq!(older.profile_visibility, Level::Everyone);
        assert!(Level::Friends < Level::Shared);
        assert!(Level::Shared < Level::PublicServers);
        assert!(Level::PublicServers < Level::Everyone);
        done(state, path).await;

        let (state, path) =
            temp_state_env("visibility_env", &[("PROFILE_VISIBILITY", " Everyone ")]).await;
        assert_eq!(
            Settings::cached(&state.db).await.profile_visibility,
            Level::Everyone
        );
        done(state, path).await;
        let stopped = crate::config::AppConfig::from_map(&[("PROFILE_VISIBILITY", "friends")])
            .expect_err("a bad value stops the start")
            .to_string();
        assert_eq!(
            stopped,
            "PROFILE_VISIBILITY: expected everyone, public_servers or shared, got friends"
        );
    }

    #[tokio::test]
    async fn profile_choices_are_public_and_change_live() {
        use crate::api::access::subjects::ProfileChoices;
        use crate::api::admin::get_settings;
        use crate::api::test_util::temp_state_env;
        let (state, path) = temp_state("profile_choices_setting").await;
        let wire = || async {
            serde_json::to_value(get_settings(State(state.clone())).await.0).expect("json")
        };
        assert_eq!(wire().await["profile_choices"], json!("any"));
        assert_eq!(
            Settings::cached(&state.db).await.profile_choices,
            ProfileChoices::Any
        );
        let mut rx = state.hub.subscribe();
        for (word, choices) in [
            ("narrower", ProfileChoices::Narrower),
            ("site", ProfileChoices::Site),
            ("any", ProfileChoices::Any),
        ] {
            set(&state, json!({"profile_choices": word}))
                .await
                .expect("patch");
            let event =
                serde_json::to_value(rx.try_recv().expect("settings_changed")).expect("json");
            assert_eq!(event["settings"]["profile_choices"], json!(word));
            assert_eq!(wire().await["profile_choices"], json!(word));
            assert_eq!(Settings::cached(&state.db).await.profile_choices, choices);
        }
        assert!(
            serde_json::from_value::<SettingsPatch>(json!({"profile_choices": "wider"})).is_err()
        );
        assert_eq!(Settings::DENY.profile_choices, ProfileChoices::Narrower);
        let older: Settings = serde_json::from_value(json!({
            "profanity_filter": true,
            "asset_previews": true,
            "asset_uploads": true,
            "guests_enabled": true,
            "profile_visibility": "shared",
        }))
        .expect("a copy from before the setting");
        assert_eq!(older.profile_choices, ProfileChoices::Narrower);
        done(state, path).await;

        let (state, path) =
            temp_state_env("profile_choices_env", &[("PROFILE_CHOICES", " Site ")]).await;
        assert_eq!(
            Settings::cached(&state.db).await.profile_choices,
            ProfileChoices::Site
        );
        done(state, path).await;
        let stopped = crate::config::AppConfig::from_map(&[("PROFILE_CHOICES", "wider")])
            .expect_err("a bad value stops the start")
            .to_string();
        assert_eq!(
            stopped,
            "PROFILE_CHOICES: expected any, narrower or site, got wider"
        );
    }

    #[tokio::test]
    async fn switching_creation_off_keeps_existing_servers_working() {
        use crate::api::access::{Proof, resolve_server};
        let (state, path) = temp_state("server_creation_off").await;
        people(&state).await;
        create(&state, "alice", "Club").await.expect("create");
        set(&state, json!({"server_creation": "nobody"}))
            .await
            .expect("off");
        let alice = mem_user("alice", false);
        let access = resolve_server(&state.db, "club", Some(&alice), &Proof::none())
            .await
            .expect("the server is still there");
        assert!(access.is_member());
        assert_eq!(access.lite().creator.as_deref(), Some("alice"));
        let perms = access.perms(&state.db).await.expect("perms");
        assert_eq!(
            perms,
            crate::api::access::perms::ALL_PERMS,
            "its owner keeps every permission"
        );
        let renamed: crate::api::servers::ServerPatch =
            serde_json::from_value(json!({"name": "Club Two"})).expect("req");
        let _ = crate::api::servers::update_server(
            State(state.clone()),
            Authed(alice),
            axum::extract::Path("club".to_string()),
            Json(renamed),
        )
        .await
        .expect("managing it still works");
        done(state, path).await;
    }

    /// What an old client reads of `refused`, and its reason as a new one reads it.
    async fn answered<T>(refused: Result<T, ApiError>) -> (StatusCode, String, serde_json::Value) {
        use axum::response::IntoResponse;
        let Err(e) = refused else {
            panic!("refused");
        };
        let res = e.into_response();
        let status = res.status();
        let body = axum::body::to_bytes(res.into_body(), 4096)
            .await
            .expect("body");
        let text = String::from_utf8(body.to_vec()).expect("utf8");
        let json: serde_json::Value = serde_json::from_str(&text).expect("json");
        let error = json["error"].as_str().expect("error").to_string();
        let old = serde_json::to_string(&json!({ "error": error })).expect("old body");
        match json.get("reason") {
            Some(_) => assert!(
                text.starts_with(&format!("{},\"reason\":{{", &old[..old.len() - 1])),
                "the body before the change, with one field after it: {text}"
            ),
            None => assert_eq!(text, old),
        }
        (status, error, json["reason"].clone())
    }

    #[tokio::test]
    async fn each_landed_switch_refuses_with_its_reason() {
        use axum::extract::{Path, Query};

        use crate::api::MaybeAuthed;
        use crate::api::dms::open_dm;
        use crate::api::friends::send_request;
        use crate::api::servers::{guest_access, join_server, search_servers};
        let (state, path) = temp_state("switch_reasons").await;
        people(&state).await;
        let off = |control: &str| json!({"kind": "off_site", "control": control});
        let not_found = |text: &str, reason: serde_json::Value| {
            (StatusCode::NOT_FOUND, text.to_string(), reason)
        };

        set(&state, json!({"server_creation": "nobody"}))
            .await
            .expect("nobody");
        for who in ["alice", "root"] {
            assert_eq!(
                answered(create(&state, who, "made").await).await,
                not_found("Not found", off("server_creation")),
                "{who}"
            );
        }
        set(
            &state,
            json!({"server_creation": "some", "server_creators": ["bob"]}),
        )
        .await
        .expect("some");
        assert_eq!(
            answered(create(&state, "alice", "made").await).await,
            not_found(
                "Not found",
                json!({"kind": "off_account", "control": "server_creation"})
            ),
            "left out of the list: off for this account, not for the site"
        );

        set(&state, json!({"server_joining": "nobody"}))
            .await
            .expect("nobody");
        for name in ["lobby", "no-such-server"] {
            let joined = join_server(
                State(state.clone()),
                Authed(mem_user("alice", false)),
                Path(name.to_string()),
                None,
            )
            .await;
            assert_eq!(
                answered(joined).await,
                not_found("Server not found or wrong password", off("server_joining")),
                "{name}"
            );
            let guest = guest_access(
                State(state.clone()),
                MaybeAuthed(None),
                Path(name.to_string()),
                Json(serde_json::from_value(json!({})).expect("req")),
            )
            .await;
            assert_eq!(
                answered(guest).await,
                not_found("Server not found or wrong password", off("server_joining")),
                "{name}"
            );
        }

        set(&state, json!({"server_search": false}))
            .await
            .expect("search off");
        for who in [Some(mem_user("alice", false)), None] {
            let found = search_servers(
                State(state.clone()),
                MaybeAuthed(who),
                Query(serde_json::from_value(json!({"q": "lobby"})).expect("query")),
            )
            .await;
            assert_eq!(
                answered(found).await,
                not_found("Not found", off("server_search"))
            );
        }

        for mode in ["friends", "nobody"] {
            set(&state, json!({ "dm_creation": mode }))
                .await
                .expect(mode);
            for name in ["bob", "no-such-user"] {
                let opened = open_dm(
                    State(state.clone()),
                    Authed(mem_user("alice", false)),
                    Json(serde_json::from_value(json!({ "username": name })).expect("req")),
                )
                .await;
                assert_eq!(
                    answered(opened).await,
                    not_found(crate::api::dms::NO_CONVERSATION, off("dm_creation")),
                    "{mode}: {name}, the same for an account and for a name nobody has"
                );
            }
        }
        set(&state, json!({"dm_creation": "everyone"}))
            .await
            .expect("everyone");
        let unknown = open_dm(
            State(state.clone()),
            Authed(mem_user("alice", false)),
            Json(serde_json::from_value(json!({"username": "no-such-user"})).expect("req")),
        )
        .await;
        assert_eq!(
            answered(unknown).await,
            not_found(crate::api::dms::NO_CONVERSATION, serde_json::Value::Null),
            "no switch refused it, so it has no reason"
        );

        set(&state, json!({"friend_requests": false}))
            .await
            .expect("requests off");
        for name in ["bob", "no-such-user"] {
            let asked = send_request(
                State(state.clone()),
                Authed(mem_user("alice", false)),
                Json(serde_json::from_value(json!({ "username": name })).expect("req")),
            )
            .await;
            assert_eq!(
                answered(asked).await,
                not_found(
                    "Could not send a friend request to that user.",
                    off("friend_requests")
                ),
                "{name}"
            );
        }
        done(state, path).await;
    }

    #[tokio::test]
    async fn the_list_is_admin_only_and_checked() {
        use crate::api::admin::{get_config, get_settings};
        let (state, path) = temp_state("server_creators").await;
        let mut rx = state.hub.subscribe();
        set(
            &state,
            json!({"server_creation": "some", "server_creators": [" bob ", "lobby:Staff", "bob"]}),
        )
        .await
        .expect("set");
        let public =
            serde_json::to_value(get_settings(State(state.clone())).await.0).expect("json");
        assert_eq!(public["server_creation"], json!("some"));
        assert!(public.get("server_creators").is_none());
        let event = serde_json::to_string(&rx.try_recv().expect("settings_changed")).expect("json");
        assert!(event.contains("\"server_creation\":\"some\""));
        assert!(!event.contains("bob") && !event.contains("server_creators"));
        let view = get_config(State(state.clone()), Authed(mem_user("root", true)))
            .await
            .expect("config")
            .0;
        let view = serde_json::to_value(view).expect("json");
        let row = view["controls"]
            .as_array()
            .expect("controls")
            .iter()
            .find(|c| c["key"] == "server_creators")
            .expect("listed")
            .clone();
        assert_eq!(
            row,
            json!({"key": "server_creators", "env": "SERVER_CREATORS", "value": "bob,lobby:Staff", "config": null, "same": false, "pinned": false})
        );
        let many: Vec<String> = (0..501).map(|n| format!("user{n}")).collect();
        for (bad, why) in [
            (json!(["a,b"]), "a comma inside an entry"),
            (json!([""]), "an empty entry"),
            (json!([":Staff"]), "a role without a server"),
            (json!(["lobby:"]), "a server without a role"),
            (json!(["a\u{0}b"]), "a NUL"),
            (json!(many), "more than 500 entries"),
            (json!(["x".repeat(202)]), "an entry longer than two names"),
        ] {
            let refused = set(&state, json!({"server_creators": bad})).await;
            assert!(
                matches!(refused, Err(ApiError(StatusCode::BAD_REQUEST, ref m, _)) if m == "server_creators: expected up to 500 usernames or server:role entries"),
                "{why}"
            );
        }
        assert_eq!(Policy::cached(&state.db).await.server_creators.len(), 2);
        let audit: Vec<String> = sqlx::query(
            "SELECT detail FROM instance_audit WHERE action = 'settings.change' ORDER BY id",
        )
        .fetch_all(&state.db)
        .await
        .expect("audit")
        .iter()
        .map(|r| sqlx::Row::try_get(r, 0).expect("detail"))
        .collect();
        assert_eq!(
            audit,
            [
                json!({"key": "server_creation", "from": "everyone", "to": "some"}).to_string(),
                json!({"key": "server_creators", "from": "", "to": "bob,lobby:Staff"}).to_string(),
            ]
        );
        done(state, path).await;
    }
}
