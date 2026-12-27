//! Registration management. A lookup stays tied to its original row even when a
//! code is retired. No read endpoint can recover the original code.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use rchat_access_policy::registration::Code;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{AnyConnection, Row, any::AnyRow};
use utoipa::ToSchema;

use super::{Work, extras, instance_audit, not_found, off_runtime, pepper, prepare_registration};
use crate::api::admin::SiteAdmin;
use crate::api::admin_users::protections::check_admin;
use crate::api::auth::present;
use crate::api::reauth::{AuthedSession, Session};
use crate::api::{ApiError, ApiErrorBody, OkResp, cursor_int, decode_cursor, encode_cursor, ok};
use crate::db::{self, Db};
use crate::secret::{Handed, Secret};
use crate::state::AppState;

/// A registration code, without its text or derived lookup.
#[derive(Serialize, ToSchema)]
pub struct RegistrationCode {
    /// Stable id used in the audit log.
    pub id: i64,
    /// Administrative label. Only the profile's public label appears at sign-up.
    #[schema(required)]
    label: Option<String>,
    /// Access profile id, or null for Default.
    #[schema(required)]
    profile_id: Option<i64>,
    /// Keys of additional servers the account will join.
    servers: Vec<String>,
    /// Lifetime uses allowed, or null for unlimited.
    #[schema(required)]
    max_uses: Option<i64>,
    /// Number of successful sign-ups.
    uses: i64,
    /// Expiration in Unix seconds, or null for no deadline.
    #[schema(required)]
    expires_at: Option<i64>,
    /// Revocation time in Unix seconds when revoked.
    #[schema(required)]
    revoked_at: Option<i64>,
    /// Unix seconds at creation.
    created_at: i64,
    /// Issuing administrator, if present.
    #[schema(required)]
    created_by: Option<String>,
    /// Where the code was made (site, console or file).
    source: String,
    /// Whether this single-use console code appoints a site administrator.
    grants_site_admin: bool,
    /// Current state (live, revoked, used_up or expired).
    status: String,
}

/// Fields for issuing or changing a registration code. For edits, omitted fields stay unchanged.
#[derive(Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RegistrationTerms {
    /// Custom code on creation only. Omit to generate a unique four-word code.
    #[schema(value_type = Option<String>, format = Password, max_length = 200)]
    pub(super) code: Option<Secret>,
    /// Private administrative label of up to 100 characters. Null clears it.
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<String>)]
    pub(super) label: Option<Option<String>>,
    /// Access profile id, or null for Default.
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<i64>)]
    pub(super) profile_id: Option<Option<i64>>,
    /// Additional server keys, up to twenty.
    pub(super) servers: Option<Vec<String>>,
    /// Lifetime uses allowed. Defaults to one. Null removes the use limit.
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<i64>)]
    pub(super) max_uses: Option<Option<i64>>,
    /// Expiration in Unix seconds. Null removes the deadline. Defaults to seven
    /// days for a one-use site code, or no deadline for a reusable code.
    #[serde(default, deserialize_with = "present")]
    #[schema(value_type = Option<i64>)]
    pub(super) expires_at: Option<Option<i64>>,
}

/// The only response that contains the code itself.
#[derive(Serialize, ToSchema)]
pub struct IssuedRegistrationCode {
    /// Share this code privately. It cannot be retrieved again.
    #[schema(value_type=String, format=Password)]
    pub code: Handed,
    /// The saved terms.
    pub registration: RegistrationCode,
}

/// A page of registration codes.
#[derive(Serialize, ToSchema)]
pub struct RegistrationCodes {
    /// Live codes first, then ended codes. Newest first within each group.
    items: Vec<RegistrationCode>,
    /// Cursor for the next page, or null at the end.
    #[schema(required)]
    next: Option<String>,
}

/// An account made with a registration code.
#[derive(Serialize, ToSchema)]
pub struct RegistrationAccount {
    /// Stable account id.
    uid: i64,
    /// Current username.
    username: String,
    /// Time of registration in Unix seconds.
    created_at: i64,
}

