use super::*;
use crate::api::{instance_audit, site_admins};

/// One profile control in the editor. Locked rows follow the instance for Default.
#[derive(Serialize, ToSchema)]
pub struct AccessOption {
    /// Key to use in a profile's or account's `values` map.
    key: String,
    /// Human-readable name for the control.
    label: String,
    /// Expected value type, one of `boolean`, `choice` or `number`.
    kind: String,
    /// How the value is resolved. One of `account`, `profile_only`, `cap`,
    /// `floor` or `limit`. Caps and limits can narrow access and floors can require protections.
    class: String,
    /// Accepted strings for a choice, in order from most open to most restrictive.
    #[serde(skip_serializing_if = "Option::is_none")]
    choices: Option<Vec<String>>,
    /// Smallest accepted number, inclusive. Present for numeric controls.
    #[serde(skip_serializing_if = "Option::is_none")]
    min: Option<u32>,
    /// Largest accepted number, inclusive. The instance may impose a tighter limit.
    #[serde(skip_serializing_if = "Option::is_none")]
    max: Option<u32>,
    /// Whether zero means unlimited for this control. An instance cap still applies.
    zero_unlimited: bool,
    /// Value before applying any access profile or account exception.
    site_value: Value,
    /// Effective value for a regular account on Default without exceptions.
    default_value: Value,
    /// True when Default follows the instance control and cannot override it here.
    locked: bool,
}

/// List profile controls and current instance limits.
///
/// Use each option's key, value type and allowed range or choices to build a
/// profile edit. Compare `site_value` with `default_value` to see what Default changes.
#[utoipa::path(get,path="/api/v1/admin/profiles/catalog",tag="Admin",responses((status=200,description="Options",body=[AccessOption]),(status=404,description="Not found",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn admin_profile_catalog(
    State(state): State<AppState>,
    Authed(user): Authed,
) -> Result<Json<Vec<AccessOption>>, ApiError> {
    SiteAdmin::of(user)?;
    let base = site(&Settings::cached(&state.db).await, Some(&state.limits));
    let who = account(0, false);
    let mut site_values = base.resolve(&who, Profile::Default, None).values();
    let effective = layers(&mut *state.db.acquire().await?, "", None)
        .await?
        .resolve(base, &who);
    let mut options = vec![];
    for (key, default_value) in effective.values() {
        let Some(class) = catalog::validate(&key, &default_value) else {
            continue;
        };
        let range = Limit::ALL.iter().map(|id| id.spec()).find(|r| r.key == key);
        let choices = catalog::WORDS
            .iter()
            .find(|w| w.key == key)
            .map(|w| w.choices.iter().map(|s| (*s).to_owned()).collect());
        let label = match key.as_str() {
            "guest_posts" => rchat_settings::features::GUEST_POSTS.label.to_owned(),
            "post_rss" => rchat_settings::features::POST_RSS.label.to_owned(),
            "activitypub" => rchat_settings::features::ACTIVITYPUB.label.to_owned(),
            _ => {
                let mut label = key.replace('_', " ");
                label[..1].make_ascii_uppercase();
                label
            }
        };
        options.push(AccessOption {
            label,
            class: match class {
                Class::Cap => "cap",
                Class::Account => "account",
                Class::ProfileOnly => "profile_only",
                Class::Floor => "floor",
                Class::Limit => "limit",
            }
            .to_owned(),
            kind: if range.is_some() {
                "number"
            } else if choices.is_some() {
                "choice"
            } else {
                "boolean"
            }
            .into(),
            site_value: site_values.remove(&key).unwrap_or(Value::Null),
            key,
            choices,
            min: range.map(|r| r.minimum),
            max: range.map(|r| r.maximum),
            zero_unlimited: range.is_some_and(|r| r.zero_unlimited),
            default_value,
            locked: matches!(class, Class::Account | Class::Limit),
        });
    }
    Ok(Json(options))
}

/// An access profile as a site administrator sees it, including its stored
/// overrides and the number of accounts currently assigned to it.
#[derive(Serialize, ToSchema)]
pub struct AccessProfile {
    /// Profile ID used in assignments and profile management paths.
    id: i64,
    /// Name shown to site administrators.
    name: String,
    /// Optional label visible to accounts on this profile.
    label: Option<String>,
    /// Optional instructions shown to accounts alongside their limits.
    message: Option<String>,
    /// True for the built-in profile used when no other profile is assigned.
    is_default: bool,
    /// True when the profile still applies to members but cannot take new assignments.
    archived: bool,
    /// Current revision. Send this value with the next PATCH.
    rev: i64,
    /// Stored option overrides by catalog key. An empty `servers_listed` or
    /// `servers_auto_join` array here distinguishes an explicitly empty list
    /// from an empty `listed` or `auto_join` field that inherits Default.
    #[schema(value_type = BTreeMap<String, Value>)]
    values: Rows,
    /// Server keys configured on this profile for the `listed` server scope.
    listed: Vec<String>,
    /// Server keys configured on this profile for automatic membership.
    auto_join: Vec<String>,
    /// Assigned account count. Default includes accounts with no explicit profile.
    members: i64,
    /// `site` for an editable profile or `file` for one managed by configuration.
    source: String,
}

