//! One short-lived binding per bearer session, home origin and installation.
//! A signed revocation removes the row, so an in-flight response cannot
//! recreate it. No app contents or cleartext lease are kept here.
use super::{ApiError, Login, Origin, Route, not_found, wire};
use crate::api::sealed;
use sqlx::AnyConnection;

const LABEL: &str = "apps/remote/relay/v1";
const TTL_MS: i64 = 300_000;

#[derive(PartialEq, Eq)]
pub(super) struct Lease {
    pub session: String,
    sealed: String,
    pub expires_at: i64,
}

impl Lease {
    pub fn pending(session: String, now: i64) -> Self {
        Self {
            session,
            sealed: String::new(),
            expires_at: now.saturating_add(TTL_MS),
        }
    }

    pub fn token(&self, pepper: &[u8], route: &Route) -> Result<String, ApiError> {
        let mut parts = sealed::open(
            pepper,
            LABEL,
            &[&route.binding(&self.session)],
            &self.sealed,
            1,
        )
        .map_err(|_| not_found())?;
        parts.pop().filter(|s| wire::nonce(s)).ok_or_else(not_found)
    }

    pub fn rotate(
        &self,
        pepper: &[u8],
        route: &Route,
        response: &wire::Response,
        now: i64,
    ) -> Result<Self, ApiError> {
        let token = response
            .lease
            .as_deref()
            .filter(|s| wire::nonce(s))
            .ok_or_else(not_found)?;
        let expires_at = response
            .expires_at
            .filter(|v| *v > now)
            .ok_or_else(not_found)?;
        let next = sealed::seal(pepper, LABEL, &[&route.binding(&self.session)], &[token]);
        if next == self.sealed
            || now >= self.expires_at
            || self.expires_at > now.saturating_add(TTL_MS)
        {
            return Err(not_found());
        }
        Ok(Self {
            session: self.session.clone(),
            sealed: next,
            expires_at: expires_at.min(now.saturating_add(TTL_MS)),
        })
    }
}

impl Route {
    fn binding(&self, session: &str) -> String {
        serde_json::json!([
            session,
            self.login.key,
            self.login.uid,
            self.login.born,
            self.peer.as_str(),
            self.instance,
            self.member,
            self.app
        ])
        .to_string()
    }

    // Reserve before sending the first Subscribe. A revoke arriving before
    // the reply can retire this session even while its lease is pending.
    pub(super) async fn reserve(
        &self,
        conn: &mut AnyConnection,
        session: String,
        now: i64,
    ) -> Result<Lease, ApiError> {
        let initial = Lease::pending(session, now);
        sqlx::query("DELETE FROM app_remote_relays WHERE expires_at<=$1")
            .bind(now)
            .execute(&mut *conn)
            .await?;
        sqlx::query(
            "INSERT INTO app_remote_relays(session,session_key,uid,born,origin,instance,member,app,sealed_lease,expires_at)
             VALUES($1,$2,$3,$4,$5,$6,$7,$8,'',$9)
             ON CONFLICT(session_key,origin,app) DO UPDATE SET
                session=excluded.session,uid=excluded.uid,born=excluded.born,
                instance=excluded.instance,member=excluded.member,sealed_lease='',
                expires_at=excluded.expires_at,seq=0,reload=0",
        )
        .bind(&initial.session)
        .bind(&self.login.key)
        .bind(self.login.uid)
        .bind(self.login.born)
        .bind(self.peer.as_str())
        .bind(&self.instance)
        .bind(&self.member)
        .bind(self.app)
        .bind(initial.expires_at)
        .execute(conn).await?;
        Ok(initial)
    }

    pub(super) async fn current(
        &self,
        conn: &mut AnyConnection,
        now: i64,
    ) -> Result<Lease, ApiError> {
        let (session, sealed, expires_at) = sqlx::query_as::<_, (String, String, i64)>(
            "SELECT session,sealed_lease,expires_at FROM app_remote_relays
             WHERE session_key=$1 AND uid=$2 AND born=$3 AND origin=$4 AND instance=$5
               AND member=$6 AND app=$7 AND expires_at>$8 AND sealed_lease<>''",
        )
        .bind(&self.login.key)
        .bind(self.login.uid)
        .bind(self.login.born)
        .bind(self.peer.as_str())
        .bind(&self.instance)
        .bind(&self.member)
        .bind(self.app)
        .bind(now)
        .fetch_optional(conn)
        .await?
        .ok_or_else(not_found)?;
        if expires_at > now.saturating_add(TTL_MS) || !wire::nonce(&session) {
            return Err(not_found());
        }
        Ok(Lease {
            session,
            sealed,
            expires_at,
        })
    }

