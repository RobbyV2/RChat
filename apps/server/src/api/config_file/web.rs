use super::*;
use crate::api::{ApiErrorBody, Authed, admin::SiteAdmin};
use axum::{
    Json,
    extract::{Query, State},
};
use rchat_access_policy::Limit;

/// Counts of records whose values the operator controls through the configuration file.
#[derive(Default, Serialize, ToSchema)]
pub struct ConfigFileLocks {
    /// Settings supplied by the file, including settings for site administration.
    settings: i64,
    /// Access profiles managed by the file.
    profiles: i64,
    /// File-managed registration codes that have not been revoked.
    codes: i64,
    /// Accounts whose access policy or administrator role is locked by the file.
    accounts: i64,
}

/// Configuration source, last successful application and diagnostics on this server copy.
#[derive(Default, Serialize, ToSchema)]
pub struct ConfigFileView {
    /// Configured path, `RCHAT_CONFIG_TOML` for inline input, or null if neither is configured.
    path: Option<String>,
    /// Unix time in seconds of the last successful application, or null before the first one.
    applied_at: Option<i64>,
    /// Identifier of the server copy that applied the file, or null before the first application.
    applied_by: Option<String>,
    /// Errors from a failed check or reload. The previous configuration remains active.
    errors: Vec<String>,
    /// Non-fatal issues from the last application, including any retained locks without a file.
    warnings: Vec<String>,
    /// Username and account number pairs first linked by the last successful application.
    bindings: Vec<ConfigBinding>,
    /// Current counts of settings, profiles, codes and accounts managed through the file.
    locked: ConfigFileLocks,
}

/// The value an access profile sets for one per-account resource limit.
#[derive(Serialize, ToSchema)]
pub struct ConfigProfileLimit {
    /// Name of the access profile that sets the limit.
    profile: String,
    /// Configured amount in the same units as the corresponding instance limit.
    value: i64,
}

pub(crate) async fn profile_limits(
    db: &Db,
) -> sqlx::Result<HashMap<&'static str, Vec<ConfigProfileLimit>>> {
    let mut limits: HashMap<_, Vec<_>> = HashMap::new();
    for row in sqlx::query("SELECT p.name,v.key,v.value FROM profile_values v JOIN profiles p ON p.id=v.profile_id ORDER BY p.name_key")
        .fetch_all(db).await? {
        let key:String=row.try_get(1)?;
        let stored:String=row.try_get(2)?;
        if let Some(range)=Limit::ALL.iter().map(|id|id.spec()).find(|r|r.key==key)
            && let Ok(value)=stored.parse::<i64>() {
            limits.entry(range.env).or_default().push(ConfigProfileLimit {profile:row.try_get(0)?,value});
        }
    }
    Ok(limits)
}

pub(crate) async fn view(state: &AppState) -> sqlx::Result<ConfigFileView> {
    let rt = db::config_file(&state.db);
    let row = sqlx::query(
        "SELECT (SELECT COUNT(*) FROM settings WHERE source='file'),
                (SELECT COUNT(*) FROM profiles WHERE source='file'),
                (SELECT COUNT(*) FROM registration_codes WHERE source='file' AND revoked_at IS NULL),
                (SELECT COUNT(*) FROM users WHERE policy_locked=1 OR site_admin_locked=1),
                (SELECT COUNT(*) FROM site_domains WHERE source='file' AND state='active'),
                (SELECT COUNT(*) FROM placement_file_groups),
                (SELECT COUNT(*) FROM domain_handoff)"
    ).fetch_one(&state.db).await?;
    let domains: i64 = row.try_get(4)?;
    let groups: i64 = row.try_get(5)?;
    let handoff: i64 = row.try_get(6)?;
    let locked = ConfigFileLocks {
        settings: row.try_get(0)?,
        profiles: row.try_get(1)?,
        codes: row.try_get(2)?,
        accounts: row.try_get(3)?,
    };
    let pending = crate::api::upload_expiry::pending(&state.db).await?;
    let status = rt.status.lock().unwrap_or_else(|e| e.into_inner());
    let mut warnings = status.success.warnings.clone();
    if pending {
        warnings.push(crate::api::upload_expiry::PENDING_WARNING.to_owned());
    }
    if !rt.source.configured()
        && locked.settings
            + locked.profiles
            + locked.codes
            + locked.accounts
            + domains
            + groups
            + handoff
            > 0
    {
        warnings.push("No config file is set. The previous file still controls the saved settings. Export and review them before applying a replacement.".to_owned());
        if domains > 0 || handoff > 0 {
            warnings.push(format!(
                "An empty file would disable {domains} configured addresses, end their sessions and remove {handoff} sign-in pairs."
            ));
        }
    }
    Ok(ConfigFileView {
        path: rt.source.name(),
        applied_at: status.success.at,
        applied_by: status
            .success
            .at
            .map(|_| format!("copy-{:x}", state.hub.instance())),
        errors: status.errors.clone(),
        warnings,
        bindings: status.success.bindings.clone(),
        locked,
    })
}