/// Create a profile or change selected fields on an existing one. A PATCH
/// preserves omitted fields and requires the current revision.
#[derive(Deserialize, ToSchema, Default)]
#[serde(deny_unknown_fields)]
pub struct AccessProfileEdit {
    /// Unique administrator-facing name, 1 to 40 characters after trimming.
    /// Required on creation. Default cannot be renamed.
    name: Option<String>,
    /// Public label of up to 40 characters. Send null to clear it.
    #[serde(default, deserialize_with = "present")]
    label: Option<Option<String>>,
    /// Public instructions of up to 200 characters. Send null to clear them.
    #[serde(default, deserialize_with = "present")]
    message: Option<Option<String>>,
    /// Revision from the profile being edited. Omit when creating a profile.
    rev: Option<i64>,
    /// Changes by catalog key. Send null for an individual key to restore inheritance.
    #[serde(default)]
    #[schema(value_type = BTreeMap<String, Value>)]
    values: Rows,
    /// Replacement allowlist of server keys. Send [] for none or null to inherit Default.
    #[serde(default, deserialize_with = "present")]
    listed: Option<Option<Vec<String>>>,
    /// Replacement automatic joins. In listed scope each server must also be allowed.
    /// Send [] for none or null to inherit Default. Configure Default in instance settings.
    #[serde(default, deserialize_with = "present")]
    auto_join: Option<Option<Vec<String>>>,
    /// Choose `now` to update existing memberships or `new_only` to skip that job.
    /// By default, changes to server lists or scope queue a membership update.
    apply: Option<String>,
    /// Allow the update to remove memberships outside a restricted allowlist.
    /// Defaults to false. Members retain servers they own.
    remove_from_servers: Option<bool>,
}

fn present<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(d).map(Some)
}

#[derive(Deserialize, IntoParams, Default)]
pub struct ProfileFilter {
    /// Set to 1 to include archived profiles. Omit to list only active profiles.
    archived: Option<u8>,
}

async fn profiles(
    conn: &mut AnyConnection,
    filter: Option<i64>,
    archived: bool,
) -> Result<Vec<AccessProfile>, ApiError> {
    let mut profiles = BTreeMap::new();
    let rows=sqlx::query("SELECT p.id,p.name,p.label,p.message,p.is_default,p.archived_at,p.rev,p.source, (SELECT COUNT(*) FROM users u WHERE u.profile_id=p.id OR (p.is_default=1 AND u.profile_id IS NULL)) FROM profiles p WHERE (CAST($1 AS BIGINT) IS NULL OR p.id=$1) AND ($2=1 OR p.archived_at IS NULL)")
        .bind(filter).bind(i64::from(archived)).fetch_all(&mut *conn).await?;
    for row in rows {
        let id = row.try_get(0)?;
        profiles.insert(
            id,
            AccessProfile {
                id,
                name: row.try_get(1)?,
                label: row.try_get(2)?,
                message: row.try_get(3)?,
                is_default: row.try_get::<i64, _>(4)? != 0,
                archived: row.try_get::<Option<i64>, _>(5)?.is_some(),
                rev: row.try_get(6)?,
                source: row.try_get(7)?,
                members: row.try_get(8)?,
                values: Rows::new(),
                listed: vec![],
                auto_join: vec![],
            },
        );
    }
    for r in sqlx::query("SELECT profile_id,key,value FROM profile_values WHERE CAST($1 AS BIGINT) IS NULL OR profile_id=$1").bind(filter).fetch_all(&mut *conn).await? {
        if let Some(profile)=profiles.get_mut(&r.try_get::<i64,_>(0)?) {
            let raw:String=r.try_get(2)?;
            profile.values.insert(r.try_get(1)?,serde_json::from_str(&raw).unwrap_or(Value::Null));
        }
    }
    for r in sqlx::query("SELECT profile_id,server,listed,auto_join FROM profile_servers WHERE (CAST($1 AS BIGINT) IS NULL OR profile_id=$1) ORDER BY server").bind(filter).fetch_all(&mut *conn).await?{
        if let Some(p)=profiles.get_mut(&r.try_get::<i64,_>(0)?) {
            if r.try_get::<i64,_>(2)?==1 {p.listed.push(r.try_get(1)?);}
            if r.try_get::<i64,_>(3)?==1 {p.auto_join.push(r.try_get(1)?);}
        }
    }
    let mut out: Vec<_> = profiles.into_values().collect();
    out.sort_by_key(|p| (!p.is_default, p.archived, p.name.to_lowercase()));
    Ok(out)
}

async fn profile(conn: &mut AnyConnection, id: i64) -> Result<AccessProfile, ApiError> {
    profiles(conn, Some(id), true)
        .await?
        .pop()
        .ok_or_else(not_found)
}

