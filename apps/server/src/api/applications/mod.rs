//! Applications registered by signed-in accounts. Registration, membership, name
//! reservation and the first credential commit together under the account lock.
pub(crate) mod changes;
pub(crate) mod icons;
pub(crate) mod members;
pub(crate) mod moderation;
mod names;
#[cfg(test)]
mod owner_tests;
pub(crate) mod proposals;
pub(crate) mod proxy;
pub(crate) mod restores;
pub(crate) mod secrets;
pub(crate) mod servers;
pub(crate) mod settings;
#[cfg(test)]
mod tests;

use crate::api::SettingsExt as _;
use axum::Json;
use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use rand::distr::{Alphanumeric, SampleString};
use rchat_settings::items as registry;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{AnyConnection, Row, any::AnyRow};
use utoipa::ToSchema;

use self::settings::ApplicationSettings;
use super::access::not_found;
use super::policy::{self, Creator, ServerCreation};
use super::reauth::{AuthedSession, Session};
use super::{ApiError, ApiErrorBody, OkResp, ResolvedCaller, Settings, ok};
use crate::db::{self, User};
use crate::state::AppState;
use crate::ws::WsEvent;

type Private<T> = ([(header::HeaderName, &'static str); 1], Json<T>);

fn private<T>(value: T) -> Private<T> {
    ([(header::CACHE_CONTROL, "no-store")], Json(value))
}

fn identifier(prefix: &str) -> String {
    format!(
        "{prefix}_{}",
        Alphanumeric.sample_string(&mut rand::rng(), 22)
    )
}

async fn enabled(state: &AppState) -> Result<Settings, ApiError> {
    let settings = Settings::cached(&state.db).await;
    if !settings.oauth_provider {
        return Err(policy::refused(
            &registry::FEATURE_OAUTH_PROVIDER,
            not_found(),
        ));
    }
    Ok(settings)
}

pub(crate) async fn can_register(state: &AppState, user: &User) -> Result<(), ApiError> {
    match enabled(state).await?.application_registration {
        ServerCreation::Everyone => Ok(()),
        ServerCreation::Nobody => Err(policy::refused(
            &registry::APPLICATION_REGISTRATION,
            not_found(),
        )),
        ServerCreation::Some => {
            let names = db::instance::setting(&state.db, policy::APPLICATION_REGISTRANTS)
                .await?
                .unwrap_or_default();
            let entries = names
                .split(',')
                .filter(|s| !s.trim().is_empty())
                .map(Creator::parse)
                .collect::<Vec<_>>();
            if policy::listed(&state.db, user, &entries).await? {
                Ok(())
            } else {
                Err(policy::left_out(
                    &registry::APPLICATION_REGISTRATION,
                    not_found(),
                ))
            }
        }
    }
}

async fn transaction(
    state: &AppState,
    session: &Session,
) -> Result<sqlx::Transaction<'static, sqlx::Any>, ApiError> {
    let mut tx = db::begin_write(&state.db).await?;
    super::sessions::hold_owner(&mut tx, state, session).await?;
    Ok(tx)
}

/// Lock the application before checking the caller's current membership.
async fn acquire(conn: &mut AnyConnection, id: &str, uid: i64) -> Result<AnyRow, ApiError> {
    lock(conn, id).await?;
    member(conn, id, uid).await
}

fn conflict(text: &str) -> ApiError {
    ApiError::conflict(StatusCode::CONFLICT, text)
}

pub(crate) async fn lock(conn: &mut AnyConnection, id: &str) -> Result<(), ApiError> {
    lock_kind(conn, id, false).await
}

pub(crate) async fn lock_consent(conn: &mut AnyConnection, id: &str) -> Result<(), ApiError> {
    lock_kind(conn, id, true).await
}

async fn lock_kind(conn: &mut AnyConnection, id: &str, proxy: bool) -> Result<(), ApiError> {
    let changed = sqlx::query(
        "UPDATE applications SET rev=rev WHERE id=$1 AND (kind='oauth' OR ($2=1 AND kind='proxy')) AND deleted_at IS NULL",
    )
    .bind(id)
    .bind(i64::from(proxy))
    .execute(&mut *conn)
    .await?;
    if changed.rows_affected() == 0 {
        return Err(not_found());
    }
    Ok(())
}

async fn member(conn: &mut AnyConnection, id: &str, uid: i64) -> Result<AnyRow, ApiError> {
    sqlx::query("SELECT a.*,m.role,m.uid AS member_id,
            COALESCE((SELECT value FROM settings WHERE key='application_admin_scope'),'0') AS admin_scope,
            CAST(CASE WHEN (SELECT value FROM settings WHERE key='application_encrypted_access')='1'
              AND (SELECT value FROM settings WHERE key='e2ee')='1' THEN 1 ELSE 0 END AS BIGINT) AS encrypted_scope
            FROM applications a JOIN application_members m ON a.id=m.app_id
            WHERE a.id=$1 AND m.uid=$2 AND m.state='active' AND m.seat='' AND a.deleted_at IS NULL AND a.kind='oauth'")
        .bind(id).bind(uid).fetch_optional(conn).await?.ok_or_else(not_found)
}

fn owner(row: &AnyRow) -> Result<(), ApiError> {
    if row.try_get::<String, _>("role")? != "owner" {
        return Err(ApiError::perm(
            "Only an owner can make this change",
            "application_owner",
        ));
    }
    Ok(())
}

async fn audit(
    conn: &mut AnyConnection,
    id: &str,
    uid: i64,
    action: &str,
    detail: Value,
    now: i64,
) -> Result<(), ApiError> {
    sqlx::query(
        "INSERT INTO application_audit(app_id,at,actor,action,detail) VALUES($1,$2,$3,$4,$5)",
    )
    .bind(id)
    .bind(now)
    .bind(uid)
    .bind(action)
    .bind(detail.to_string())
    .execute(conn)
    .await?;
    Ok(())
}

async fn recipients(conn: &mut AnyConnection, id: &str) -> Result<Vec<String>, ApiError> {
    Ok(sqlx::query_scalar("SELECT u.username FROM application_members m JOIN users u ON m.uid=u.uid WHERE m.app_id=$1 AND m.state='active'")
        .bind(id).fetch_all(conn).await?)
}

fn changed(state: &AppState, id: &str, users: Vec<String>) {
    for username in users {
        state.hub.broadcast(WsEvent::ApplicationChanged {
            username,
            application: id.to_owned(),
        });
    }
}

/// Settings for a new OAuth client registered by this account.
#[derive(Deserialize, ToSchema)]
pub struct CreateApplication {
    /// Only OAuth clients can be registered here. The site manages proxy applications.
    kind: String,
    /// Sign-in options, links and requested permissions.
    #[serde(flatten)]
    settings: ApplicationSettings,
}

/// Public identity and account role for a managed OAuth client.
#[derive(Serialize, ToSchema)]
pub struct ApplicationSummary {
    /// Stable account id of the person making this request.
    member_id: i64,
    /// Public OAuth client identifier.
    id: String,
    /// Public application name with 2 to 32 visible characters.
    name: String,
    /// This account's role in the application.
    role: String,
    /// Either the generated `identicon` or a custom `png`.
    icon_kind: String,
    /// Six-digit hex color for the generated icon, including the leading hash.
    icon_color: Option<String>,
    /// Whether the site has verified the current application identity.
    verified: bool,
    /// Whether sign-ins and use of existing tokens are paused.
    paused: bool,
    /// Revision incremented whenever the application changes.
    rev: i64,
    /// Unix seconds when the application was registered.
    created_at: i64,
}

impl ApplicationSummary {
    fn from_row(r: &AnyRow) -> Result<Self, ApiError> {
        Ok(Self {
            member_id: r.try_get("member_id")?,
            id: r.try_get("id")?,
            name: r.try_get("name")?,
            role: r.try_get("role")?,
            icon_kind: r.try_get("icon_kind")?,
            icon_color: r.try_get("icon_color")?,
            verified: r.try_get::<Option<i64>, _>("verified_at")?.is_some(),
            paused: r.try_get::<Option<i64>, _>("paused_at")?.is_some(),
            rev: r.try_get("rev")?,
            created_at: r.try_get("created_at")?,
        })
    }
}

/// Settings visible to the people who manage this application.
#[derive(Serialize, ToSchema)]
pub struct ApplicationDetail {
    /// Client identity and role of the requesting account.
    application: ApplicationSummary,
    /// Sign-in options, links and requested permissions.
    settings: ApplicationSettings,
    /// Active secret handles, empty unless the caller is an owner.
    secrets: Vec<secrets::SecretSummary>,
    /// Client id used to derive pairwise account identifiers.
    subject_group: String,
}

async fn detail(conn: &mut AnyConnection, r: &AnyRow) -> Result<ApplicationDetail, ApiError> {
    let application = ApplicationSummary::from_row(r)?;
    let secrets = if application.role == "owner" {
        secrets::list(conn, &application.id).await?
    } else {
        Vec::new()
    };
    Ok(ApplicationDetail {
        application,
        settings: ApplicationSettings::from_row(r)?,
        subject_group: r.try_get("subject_group")?,
        secrets,
    })
}

/// New client and its initial credentials. Save the secret immediately.
#[derive(Serialize, ToSchema)]
pub struct RegisteredApplication {
    /// OAuth client identifier.
    client_id: String,
    /// Save immediately. The site retains only a digest.
    client_secret: Option<String>,
    /// Initial settings and role of the first owner.
    application: ApplicationDetail,
}

/// Register an application
///
/// Confidential clients receive one secret on creation. Only the application owner
/// can request a replacement. Sign in with a session to manage applications.
#[utoipa::path(post,path="/api/v1/applications",tag="Applications",request_body=CreateApplication,responses(
    (status=200,body=RegisteredApplication,description="Registered client and its first credential"),
    (status=400,body=ApiErrorBody,description="Invalid client settings"),
    (status=401,body=ApiErrorBody,description="Sign in with a session"),
    (status=403,body=ApiErrorBody,description="Account ownership limit reached"),
    (status=404,body=ApiErrorBody,description="Application registration is off"),
    (status=409,body=ApiErrorBody,description="A similar name is already taken"),
    (status=429,body=ApiErrorBody,description="Daily registration limit reached")
),security(("bearer"=[])))]
pub(crate) async fn register_application(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Json(req): Json<CreateApplication>,
) -> Result<Private<RegisteredApplication>, ApiError> {
    can_register(&state, &session.user).await?;
    if req.kind != "oauth" {
        return Err(ApiError::invalid(
            "Only OAuth applications can be registered here",
            "kind",
        ));
    }
    register(state, session, req.settings, None).await
}

