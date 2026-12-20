//! One-time sign-in grants: the old device asks its site for one per account, bound to the
//! pairing's key for that account, and the new device redeems it for a session of its own.

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rchat_crypto::pairing;
use rchat_crypto::sig::VerifyingKey;
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::ToSchema;

use crate::api::access::moves::{self, MoveGrantRight};
use crate::api::access::not_found;
use crate::api::auth::{AuthResp, me_payload, new_token};
use crate::api::instance::Peer;
use crate::api::rare::{self, Rare};
use crate::api::reauth::AuthedSession;
use crate::api::{ApiError, ApiErrorBody, Authed, OkResp, instance_audit, ok, sessions};
use crate::db::secret_key;
use crate::state::AppState;

/// What the old device binds a grant to.
#[derive(Deserialize, ToSchema)]
pub struct NewMoveGrant {
    /// The verifying key that redeems the grant: base64url of an `h1` key with its suite id.
    pub redeem_key: String,
    /// The pairing tag for this account: base64url of 32 bytes.
    pub pairing: String,
}

/// A sign-in grant for the new device.
#[derive(Serialize, ToSchema)]
pub struct MoveGrant {
    /// The grant's id, signed over when it is redeemed.
    pub id: String,
    /// The grant itself. Shown once.
    pub grant: String,
    /// Unix seconds when it stops working.
    pub expires_at: i64,
}

/// A grant and the new device's signature over it.
#[derive(Deserialize, ToSchema)]
pub struct MoveRedeem {
    /// The grant from `POST /api/v1/move/grants`.
    pub grant: String,
    /// base64url of the `h1` signature by the grant's redeem key over `"rchat move redeem1"`,
    /// then the site's origin, the grant's id and the pairing tag, each with a 4-byte big-endian
    /// length first.
    pub sig: String,
}

fn day_start(t: i64) -> i64 {
    t - t.rem_euclid(86_400)
}

impl MoveGrantRight {
    async fn insert(
        &self,
        conn: &mut sqlx::AnyConnection,
        key: &str,
        tag: &str,
        lifetime: i64,
        per_day: i64,
        t: i64,
    ) -> Result<MoveGrant, ApiError> {
        let today: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM move_grants WHERE username = $1 AND created_at >= $2",
        )
        .bind(self.username())
        .bind(day_start(t))
        .fetch_one(&mut *conn)
        .await?;
        if today >= per_day {
            return Err(ApiError::limit(
                StatusCode::BAD_REQUEST,
                "You've made as many moves as this site allows today",
                &rchat_settings::items::DEVICE_MOVE_GRANTS_PER_DAY,
            ));
        }
        let (id, grant) = (crate::identity::random_id(), new_token());
        let expires_at = t + lifetime;
        sqlx::query("INSERT INTO move_grants(id, secret, username, issuer, redeem_key, pairing, created_at, expires_at) VALUES($1,$2,$3,$4,$5,$6,$7,$8)")
            .bind(&id)
            .bind(secret_key(&grant))
            .bind(self.username())
            .bind(self.issuer())
            .bind(key)
            .bind(tag)
            .bind(t)
            .bind(expires_at)
            .execute(&mut *conn)
            .await?;
        instance_audit::record_in(
            conn,
            self.username(),
            "user.move_grant",
            Some(self.username()),
            json!({"grant": id, "session": self.issuer()}),
            t,
        )
        .await?;
        Ok(MoveGrant {
            id,
            grant,
            expires_at,
        })
    }
}

fn redeem_key(text: &str) -> Result<(), ApiError> {
    URL_SAFE_NO_PAD
        .decode(text)
        .ok()
        .and_then(|k| VerifyingKey::decode(&k).ok())
        .filter(|k| k.suite() == pairing::SUITE)
        .map(|_| ())
        .ok_or_else(|| ApiError::invalid("Not a redeem key", "redeem_key"))
}

fn pairing_tag(text: &str) -> Result<(), ApiError> {
    match URL_SAFE_NO_PAD.decode(text) {
        Ok(tag) if tag.len() == pairing::TAG_LEN => Ok(()),
        _ => Err(ApiError::invalid("Not a pairing tag", "pairing")),
    }
}

/// Make a sign-in grant for a move
///
/// The old device asks for a one-time grant that signs the new device in to this account. The
/// grant works once, for `DEVICE_MOVE_GRANT_SECONDS`, only with a signature by `redeem_key`, and
/// only while the session that made it is signed in. An account makes at most
/// `DEVICE_MOVE_GRANTS_PER_DAY` grants each UTC day, revoked ones included. Grants are rare
/// requests: at most `RARE_REQUESTS_PER_HOUR` (20) an hour and `RARE_REQUESTS_PER_DAY` (100) a
/// day per account by default. Requires a bearer token.
#[utoipa::path(post, path = "/api/v1/move/grants", tag = "Account", operation_id = "create_move_grant", request_body = NewMoveGrant, responses((status = 200, description = "The grant", body = MoveGrant), (status = 400, description = "A `redeem_key` or `pairing` that is not one (reason `invalid`), or the day's grants used up (reason `limit`, control `device_move_grants_per_day`)", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "Moves are off on this site (reason `off_site`, control `device_move`)", body = ApiErrorBody), (status = 429, description = "`You've done this too often. Try again later.` (with `Retry-After`): past the rare requests of this kind, or too many requests in the strict bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn create_grant(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Json(NewMoveGrant {
        redeem_key: key,
        pairing: tag,
    }): Json<NewMoveGrant>,
) -> Result<Json<MoveGrant>, ApiError> {
    create_grant_at(&state, &session, &key, &tag, state.clock.unix())
        .await
        .map(Json)
}

