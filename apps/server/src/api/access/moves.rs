//! Sign-in grants of a move to another device. Only `grant_right` makes a `MoveGrantRight`, the
//! one way a grant row is written, and only `redeem` makes a `Redeemed`, the one way a session
//! of a move is issued. A grant lives only while the session that made it does.

use crate::api::SettingsExt as _;
use rchat_crypto::pairing;
use rchat_crypto::sig::{Signature, VerifyingKey};
use rchat_settings::features::DeviceMove;
use sqlx::{Any, Row, Transaction};

use super::not_found;
use super::switches::Switches;
use crate::api::reauth::Session;
use crate::api::{ApiError, Settings};
use crate::db::secret_key;
use crate::state::AppState;

/// A signed-in session's right to make sign-in grants for its account.
pub struct MoveGrantRight {
    username: String,
    issuer: String,
}

impl MoveGrantRight {
    pub fn username(&self) -> &str {
        &self.username
    }

    /// The public handle of the session that makes the grant.
    pub fn issuer(&self) -> &str {
        &self.issuer
    }
}

/// The right of `session` to make grants: moves are on and the session has a public handle.
pub async fn grant_right(state: &AppState, session: &Session) -> Result<MoveGrantRight, ApiError> {
    Switches::site(&Settings::cached(&state.db).await)
        .on::<DeviceMove>()
        .map(|_| ())?;
    let issuer: Option<String> =
        sqlx::query_scalar("SELECT session_id FROM tokens WHERE token = $1 AND username = $2")
            .bind(secret_key(&session.token))
            .bind(&session.user.username)
            .fetch_optional(&state.db)
            .await?
            .flatten();
    Ok(MoveGrantRight {
        username: session.user.username.clone(),
        issuer: issuer.ok_or_else(not_found)?,
    })
}

/// A grant used up by a valid redemption: the account to sign in, inside the transaction that
/// marked it used.
pub struct Redeemed {
    username: String,
    grant: String,
    sso: Option<(String, Option<String>)>,
}

impl Redeemed {
    pub fn username(&self) -> &str {
        &self.username
    }

    pub fn grant(&self) -> &str {
        &self.grant
    }

    /// The provider session the issuing session came from. The new session keeps it, so a
    /// sign-out at the provider ends both.
    pub fn sso(&self) -> Option<(&str, Option<&str>)> {
        self.sso
            .as_ref()
            .map(|(provider, sid)| (provider.as_str(), sid.as_deref()))
    }
}

fn decoded(text: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(text)
        .ok()
}

/// A key no grant holds, checked against when the grant is unknown so that every refusal takes
/// the same path.
fn dummy_key() -> VerifyingKey {
    rchat_crypto::sig::SigningKey::from_seed(pairing::SUITE, &[0x5a; 32])
        .verifying_key()
        .clone()
}

/// Checks a redemption and returns the transaction that must issue session `session`.
/// Read settings before taking a connection, even with a cold cache on a one-connection pool.
/// Every refusal (an unknown or used grant, a wrong signature, an expired or revoked grant, a
/// grant whose session ended, a suspended or deleted account, moves off) is the same 404.
pub async fn redeem(
    state: &AppState,
    origin: &str,
    grant: &str,
    sig: &str,
    session: &str,
    t: i64,
) -> Result<(Transaction<'static, Any>, Redeemed), ApiError> {
    let on = Switches::site(&Settings::cached(&state.db).await)
        .on::<DeviceMove>()
        .is_ok();
    let row =
        sqlx::query("SELECT id, username, redeem_key, pairing FROM move_grants WHERE secret = $1")
            .bind(secret_key(grant))
            .fetch_optional(&state.db)
            .await?;
    let (id, username, key, tag) = match &row {
        Some(r) => (
            r.try_get::<String, _>("id")?,
            r.try_get::<String, _>("username")?,
            r.try_get::<String, _>("redeem_key")?,
            r.try_get::<String, _>("pairing")?,
        ),
        None => Default::default(),
    };
    let key = decoded(&key)
        .and_then(|k| VerifyingKey::decode(&k).ok())
        .unwrap_or_else(dummy_key);
    let tag = decoded(&tag).unwrap_or_default();
    let signed = decoded(sig)
        .and_then(|s| Signature::decode(&s).ok())
        .is_some_and(|s| {
            key.verify(&pairing::redeem_message(origin, &id, &tag), &s)
                .is_ok()
        });
    if !(on && signed && row.is_some()) {
        return Err(not_found());
    }
    let (born_after, used_after) = state.limits.session_cutoffs(t);
    let mut tx = state.db.begin().await?;
    let used = sqlx::query(
        "UPDATE move_grants SET used_at = $1, used_by = $2 WHERE id = $3 AND secret = $6 AND used_at IS NULL AND revoked_at IS NULL AND expires_at > $1 AND EXISTS (SELECT 1 FROM tokens t WHERE t.session_id = move_grants.issuer AND t.username = move_grants.username AND t.created_at >= $4 AND (t.last_used_at >= $5 OR t.created_at >= $5))",
    )
    .bind(t)
    .bind(session)
    .bind(&id)
    .bind(born_after)
    .bind(used_after)
    .bind(secret_key(grant))
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let held = sqlx::query(
        "UPDATE users SET password_hash = password_hash WHERE username = $1 AND suspended_at IS NULL AND password_hash <> $2",
    )
    .bind(&username)
    .bind(crate::db::PURGING_HASH)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if (used, held) != (1, 1) {
        return Err(not_found());
    }
    let issuer = sqlx::query(
        "SELECT t.sso_provider, t.sso_sid FROM tokens t JOIN move_grants g ON g.issuer = t.session_id AND g.username = t.username WHERE g.id = $1",
    )
    .bind(&id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_found)?;
    let provider: Option<String> = issuer.try_get("sso_provider")?;
    let sid: Option<String> = issuer.try_get("sso_sid")?;
    Ok((
        tx,
        Redeemed {
            username,
            grant: id,
            sso: provider.map(|p| (p, sid)),
        },
    ))
}
