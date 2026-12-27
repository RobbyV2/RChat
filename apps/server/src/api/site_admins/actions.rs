//! Elevated account management requires a fresh proof tied to the target uid.
//! The account and actor are checked again under the same lock as revocation.

use super::{check_admin, check_minimum, confirm, settings_on};
use crate::api::access::not_found;
use crate::api::admin::{PurgeKind, SiteAdmin, hide_user_in};
use crate::api::reauth::{AuthedSession, ReAuthBody};
use crate::api::temp_passwords::{Issued, Issuer, Prepared};
use crate::api::two_factor::{notices, requirements};
use crate::api::{ApiError, ApiErrorBody, auth, instance_audit, staff_audit};
use crate::db;
use crate::state::AppState;
use crate::ws::WsEvent;
use axum::Json;
use axum::extract::{Path, State};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::ToSchema;

/// Account action requiring another administrator's confirmation. A ban also reserves the username.
#[derive(Clone, Copy, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SiteAdminOperation {
    TempPassword,
    SignOut,
    Delete,
    Ban,
}

/// A change to another administrator's account, confirmed by the caller.
#[derive(Deserialize, ToSchema)]
pub struct SiteAdminAction {
    /// Choose `temp_password` to reset the password, `sign_out` to end sessions, or `delete` or `ban` to remove the account.
    action: SiteAdminOperation,
    /// The caller's proof. A phrase proof uses purpose `site_admins` and the target uid as context.
    reauth: ReAuthBody,
}

/// A completed administrator account action. Only a password reset returns a credential.
#[derive(Serialize, ToSchema)]
pub struct SiteAdminResult {
    /// Only for a temporary password reset. Never returned again.
    #[serde(skip_serializing_if = "Option::is_none")]
    password: Option<Issued>,
}

/// Change another administrator's account
///
/// Requires confirmation for the target account number and a current administrator session.
#[utoipa::path(post, path="/api/v1/admin/site_admins/{username}/actions", tag="Admin",
    operation_id="admin_site_action", params(("username"=String, Path, description="Case-insensitive username of the other administrator whose account will change")),
    request_body=SiteAdminAction, responses(
        (status=200,description="Account updated",body=SiteAdminResult),
        (status=400,description="Invalid action or confirmation",body=ApiErrorBody),
        (status=401,description="Confirmation failed",body=ApiErrorBody),
        (status=404,description="Not available",body=ApiErrorBody),
        (status=409,description="The site needs another usable administrator",body=ApiErrorBody)
    ), security(("bearer"=[])))]
pub(crate) async fn manage(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(username): Path<String>,
    Json(input): Json<SiteAdminAction>,
) -> Result<Json<SiteAdminResult>, ApiError> {
    SiteAdmin::of(session.user.clone())?;
    let name = username.to_lowercase();
    let actor = &session.user.username;
    if name == *actor {
        return Err(ApiError::invalid(
            "Choose another administrator.",
            "username",
        ));
    }
    let uid = confirm(&state, &session, &name, input.reauth).await?;
    let prepared = match input.action {
        SiteAdminOperation::TempPassword => Some(Prepared::new().await?),
        _ => None,
    };
    let mut tx = db::begin_write(&state.db).await?;
    requirements::hold_site_admins(&mut tx).await?;
    check_admin(&mut tx, &session).await?;
    if db::temp_password(&mut *tx, actor).await?.is_some() {
        return Err(not_found());
    }
    let locked = sqlx::query_scalar::<_, i64>(
        "SELECT site_admin_locked FROM users WHERE username=$1 AND uid=$2
         AND is_site_admin<>0 AND password_hash<>'!purging'",
    )
    .bind(&name)
    .bind(uid)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_found)?;
    let now = state.clock.unix();
    let (password, notice) = match input.action {
        SiteAdminOperation::TempPassword => {
            let settings = settings_on(&mut tx).await?;
            let issued = prepared
                .expect("prepared for password reset")
                .apply(
                    &mut tx,
                    &name,
                    Issuer::Account(actor),
                    settings.temp_password_hours,
                    now,
                )
                .await?;
            check_minimum(&mut tx, &state).await?;
            (Some(issued), notices::Security::AdminPasswordReset)
        }
        SiteAdminOperation::SignOut => {
            let ended = auth::end_sessions(&mut tx, &name, None, now).await?;
            instance_audit::record_in(
                &mut tx,
                actor,
                "user.sign_out",
                Some(&name),
                json!({"sessions":ended,"uid":uid}),
                now,
            )
            .await?;
            (None, notices::Security::AdminSignOut)
        }
        SiteAdminOperation::Delete | SiteAdminOperation::Ban => {
            if locked != 0 {
                return Err(ApiError::invalid("Set in the config file", "username"));
            }
            let (kind, action) = if matches!(input.action, SiteAdminOperation::Ban) {
                (PurgeKind::Ban, "user.ban")
            } else {
                (PurgeKind::User, "user.delete")
            };
            let hidden = hide_user_in(&mut tx, &name, kind, now).await?;
            check_minimum(&mut tx, &state).await?;
            staff_audit::p2p_purge_in(&mut tx, actor, &name, hidden.p2p_held(), now).await?;
            instance_audit::record_in(&mut tx, actor, action, Some(&name), json!({"uid":uid}), now)
                .await?;
            tx.commit().await?;
            state.protection_counts.invalidate().await;
            hidden.finish(&state).await;
            return Ok(Json(SiteAdminResult { password: None }));
        }
    };
    let notice = notices::write(&mut tx, &name, notice).await?;
    tx.commit().await?;
    state.protection_counts.invalidate().await;
    notice.send(&state);
    state
        .hub
        .broadcast(WsEvent::TokensRevoked { username: name });
    Ok(Json(SiteAdminResult { password }))
}