/// A page of accounts created with one registration code.
#[derive(Serialize, ToSchema)]
pub struct RegistrationAccounts {
    /// Up to fifty existing accounts, newest first.
    items: Vec<RegistrationAccount>,
    /// Cursor for the next page, or null at the end.
    #[schema(required)]
    next: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct Page {
    cursor: Option<String>,
}

fn details(row: &AnyRow, servers: Vec<String>, at: i64) -> sqlx::Result<RegistrationCode> {
    let uses: i64 = row.try_get("uses")?;
    let max_uses: Option<i64> = row.try_get("max_uses")?;
    let expires_at: Option<i64> = row.try_get("expires_at")?;
    let revoked_at: Option<i64> = row.try_get("revoked_at")?;
    let status = if revoked_at.is_some() {
        "revoked"
    } else if max_uses.is_some_and(|limit| uses >= limit) {
        "used_up"
    } else if expires_at.is_some_and(|end| end <= at) {
        "expired"
    } else {
        "live"
    };
    Ok(RegistrationCode {
        id: row.try_get("id")?,
        label: row.try_get("label")?,
        profile_id: row.try_get("profile_id")?,
        max_uses,
        uses,
        expires_at,
        revoked_at,
        servers,
        status: status.into(),
        created_by: row.try_get("created_by")?,
        created_at: row.try_get("created_at")?,
        source: row.try_get("source")?,
        grants_site_admin: row.try_get::<i64, _>("grants_site_admin")? != 0,
    })
}

async fn get(conn: &mut AnyConnection, id: i64, at: i64) -> Result<RegistrationCode, ApiError> {
    let row=sqlx::query("SELECT id,label,profile_id,max_uses,uses,expires_at,revoked_at,created_at,created_by,source,grants_site_admin FROM registration_codes WHERE id=$1")
        .bind(id).fetch_optional(&mut *conn).await?.ok_or_else(not_found)?;
    Ok(details(&row, extras(conn, id).await?, at)?)
}

pub(super) async fn list(
    db: &Db,
    cursor: Option<&str>,
    at: i64,
) -> Result<RegistrationCodes, ApiError> {
    list_on(&mut *db.acquire().await?, cursor, at).await
}

async fn list_on(
    conn: &mut AnyConnection,
    cursor: Option<&str>,
    at: i64,
) -> Result<RegistrationCodes, ApiError> {
    let (group, before) = if let Some(raw) = cursor {
        let values = decode_cursor(raw, 2)?;
        (cursor_int(&values[0])?, cursor_int(&values[1])?)
    } else {
        (-1, i64::MAX)
    };
    let mut rows=sqlx::query("SELECT * FROM (
         SELECT id,label,profile_id,max_uses,uses,expires_at,revoked_at,created_at,created_by,source,grants_site_admin,
            CASE WHEN revoked_at IS NULL AND (max_uses IS NULL OR uses<max_uses) AND (expires_at IS NULL OR expires_at>$1)
            THEN CAST(0 AS BIGINT) ELSE CAST(1 AS BIGINT) END AS ended
         FROM registration_codes
        ) AS codes WHERE ended>$2 OR (ended=$2 AND id<$3) ORDER BY ended,id DESC LIMIT 51")
        .bind(at).bind(group).bind(before).fetch_all(&mut *conn).await?;
    let more = rows.len() > 50;
    rows.truncate(50);
    let mut servers = std::collections::HashMap::<i64, Vec<String>>::new();
    if !rows.is_empty() {
        let sql = format!(
            "SELECT code_id,server FROM registration_code_servers WHERE code_id IN ({}) ORDER BY code_id,server",
            crate::api::placeholders(1, rows.len())
        );
        let mut q = sqlx::query(sqlx::AssertSqlSafe(sql));
        for row in &rows {
            q = q.bind(row.try_get::<i64, _>("id")?);
        }
        for row in q.fetch_all(&mut *conn).await? {
            servers
                .entry(row.try_get(0)?)
                .or_default()
                .push(row.try_get(1)?);
        }
    }
    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        items.push(details(
            &row,
            servers
                .remove(&row.try_get::<i64, _>("id")?)
                .unwrap_or_default(),
            at,
        )?);
    }
    let next = items.last().filter(|_| more).map(|last| {
        encode_cursor(&[
            if last.status == "live" { "0" } else { "1" },
            &last.id.to_string(),
        ])
    });
    Ok(RegistrationCodes { items, next })
}

#[derive(Clone, Copy)]
pub(super) enum Issuer<'a> {
    Site(&'a Session),
    Console { admin: bool },
}