/// Reserve the name, apply the account limits and create the first owner in a single transaction.
/// An adopted client uses the URL verified when the account previewed its metadata.
pub(crate) async fn register(
    state: AppState,
    session: Session,
    app: ApplicationSettings,
    metadata: Option<(&str, i64)>,
) -> Result<Private<RegisteredApplication>, ApiError> {
    let registration =
        register_owned(&state, RegistrationOwner::Session(&session), app, metadata).await?;
    Ok(private(registration))
}

enum RegistrationOwner<'a> {
    Session(&'a Session),
    Personal(&'a ResolvedCaller),
}

impl RegistrationOwner<'_> {
    async fn hold(
        &self,
        state: &AppState,
    ) -> Result<sqlx::Transaction<'static, sqlx::Any>, ApiError> {
        let caller = match self {
            Self::Session(session) => return transaction(state, session).await,
            Self::Personal(caller) => caller,
        };
        let user = &caller.user;
        let id = user
            .principal
            .personal_registration()
            .ok_or_else(super::unauthorized)?;
        let mut tx = db::begin_write(&state.db).await?;
        // Personal token edits, rotation and revocation hold this same account first.
        let locked = db::sessions::hold_account(
            &mut tx,
            &user.username,
            &user.password_hash,
            user.recovery_pub.as_deref(),
        )
        .await?;
        if locked != 1 {
            return Err(super::unauthorized());
        }
        let live = sqlx::query(
            "UPDATE grants SET updated_at=updated_at
            WHERE id=$1 AND uid=$2 AND kind='personal' AND app_id IS NULL AND register_apps=1
            AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at>$3)
            AND COALESCE((SELECT value FROM settings WHERE key='personal_tokens'),'1')='1'
            AND EXISTS (SELECT 1 FROM grant_tokens WHERE grant_id=$1 AND key=$4 AND kind='personal'
               AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at>$3))",
        )
        .bind(id)
        .bind(user.uid)
        .bind(state.clock.unix())
        .bind(caller.stored())
        .execute(&mut *tx)
        .await?;
        if live.rows_affected() != 1 {
            return Err(super::unauthorized());
        }
        Ok(tx)
    }
}

