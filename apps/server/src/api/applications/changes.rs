//! A proposal stores one change, never the old settings object. Applying a vote
//! therefore cannot undo an unrelated edit made while the vote was open.
use super::proposals::{ApplicationOutcome, Command, submit};
use super::*;
use rchat_identity::owners::Change;

/// A single setting to change. Owners vote on changes that expand access.
#[derive(Serialize, Deserialize, ToSchema)]
#[serde(tag = "change", rename_all = "snake_case", deny_unknown_fields)]
pub enum ApplicationEdit {
    Description {
        /// Public application description of up to 500 characters.
        description: Option<String>,
    },
    Name {
        /// Public application name with 2 to 32 visible characters.
        name: String,
    },
    IconColor {
        /// Six-digit hex color for the generated icon, including the leading hash.
        icon_color: Option<String>,
    },
    Links {
        /// HTTPS address of the application home page.
        homepage_url: Option<String>,
        /// HTTPS address of the privacy policy.
        privacy_url: Option<String>,
        /// HTTPS address of the terms of use.
        terms_url: Option<String>,
    },
    LoginUri {
        /// HTTPS endpoint where the application starts a sign-in.
        initiate_login_uri: Option<String>,
    },
    AddRedirect {
        /// Exact sign-in callback address.
        uri: String,
    },
    RemoveRedirect {
        /// Exact sign-in callback address.
        uri: String,
    },
    Logout {
        /// Up to ten exact addresses to return to after sign-out.
        post_logout_uris: Vec<String>,
        /// HTTPS endpoint that accepts sign-out notifications.
        backchannel_uri: Option<String>,
        /// Whether a sign-out notification must identify the provider session.
        backchannel_session: bool,
    },
    AddScope {
        /// Permission name in the site catalog.
        scope: String,
        /// Whether the person may leave the permission unticked.
        optional: bool,
    },
    RemoveScope {
        /// Permission name in the site catalog.
        scope: String,
    },
    SignIn {
        /// Either `public` or `confidential`. Only confidential clients use secrets.
        client_type: String,
        /// Supported flows from `authorization_code`, `refresh_token` and `device_code`.
        grant_types: Vec<String>,
        /// Whether the client must push authorization requests before redirecting.
        require_par: bool,
        /// ID token signature algorithm, `RS256` by default or `ES256`.
        id_token_alg: String,
    },
    SubjectGroup {
        /// Client id of another application all owners also own, or this client id to separate it.
        application: String,
    },
    Pause,
    Resume,
}

impl ApplicationEdit {
    pub(super) fn kind(&self) -> Change {
        match self {
            Self::Description { .. } => Change::Description,
            Self::Name { .. } => Change::Name,
            Self::IconColor { .. } => Change::Icon,
            Self::Links { .. } => Change::Links,
            Self::LoginUri { .. } => Change::LoginUri,
            Self::AddRedirect { .. } => Change::RedirectAdd,
            Self::RemoveRedirect { .. } => Change::RedirectRemove,
            Self::Logout { .. } => Change::LogoutUri,
            Self::AddScope { .. } => Change::ScopeAdd,
            Self::RemoveScope { .. } => Change::ScopeRemove,
            Self::SignIn { .. } => Change::ClientType,
            Self::SubjectGroup { .. } => Change::SubjectGroup,
            Self::Pause => Change::Pause,
            Self::Resume => Change::Resume,
        }
    }

