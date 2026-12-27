use crate::api::reauth::SetupSession;
use crate::db::session_records as records;
pub use records::AddressPolicy;
pub(crate) use records::{
    RequestClient, SessionAddress, SignIn, apply_address_policy, assign_handles, issue, issue_with,
    record_use, reserve_id, with_client,
};

use axum::{
    Json,
    extract::{Path, Query, State},
    http::header,
    response::IntoResponse,
};
use serde::{Deserialize, Serialize};
use sqlx::{AnyConnection, Row};
use utoipa::{IntoParams, ToSchema};

use super::reauth::{self, AuthedSession, Purpose, ReAuthBody, Session};
use super::{ApiError, OkResp, access, cursor_int, decode_cursor, encode_cursor, ok, unauthorized};
use crate::db::secret_key;
use crate::db::sessions as store;
use crate::state::AppState;
use crate::ws::WsEvent;

/// Authentication method used to start a session.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SessionMethod {
    Password,
    Sso,
    BackupPhrase,
    /// Moved from another device of the account.
    DeviceMove,
    /// Approved from another signed-in device using a typed code.
    Device,
    /// Explicit sign-in from another verified domain on this site.
    Handoff,
    Unknown,
}

/// A client signed in to the requesting account.
#[derive(Serialize, ToSchema)]
pub struct AccountSession {
    /// Public session handle, independent of the bearer.
    id: String,
    /// This request uses the session.
    current: bool,
    /// Client family and platform reported at sign-in.
    client: String,
    /// Credential type used to sign in.
    method: SessionMethod,
    /// The session proved two distinct kinds of credentials to this instance.
    #[schema(required = false)]
    two_factor: bool,
    /// Name of the provider trusted for the second factor, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(required = false)]
    two_factor_by: Option<String>,
    /// Display name of the sign-in provider.
    provider: Option<String>,
    /// Sign-in time in Unix seconds.
    created_at: i64,
    /// Latest recorded foreground activity in Unix seconds.
    last_active_at: i64,
    /// Sign-in address or network, at the site's current retention level.
    first_address: Option<String>,
    /// Latest recorded address or network.
    last_address: Option<String>,
    /// Approximate location of the sign-in address from the site's local GeoIP file.
    first_location: Option<String>,
    /// Approximate location of the latest recorded address.
    last_location: Option<String>,
}

/// A new sign-in on this account that the requesting session can review.
#[derive(Serialize, ToSchema)]
pub struct SessionNotice {
    /// Name of the provider trusted for the second factor, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(required = false)]
    two_factor_by: Option<String>,
    /// Identifier to acknowledge when dismissing this notice.
    id: String,
    /// Client family and platform of the new session.
    client: String,
    /// Time of the new sign-in in Unix seconds.
    created_at: i64,
}

/// The sign-in alert visible to the requesting session.
#[derive(Serialize, ToSchema)]
pub struct NoticeResponse {
    /// Latest sign-in awaiting acknowledgement, if any.
    notice: Option<SessionNotice>,
}

/// A page of sessions belonging to the signed-in account.
#[derive(Serialize, ToSchema)]
pub struct SessionPage {
    /// Current session first, then most recently active sessions.
    sessions: Vec<AccountSession>,
    /// Continuation for the next page, if any.
    next_cursor: Option<String>,
    /// Latest sign-in awaiting acknowledgement on the requesting session.
    notice: Option<SessionNotice>,
}

#[derive(Deserialize, IntoParams)]
pub struct SessionQuery {
    /// Continuation returned by the preceding page.
    cursor: Option<String>,
}

/// Confirmation for signing out one client.
#[derive(Deserialize, Default, ToSchema)]
pub struct RevokeSession {
    /// Required to sign out another session. A phrase signs purpose `sign_out_sessions` and the session handle.
    reauth: Option<ReAuthBody>,
}

/// Proof of account ownership to sign out the other clients.
#[derive(Deserialize, ToSchema)]
pub struct SignOutOthers {
    /// A phrase signs purpose `sign_out_sessions` and context `*`.
    reauth: ReAuthBody,
    /// `true` also removes the end-to-end encryption access of the account's other devices.
    #[serde(default)]
    remove_e2ee: bool,
}