    // The update serializes Push and Revoked against renewal on both engines.
    // The old sequence belongs to the old lease. Consume only its reload bit.
    pub(super) async fn replace(
        &self,
        conn: &mut AnyConnection,
        old: &Lease,
        next: &Lease,
        now: i64,
    ) -> Result<bool, ApiError> {
        let pending = sqlx::query_scalar::<_, i64>(
            "UPDATE app_remote_relays SET sealed_lease=$1,expires_at=$2,seq=0
             WHERE session=$3 AND sealed_lease=$4 AND session_key=$5 AND uid=$6 AND born=$7
               AND origin=$8 AND instance=$9 AND member=$10 AND app=$11 AND expires_at>$12
             RETURNING reload",
        )
        .bind(&next.sealed)
        .bind(next.expires_at)
        .bind(&old.session)
        .bind(&old.sealed)
        .bind(&self.login.key)
        .bind(self.login.uid)
        .bind(self.login.born)
        .bind(self.peer.as_str())
        .bind(&self.instance)
        .bind(&self.member)
        .bind(self.app)
        .bind(now)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(not_found)?;
        if pending != 0 {
            sqlx::query("UPDATE app_remote_relays SET reload=0 WHERE session=$1")
                .bind(&old.session)
                .execute(conn)
                .await?;
        }
        Ok(pending != 0)
    }

    pub(super) async fn push(
        &self,
        conn: &mut AnyConnection,
        push: &wire::Notice,
        pepper: &[u8],
        now: i64,
    ) -> Result<(), ApiError> {
        let lease = push.lease.as_deref().ok_or_else(not_found)?;
        let sealed = sealed::seal(pepper, LABEL, &[&self.binding(&push.session)], &[lease]);
        let updated = sqlx::query(
            "UPDATE app_remote_relays SET seq=$1,reload=1
             WHERE session=$2 AND session_key=$3 AND uid=$4 AND born=$5
               AND origin=$6 AND instance=$7 AND member=$8 AND app=$9
               AND sealed_lease=$10 AND expires_at>$11 AND expires_at<=$12 AND seq<$1",
        )
        .bind(push.seq.ok_or_else(not_found)?)
        .bind(&push.session)
        .bind(&self.login.key)
        .bind(self.login.uid)
        .bind(self.login.born)
        .bind(self.peer.as_str())
        .bind(&self.instance)
        .bind(&self.member)
        .bind(self.app)
        .bind(sealed)
        .bind(now)
        .bind(now.saturating_add(TTL_MS))
        .execute(conn)
        .await?;
        if updated.rows_affected() != 1 {
            return Err(not_found());
        }
        Ok(())
    }
}

pub(super) async fn recipient(
    conn: &mut AnyConnection,
    peer: &Origin,
    instance: &str,
    notice: &wire::Notice,
    now: i64,
) -> Result<Login, ApiError> {
    let (key, uid, born) = sqlx::query_as::<_, (String, i64, i64)>(
        "SELECT session_key,uid,born FROM app_remote_relays
         WHERE session=$1 AND origin=$2 AND instance=$3 AND member=$4 AND app=$5
           AND expires_at>$6 AND sealed_lease<>''",
    )
    .bind(&notice.session)
    .bind(peer.as_str())
    .bind(instance)
    .bind(&notice.member)
    .bind(notice.app)
    .bind(now)
    .fetch_optional(conn)
    .await?
    .ok_or_else(not_found)?;
    Ok(Login { key, uid, born })
}

pub(super) async fn revoke(
    conn: &mut AnyConnection,
    peer: &Origin,
    instance: &str,
    notice: &wire::Notice,
) -> Result<(), ApiError> {
    // A retry after a lost acknowledgement (or logout) is a successful no-op.
    sqlx::query(
        "DELETE FROM app_remote_relays
         WHERE session=$1 AND origin=$2 AND instance=$3 AND member=$4 AND app=$5",
    )
    .bind(&notice.session)
    .bind(peer.as_str())
    .bind(instance)
    .bind(&notice.member)
    .bind(notice.app)
    .execute(conn)
    .await?;
    Ok(())
}
