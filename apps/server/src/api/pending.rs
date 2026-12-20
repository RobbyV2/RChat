//! Steps in progress (`auth_pending`): short-lived, single-use handles for a sign-in that waits
//! for its second proof or an authenticator waiting for its first code. Only the handle's key is
//! stored, and the step's data only sealed, so any copy can finish a step another copy started.

use rchat_identity::codes::{self, SecretKind, TokenKind};
use sqlx::AnyConnection;
use zeroize::Zeroizing;

use super::ApiError;
use crate::crypt::ring::Ring;
use crate::crypt::secrets::Sealer;
use crate::crypt::secrets::account::{Slot, key_id};
use crate::db::secret_key;

/// What a step is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// A sign-in that proved its first kind and waits for the second.
    SecondFactor,
    /// A new authenticator waiting for its first code.
    TotpEnrol,
    /// A checked browser sign-in request waiting for consent.
    Authorize,
    /// A relying party sign-out waiting for browser confirmation.
    Logout,
    /// A sign-in on a protected host, bound to that browser's cookie.
    ProxyFlow,
    /// A request pushed directly by an application.
    Par,
    /// The account's device approval for a confidential application.
    EncryptedAccess,
    /// A one-use authorization code, bound to the account and client.
    Code,
}

impl Kind {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Kind::SecondFactor => "second_factor",
            Kind::TotpEnrol => "totp_enrol",
            Kind::Authorize => "authorize",
            Kind::Logout => "logout",
            Kind::ProxyFlow => "proxy_flow",
            Kind::Par => "par",
            Kind::Code => "code",
            Kind::EncryptedAccess => "e2ee_access_review",
        }
    }

    /// How long a step stays, in seconds.
    pub(crate) fn life(self) -> i64 {
        match self {
            Kind::SecondFactor => rchat_identity::signin::PENDING_SECS,
            Kind::TotpEnrol | Kind::Authorize | Kind::Logout | Kind::ProxyFlow => 600,
            Kind::Par | Kind::Code => 60,
            Kind::EncryptedAccess => 24 * 60 * 60,
        }
    }
}

/// The tries a step allows before it ends.
pub(crate) const TRIES: i64 = rchat_identity::signin::PENDING_TRIES as i64;

/// A step just made: the handle goes to the client once.
pub(crate) struct Made {
    pub handle: String,
    pub expires_at: i64,
}

/// A step taken out of the table, with its data opened. `keep` puts it back with one more try
/// used; dropping it ends the step.
pub(crate) struct Taken {
    pub data: Zeroizing<String>,
    pub tries: i64,
    pub expires_at: i64,
    kind: Kind,
    id: String,
    uid: i64,
    created_at: i64,
    record: Vec<u8>,
    lookup: Option<String>,
}

/// The answer for a step that is unknown, used up, ended or another account's: one body for all.
pub(crate) fn expired() -> ApiError {
    ApiError::invalid("Sign-in expired. Try again", "pending")
}

/// The answer when this copy lacks the key a sealed record names.
pub(crate) fn missing_key() -> ApiError {
    ApiError::unavailable_by(
        "This site is missing a key in ACCOUNT_SECRETS_KEY. Ask the site admin.",
        "ACCOUNT_SECRETS_KEY",
    )
}

/// Makes a step of `kind` for the account `uid` holding `data`, with `tries` already used.
pub(crate) async fn put(
    conn: &mut AnyConnection,
    sealer: &Sealer,
    kind: Kind,
    uid: i64,
    data: &str,
    now: i64,
    tries: i64,
) -> Result<Made, ApiError> {
    let handle = codes::new_secret(SecretKind::Pending);
    let id = secret_key(&handle);
    let record = Slot::Pending {
        uid,
        id: &id,
        kind: kind.name(),
    }
    .seal(sealer, data)
    .map_err(|e| {
        tracing::warn!("a step could not be sealed: {e}");
        missing_key()
    })?;
    let expires_at = now + kind.life();
    sqlx::query("INSERT INTO auth_pending(id, kind, uid, data_sealed, tries, created_at, expires_at) VALUES($1, $2, $3, $4, $5, $6, $7)")
        .bind(&id)
        .bind(kind.name())
        .bind(uid)
        .bind(record)
        .bind(tries)
        .bind(now)
        .bind(expires_at)
        .execute(&mut *conn)
        .await?;
    Ok(Made { handle, expires_at })
}