    /// Validate both when the change is proposed and when it is applied.
    pub(super) fn edited(&self, row: &AnyRow) -> Result<ApplicationSettings, ApiError> {
        if row.try_get::<String, _>("source")? == "cimd"
            && matches!(
                self,
                Self::AddRedirect { .. }
                    | Self::SignIn { .. }
                    | Self::LoginUri { .. }
                    | Self::Logout { .. }
            )
        {
            return Err(conflict(
                "These sign-in details come from the service's published description",
            ));
        }
        let mut app = ApplicationSettings::from_row(row)?;
        match self {
            Self::Description { description } => app.description.clone_from(description),
            Self::Name { name } => app.name.clone_from(name),
            Self::IconColor { icon_color } => app.icon_color.clone_from(icon_color),
            Self::Links {
                homepage_url,
                privacy_url,
                terms_url,
            } => {
                app.homepage_url.clone_from(homepage_url);
                app.privacy_url.clone_from(privacy_url);
                app.terms_url.clone_from(terms_url);
            }
            Self::LoginUri { initiate_login_uri } => {
                app.initiate_login_uri.clone_from(initiate_login_uri)
            }
            Self::AddRedirect { uri } => {
                if app.redirect_uris.contains(uri) {
                    return Err(conflict("This address is already registered"));
                }
                app.redirect_uris.push(uri.clone());
            }
            Self::RemoveRedirect { uri } => {
                if !app.redirect_uris.contains(uri) {
                    return Err(not_found());
                }
                app.redirect_uris.retain(|s| s != uri);
            }
            Self::Logout {
                post_logout_uris,
                backchannel_uri,
                backchannel_session,
            } => {
                app.post_logout_uris.clone_from(post_logout_uris);
                app.backchannel_uri.clone_from(backchannel_uri);
                app.backchannel_session = *backchannel_session;
            }
            Self::AddScope { scope, optional } => {
                if !app.scopes.contains(scope) {
                    app.scopes.push(scope.clone());
                }
                app.optional_scopes.retain(|s| s != scope);
                if *optional {
                    app.optional_scopes.push(scope.clone());
                }
            }
            Self::RemoveScope { scope } => {
                if !app.scopes.contains(scope) {
                    return Err(not_found());
                }
                app.scopes.retain(|s| s != scope);
                app.optional_scopes.retain(|s| s != scope);
            }
            Self::SignIn {
                client_type,
                grant_types,
                require_par,
                id_token_alg,
            } => {
                app.client_type.clone_from(client_type);
                app.grant_types.clone_from(grant_types);
                app.require_par = *require_par;
                app.id_token_alg.clone_from(id_token_alg);
            }
            Self::Pause => {
                if row.try_get::<Option<i64>, _>("paused_at")?.is_some() {
                    return Err(conflict("This application is already paused"));
                }
            }
            Self::Resume => {
                if row.try_get::<Option<String>, _>("paused_by")?.as_deref() != Some("owner") {
                    return Err(conflict("Only a pause made by an owner can be lifted here"));
                }
            }
            Self::SubjectGroup { .. } => {}
        }
        // Leaving an approved permission in place must not block unrelated
        // changes while the site switch is off. Every addition requires both.
        let adding_admin = matches!(self, Self::AddScope{scope,..} if scope=="admin");
        let adding_encrypted =
            matches!(self,Self::AddScope{scope,..} if scope.starts_with("encrypted."));
        app.validate_edit(
            !adding_admin
                || (row.try_get::<i64, _>("may_ask_admin")? != 0
                    && row.try_get::<String, _>("admin_scope")? == "1"),
            !adding_encrypted || row.try_get::<i64, _>("encrypted_scope")? == 1,
        )?;
        if let Self::RemoveScope { scope } = self
            && app.scopes.contains(scope)
        {
            return Err(ApiError::invalid(
                "This permission is required by the application",
                "scope",
            ));
        }
        Ok(app)
    }