/// Acknowledge a particular sign-in alert.
#[derive(Deserialize, ToSchema)]
pub struct DismissSessionNotice {
    /// Identifier received with the displayed sign-in alert.
    id: String,
}

fn provider_name(state: &AppState, id: String) -> String {
    state
        .sso
        .provider(&id)
        .map_or(id, |p| p.config.name.clone())
}

struct Owner<'a> {
    account: &'a str,
    stored_key: String,
    notice: Option<SessionNotice>,
    born_after: i64,
    used_after: i64,
}

impl<'a> Owner<'a> {
    async fn open(
        conn: &mut AnyConnection,
        state: &AppState,
        session: &'a Session,
        write: bool,
    ) -> Result<Self, ApiError> {
        let (born_after, used_after) = state.limits.session_cutoffs(state.clock.unix());
        let account = &session.user.username;
        let stored_key = secret_key(&session.token);
        if write {
            let held = store::hold_account(
                conn,
                account,
                &session.user.password_hash,
                session.user.recovery_pub.as_deref(),
            )
            .await?;
            if held != 1 {
                return Err(unauthorized());
            }
        }
        let live = store::Live {
            account,
            token: &stored_key,
            born_after,
            used_after,
        };
        let row = store::notice(conn, &live, write)
            .await?
            .ok_or_else(unauthorized)?;
        let notice = match (
            row.try_get("notice_id")?,
            row.try_get("notice_client")?,
            row.try_get("notice_at")?,
        ) {
            (Some(id), Some(client), Some(created_at)) => Some(SessionNotice {
                id,
                client,
                two_factor_by: row
                    .try_get::<Option<String>, _>("notice_provider")?
                    .map(|id| provider_name(state, id)),
                created_at,
            }),
            _ => None,
        };
        Ok(Self {
            account,
            stored_key,
            notice,
            born_after,
            used_after,
        })
    }

    fn live(&self) -> store::Live<'_> {
        store::Live {
            account: self.account,
            token: &self.stored_key,
            born_after: self.born_after,
            used_after: self.used_after,
        }
    }

    async fn target(&self, conn: &mut AnyConnection, id: &str) -> Result<bool, ApiError> {
        let own = store::is_own(conn, &self.live(), id).await?;
        own.map(|current| current == 1)
            .ok_or_else(access::not_found)
    }
}

/// Recheck and hold the account and the initiating session through a security change.
pub(super) async fn hold_owner(
    conn: &mut AnyConnection,
    state: &AppState,
    session: &Session,
) -> Result<(), ApiError> {
    Owner::open(conn, state, session, true).await?;
    Ok(())
}

fn cursor(raw: Option<&str>) -> Result<Option<(i64, String)>, ApiError> {
    let Some(raw) = raw else { return Ok(None) };
    let invalid = || ApiError::invalid("Invalid cursor", "cursor");
    if raw.len() > 192 {
        return Err(invalid());
    }
    let fields = decode_cursor(raw, 3)?;
    if fields[0] != "sessions"
        || fields[2].len() != 32
        || !fields[2].bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(invalid());
    }
    Ok(Some((cursor_int(&fields[1])?, fields[2].clone())))
}