/// List access profiles, optionally including archived ones.
///
/// Default appears first, followed by active profiles and then any requested
/// archived profiles. Each group is ordered by name, ignoring case.
#[utoipa::path(get,path="/api/v1/admin/profiles",tag="Admin",params(ProfileFilter),responses((status=200,description="Profiles",body=[AccessProfile]),(status=404,description="Not found",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn admin_profiles(
    State(state): State<AppState>,
    Authed(user): Authed,
    Query(q): Query<ProfileFilter>,
) -> Result<Json<Vec<AccessProfile>>, ApiError> {
    SiteAdmin::of(user)?;
    let mut conn = state.db.acquire().await?;
    Ok(Json(
        profiles(&mut conn, None, q.archived == Some(1)).await?,
    ))
}

/// Read a profile and its current revision.
///
/// Returns the profile's own overrides and server lists even when archived.
/// Use `rev` to protect an edit against concurrent changes.
#[utoipa::path(get,path="/api/v1/admin/profiles/{id}",tag="Admin",params(("id"=i64,Path,description="Profile identifier")),responses((status=200,description="Profile",body=AccessProfile),(status=404,description="Not found",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn admin_profile(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
) -> Result<Json<AccessProfile>, ApiError> {
    SiteAdmin::of(user)?;
    Ok(Json(profile(&mut *state.db.acquire().await?, id).await?))
}

pub(crate) async fn lock_profiles(conn: &mut AnyConnection) -> sqlx::Result<()> {
    db::accounts::hold_count(conn, "profiles", "").await?;
    Ok(())
}

pub(super) async fn begin(
    state: &AppState,
    actor: &db::User,
) -> Result<sqlx::Transaction<'static, sqlx::Any>, ApiError> {
    let mut tx = db::begin_write(&state.db).await?;
    requirements::hold_site_admins(&mut tx).await?;
    lock_profiles(&mut tx).await?;
    if sqlx::query("SELECT 1 FROM users WHERE username=$1 AND uid=$2 AND is_site_admin=1 AND suspended_at IS NULL AND password_hash<>'!purging'")
        .bind(&actor.username).bind(actor.uid).fetch_optional(&mut *tx).await?.is_none(){
        return Err(not_found());
    }
    Ok(tx)
}

fn editable(p: &AccessProfile) -> Result<(), ApiError> {
    if p.source == "file" {
        return Err(ApiError::invalid("Set in the config file", "profile_id"));
    }
    Ok(())
}

fn clean(settings: &Settings, value: &str, key: &str, max: usize) -> Result<String, ApiError> {
    let text = value.trim();
    if text.chars().any(char::is_control)
        || text.chars().count() > max
        || (key == "name" && text.is_empty())
    {
        return Err(ApiError::invalid("Check the text and length", key));
    }
    settings.check_profanity(ProfanityTarget::ServerNames, text)?;
    Ok(text.to_owned())
}

fn optional(
    settings: &Settings,
    value: Option<String>,
    key: &str,
    max: usize,
) -> Result<Option<String>, ApiError> {
    value
        .map(|s| clean(settings, &s, key, max))
        .transpose()
        .map(|s| s.filter(|s| !s.is_empty()))
}

async fn checked_servers(
    conn: &mut AnyConnection,
    servers: Vec<String>,
    max: usize,
) -> Result<Servers, ApiError> {
    if servers.len() > max {
        return Err(ApiError::invalid("Too many servers", "servers"));
    }
    let keys: Servers = servers.into_iter().collect();
    if !keys.is_empty() {
        let sql = format!(
            "SELECT COUNT(*) FROM servers WHERE name IN ({}) AND COALESCE(password_hash,'') <> '!purging'",
            super::super::placeholders(1, keys.len())
        );
        let mut q = sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(sql.as_str()));
        for key in &keys {
            q = q.bind(key);
        }
        if q.fetch_one(&mut *conn).await? != keys.len() as i64 {
            return Err(ApiError::invalid("Unknown server key", "servers"));
        }
    }
    Ok(keys)
}

// Nonempty lists live in profile_servers so server renames follow them.
// Only explicit empty lists need a profile_values row to suppress inheritance.
async fn replace_list(
    conn: &mut AnyConnection,
    id: i64,
    key: &str,
    change: Option<Option<Vec<String>>>,
    previous: Option<&[String]>,
    default: bool,
    max: usize,
) -> Result<Servers, ApiError> {
    let Some(change) = change else {
        return Ok(previous.unwrap_or_default().iter().cloned().collect());
    };
    let empty = change.as_ref().is_some_and(Vec::is_empty);
    let servers = checked_servers(conn, change.unwrap_or_default(), max).await?;
    if !default && empty {
        sqlx::query(
            "INSERT INTO profile_values(profile_id,key,value) VALUES($1,$2,'[]')
            ON CONFLICT(profile_id,key) DO UPDATE SET value='[]' WHERE profile_values.value<>'[]'",
        )
        .bind(id)
        .bind(key)
        .execute(&mut *conn)
        .await?;
    } else {
        sqlx::query("DELETE FROM profile_values WHERE profile_id=$1 AND key=$2")
            .bind(id)
            .bind(key)
            .execute(&mut *conn)
            .await?;
    }
    Ok(servers)
}

fn validate_option(key: &str, value: &Value, default: bool) -> Result<(), ApiError> {
    let class = catalog::validate(key, value)
        .ok_or_else(|| ApiError::invalid("Unknown or invalid profile option", key))?;
    if default && matches!(class, Class::Account | Class::Limit) {
        return Err(ApiError::invalid("Change this in Features.", key));
    }
    Ok(())
}