/// Return the stored, normalized metadata and the secret shown once to the registering client.
pub(crate) async fn register_personal(
    state: &AppState,
    caller: &ResolvedCaller,
    app: ApplicationSettings,
) -> Result<(String, Option<String>, i64, ApplicationSettings), ApiError> {
    can_register(state, &caller.user).await?;
    let made = register_owned(state, RegistrationOwner::Personal(caller), app, None).await?;
    Ok((
        made.client_id,
        made.client_secret,
        made.application.application.created_at,
        made.application.settings,
    ))
}

async fn register_owned(
    state: &AppState,
    owner: RegistrationOwner<'_>,
    mut app: ApplicationSettings,
    metadata: Option<(&str, i64)>,
) -> Result<RegisteredApplication, ApiError> {
    app.name = names::check(state, &app.name).await?;
    let settings = Settings::cached(&state.db).await;
    app.validate_edit(
        false,
        settings.e2ee && settings.application_encrypted_access,
    )?;
    let user = match &owner {
        RegistrationOwner::Session(session) => &session.user,
        RegistrationOwner::Personal(caller) => &caller.user,
    };
    let uid = user.uid;
    let now = state.clock.unix();
    let id = metadata.map_or_else(|| identifier("app"), |(url, _)| url.to_owned());
    let mut tx = owner.hold(state).await?;
    members::ownership_limit(&mut tx, uid, state.limits.applications_per_account).await?;
    let made: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM applications WHERE created_by=$1 AND created_at>$2",
    )
    .bind(uid)
    .bind(now - 86400)
    .fetch_one(&mut *tx)
    .await?;
    if made >= 5 {
        return Err(ApiError::rate(
            "You can register five applications per day",
            None,
        ));
    }
    let logo = if let Some((url, fetched)) = metadata {
        let row=sqlx::query("UPDATE cimd_documents SET adopted_by=$1 WHERE url=$2 AND fetched_at=$3 AND fetched_at>$4 AND adopted_by IS NULL
            AND NOT EXISTS(SELECT 1 FROM applications WHERE id=$2)
            AND EXISTS(SELECT 1 FROM settings WHERE key='application_metadata_documents' AND value='1')
            RETURNING logo").bind(uid).bind(url).bind(fetched).bind(now-rchat_identity::cimd::CACHE_SECS)
            .fetch_optional(&mut *tx).await?.ok_or_else(||conflict("The description changed or someone already adopted it. Open it again."))?;
        row.try_get::<Option<Vec<u8>>, _>("logo")?
    } else {
        None
    };
    names::reserve(&mut tx, &id, &app.name, now).await?;
    sqlx::query("INSERT INTO applications(id,kind,name,subject_group,subject_key_v,created_by,created_at,updated_at)
        VALUES($1,'oauth',$2,$1,COALESCE((SELECT MAX(version) FROM pairwise_keys),1),$3,$4,$4)")
        .bind(&id).bind(&app.name).bind(uid).bind(now).execute(&mut *tx).await?;
    store_settings(&mut tx, &id, &app).await?;
    if metadata.is_some() {
        sqlx::query("UPDATE applications SET source='cimd', metadata_url=id WHERE id=$1")
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        if logo.is_some() {
            icons::store(&mut tx, &id, logo, now).await?;
            sqlx::query("UPDATE cimd_documents SET logo=NULL WHERE url=$1")
                .bind(&id)
                .execute(&mut *tx)
                .await?;
        }
    }
    sqlx::query("INSERT INTO application_members(app_id,uid,role,state,added_by,added_at) VALUES($1,$2,'owner','active',$2,$3)")
        .bind(&id).bind(uid).bind(now).execute(&mut *tx).await?;
    audit(&mut tx, &id, uid, "create", json!({}), now).await?;
    super::instance_audit::record_in(
        &mut tx,
        &user.username,
        "application.create",
        Some(&id),
        json!({}),
        now,
    )
    .await?;
    let client_secret = if metadata.is_none() && app.client_type == "confidential" {
        Some(secrets::issue(&mut tx, &id, uid, now).await?.secret)
    } else {
        None
    };
    let row = member(&mut tx, &id, uid).await?;
    let application = detail(&mut tx, &row).await?;
    tx.commit().await?;
    changed(state, &id, vec![user.username.clone()]);
    Ok(RegisteredApplication {
        client_id: id,
        client_secret,
        application,
    })
}

async fn store_settings(
    conn: &mut AnyConnection,
    id: &str,
    app: &ApplicationSettings,
) -> Result<(), ApiError> {
    sqlx::query("UPDATE applications SET name=$2, description=$3, icon_color=$4, homepage_url=$5, privacy_url=$6,
        terms_url=$7, initiate_login_uri=$8, client_type=$9, redirect_uris=$10, post_logout_uris=$11,
        backchannel_uri=$12, backchannel_session=$13, scopes=$14, optional_scopes=$15, grant_types=$16,
        require_par=$17, id_token_alg=$18 WHERE id=$1")
        .bind(id).bind(&app.name).bind(&app.description).bind(&app.icon_color).bind(&app.homepage_url)
        .bind(&app.privacy_url).bind(&app.terms_url).bind(&app.initiate_login_uri).bind(&app.client_type)
        .bind(json!(&app.redirect_uris).to_string()).bind(json!(&app.post_logout_uris).to_string())
        .bind(&app.backchannel_uri).bind(i64::from(app.backchannel_session))
        .bind(json!(&app.scopes).to_string()).bind(json!(&app.optional_scopes).to_string())
        .bind(json!(&app.grant_types).to_string()).bind(i64::from(app.require_par)).bind(&app.id_token_alg)
        .execute(conn).await?;
    Ok(())
}

/// List applications this account helps manage
///
/// Returns the current roles of this account, ordered by application name. Invitations are listed separately.
#[utoipa::path(get,path="/api/v1/applications",tag="Applications",responses(
    (status=200,body=Vec<ApplicationSummary>,description="Applications and this account's roles"),
    (status=401,body=ApiErrorBody,description="Sign in with a session"),
    (status=404,body=ApiErrorBody,description="Applications are off")
),security(("bearer"=[])))]
pub(crate) async fn list_applications(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
) -> Result<Private<Vec<ApplicationSummary>>, ApiError> {
    enabled(&state).await?;
    let rows=sqlx::query("SELECT a.*,m.role,m.uid AS member_id FROM applications a JOIN application_members m ON m.app_id=a.id
        WHERE m.uid=$1 AND m.state='active' AND m.seat='' AND a.deleted_at IS NULL AND a.kind='oauth' ORDER BY a.name,a.id")
        .bind(session.user.uid).fetch_all(&state.db).await?;
    Ok(private(
        rows.iter()
            .map(ApplicationSummary::from_row)
            .collect::<Result<_, _>>()?,
    ))
}

/// Get application settings
///
/// An active member can read the settings. Only owners see the handles of active secrets.
#[utoipa::path(get,path="/api/v1/applications/{id}",tag="Applications",params(("id"=String,Path,description="Client identifier")),responses(
    (status=200,body=ApplicationDetail,description="Settings visible to an application member"),
    (status=404,body=ApiErrorBody,description="No such application for this account")
),security(("bearer"=[])))]
pub(crate) async fn get_application(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<String>,
) -> Result<Private<ApplicationDetail>, ApiError> {
    enabled(&state).await?;
    let mut conn = state.db.acquire().await?;
    let row = member(&mut conn, &id, session.user.uid).await?;
    Ok(private(detail(&mut conn, &row).await?))
}

