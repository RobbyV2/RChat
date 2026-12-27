//! Match an entered password to its historical row before writing the new settings.
//! Compute slow verifiers outside the write lock, then check current use counts inside it.
use super::{ApiError, Db, ServerKey, StatusCode, code_taken, password_lookup, stored};
use crate::api::auth::{Work, verify_in};

pub(crate) struct Identity {
    pub(super) lookup: String,
    pub(super) original: Option<String>,
    legacy: Option<i64>,
}

#[derive(Clone, Copy)]
pub(super) enum Purpose {
    Extra(Option<i64>),
    Standing,
    Permanent,
}

impl Identity {
    pub(super) fn fresh(lookup: String) -> Self {
        Self {
            lookup,
            original: None,
            legacy: None,
        }
    }

    pub(crate) async fn prepare(
        db: &Db,
        server: ServerKey<'_>,
        next_key: &str,
        password: &str,
    ) -> Result<Self, ApiError> {
        let lookup = password_lookup(db, next_key, password).await?;
        let scope = stored::scope_on(db, server).await?;
        let original = match scope.as_deref().unwrap_or(server.name()) {
            name if name != next_key => Some(password_lookup(db, name, password).await?),
            _ => None,
        };
        let legacy = match stored::unknown_legacy(db, server).await? {
            Some((id, hash)) if verify_in(Work::Server, password, &hash).await? => Some(id),
            _ => None,
        };
        Ok(Self {
            lookup,
            original,
            legacy,
        })
    }

    /// A positive reuse id confirms that precise row. Zero requests a confirmation
    /// challenge. Clients without this field keep the ordinary create-or-revive behavior.
    pub(super) async fn restore(
        &self,
        conn: &mut sqlx::AnyConnection,
        server: ServerKey<'_>,
        purpose: Purpose,
        reuse_id: Option<i64>,
        at: i64,
    ) -> Result<(), ApiError> {
        let prior = stored::previous(
            conn,
            server,
            &self.lookup,
            self.original.as_deref(),
            self.legacy,
            at,
        )
        .await?;
        let Some(row) = prior else {
            if reuse_id.is_some_and(|id| id > 0) {
                return Err(ApiError::conflict(
                    StatusCode::CONFLICT,
                    "This password changed. Try again.",
                ));
            }
            return Ok(());
        };
        if reuse_id.is_some_and(|id| id > 0 && id != row.id) {
            return Err(ApiError::conflict(
                StatusCode::CONFLICT,
                "This password changed. Try again.",
            ));
        }
        if row.spent || matches!(purpose, Purpose::Extra(Some(limit)) if row.uses >= limit) {
            return Err(ApiError::conflict(
                StatusCode::BAD_REQUEST,
                "That password was used up. Pick another one.",
            ));
        }
        if row.live {
            match purpose {
                Purpose::Permanent if row.permanent => {}
                Purpose::Permanent => {
                    return Err(ApiError::conflict(
                        StatusCode::BAD_REQUEST,
                        "That password is already in use for this server",
                    ));
                }
                Purpose::Standing => return Err(code_taken()),
                Purpose::Extra(_) => {
                    return Err(ApiError::conflict(
                        StatusCode::BAD_REQUEST,
                        "That password is already in use",
                    ));
                }
            }
        } else if reuse_id.is_some_and(|id| id != row.id) {
            return Err(ApiError::conflict(
                StatusCode::CONFLICT,
                format!(
                    "This password was used here before (#{}). Use it again?",
                    row.id
                ),
            ));
        }
        stored::prepare_revival(conn, server, row.id, &self.lookup, self.original.as_deref())
            .await?;
        Ok(())
    }

    pub(crate) async fn replace_permanent(
        &self,
        conn: &mut sqlx::AnyConnection,
        server: ServerKey<'_>,
        creator: Option<&str>,
        reuse_id: Option<i64>,
        at: i64,
    ) -> Result<i64, ApiError> {
        self.restore(conn, server, Purpose::Permanent, reuse_id, at)
            .await?;
        stored::end_permanent(conn, server, at).await?;
        Ok(stored::set_permanent(
            conn,
            server,
            &self.lookup,
            self.original.as_deref(),
            creator,
            at,
        )
        .await?)
    }
}