async fn keep_admin(
    conn: &mut AnyConnection,
    state: &AppState,
    had_admin: bool,
) -> Result<(), ApiError> {
    if had_admin {
        if !site_admins::guard_requirement_change(conn, &state.sso.config).await? {
            return Err(ApiError::invalid(
                rchat_identity::protections::NO_ADMIN_LEFT,
                "profile_id",
            ));
        }
    } else {
        site_admins::check_minimum(conn, state).await?;
    }
    Ok(())
}

async fn write_profile(
    state: &AppState,
    user: db::User,
    id: Option<i64>,
    req: AccessProfileEdit,
) -> Result<Json<AccessProfile>, ApiError> {
    SiteAdmin::of(user.clone())?;
    let settings = Settings::cached(&state.db).await;
    let mut tx = begin(state, &user).await?;
    let now = state.clock.unix();
    let old = match id {
        Some(id) => {
            let p = profile(&mut tx, id).await?;
            editable(&p)?;
            if req.rev != Some(p.rev) {
                return Err(ApiError::conflict(
                    StatusCode::CONFLICT,
                    "This profile changed. Reload it.",
                ));
            }
            if p.is_default && req.name.as_ref().is_some_and(|name| name != &p.name) {
                return Err(ApiError::invalid("Default can't be renamed", "name"));
            }
            Some(p)
        }
        None => {
            if sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM profiles")
                .fetch_one(&mut *tx)
                .await?
                >= state.limits.profiles_max
            {
                return Err(ApiError::invalid("Remove an unused profile first", "name"));
            }
            None
        }
    };
    let name = clean(
        &settings,
        req.name
            .as_deref()
            .or_else(|| old.as_ref().map(|p| p.name.as_str()))
            .unwrap_or(""),
        "name",
        40,
    )?;
    let label = optional(
        &settings,
        req.label
            .unwrap_or_else(|| old.as_ref().and_then(|p| p.label.clone())),
        "label",
        40,
    )?;
    let message = optional(
        &settings,
        req.message
            .unwrap_or_else(|| old.as_ref().and_then(|p| p.message.clone())),
        "message",
        200,
    )?;
    let key = name.to_lowercase();
    if sqlx::query("SELECT id FROM profiles WHERE name_key=$1 AND id<>$2")
        .bind(&key)
        .bind(id.unwrap_or(0))
        .fetch_optional(&mut *tx)
        .await?
        .is_some()
    {
        return Err(ApiError::invalid("Profile name is taken", "name"));
    }
    let default = old.as_ref().is_some_and(|p| p.is_default);
    let had_admin = site_admins::guard_requirement_change(&mut tx, &state.sso.config).await?;
    let id = if let Some(id) = id {
        sqlx::query("UPDATE profiles SET name=$2,name_key=$3,label=$4,message=$5,rev=rev+1,updated_at=$6 WHERE id=$1")
            .bind(id).bind(&name).bind(key).bind(label).bind(message).bind(now).execute(&mut *tx).await?;
        id
    } else {
        sqlx::query_scalar("INSERT INTO profiles(name,name_key,label,message,created_by,created_at,updated_at) VALUES($1,$2,$3,$4,$5,$6,$6) RETURNING id")
            .bind(&name).bind(key).bind(label).bind(message).bind(&user.username).bind(now).fetch_one(&mut *tx).await?
    };
    for (key, value) in &req.values {
        if value.is_null() {
            sqlx::query("DELETE FROM profile_values WHERE profile_id=$1 AND key=$2")
                .bind(id)
                .bind(key)
                .execute(&mut *tx)
                .await?;
        } else {
            validate_option(key, value, default)?;
            sqlx::query("INSERT INTO profile_values(profile_id,key,value) VALUES($1,$2,$3) ON CONFLICT(profile_id,key) DO UPDATE SET value=excluded.value")
                .bind(id).bind(key).bind(value.to_string()).execute(&mut *tx).await?;
        }
    }
    if req.listed.is_some() || req.auto_join.is_some() {
        let max = state.limits.profile_servers_max;
        let listed = replace_list(
            &mut tx,
            id,
            "servers_listed",
            req.listed,
            old.as_ref().map(|p| p.listed.as_slice()),
            default,
            max,
        )
        .await?;
        let auto = replace_list(
            &mut tx,
            id,
            "servers_auto_join",
            req.auto_join,
            old.as_ref().map(|p| p.auto_join.as_slice()),
            default,
            max,
        )
        .await?;
        if default && !auto.is_empty() {
            return Err(ApiError::invalid("Change this in Features.", "auto_join"));
        }
        sqlx::query("DELETE FROM profile_servers WHERE profile_id=$1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        for key in listed.union(&auto) {
            sqlx::query("INSERT INTO profile_servers(profile_id,server,listed,auto_join) VALUES($1,$2,$3,$4)")
                .bind(id).bind(key).bind(i64::from(listed.contains(key))).bind(i64::from(auto.contains(key))).execute(&mut *tx).await?;
        }
    }
    let current = profile(&mut tx, id).await?;
    let effective = layers(&mut tx, "", Some(id))
        .await?
        .resolve(site(&settings, Some(&state.limits)), &account(0, false));
    check_floors(&effective)?;
    if current.auto_join.iter().any(|key| !effective.listed(key)) {
        return Err(ApiError::invalid(
            "List every server set to join automatically",
            "auto_join",
        ));
    }
    if !matches!(req.apply.as_deref(), None | Some("now" | "new_only")) {
        return Err(ApiError::invalid("Choose now or new_only", "apply"));
    }
    let membership_change = old.as_ref().is_some_and(|p| {
        p.listed != current.listed
            || p.auto_join != current.auto_join
            || ["servers_scope", "servers_listed", "servers_auto_join"]
                .iter()
                .any(|&key| p.values.get(key) != current.values.get(key))
    });
    if current.members > 0
        && (req.apply.as_deref() == Some("now") || (req.apply.is_none() && membership_change))
    {
        bulk::check_capacity(&mut tx).await?;
        enqueue(
            &mut tx,
            Some(id),
            None,
            !req.remove_from_servers.unwrap_or(false),
            &user.username,
            now,
        )
        .await?;
    }
    keep_admin(&mut tx, state, had_admin).await?;
    instance_audit::record_in(
        &mut tx,
        &user.username,
        if old.is_some() {
            "profile.update"
        } else {
            "profile.create"
        },
        Some(&name),
        json!({
            "id": id, "values": req.values, "listed": current.listed, "auto_join": current.auto_join,
            "before": old.as_ref().map(|p| json!({
                "name":p.name, "values":p.values, "listed":p.listed, "auto_join":p.auto_join
            }))
        }),
        now,
    )
    .await?;
    let shared = default || caps::in_use(&mut tx, id).await?;
    tx.commit().await?;
    if old.is_some() {
        state.hub.broadcast(events::profile(id, shared));
    }
    Ok(Json(current))
}