/// Application details anyone can read before signing in.
#[derive(Serialize, ToSchema)]
pub struct ApplicationCard {
    /// Public OAuth client identifier.
    id: String,
    /// Public application name with 2 to 32 visible characters.
    name: String,
    /// Public application description of up to 500 characters.
    description: Option<String>,
    /// Either the generated `identicon` or a custom `png`.
    icon_kind: String,
    /// Six-digit hex color for the generated icon, including the leading hash.
    icon_color: Option<String>,
    /// HTTPS address of the application home page.
    homepage_url: Option<String>,
    /// HTTPS address of the privacy policy.
    privacy_url: Option<String>,
    /// HTTPS address of the terms of use.
    terms_url: Option<String>,
    /// Display names of active account owners.
    owners: Vec<String>,
    /// Public name of the site that runs this proxy application.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    run_by: String,
    /// Display name of the server sharing ownership, when visible to this account.
    run_with: Option<String>,
    /// Current endorsements visible to this account.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    endorsed_by: Vec<String>,
    /// Whether the site has verified the current application identity.
    verified: bool,
    /// Whether sign-ins and use of existing tokens are paused.
    paused: bool,
    /// Unix seconds when the application was registered.
    created_at: i64,
    /// Public identity revision to send when fetching the icon.
    rev: i64,
}