/// Request a preview or apply the server's configured access file with confirmed account bindings.
#[derive(Deserialize, Default, ToSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ConfigReload {
    /// Preview validation and new account bindings without committing changes.
    check: bool,
    /// The exact bindings returned by a preview. Changed bindings need a new confirmation.
    bindings: Vec<ConfigBinding>,
}

/// Result of validating the configured file against the current database.
#[derive(Serialize, ToSchema)]
pub struct ConfigReloadResult {
    /// True when the transaction committed. A preview always returns false.
    applied: bool,
    /// Issues that did not prevent validation or application.
    warnings: Vec<String>,
    /// Newly matched accounts. Send this list unchanged to confirm a preview.
    bindings: Vec<ConfigBinding>,
}

async fn reload(state: &AppState, action: Action<'_>) -> anyhow::Result<ConfigReloadResult> {
    let runtime = db::config_file(&state.db);
    let applied = !matches!(action, Action::Check(_));
    let result = run(
        &state.db,
        &runtime.source,
        &runtime.seeds,
        &state.limits,
        &state.sso.config,
        action,
    )
    .await;
    let changes = match result {
        Ok(c) => c,
        Err(e) => {
            // Database details are for the process log, never the admin API.
            let message = if e.downcast_ref::<sqlx::Error>().is_some() {
                tracing::error!("config file transaction failed: {e}");
                "Could not apply the config file".to_owned()
            } else {
                e.to_string()
            };
            runtime
                .status
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .errors = message.lines().map(str::to_owned).collect();
            anyhow::bail!("{message}");
        }
    };
    let mut response = ConfigReloadResult {
        applied,
        warnings: changes.access.warnings.clone(),
        bindings: changes.access.bindings.clone(),
    };
    if applied {
        state.domains.reload(state).await?;
        crate::infrastructure::placement::live::refresh(state).await?;
        {
            let mut status = runtime.status.lock().unwrap_or_else(|e| e.into_inner());
            status.success = changes.access.clone();
            status.errors.clear();
        }
        if !changes.changes.is_empty() {
            Settings::forget(&state.db);
            crate::api::policy::Policy::forget(&state.db);
            crate::api::trust::settings::PowSettings::forget(&state.db);
        }
        if let Some(warning) = crate::api::controls::announce(state, changes).await {
            response.warnings.push(warning.to_owned());
        }
        crate::server_plugins::reloaded(state).await;
    }
    Ok(response)
}

#[cfg(unix)]
pub(crate) async fn hangup(state: &AppState) {
    if db::config_file(&state.db).source.configured()
        && let Err(e) = reload(state, Action::Apply).await
    {
        tracing::warn!("config file reload failed: {e}");
    }
}

/// Check or reload the access configuration
///
/// Set `check` to true for a preview. To apply it, send the returned `bindings` with
/// `check` false. A change to any binding cancels the transaction and requires a new preview.
/// The server reads its own configured source. Callers cannot select a path.
#[utoipa::path(post,path="/api/v1/admin/config/reload",tag="Admin",request_body=ConfigReload,
    responses((status=200,description="Validation result and new account bindings",body=ConfigReloadResult),
              (status=400,description="The file is invalid or its account bindings changed",body=ApiErrorBody),
              (status=404,description="Not found",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn admin_config_reload(
    State(state): State<AppState>,
    Authed(user): Authed,
    Json(req): Json<ConfigReload>,
) -> Result<Json<ConfigReloadResult>, ApiError> {
    let admin = SiteAdmin::of(user)?;
    ensure_admin(&mut *state.db.acquire().await?, admin.user()).await?;
    let action = if req.check {
        Action::Check(Some(admin.user()))
    } else {
        Action::Reload(admin.user(), &req.bindings)
    };
    reload(&state, action)
        .await
        .map(Json)
        .map_err(|e| ApiError::invalid(e.to_string(), "file"))
}

#[derive(Deserialize, utoipa::IntoParams)]
pub struct ConfigExportQuery {
    /// Include up to 10,000 accounts with explicit access or administration.
    #[serde(default)]
    users: bool,
}

/// Export the current access configuration
///
/// Downloads a TOML document containing settings, access profiles and live registration
/// codes created on the site or in the file. Each code appears only as its stored lookup.
/// Set `users` to true to include account assignments, exceptions and administrator roles.
#[utoipa::path(get,path="/api/v1/admin/config/export",tag="Admin",params(ConfigExportQuery),
    responses((status=200,description="TOML document",content_type="text/plain",body=String),
              (status=404,description="Not found",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn admin_config_export(
    State(state): State<AppState>,
    Authed(user): Authed,
    Query(q): Query<ConfigExportQuery>,
) -> Result<impl axum::response::IntoResponse, ApiError> {
    let admin = SiteAdmin::of(user)?;
    let mut tx = export::snapshot(&state.db).await?;
    ensure_admin(&mut tx, admin.user()).await?;
    let text = export::write(&mut tx, q.users).await?;
    tx.commit().await?;
    Ok((
        [
            (axum::http::header::CACHE_CONTROL, "no-store"),
            (
                axum::http::header::CONTENT_DISPOSITION,
                "attachment; filename=\"rchat.toml\"",
            ),
        ],
        text,
    ))
}