fn check_floors(effective: &Effective) -> Result<(), ApiError> {
    if let Some(key) = effective.warnings().iter().find_map(|w| {
        if let Warning::Unenforceable(k) = w {
            Some(k)
        } else {
            None
        }
    }) {
        return Err(ApiError::invalid(
            "Enable the account protection before requiring it",
            key.name(),
        ));
    }
    Ok(())
}

/// Create an access profile.
///
/// Supply a unique name and optional overrides from the profile catalog.
/// Creating a profile leaves existing accounts on their current profiles.
#[utoipa::path(post,path="/api/v1/admin/profiles",tag="Admin",request_body=AccessProfileEdit,responses((status=200,description="Created profile",body=AccessProfile),(status=400,description="Invalid option",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn admin_profile_create(
    State(state): State<AppState>,
    Authed(user): Authed,
    Json(edit): Json<AccessProfileEdit>,
) -> Result<Json<AccessProfile>, ApiError> {
    write_profile(&state, user, None, edit).await
}

/// Update the profile only if its revision matches.
///
/// Include the last `rev` you read. Reload after a conflict before trying again.
/// The `apply` and `remove_from_servers` fields control background membership changes.
/// Profiles managed by the configuration file must be edited there.
#[utoipa::path(patch,path="/api/v1/admin/profiles/{id}",tag="Admin",params(("id"=i64,Path,description="Profile identifier")),request_body=AccessProfileEdit,responses((status=200,description="Current profile",body=AccessProfile),(status=409,description="Stale revision",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn admin_profile_update(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(edit): Json<AccessProfileEdit>,
) -> Result<Json<AccessProfile>, ApiError> {
    write_profile(&state, user, Some(id), edit).await
}

async fn archive(
    state: &AppState,
    user: db::User,
    id: i64,
    archive: bool,
) -> Result<Json<AccessProfile>, ApiError> {
    SiteAdmin::of(user.clone())?;
    let mut tx = begin(state, &user).await?;
    let p = profile(&mut tx, id).await?;
    editable(&p)?;
    if p.is_default {
        return Err(ApiError::invalid("Default can't be archived", "id"));
    }
    if archive && caps::in_use(&mut tx, id).await? {
        return Err(ApiError::conflict(
            StatusCode::CONFLICT,
            "Remove this profile from its site addresses before archiving it.",
        ));
    }
    let now = state.clock.unix();
    sqlx::query("UPDATE profiles SET archived_at=$2,updated_at=$3,rev=rev+1 WHERE id=$1")
        .bind(id)
        .bind(archive.then_some(now))
        .bind(now)
        .execute(&mut *tx)
        .await?;
    instance_audit::record_in(
        &mut tx,
        &user.username,
        if archive {
            "profile.archive"
        } else {
            "profile.unarchive"
        },
        Some(&p.name),
        json!({"id":id}),
        now,
    )
    .await?;
    let next = profile(&mut tx, id).await?;
    tx.commit().await?;
    state.hub.broadcast(events::profile(id, false));
    Ok(Json(next))
}

/// Archive a profile while preserving existing assignments.
///
/// Stops new assignments and hides the profile from the default list. Existing
/// members retain its rules. Default and file-managed profiles cannot be archived here.
#[utoipa::path(post,path="/api/v1/admin/profiles/{id}/archive",tag="Admin",params(("id"=i64,Path,description="Profile identifier")),responses((status=200,description="Archived profile",body=AccessProfile)),security(("bearer"=[])))]
pub(crate) async fn admin_profile_archive(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
) -> Result<Json<AccessProfile>, ApiError> {
    archive(&state, user, id, true).await
}