/// Ends every step of `kind` of the account `uid`.
pub(crate) async fn end_all(
    conn: &mut AnyConnection,
    kind: Kind,
    uid: i64,
) -> Result<(), ApiError> {
    sqlx::query("DELETE FROM auth_pending WHERE uid = $1 AND kind = $2")
        .bind(uid)
        .bind(kind.name())
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// The account a live step of `kind` belongs to, without taking it.
pub(crate) async fn owner(
    conn: &mut AnyConnection,
    kind: Kind,
    handle: &str,
    now: i64,
) -> Result<(i64, Option<String>), ApiError> {
    let id = stored_id(handle)?;
    sqlx::query_as(
        "SELECT uid,lookup FROM auth_pending WHERE id = $1 AND kind = $2 AND expires_at > $3 AND uid IS NOT NULL",
    )
    .bind(id)
    .bind(kind.name())
    .bind(now)
    .fetch_optional(&mut *conn)
    .await?
    .ok_or_else(expired)
}

/// Read a checked authorization request for the consent page. Only a decision
/// consumes it. The caller takes it again in the transaction creating the code.
pub(crate) async fn inspect_authorization(
    conn: &mut AnyConnection,
    ring: &Ring,
    handle: &str,
    now: i64,
) -> Result<Zeroizing<String>, ApiError> {
    inspect_request(conn, ring, handle, Kind::Authorize, now).await
}

pub(crate) async fn inspect_request(
    conn: &mut AnyConnection,
    ring: &Ring,
    handle: &str,
    kind: Kind,
    now: i64,
) -> Result<Zeroizing<String>, ApiError> {
    let id = stored_id(handle)?;
    let record: Vec<u8> = sqlx::query_scalar(
        "SELECT data_sealed FROM auth_pending WHERE id=$1 AND uid=0 AND kind=$3 AND expires_at>$2",
    )
    .bind(&id)
    .bind(now)
    .bind(kind.name())
    .fetch_optional(&mut *conn)
    .await?
    .ok_or_else(expired)?;
    Slot::Pending {
        uid: 0,
        id: &id,
        kind: kind.name(),
    }
    .open(ring, conn, record)
    .await
    .map_err(|_| missing_key())
}

/// Takes the live step `handle` of `kind` of the account `uid` out of the table and opens it.
pub(crate) async fn take(
    conn: &mut AnyConnection,
    ring: &Ring,
    kind: Kind,
    uid: i64,
    handle: &str,
    now: i64,
) -> Result<Taken, ApiError> {
    let id = stored_id(handle)?;
    let (record, tries, created_at, expires_at, lookup): (Vec<u8>, i64, i64, i64, Option<String>) = sqlx::query_as(
        "DELETE FROM auth_pending WHERE id = $1 AND uid = $2 AND kind = $3 AND expires_at > $4 AND tries < $5 RETURNING data_sealed, tries, created_at, expires_at, lookup",
    )
    .bind(&id)
    .bind(uid)
    .bind(kind.name())
    .bind(now)
    .bind(TRIES)
    .fetch_optional(&mut *conn)
    .await?
    .ok_or_else(expired)?;
    let slot = Slot::Pending {
        uid,
        id: &id,
        kind: kind.name(),
    };
    let data = match slot.open(ring, conn, record.clone()).await {
        Ok(data) => data,
        Err(e) => {
            tracing::warn!(
                "a step sealed under the key {:?} does not open here: {e}",
                key_id(&record)
            );
            return Err(missing_key());
        }
    };
    Ok(Taken {
        data,
        tries,
        expires_at,
        kind,
        id,
        uid,
        created_at,
        record,
        lookup,
    })
}

impl Taken {
    /// Puts the step back with one more try used, unless that was its last: the tries left.
    pub(crate) async fn keep(mut self, conn: &mut AnyConnection) -> Result<i64, ApiError> {
        self.tries += 1;
        let left = TRIES - self.tries;
        if left > 0 {
            self.restore(conn).await?;
        }
        Ok(left)
    }

    /// Puts the step back as it was, preserving any provider logout binding.
    pub(crate) async fn restore(self, conn: &mut AnyConnection) -> Result<(), ApiError> {
        sqlx::query("INSERT INTO auth_pending(id, kind, uid, data_sealed, tries, created_at, expires_at, lookup) VALUES($1, $2, $3, $4, $5, $6, $7, $8)")
            .bind(self.id)
            .bind(self.kind.name())
            .bind(self.uid)
            .bind(self.record)
            .bind(self.tries)
            .bind(self.created_at)
            .bind(self.expires_at)
            .bind(self.lookup)
            .execute(&mut *conn)
            .await?;
        Ok(())
    }
}

fn stored_id(handle: &str) -> Result<String, ApiError> {
    match codes::secret_kind_of(handle) {
        Some(TokenKind::Secret(SecretKind::Pending)) => Ok(secret_key(handle)),
        Some(_) | None => Err(expired()),
    }
}

#[cfg(test)]
mod tests;