    pub(super) async fn apply(
        &self,
        conn: &mut AnyConnection,
        row: &AnyRow,
        uid: i64,
        now: i64,
    ) -> Result<(), ApiError> {
        let id: String = row.try_get("id")?;
        let app = self.edited(row)?;
        match self {
            Self::Pause => {
                sqlx::query("UPDATE applications SET paused_at=$1,paused_by='owner' WHERE id=$2")
                    .bind(now)
                    .bind(&id)
                    .execute(&mut *conn)
                    .await?;
                crate::e2ee::application::disable(conn, Some(&id), None, now).await?;
                restores::record(conn, &id, uid, now, restores::RemovedSetting::Pause).await?;
            }
            Self::Resume => {
                sqlx::query("UPDATE applications SET paused_at=NULL,paused_by=NULL WHERE id=$1")
                    .bind(&id)
                    .execute(&mut *conn)
                    .await?;
                restores::retire(conn, &id, now, &restores::RemovedSetting::Pause).await?;
            }
            Self::RemoveRedirect { uri } => {
                restores::record(
                    conn,
                    &id,
                    uid,
                    now,
                    restores::RemovedSetting::Redirect { uri: uri.clone() },
                )
                .await?;
            }
            Self::AddRedirect { uri } => {
                restores::retire(
                    conn,
                    &id,
                    now,
                    &restores::RemovedSetting::Redirect { uri: uri.clone() },
                )
                .await?;
            }
            Self::RemoveScope { scope } => {
                let optional = settings::list(row.try_get("optional_scopes")?)?.contains(scope);
                restores::record(
                    conn,
                    &id,
                    uid,
                    now,
                    restores::RemovedSetting::Scope {
                        scope: scope.clone(),
                        optional,
                    },
                )
                .await?;
                narrow_grants(conn, &id, scope, now).await?;
            }
            Self::AddScope { scope, .. } => {
                for optional in [true, false] {
                    restores::retire(
                        conn,
                        &id,
                        now,
                        &restores::RemovedSetting::Scope {
                            scope: scope.clone(),
                            optional,
                        },
                    )
                    .await?;
                }
            }
            Self::Name { name } => names::reserve(conn, &id, name, now).await?,
            Self::SignIn { client_type, .. } if client_type == "public" => {
                sqlx::query("UPDATE application_secrets SET revoked_at=$1 WHERE app_id=$2 AND revoked_at IS NULL")
                    .bind(now).bind(&id).execute(&mut *conn).await?;
            }
            Self::SubjectGroup { application } => {
                // The group is the other application's own id. Neither an arbitrary
                // client id nor a chain to an unrelated third party is allowed.
                let result=sqlx::query("UPDATE applications SET subject_group=$2 WHERE id=$1 AND (
                    id=$2 OR (EXISTS (SELECT 1 FROM applications other WHERE other.id=$2 AND other.kind='oauth' AND other.deleted_at IS NULL
                        AND other.subject_group=other.id AND other.subject_key_v=applications.subject_key_v)
                    AND NOT EXISTS(SELECT 1 FROM application_members m WHERE m.app_id=$1 AND m.role='owner' AND m.state<>'invited'
                         AND NOT EXISTS(SELECT 1 FROM application_members n WHERE n.app_id=$2 AND n.uid=m.uid AND n.seat=m.seat AND n.role='owner' AND n.state='active'))))")
                    .bind(&id).bind(application).execute(&mut *conn).await?;
                if result.rows_affected() != 1 {
                    return Err(not_found());
                }
            }
            _ => {}
        }
        store_settings(conn, &id, &app).await
    }
}

/// A permission restored later is available to ask for again. It must never
/// silently come back on a previously issued token.
pub(crate) async fn narrow_grants(
    conn: &mut AnyConnection,
    id: &str,
    scope: &str,
    now: i64,
) -> Result<(), ApiError> {
    if scope == "encrypted.read" {
        crate::e2ee::application::disable(conn, Some(id), None, now).await?;
    }
    let rows: Vec<(i64, String)> =
        sqlx::query_as("SELECT id,scopes FROM grants WHERE app_id=$1 AND revoked_at IS NULL")
            .bind(id)
            .fetch_all(&mut *conn)
            .await?;
    for (grant, scopes) in rows {
        let reduced = scopes
            .split_ascii_whitespace()
            .filter(|s| *s != scope)
            .collect::<Vec<_>>()
            .join(" ");
        if reduced != scopes {
            let result=sqlx::query("UPDATE grants SET scopes=$1,updated_at=$2 WHERE id=$3 AND scopes=$4 AND revoked_at IS NULL")
                .bind(&reduced).bind(now).bind(grant).bind(scopes).execute(&mut *conn).await?;
            if result.rows_affected() != 1 {
                return Err(conflict("A grant changed. Try again"));
            }
            crate::api::grants::narrow_tokens(conn, grant, &reduced).await?;
        }
    }
    Ok(())
}