impl<'a> Issuer<'a> {
    fn name(self) -> Option<&'a str> {
        match self {
            Self::Site(a) => Some(&a.user.username),
            Self::Console { .. } => None,
        }
    }

    async fn audit(
        self,
        conn: &mut AnyConnection,
        action: &str,
        item: &RegistrationCode,
        at: i64,
    ) -> Result<(), ApiError> {
        let mut detail = json!({"id":item.id,"label":item.label,"profile_id":item.profile_id,"max_uses":item.max_uses,"expires_at":item.expires_at,"servers":item.servers,"grants_site_admin":item.grants_site_admin});
        match self {
            Self::Site(a) => {
                instance_audit::record_in(conn, &a.user.username, action, None, detail, at).await?
            }
            Self::Console { .. } => {
                detail["via"] = json!("console");
                instance_audit::record_cli(conn, action, None, detail, at).await?
            }
        }
        Ok(())
    }
}

// Serialize changes to terms and the live-code cap. A spend also takes the row
// lock through its UPDATE, so an edit cannot restore an earlier use count.
async fn lock(conn: &mut AnyConnection, issuer: Issuer<'_>) -> Result<(), ApiError> {
    crate::api::two_factor::requirements::hold_site_admins(conn).await?;
    crate::api::access_profiles::lock_profiles(conn).await?;
    if let Issuer::Site(session) = issuer {
        // The code derivation may have outlived the issuing session.
        check_admin(conn, session).await?;
    }
    Ok(())
}

async fn reserve(conn: &mut AnyConnection, at: i64, limit: i64) -> Result<(), ApiError> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM registration_codes WHERE revoked_at IS NULL
       AND (expires_at IS NULL OR expires_at>$1) AND (max_uses IS NULL OR uses<max_uses)",
    )
    .bind(at)
    .fetch_one(conn)
    .await?;
    if count >= limit {
        return Err(ApiError::limit(
            StatusCode::BAD_REQUEST,
            "The site has reached its limit for live registration codes.",
            &rchat_settings::items::REGISTRATION_CODES_LIVE_MAX,
        ));
    }
    Ok(())
}

async fn save_servers(
    conn: &mut AnyConnection,
    id: i64,
    servers: &[String],
) -> Result<(), ApiError> {
    sqlx::query("DELETE FROM registration_code_servers WHERE code_id=$1")
        .bind(id)
        .execute(&mut *conn)
        .await?;
    for key in servers {
        let added=sqlx::query("INSERT INTO registration_code_servers(code_id,server) SELECT $1,name FROM servers WHERE name=$2 AND COALESCE(password_hash,'')<>'!purging'")
            .bind(id).bind(key).execute(&mut *conn).await?.rows_affected();
        if added == 0 {
            return Err(ApiError::invalid("Choose an existing server.", "servers"));
        }
    }
    Ok(())
}

enum Write {
    Issue(String),
    Edit(i64),
}