pub(crate) async fn create_grant_at(
    state: &AppState,
    session: &crate::api::reauth::Session,
    key: &str,
    tag: &str,
    t: i64,
) -> Result<MoveGrant, ApiError> {
    let right = moves::grant_right(state, session).await?;
    redeem_key(key)?;
    pairing_tag(tag)?;
    let held = rare::hold(state, Rare::DeviceMove, Some(&session.user))?;
    let made = async {
        let mut tx = state.db.begin().await?;
        let made = right
            .insert(
                &mut tx,
                key,
                tag,
                state.limits.device_move_grant_seconds,
                state.limits.device_move_grants_per_day,
                t,
            )
            .await?;
        tx.commit().await?;
        Ok::<_, ApiError>(made)
    }
    .await;
    held.answered(made.as_ref().err());
    made
}

/// Revoke a sign-in grant
///
/// Stops an unused grant of this account, as when the move was cancelled. A revoked grant still
/// counts toward the day's grants. Requires a bearer token.
#[utoipa::path(delete, path = "/api/v1/move/grants/{id}", tag = "Account", operation_id = "revoke_move_grant", params(("id" = String, Path, description = "Grant id")), responses((status = 200, description = "Revoked", body = OkResp), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "No unused grant of this account with that id", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn revoke_grant(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<String>,
) -> Result<Json<OkResp>, ApiError> {
    let done = sqlx::query("UPDATE move_grants SET revoked_at = $1 WHERE id = $2 AND username = $3 AND used_at IS NULL AND revoked_at IS NULL")
        .bind(state.clock.unix())
        .bind(&id)
        .bind(&user.username)
        .execute(&state.db)
        .await?
        .rows_affected();
    match done {
        1 => Ok(ok()),
        _ => Err(not_found()),
    }
}

/// Sign in with a move grant
///
/// The new device redeems a grant from `POST /api/v1/move/grants` with its signature and gets a
/// new session of the account, like a login (the method `device_move` in the account's
/// sessions). The other sessions get the new sign-in notice. Every refusal (unknown, used,
/// expired or revoked grant, a wrong signature, a grant whose session ended, a suspended or
/// deleted account, moves off) answers the same 404. No authentication. Strict and general
/// rate-limit buckets.
#[utoipa::path(post, path = "/api/v1/auth/move", tag = "Auth", operation_id = "redeem_move_grant", request_body = MoveRedeem, responses((status = 200, description = "A new session token and the user's profile", body = AuthResp), (status = 404, description = "`Not found`: the grant can't be redeemed", body = ApiErrorBody), (status = 429, description = "Too many requests in the strict or general bucket", body = ApiErrorBody)), security(()))]
pub(crate) async fn redeem(
    State(state): State<AppState>,
    Peer(peer): Peer,
    headers: HeaderMap,
    paid: crate::api::trust::SigninPaid,
    Json(MoveRedeem { grant, sig }): Json<MoveRedeem>,
) -> Result<Json<AuthResp>, ApiError> {
    let origin = state.instance.origin(peer, &headers);
    let redeemed = redeem_at(&state, &origin, &grant, &sig, state.clock.unix()).await?;
    Ok(Json(redeemed.with_trust(&state, &paid).await))
}

pub(crate) async fn redeem_at(
    state: &AppState,
    origin: &str,
    grant: &str,
    sig: &str,
    t: i64,
) -> Result<AuthResp, ApiError> {
    let token = new_token();
    let session = sessions::reserve_id();
    let (mut tx, redeemed) = moves::redeem(state, origin, grant, sig, &session, t).await?;
    sessions::issue_with(
        &mut tx,
        &token,
        &session,
        redeemed.username(),
        t,
        sessions::SignIn::DeviceMove(&redeemed),
    )
    .await?;
    instance_audit::record_in(
        &mut tx,
        redeemed.username(),
        "user.move_sign_in",
        Some(redeemed.username()),
        json!({"grant": redeemed.grant(), "session": session}),
        t,
    )
    .await?;
    tx.commit().await?;
    sessions::changed(state, redeemed.username());
    let user = crate::db::get_user(&state.db, redeemed.username())
        .await?
        .ok_or_else(not_found)?;
    let me = me_payload(&state.db, &user, t).await?;
    Ok(AuthResp {
        end_session: None,
        confirmation: None,
        token: crate::secret::Handed::new(token),
        user: me,
        trust: None,
        device: None,
    })
}

#[cfg(test)]
mod tests;