/// List signed-in clients
///
/// The current session comes first, followed by latest
/// activity. Follow `next_cursor` for subsequent pages of 50. Times are Unix seconds.
#[utoipa::path(get, path="/api/v1/me/sessions", tag="Account", params(SessionQuery), responses((status=200, description="Private account sessions and the requesting session's notice",body=SessionPage),(status=400,description="Invalid cursor",body=super::ApiErrorBody),(status=401,description="Sign in to view your sessions",body=super::ApiErrorBody)), security(("bearer"=[])))]
pub(crate) async fn account_sessions(
    State(state): State<AppState>,
    SetupSession(session): SetupSession,
    Query(query): Query<SessionQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let after = cursor(query.cursor.as_deref())?;
    let mut conn = state.db.acquire().await?;
    let owner = Owner::open(&mut conn, &state, &session, false).await?;
    if store::any_without_handle(&mut conn, owner.account).await? {
        assign_handles(&mut conn, Some(owner.account)).await?;
    }
    let mode = store::address_policy(&mut conn).await?;
    let mode = AddressPolicy::parse(&mode);
    let rows = store::listed(
        &mut conn,
        &owner.live(),
        after.as_ref().map(|c| (c.0, c.1.as_str())),
    )
    .await?;
    let more = rows.len() > 50;
    let mut sessions = Vec::with_capacity(rows.len().min(50));
    for row in rows.into_iter().take(50) {
        let show = |exact, network| -> sqlx::Result<(Option<String>, Option<String>)> {
            let raw: Option<String> = row.try_get(exact)?;
            let mask: Option<String> = row.try_get(network)?;
            Ok(
                match SessionAddress::owner(mode, raw.as_deref(), mask.as_deref()) {
                    Some(address) => {
                        let (text, location) = address.present(state.session_locations.as_deref());
                        (Some(text), location)
                    }
                    None => (None, None),
                },
            )
        };
        let (first_address, first_location) = show("first_address", "first_network")?;
        let (last_address, last_location) = show("last_address", "last_network")?;
        let provider: Option<String> = row.try_get("sso_provider")?;
        let method: Option<String> = row.try_get("sign_in_method")?;
        let method = match (method.as_deref(), &provider) {
            (Some("password"), _) => SessionMethod::Password,
            (Some("backup_phrase"), _) => SessionMethod::BackupPhrase,
            (Some("device_move"), _) => SessionMethod::DeviceMove,
            (Some("device"), _) => SessionMethod::Device,
            (Some("handoff"), _) => SessionMethod::Handoff,
            (Some("sso"), _) | (None, Some(_)) => SessionMethod::Sso,
            _ => SessionMethod::Unknown,
        };
        sessions.push(AccountSession {
            id: row.try_get("session_id")?,
            current: row.try_get::<i64, _>("current_row")? == 1,
            client: row
                .try_get::<Option<String>, _>("client_label")?
                .unwrap_or_else(|| "Unknown client".into()),
            method,
            two_factor: row
                .try_get::<Option<String>, _>("amr")?
                .is_some_and(|amr| amr.split(',').any(|method| method == "mfa")),
            two_factor_by: row
                .try_get::<Option<String>, _>("sso_two_factor")?
                .and(provider.clone())
                .map(|id| provider_name(&state, id)),
            provider: provider.map(|id| provider_name(&state, id)),
            created_at: row.try_get("created_at")?,
            last_active_at: row.try_get("activity")?,
            first_address,
            last_address,
            first_location,
            last_location,
        });
    }
    let next_cursor = sessions
        .last()
        .filter(|_| more)
        .map(|s| encode_cursor(&["sessions", &s.last_active_at.to_string(), &s.id]));
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(SessionPage {
            sessions,
            next_cursor,
            notice: owner.notice,
        }),
    ))
}

/// Get the sign-in notice
///
/// Returns the newest undismissed sign-in notice for the requesting session.
#[utoipa::path(get,path="/api/v1/me/sessions/notice",tag="Account",responses((status=200,body=NoticeResponse,description="This session's sign-in notice"),(status=401,body=super::ApiErrorBody,description="Sign in first")),security(("bearer"=[])))]
pub(crate) async fn session_notice(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
) -> Result<impl IntoResponse, ApiError> {
    let mut conn = state.db.acquire().await?;
    let owner = Owner::open(&mut conn, &state, &session, false).await?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(NoticeResponse {
            notice: owner.notice,
        }),
    ))
}