async fn write(
    db: &Db,
    limit: i64,
    issuer: Issuer<'_>,
    kind: Write,
    terms: RegistrationTerms,
    at: i64,
) -> Result<RegistrationCode, ApiError> {
    let mut tx = db::begin_write(db).await?;
    lock(&mut tx, issuer).await?;
    let old_id = match &kind {
        Write::Issue(lookup) => {
            sqlx::query_scalar::<_, i64>("SELECT id FROM registration_codes WHERE lookup=$1")
                .bind(lookup)
                .fetch_optional(&mut *tx)
                .await?
        }
        Write::Edit(id) => Some(*id),
    };
    let old = if let Some(id) = old_id {
        sqlx::query("UPDATE registration_codes SET uses=uses WHERE id=$1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        Some(get(&mut tx, id, at).await?)
    } else {
        None
    };
    if let Some(old) = &old {
        if old.source == "file" {
            return Err(ApiError::invalid("Set in the config file", "code"));
        }
        if old.source != "site" || old.grants_site_admin || matches!(issuer, Issuer::Console { .. })
        {
            return Err(ApiError::invalid(
                "This code is managed in the server configuration or console.",
                "code",
            ));
        }
        if matches!(kind, Write::Edit(_)) && old.revoked_at.is_some() {
            return Err(ApiError::invalid("This code has been revoked.", "code"));
        }
    }
    let base = old.as_ref().filter(|_| matches!(kind, Write::Edit(_)));
    let label = terms
        .label
        .unwrap_or_else(|| base.and_then(|old| old.label.clone()))
        .map(|label| label.trim().to_owned())
        .filter(|s| !s.is_empty());
    if label
        .as_ref()
        .is_some_and(|l| l.chars().count() > 100 || l.chars().any(char::is_control))
    {
        return Err(ApiError::invalid(
            "Use a label of up to 100 characters.",
            "label",
        ));
    }
    let admin = matches!(issuer, Issuer::Console { admin: true });
    if admin {
        if crate::api::site_admins::policy(&mut tx, 1).await?.1 {
            return Err(ApiError::invalid("Set in the config file", "code"));
        }
        let current = crate::api::site_admins::settings_on(&mut tx).await?;
        if !matches!(
            current.registration,
            super::Registration::Open | super::Registration::Codes
        ) {
            return Err(ApiError::invalid(
                "Admin codes require open or code-based registration.",
                "code",
            ));
        }
    }
    let max = if admin {
        Some(1)
    } else {
        terms
            .max_uses
            .unwrap_or_else(|| base.map_or(Some(1), |old| old.max_uses))
    };
    let spent = old.as_ref().map_or(0, |c| c.uses);
    if max.is_some_and(|n| n <= 0 || n < spent || (n == spent && matches!(kind, Write::Issue(_)))) {
        return Err(ApiError::invalid(
            "Choose a positive limit greater than past uses, or another code.",
            "max_uses",
        ));
    }
    let expires = terms.expires_at.unwrap_or_else(|| {
        base.map_or_else(
            || {
                if admin {
                    Some(at + 86_400)
                } else if max == Some(1) {
                    Some(at + 604_800)
                } else {
                    None
                }
            },
            |old| old.expires_at,
        )
    });
    if expires.is_some_and(|expiry| expiry <= at) {
        return Err(ApiError::invalid(
            "Choose a future expiry time.",
            "expires_at",
        ));
    }
    let profile = terms
        .profile_id
        .unwrap_or_else(|| base.and_then(|old| old.profile_id));
    // An existing code can retain an archived profile. A new assignment must
    // be live and use the same NULL representation of Default as an account.
    let profile = match profile {
        Some(id) if base.and_then(|old| old.profile_id) == Some(id) => Some(id),
        other => crate::api::access_profiles::assignable(&mut tx, other).await?,
    };
    let mut servers = terms
        .servers
        .unwrap_or_else(|| base.map(|old| old.servers.clone()).unwrap_or_default());
    if servers.len() > 20 {
        return Err(ApiError::invalid("Choose up to twenty servers.", "servers"));
    }
    servers.sort_unstable();
    servers.dedup();
    let (_, allowed) = prepare_registration(&mut tx, profile, &[], &servers).await?;
    if servers.iter().any(|s| !allowed.contains(s)) {
        return Err(ApiError::invalid(
            "A selected server is outside this profile.",
            "servers",
        ));
    }
    if old.as_ref().is_none_or(|row| row.status != "live") && max.is_none_or(|n| n > spent) {
        reserve(&mut tx, at, limit).await?;
    }
    let source = match issuer {
        Issuer::Site(_) => "site",
        Issuer::Console { .. } => "console",
    };
    let (id, action) = match (old_id, kind) {
        (Some(id), kind) => {
            let used_up_at = max.filter(|n| *n == spent).map(|_| at);
            sqlx::query("UPDATE registration_codes SET label=$1,profile_id=$2,max_uses=$3,expires_at=$4,revoked_at=NULL,used_up_at=$5 WHERE id=$6")
                .bind(label).bind(profile).bind(max).bind(expires).bind(used_up_at).bind(id)
                .execute(&mut *tx).await?;
            (
                id,
                if matches!(kind, Write::Issue(_)) {
                    "registration.code_revive"
                } else {
                    "registration.code_update"
                },
            )
        }
        (None, Write::Issue(lookup)) => {
            let id=sqlx::query_scalar("INSERT INTO registration_codes(lookup,label,profile_id,max_uses,expires_at,created_by,created_at,source,grants_site_admin) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9) RETURNING id")
                .bind(lookup).bind(label).bind(profile).bind(max).bind(expires).bind(issuer.name()).bind(at).bind(source).bind(i64::from(admin))
                .fetch_one(&mut *tx).await?;
            (id, "registration.code_create")
        }
        (None, Write::Edit(_)) => return Err(not_found()),
    };
    save_servers(&mut tx, id, &servers).await?;
    let item = get(&mut tx, id, at).await?;
    issuer.audit(&mut tx, action, &item, at).await?;
    tx.commit().await?;
    Ok(item)
}

pub(super) async fn issue(
    db: &Db,
    limit: i64,
    issuer: Issuer<'_>,
    mut terms: RegistrationTerms,
    at: i64,
) -> Result<IssuedRegistrationCode, ApiError> {
    let secret = match terms.code.take() {
        Some(raw) if !raw.expose().trim().is_empty() => {
            Code::parse(raw.expose()).ok_or_else(|| {
                ApiError::invalid(
                    "Use four words from the list, or at least 12 characters.",
                    "code",
                )
            })?
        }
        _ => Code::generate().map_err(ApiError::internal)?,
    };
    let pepper = pepper(db).await?;
    let (lookup, code) = off_runtime(Work::Server, move || {
        let lookup = secret.lookup(&pepper).map_err(ApiError::internal)?;
        Ok::<_, ApiError>((
            hex::encode(lookup.stored()),
            Handed::new(secret.into_secret().to_string()),
        ))
    })
    .await??;
    let registration = write(db, limit, issuer, Write::Issue(lookup), terms, at).await?;
    Ok(IssuedRegistrationCode { code, registration })
}

pub(super) async fn revoke(db: &Db, issuer: Issuer<'_>, id: i64, at: i64) -> Result<(), ApiError> {
    let mut tx = db::begin_write(db).await?;
    lock(&mut tx, issuer).await?;
    let changed=sqlx::query("UPDATE registration_codes SET revoked_at=$1 WHERE id=$2 AND source<>'file' AND revoked_at IS NULL")
        .bind(at).bind(id).execute(&mut *tx).await?.rows_affected();
    let item = get(&mut tx, id, at).await?;
    if item.source == "file" {
        return Err(ApiError::invalid("Set in the config file", "code"));
    }
    if changed > 0 {
        issuer
            .audit(&mut tx, "registration.code_revoke", &item, at)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// List registration codes
///
/// Returns the current terms and lifetime counts without revealing any code.
#[utoipa::path(get,path="/api/v1/admin/registration_codes",tag="Admin",
    params(("cursor"=Option<String>,Query,description="Next page cursor")),
    responses((status=200,description="Up to fifty codes",body=RegistrationCodes),
    (status=400,description="Invalid cursor",body=ApiErrorBody),
    (status=401,description="A session is required",body=ApiErrorBody),
    (status=404,description="Not found",body=ApiErrorBody)), security(("bearer"=[])))]
pub(crate) async fn registration_codes(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Query(page): Query<Page>,
) -> Result<Json<RegistrationCodes>, ApiError> {
    SiteAdmin::of(session.user.clone())?;
    let mut tx = state.db.begin().await?;
    check_admin(&mut tx, &session).await?;
    let codes = list_on(&mut tx, page.cursor.as_deref(), state.clock.unix()).await?;
    tx.commit().await?;
    Ok(Json(codes))
}

/// Create a registration code
///
/// Shows the code once. Issuing the same text again keeps its original id and count.
#[utoipa::path(post,path="/api/v1/admin/registration_codes",tag="Admin",request_body=RegistrationTerms,
    responses((status=200,description="The issued code and its terms",body=IssuedRegistrationCode),
    (status=400,description="Invalid terms or a managed code",body=ApiErrorBody),
    (status=401,description="A session is required",body=ApiErrorBody),
    (status=404,description="Not found",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn create_registration_code(
    State(state): State<AppState>,
    AuthedSession(actor): AuthedSession,
    Json(terms): Json<RegistrationTerms>,
) -> Result<Json<IssuedRegistrationCode>, ApiError> {
    SiteAdmin::of(actor.user.clone())?;
    Ok(Json(
        issue(
            &state.db,
            state.limits.registration_codes_live_max,
            Issuer::Site(&actor),
            terms,
            state.clock.unix(),
        )
        .await?,
    ))
}

/// Inspect a registration code
///
/// Shows its terms and current status without revealing its text.
#[utoipa::path(get,path="/api/v1/admin/registration_codes/{id}",tag="Admin",
    params(("id"=i64,Path,description="Registration code id")),
    responses((status=200,description="Current terms",body=RegistrationCode),
    (status=401,description="A session is required",body=ApiErrorBody),
    (status=404,description="Not found",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn get_registration_code(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<i64>,
) -> Result<Json<RegistrationCode>, ApiError> {
    SiteAdmin::of(session.user.clone())?;
    let mut tx = state.db.begin().await?;
    check_admin(&mut tx, &session).await?;
    let code = get(&mut tx, id, state.clock.unix()).await?;
    tx.commit().await?;
    Ok(Json(code))
}

/// Edit a registration code
///
/// Uses the new terms for future registrations. Existing accounts retain their profiles.
#[utoipa::path(patch,path="/api/v1/admin/registration_codes/{id}",tag="Admin",request_body=RegistrationTerms,
    params(("id"=i64,Path,description="Registration code id")),
    responses((status=200,description="Updated terms",body=RegistrationCode),
    (status=400,description="Invalid terms or a managed code",body=ApiErrorBody),
    (status=401,description="A session is required",body=ApiErrorBody),
    (status=404,description="Not found",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn edit_registration_code(
    State(state): State<AppState>,
    AuthedSession(actor): AuthedSession,
    Path(id): Path<i64>,
    Json(terms): Json<RegistrationTerms>,
) -> Result<Json<RegistrationCode>, ApiError> {
    SiteAdmin::of(actor.user.clone())?;
    if terms.code.is_some() {
        return Err(ApiError::invalid(
            "Create a new code to use different text.",
            "code",
        ));
    }
    Ok(Json(
        write(
            &state.db,
            state.limits.registration_codes_live_max,
            Issuer::Site(&actor),
            Write::Edit(id),
            terms,
            state.clock.unix(),
        )
        .await?,
    ))
}

/// Revoke a registration code
///
/// Prevents new sign-ups with this code. Earlier accounts continue to work.
#[utoipa::path(post,path="/api/v1/admin/registration_codes/{id}/revoke",tag="Admin",
    params(("id"=i64,Path,description="Registration code id")),
    responses((status=200,description="Revoked",body=OkResp),
    (status=400,description="The server configuration manages the code",body=ApiErrorBody),
    (status=401,description="A session is required",body=ApiErrorBody),
    (status=404,description="Not found",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn revoke_registration_code(
    State(state): State<AppState>,
    AuthedSession(actor): AuthedSession,
    Path(id): Path<i64>,
) -> Result<Json<OkResp>, ApiError> {
    SiteAdmin::of(actor.user.clone())?;
    revoke(&state.db, Issuer::Site(&actor), id, state.clock.unix()).await?;
    Ok(ok())
}

/// List accounts created with a registration code
///
/// The history follows the account id. Deletion removes the account from the list without
/// refunding the use or reassigning it to anyone who later takes the same name.
#[utoipa::path(get,path="/api/v1/admin/registration_codes/{id}/accounts",tag="Admin",
    params(("id"=i64,Path,description="Registration code id"),("cursor"=Option<String>,Query,description="Next page cursor")),
    responses((status=200,description="Up to fifty accounts",body=RegistrationAccounts),
    (status=400,description="Invalid cursor",body=ApiErrorBody),
    (status=401,description="A session is required",body=ApiErrorBody),
    (status=404,description="Not found",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn registration_accounts(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<i64>,
    Query(page): Query<Page>,
) -> Result<Json<RegistrationAccounts>, ApiError> {
    SiteAdmin::of(session.user.clone())?;
    let mut conn = state.db.begin().await?;
    check_admin(&mut conn, &session).await?;
    let before = match page.cursor {
        Some(raw) => cursor_int(&decode_cursor(&raw, 1)?[0])?,
        None => i64::MAX,
    };
    sqlx::query("SELECT 1 FROM registration_codes WHERE id=$1")
        .bind(id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(not_found)?;
    let rows=sqlx::query("SELECT u.uid,u.username,r.created_at FROM registration_uses r JOIN users u ON u.uid=r.uid WHERE r.code_id=$1 AND r.uid<$2 AND u.password_hash<>'!purging' ORDER BY r.uid DESC LIMIT 51")
        .bind(id).bind(before).fetch_all(&mut *conn).await?;
    let more = rows.len() > 50;
    let mut items = Vec::new();
    for row in rows.into_iter().take(50) {
        items.push(RegistrationAccount {
            uid: row.try_get(0)?,
            username: row.try_get(1)?,
            created_at: row.try_get(2)?,
        });
    }
    let next = items
        .last()
        .filter(|_| more)
        .map(|last| encode_cursor(&[&last.uid.to_string()]));
    conn.commit().await?;
    Ok(Json(RegistrationAccounts { items, next }))
}