/// Get an application's public card
///
/// Only owner display names appear here. Redirects, credentials and the member list are private.
#[utoipa::path(get,path="/api/v1/applications/{id}/public",tag="Applications",params(("id"=String,Path,description="Client identifier")),responses(
    (status=200,body=ApplicationCard,description="Public information about this application"),
    (status=404,body=ApiErrorBody,description="No such application")
),security(()))]
pub(crate) async fn application_card(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<ApplicationCard>, ApiError> {
    enabled(&state).await?;
    let row=sqlx::query("SELECT kind,name,description,icon_kind,icon_color,homepage_url,privacy_url,terms_url,verified_at,paused_at,created_at,identity_rev
        FROM applications WHERE id=$1 AND deleted_at IS NULL")
        .bind(&id).fetch_optional(&state.db).await?.ok_or_else(not_found)?;
    if row.try_get::<String, _>("kind")? == "proxy" {
        let name = policy::Policy::cached(&state.db)
            .await
            .brand
            .instance_name
            .clone();
        return Ok(Json(ApplicationCard::from_row(&row, id, vec![], name)?));
    }
    let owners=sqlx::query_scalar("SELECT u.display_name FROM application_members m JOIN users u ON m.uid=u.uid
        WHERE m.app_id=$1 AND m.role='owner' AND m.state='active' AND m.seat='' ORDER BY m.added_at,u.uid")
        .bind(&id).fetch_all(&state.db).await?;
    Ok(Json(ApplicationCard::from_row(
        &row,
        id,
        owners,
        String::new(),
    )?))
}

impl ApplicationCard {
    pub(crate) fn describe_proxy(&mut self, description: String) {
        self.description = Some(description);
    }
    pub(crate) fn from_row(
        row: &AnyRow,
        id: String,
        owners: Vec<String>,
        run_by: String,
    ) -> Result<Self, ApiError> {
        Ok(Self {
            id,
            name: row.try_get("name")?,
            description: row.try_get("description")?,
            icon_kind: row.try_get("icon_kind")?,
            icon_color: row.try_get("icon_color")?,
            homepage_url: row.try_get("homepage_url")?,
            privacy_url: row.try_get("privacy_url")?,
            terms_url: row.try_get("terms_url")?,
            owners,
            run_by,
            run_with: None,
            endorsed_by: vec![],
            verified: row.try_get::<Option<i64>, _>("verified_at")?.is_some(),
            paused: row.try_get::<Option<i64>, _>("paused_at")?.is_some(),
            created_at: row.try_get("created_at")?,
            rev: row.try_get("identity_rev")?,
        })
    }
}

/// One recorded change to an application.
#[derive(Serialize, ToSchema)]
pub struct ApplicationAuditEntry {
    /// Audit entry id in chronological order.
    id: i64,
    /// Unix seconds when this change was made.
    at: i64,
    /// Account id of the person who made the change, absent for automatic actions.
    actor: Option<i64>,
    /// Recorded action, such as `create` or `secret.issued`.
    action: String,
    /// Public details of the change, without credential values.
    detail: Value,
}

/// Review recent application changes
///
/// An active member may inspect the last 100 changes, newest first. Secret values are never recorded here.
#[utoipa::path(get,path="/api/v1/applications/{id}/audit",tag="Applications",params(("id"=String,Path,description="Client identifier")),responses(
    (status=200,body=Vec<ApplicationAuditEntry>,description="The most recent 100 changes, newest first"),
    (status=404,body=ApiErrorBody,description="No such application for this account")
),security(("bearer"=[])))]
pub(crate) async fn application_audit(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<String>,
) -> Result<Private<Vec<ApplicationAuditEntry>>, ApiError> {
    enabled(&state).await?;
    let mut conn = state.db.acquire().await?;
    member(&mut conn, &id, session.user.uid).await?;
    Ok(private(audit_entries(&mut conn, &id).await?))
}