/// Return a profile to the assignment list.
///
/// Makes a site-managed profile available for new assignments again. Returns
/// the active profile and its updated revision.
#[utoipa::path(post,path="/api/v1/admin/profiles/{id}/unarchive",tag="Admin",params(("id"=i64,Path,description="Profile identifier")),responses((status=200,description="Active profile",body=AccessProfile)),security(("bearer"=[])))]
pub(crate) async fn admin_profile_unarchive(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
) -> Result<Json<AccessProfile>, ApiError> {
    archive(&state, user, id, false).await
}

/// Remove an unused profile.
///
/// Default cannot be deleted. Archive the profile instead if accounts, registration
/// codes or SCIM records still reference it. File-managed profiles are read-only here.
#[utoipa::path(delete,path="/api/v1/admin/profiles/{id}",tag="Admin",params(("id"=i64,Path,description="Profile identifier")),responses((status=200,description="Removed",body=OkResp),(status=409,description="Profile in use",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn admin_profile_delete(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
) -> Result<Json<OkResp>, ApiError> {
    SiteAdmin::of(user.clone())?;
    let mut tx = begin(&state, &user).await?;
    let p = profile(&mut tx, id).await?;
    editable(&p)?;
    if p.is_default
        || p.members > 0
        || sqlx::query(
            "SELECT 1 FROM registration_codes WHERE profile_id=$1
            UNION ALL SELECT 1 FROM site_domains WHERE cap_profile_id=$1 OR signup_profile_id=$1
            UNION ALL SELECT 1 FROM scim_users WHERE profile_id=$1 LIMIT 1",
        )
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .is_some()
    {
        return Err(ApiError::conflict(
            StatusCode::CONFLICT,
            "Archive this profile while accounts or codes use it.",
        ));
    }
    sqlx::query("DELETE FROM profiles WHERE id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    instance_audit::record_in(
        &mut tx,
        &user.username,
        "profile.delete",
        Some(&p.name),
        json!({"id":id}),
        state.clock.unix(),
    )
    .await?;
    tx.commit().await?;
    Ok(ok())
}

/// Administrator view of the rules applied to one local account and how
/// those rules were selected.
#[derive(Serialize, ToSchema)]
pub struct AdminUserPolicy {
    /// Stable account ID that remains distinct if someone reuses a deleted username.
    uid: i64,
    /// Assigned profile ID, or null for Default.
    profile_id: Option<i64>,
    /// How the profile was assigned, such as `site`, `file` or `sso_rule`.
    /// Null when no assignment source was recorded.
    source: Option<String>,
    /// ID of the registration code used to create this account, if any.
    registered_with: Option<i64>,
    /// Profile requested by the directory while an explicit assignment takes priority.
    #[serde(skip_serializing_if = "Option::is_none")]
    scim_profile: Option<String>,
    /// Effective values by option key, including account exceptions and instance caps.
    #[schema(value_type = BTreeMap<String, Value>)]
    values: Rows,
    /// Stored overrides for this account before applying instance restrictions.
    #[schema(value_type = BTreeMap<String, Value>)]
    exceptions: Rows,
    /// Source of each resolved option, one of `site`, `default`, `profile` or `exception`.
    origins: BTreeMap<String, String>,
    /// Keys whose selected values were constrained by instance policy.
    capped: Vec<String>,
    /// True when the configuration file controls this account's policy.
    locked: bool,
}

/// Assign a profile explicitly or return control to sign-on rules. Supply
/// exactly one of `profile_id` (which can be null) or `sign_on: true`.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ProfileAssignment {
    /// Active profile ID, or null to assign Default explicitly.
    #[serde(default, deserialize_with = "present")]
    profile_id: Option<Option<i64>>,
    /// Recompute the assignment from sign-on and SCIM rules. Omit `profile_id` when true.
    #[serde(default)]
    sign_on: bool,
    /// Keep existing memberships outside the new allowlist while applying automatic joins.
    /// Defaults to false.
    #[serde(default)]
    keep_current: bool,
    /// Confirmation from the caller, required when changing a site administrator's account.
    reauth: Option<ReAuthBody>,
}

/// Changes to the exceptions of one local account. Omitted keys keep their current values.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PolicyChanges {
    /// Overrides by option key. Null removes an override. `servers_listed` and
    /// `servers_auto_join` each accept up to 50 server keys to add to the profile's list.
    #[schema(value_type = BTreeMap<String, Value>)]
    values: Rows,
    /// Confirmation from the caller, required when changing a site administrator's account.
    reauth: Option<ReAuthBody>,
}