/// Dismiss a sign-in notice
///
/// Acknowledges the displayed alert for this session. A newer notice remains available.
#[utoipa::path(post,path="/api/v1/me/sessions/notice/dismiss",tag="Account",request_body=DismissSessionNotice,responses((status=200,body=OkResp,description="Dismissal recorded"),(status=401,body=super::ApiErrorBody,description="Sign in first")),security(("bearer"=[])))]
pub(crate) async fn dismiss_session_notice(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Json(req): Json<DismissSessionNotice>,
) -> Result<Json<OkResp>, ApiError> {
    let mut tx = state.db.begin().await?;
    let owner = Owner::open(&mut tx, &state, &session, true).await?;
    let updated = store::dismiss_notice(&mut tx, &owner.live(), &req.id).await?;
    tx.commit().await?;
    if updated != 0 {
        changed(&state, owner.account);
    }
    Ok(ok())
}

/// Sign out a session
///
/// Signing out another client requires confirmation. For a phrase, sign
/// purpose `sign_out_sessions` and the target handle. Other accounts' handles give 404.
#[utoipa::path(delete,path="/api/v1/me/sessions/{id}",tag="Account",params(("id"=String,Path,description="Public session handle")),request_body=RevokeSession,responses((status=200,body=OkResp,description="Session signed out"),(status=401,body=super::ApiErrorBody,description="Sign in or confirm this change"),(status=404,body=super::ApiErrorBody,description="Unknown session")),security(("bearer"=[])))]
pub(crate) async fn revoke_session(
    State(state): State<AppState>,
    SetupSession(session): SetupSession,
    Path(id): Path<String>,
    body: Option<Json<RevokeSession>>,
) -> Result<Json<OkResp>, ApiError> {
    {
        let mut conn = state.db.acquire().await?;
        let owner = Owner::open(&mut conn, &state, &session, false).await?;
        if !owner.target(&mut conn, &id).await? {
            drop(conn);
            let proof = body
                .and_then(|Json(b)| b.reauth)
                .ok_or_else(|| access::refused_login(access::Login::ConfirmSignOut))?;
            reauth::check(
                &state,
                &session,
                proof.try_into()?,
                Purpose::SignOutSessions { target: id.clone() },
            )
            .await?;
        }
    }
    let mut tx = state.db.begin().await?;
    let owner = Owner::open(&mut tx, &state, &session, true).await?;
    let count = store::end(&mut tx, owner.account, &id).await?;
    if count == 0 {
        return Err(access::not_found());
    }
    tx.commit().await?;
    revoked(&state, owner.account);
    Ok(ok())
}

/// Sign out the other sessions
///
/// Keeps the requesting client signed in. Confirm with the account's password, words,
/// backup phrase or fresh identity provider proof. A phrase signs `sign_out_sessions` and `*`.
#[utoipa::path(post,path="/api/v1/me/sessions/sign_out_others",tag="Account",request_body=SignOutOthers,responses((status=200,body=OkResp,description="Other sessions signed out"),(status=401,body=super::ApiErrorBody,description="Sign in or confirm this change")),security(("bearer"=[])))]
pub(crate) async fn sign_out_others(
    State(state): State<AppState>,
    SetupSession(session): SetupSession,
    Json(req): Json<SignOutOthers>,
) -> Result<Json<OkResp>, ApiError> {
    reauth::check(
        &state,
        &session,
        req.reauth.try_into()?,
        Purpose::SignOutSessions {
            target: "*".to_string(),
        },
    )
    .await?;
    let mut tx = state.db.begin().await?;
    let owner = Owner::open(&mut tx, &state, &session, true).await?;
    crate::db::accounts::end_other_sessions(&mut tx, owner.account, &owner.stored_key).await?;
    tx.commit().await?;
    revoked(&state, owner.account);
    if req.remove_e2ee {
        let own = crate::api::e2ee::device_of_token(&state.db, &session.token).await?;
        crate::e2ee::sessions::revoke_others(&state, owner.account, own.as_deref()).await?;
    }
    crate::e2ee::sessions::ended(&state).await;
    Ok(ok())
}

pub(crate) fn changed(state: &AppState, username: &str) {
    state.hub.broadcast(WsEvent::SessionsChanged {
        username: username.to_string(),
    });
}

pub(crate) fn revoked(state: &AppState, username: &str) {
    state.hub.broadcast(WsEvent::TokensRevoked {
        username: username.to_string(),
    });
}

#[cfg(test)]
mod tests;