async fn audit_entries(
    conn: &mut AnyConnection,
    id: &str,
) -> Result<Vec<ApplicationAuditEntry>, ApiError> {
    let rows=sqlx::query("SELECT id,at,actor,action,detail FROM application_audit WHERE app_id=$1 ORDER BY id DESC LIMIT 100")
        .bind(id).fetch_all(conn).await?;
    let mut out = Vec::new();
    for r in rows {
        out.push(ApplicationAuditEntry {
            id: r.try_get("id")?,
            at: r.try_get("at")?,
            actor: r.try_get("actor")?,
            action: r.try_get("action")?,
            detail: serde_json::from_str(&r.try_get::<String, _>("detail")?)
                .map_err(ApiError::internal)?,
        });
    }
    Ok(out)
}

/// One sign-out notice, excluding the account, endpoint, session and signed token.
#[derive(Serialize, ToSchema, sqlx::FromRow)]
pub struct LogoutDelivery {
    /// Unique delivery number.
    id: i64,
    /// Pending, delivered or failed.
    status: String,
    /// Number of attempts made.
    attempts: i64,
    /// HTTP status of the most recent response, if any.
    last_code: Option<i64>,
    /// Public reason for a delivery failure without any response body.
    last_error: Option<String>,
    /// Unix seconds when the sign-out was queued.
    created_at: i64,
    /// Unix seconds when delivery succeeded or retries ended.
    finished_at: Option<i64>,
}