async fn explain(
    conn: &mut AnyConnection,
    name: &str,
    settings: &Settings,
    limits: &Limits,
) -> Result<AdminUserPolicy, ApiError> {
    let row = sqlx::query(
        "SELECT u.uid,u.profile_id,u.profile_source,u.registered_with,u.policy_locked,u.is_site_admin,
         CASE WHEN u.profile_source IN ('site','file') OR u.policy_locked=1 THEN p.name END
         FROM users u LEFT JOIN scim_users d ON d.username=u.username AND d.deleted_at IS NULL
         LEFT JOIN profiles p ON p.id=d.profile_id
         WHERE u.username=$1 AND u.password_hash<>'!purging'",
    ).bind(name).fetch_optional(&mut *conn).await?.ok_or_else(not_found)?;
    let uid = row.try_get(0)?;
    let snapshot = layers(conn, name, None).await?;
    let effective = snapshot.resolve(
        site(settings, Some(limits)),
        &account(uid, row.try_get::<i64, _>(5)? != 0),
    );
    let values = effective.values();
    let mut origins = BTreeMap::new();
    let mut capped = Vec::new();
    for key in values.keys() {
        if let Some(source) = effective.origin(key) {
            origins.insert(
                key.clone(),
                json!(source.source)
                    .as_str()
                    .unwrap_or("default")
                    .to_owned(),
            );
            if source.capped {
                capped.push(key.clone());
            }
        }
    }
    Ok(AdminUserPolicy {
        uid,
        profile_id: row.try_get(1)?,
        source: row.try_get(2)?,
        registered_with: row.try_get(3)?,
        scim_profile: row.try_get(6)?,
        locked: row.try_get::<i64, _>(4)? != 0,
        values,
        origins,
        capped,
        exceptions: snapshot.exceptions,
    })
}

/// Inspect an account's effective permissions, exceptions and caps.
///
/// Compare the account's stored exceptions with the resolved values. The
/// `origins` and `capped` fields explain which settings determined the result.
#[utoipa::path(get,path="/api/v1/admin/users/{username}/policy",tag="Admin",params(("username"=String,Path,description="Username")),responses((status=200,description="Account controls",body=AdminUserPolicy),(status=404,description="Not found",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn admin_user_policy(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
) -> Result<Json<AdminUserPolicy>, ApiError> {
    SiteAdmin::of(user)?;
    let settings = Settings::cached(&state.db).await;
    Ok(Json(
        explain(
            &mut *state.db.acquire().await?,
            &name.to_lowercase(),
            &settings,
            &state.limits,
        )
        .await?,
    ))
}

pub(crate) async fn enqueue(
    conn: &mut AnyConnection,
    profile: Option<i64>,
    uid: Option<i64>,
    keep: bool,
    actor: &str,
    now: i64,
) -> Result<(), ApiError> {
    sqlx::query("INSERT INTO profile_jobs(profile_id,uid,kind,keep_current,actor,created_at,total) VALUES($1,$2,'apply',$3,$4,$5,(SELECT COUNT(*) FROM users u WHERE u.uid=$2 OR (CAST($2 AS BIGINT) IS NULL AND (u.profile_id=$1 OR (u.profile_id IS NULL AND EXISTS(SELECT 1 FROM profiles WHERE id=$1 AND is_default=1))))))")
        .bind(profile).bind(uid).bind(i64::from(keep)).bind(actor).bind(now).execute(&mut *conn).await?;
    Ok(())
}

enum Update {
    Profile { id: Option<Option<i64>>, keep: bool },
    Exceptions(Rows),
}