/// Apply one setting change or propose it to fellow owners
///
/// An owner can remove a permission or redirect alone. Adding one requires
/// agreement. A developer can edit the description.
#[utoipa::path(patch,path="/api/v1/applications/{id}",tag="Applications",request_body=ApplicationEdit,params(("id"=String,Path,description="Client identifier")),responses(
    (status=200,body=ApplicationOutcome,description="Change applied or proposed"),
    (status=400,body=ApiErrorBody,description="Invalid settings"),
    (status=403,body=ApiErrorBody,description="This role cannot make the change"),
    (status=404,body=ApiErrorBody,description="No such application for this account"),
    (status=409,body=ApiErrorBody,description="The setting changed or a name is taken")
),security(("bearer"=[])))]
pub(crate) async fn edit_application(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<String>,
    Json(mut edit): Json<ApplicationEdit>,
) -> Result<Private<ApplicationOutcome>, ApiError> {
    if let ApplicationEdit::Name { name } = &mut edit {
        *name = names::check(&state, name).await?;
    }
    submit(&state, &session, &id, Command::Edit { edit }).await
}

/// Delete an application and revoke its grants
///
/// Applications with several owners require agreement. A deleted client id is
/// never reused, and its former name stays reserved for 30 days.
#[utoipa::path(delete,path="/api/v1/applications/{id}",tag="Applications",params(("id"=String,Path,description="Client identifier")),responses(
    (status=200,body=ApplicationOutcome,description="Deleted or proposed for deletion"),
    (status=403,body=ApiErrorBody,description="Only owners can delete an application"),
    (status=404,body=ApiErrorBody,description="No such application for this account")
),security(("bearer"=[])))]
pub(crate) async fn delete_application(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<String>,
) -> Result<Private<ApplicationOutcome>, ApiError> {
    submit(&state, &session, &id, Command::Delete).await
}

pub(super) async fn delete(conn: &mut AnyConnection, id: &str, now: i64) -> Result<(), ApiError> {
    crate::api::oauth::backchannel::remove_app(conn, id, now).await?;
    crate::e2ee::application::disable(conn, Some(id), None, now).await?;
    for sql in [
        "UPDATE applications SET deleted_at=$1 WHERE id=$2",
        "UPDATE grant_tokens SET revoked_at=$1 WHERE grant_id IN (SELECT id FROM grants WHERE app_id=$2) AND revoked_at IS NULL",
        "UPDATE grants SET revoked_at=$1, ended_reason='removed' WHERE app_id=$2 AND revoked_at IS NULL",
        "UPDATE application_secrets SET revoked_at=$1 WHERE app_id=$2 AND revoked_at IS NULL",
        "UPDATE application_proposals SET status='stale',closed_at=$1 WHERE app_id=$2 AND status='open'",
    ] {
        sqlx::query(sql)
            .bind(now)
            .bind(id)
            .execute(&mut *conn)
            .await?;
    }
    sqlx::query("DELETE FROM cimd_documents WHERE url=$1 AND adopted_by IS NOT NULL")
        .bind(id)
        .execute(&mut *conn)
        .await?;
    for sql in [
        "DELETE FROM application_seats WHERE app_id=$1",
        "DELETE FROM proxy_sessions WHERE app_id=$1",
        "DELETE FROM proxy_hosts WHERE app_id=$1",
        "DELETE FROM proxy_rule_accounts WHERE app_id=$1",
        "DELETE FROM application_endorsements WHERE app_id=$1",
    ] {
        sqlx::query(sql).bind(id).execute(&mut *conn).await?;
    }
    sqlx::query("DELETE FROM application_icons WHERE app_id=$1")
        .bind(id)
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        "UPDATE application_name_keys SET held_until=$1 WHERE app_id=$2 AND held_until IS NULL",
    )
    .bind(now + 30 * 86400)
    .bind(id)
    .execute(conn)
    .await?;
    Ok(())
}