/// List recent application sign-out notices
///
/// Owners and developers can review up to 100 notices from the last seven days.
/// No sign-in details, account identities or address values are disclosed.
#[utoipa::path(get,path="/api/v1/applications/{id}/deliveries",tag="Applications",params(("id"=String,Path,description="Application identifier")),responses(
    (status=200,body=Vec<LogoutDelivery>,description="Sign-out attempts, newest first"),
    (status=404,body=ApiErrorBody,description="No such application for this account")
),security(("bearer"=[])))]
pub(crate) async fn logout_deliveries(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<String>,
) -> Result<Private<Vec<LogoutDelivery>>, ApiError> {
    enabled(&state).await?;
    let mut conn = state.db.acquire().await?;
    let app = member(&mut conn, &id, session.user.uid).await?;
    if !matches!(
        app.try_get::<String, _>("role")?.as_str(),
        "developer" | "owner"
    ) {
        return Err(not_found());
    }
    Ok(private(
        sqlx::query_as(
            "SELECT l.id,l.status,l.attempts,l.last_code,l.last_error,l.created_at,l.finished_at
        FROM logout_deliveries l JOIN logout_destinations d ON d.id=l.hook_id
        WHERE d.app_id=$1 AND l.created_at>$2 ORDER BY l.id DESC LIMIT 100",
        )
        .bind(id)
        .bind(state.clock.unix() - 604800)
        .fetch_all(&mut *conn)
        .await?,
    ))
}