async fn change_user(
    state: &AppState,
    session: crate::api::reauth::Session,
    name: String,
    update: Update,
    reauth: Option<ReAuthBody>,
) -> Result<Json<AdminUserPolicy>, ApiError> {
    SiteAdmin::of(session.user.clone())?;
    let actor = &session.user;
    let name = name.to_lowercase();
    let confirmed = match reauth {
        Some(proof) => Some(site_admins::confirm(state, &session, &name, proof).await?),
        None => None,
    };
    let settings = Settings::cached(&state.db).await;
    let mut tx = begin(state, actor).await?;
    let row=sqlx::query("SELECT uid,profile_id,is_site_admin,policy_locked FROM users WHERE username=$1 AND password_hash<>'!purging'").bind(&name).fetch_optional(&mut *tx).await?.ok_or_else(not_found)?;
    let uid = row.try_get::<i64, _>(0)?;
    let old = row.try_get::<Option<i64>, _>(1)?;
    let admin = row.try_get::<i64, _>(2)? != 0;
    if admin && confirmed != Some(uid) {
        return Err(ApiError::invalid(
            "Confirm this change with your password.",
            "reauth",
        ));
    }
    if row.try_get::<i64, _>(3)? != 0 {
        return Err(ApiError::invalid("Set in the config file", "username"));
    }
    let had_admin =
        admin && site_admins::guard_requirement_change(&mut tx, &state.sso.config).await?;
    let now = state.clock.unix();
    let (action, detail, keep) = match update {
        Update::Profile { id, keep } => {
            let (profile_id, source) = match id {
                Some(id) => (assignable(&mut tx, id).await?, Some("site")),
                None => crate::sso::groups::release_profile_pin(&mut tx, &name).await?,
            };
            sqlx::query("UPDATE users SET profile_id=$1,profile_source=$3,policy_rev=policy_rev+1 WHERE uid=$2")
                .bind(profile_id).bind(uid).bind(source).execute(&mut *tx).await?;
            (
                "profile.assign",
                json!({"uid":uid,"from":old,"to":profile_id,"source":source,"keep_current":keep}),
                Some(keep),
            )
        }
        Update::Exceptions(changes) => {
            for (key, value) in &changes {
                if sqlx::query(
                    "SELECT 1 FROM user_policy WHERE uid=$1 AND key=$2 AND source='file'",
                )
                .bind(uid)
                .bind(key)
                .fetch_optional(&mut *tx)
                .await?
                .is_some()
                {
                    return Err(ApiError::invalid("Set in the config file", key));
                }
                if value.is_null() {
                    sqlx::query("DELETE FROM user_policy WHERE uid=$1 AND key=$2")
                        .bind(uid)
                        .bind(key)
                        .execute(&mut *tx)
                        .await?;
                    continue;
                }
                if matches!(key.as_str(), "servers_listed" | "servers_auto_join") {
                    let list: Vec<String> = serde_json::from_value(value.clone())
                        .map_err(|_| ApiError::invalid("Expected a server list", key))?;
                    checked_servers(&mut tx, list, 50).await?;
                } else {
                    validate_option(key, value, false)?;
                }
                sqlx::query("INSERT INTO user_policy(uid,key,value,set_by,set_at) VALUES($1,$2,$3,$4,$5) ON CONFLICT(uid,key) DO UPDATE SET value=excluded.value,set_by=excluded.set_by,set_at=excluded.set_at")
                    .bind(uid).bind(key).bind(value.to_string()).bind(&actor.username).bind(now).execute(&mut *tx).await?;
            }
            let apply = changes.keys().any(|key| {
                matches!(
                    key.as_str(),
                    "servers_scope" | "servers_listed" | "servers_auto_join"
                )
            });
            (
                "policy.exception",
                json!({"uid":uid,"values":changes}),
                apply.then_some(true),
            )
        }
    };
    let effective = layers(&mut tx, &name, None)
        .await?
        .resolve(site(&settings, None), &account(uid, admin));
    check_floors(&effective)?;
    if admin {
        keep_admin(&mut tx, state, had_admin).await?;
    }
    if let Some(keep) = keep {
        bulk::check_capacity(&mut tx).await?;
        enqueue(&mut tx, None, Some(uid), keep, &actor.username, now).await?;
    }
    instance_audit::record_in(&mut tx, &actor.username, action, Some(&name), detail, now).await?;
    let out = explain(&mut tx, &name, &settings, &state.limits).await?;
    let changed = requirements::changed(&mut tx, &settings, &name, now).await?;
    tx.commit().await?;
    state.hub.broadcast(events::account(uid, &name));
    state.hub.broadcast(changed);
    Ok(Json(out))
}

pub(crate) async fn assignable(
    conn: &mut AnyConnection,
    id: Option<i64>,
) -> Result<Option<i64>, ApiError> {
    let Some(id) = id else { return Ok(None) };
    let row = sqlx::query("SELECT is_default FROM profiles WHERE id=$1 AND archived_at IS NULL")
        .bind(id)
        .fetch_optional(conn)
        .await?
        .ok_or_else(|| ApiError::invalid("Choose an active profile", "profile_id"))?;
    Ok((row.try_get::<i64, _>(0)? == 0).then_some(id))
}

/// Assign an access profile to an account.
///
/// Choose an active profile, select Default with a null ID, or release a manual
/// assignment to sign-on rules. Returns the updated policy and queues membership
/// changes. Changing a site administrator's profile requires confirmation.
#[utoipa::path(put,path="/api/v1/admin/users/{username}/profile",tag="Admin",params(("username"=String,Path,description="Username")),request_body=ProfileAssignment,responses((status=200,description="Updated policy",body=AdminUserPolicy),(status=400,description="Invalid assignment",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn admin_user_profile(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(name): Path<String>,
    Json(req): Json<ProfileAssignment>,
) -> Result<Json<AdminUserPolicy>, ApiError> {
    SiteAdmin::of(session.user.clone())?;
    if req.sign_on == req.profile_id.is_some() {
        return Err(ApiError::invalid(
            "Choose a profile or use sign-on rules.",
            "profile_id",
        ));
    }
    change_user(
        &state,
        session,
        name,
        Update::Profile {
            id: req.profile_id,
            keep: req.keep_current,
        },
        req.reauth,
    )
    .await
}

/// Set or reset account-specific policy exceptions.
///
/// Each supplied key changes only this account. Use null to inherit again.
/// Changes to server scope or lists queue automatic joins and keep existing
/// memberships. File-managed exceptions cannot be changed here.
#[utoipa::path(put,path="/api/v1/admin/users/{username}/policy",tag="Admin",params(("username"=String,Path,description="Username")),request_body=PolicyChanges,responses((status=200,description="Updated exceptions",body=AdminUserPolicy),(status=400,description="Invalid option",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn admin_user_policy_update(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(name): Path<String>,
    Json(req): Json<PolicyChanges>,
) -> Result<Json<AdminUserPolicy>, ApiError> {
    change_user(
        &state,
        session,
        name,
        Update::Exceptions(req.values),
        req.reauth,
    )
    .await
}
