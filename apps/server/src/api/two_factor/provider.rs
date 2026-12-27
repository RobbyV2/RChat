//! A verifier-bound provider login waiting for a local second proof. The claims live
//! only in the sealed step. The account link and provider are checked again at use.

use axum::Json;
use rchat_identity::signin::{Proof, Sso, SsoMode};
use serde::{Deserialize, Serialize};
use sqlx::{Any, AnyConnection, Transaction};

use crate::api::ApiError;
use crate::api::auth::{AuthResp, me_payload};
use crate::api::pending;
use crate::crypt::secrets::Sealer;
use crate::db::{User, secret_key};
use crate::sso::accounts::{self, OidcKey, ProviderSession};
use crate::sso::flow::{AppCode, FRESH_SECS, FlowKind};
use crate::state::AppState;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Login {
    app: AppCode,
    // None only when the first sign-in matched a provisioned directory account.
    link: Option<(String, i64)>,
    expires_at: i64,
}

impl Login {
    pub(super) async fn check_domain(
        &self,
        state: &AppState,
        conn: &mut AnyConnection,
    ) -> Result<(), ApiError> {
        self.app
            .check_domain(state, conn)
            .await
            .map_err(|_| pending::expired())
    }

    pub(crate) async fn new(
        conn: &mut AnyConnection,
        user: &User,
        app: &AppCode,
        already_linked: bool,
        t: i64,
    ) -> Result<Self, ApiError> {
        let id = &app.identity;
        let expires_at = if app.confirm {
            app.expires_at.min(
                app.auth_time
                    .ok_or_else(pending::expired)?
                    .saturating_add(FRESH_SECS),
            )
        } else {
            app.expires_at
        };
        if expires_at <= t
            || app.kind != FlowKind::Login
            || app.user.is_some()
            || app.session_key.is_some()
        {
            return Err(pending::expired());
        }
        let link = if already_linked {
            let row: (String, i64) = sqlx::query_as(
                "SELECT provider,linked_at FROM sso_links WHERE username=$1 AND issuer=$2 AND subject=$3",
            ).bind(&user.username).bind(&id.issuer).bind(id.subject.as_str())
             .fetch_optional(conn).await?.ok_or_else(pending::expired)?;
            if app.confirm && row.0 != id.provider {
                return Err(pending::expired());
            }
            Some(row)
        } else {
            None
        };
        let mut app = app.clone();
        app.identity.username_claim = None;
        app.identity.groups.sort_unstable();
        app.identity.groups.dedup();
        Ok(Self {
            app,
            link,
            expires_at,
        })
    }

    /// Include a unique suffix so two browsers can each finish a login on the same
    /// provider session. The logout lookup contains only hashed opaque identifiers.
    pub(super) async fn bind(
        &self,
        tx: &mut AnyConnection,
        made: &mut pending::Made,
    ) -> Result<(), ApiError> {
        let id = &self.app.identity;
        let key = secret_key(&made.handle);
        let lookup = format!(
            "oidc/{}/{}/{}/{}",
            id.provider,
            id.sid.as_ref().map_or("", OidcKey::as_str),
            id.subject.as_str(),
            key
        );
        made.expires_at = made.expires_at.min(self.expires_at);
        sqlx::query("UPDATE auth_pending SET lookup=$1, expires_at=$2 WHERE id=$3")
            .bind(lookup)
            .bind(made.expires_at)
            .bind(key)
            .execute(tx)
            .await?;
        Ok(())
    }

    async fn apply_link(
        &self,
        state: &AppState,
        tx: &mut AnyConnection,
        user: &User,
        t: i64,
    ) -> Result<(), ApiError> {
        let id = &self.app.identity;
        let rows = if let Some((provider, linked_at)) = &self.link {
            sqlx::query("UPDATE sso_links SET last_login_at=$1 WHERE username=$2 AND issuer=$3 AND subject=$4 AND provider=$5 AND linked_at=$6")
                .bind(t).bind(&user.username).bind(&id.issuer).bind(id.subject.as_str())
                .bind(provider).bind(linked_at).execute(tx).await?
        } else {
            if state
                .sso
                .config
                .scim
                .as_ref()
                .and_then(|s| s.provider.as_ref())
                != Some(&id.provider)
            {
                return Err(pending::expired());
            }
            sqlx::query("INSERT INTO sso_links(issuer, subject, provider, username, linked_at, last_login_at)
                SELECT $1,$2,$3,$4,$5,$5 WHERE EXISTS (SELECT 1 FROM scim_users WHERE username=$4 AND external_key=$2 AND deleted_at IS NULL)
                AND NOT EXISTS (SELECT 1 FROM sso_links WHERE username=$4 AND issuer=$1)
                ON CONFLICT DO NOTHING")
                .bind(&id.issuer).bind(id.subject.as_str()).bind(&id.provider)
                .bind(&user.username).bind(t).execute(tx).await?
        };
        if rows.rows_affected() != 1 {
            return Err(pending::expired());
        }
        Ok(())
    }

    pub(super) async fn finish(
        mut self,
        state: &AppState,
        mut tx: Transaction<'_, Any>,
        mut user: User,
        sealer: &Sealer,
        second: Proof,
        t: i64,
    ) -> Result<Json<AuthResp>, ApiError> {
        self.app.expires_at = self.expires_at;
        self.check_domain(state, &mut tx).await?;
        let id = &self.app.identity;
        let provider = self.app.method(&state.sso).ok_or_else(pending::expired)?;
        self.apply_link(state, &mut tx, &user, t).await?;
        let session = ProviderSession {
            id,
            confirmation: self.app.confirm.then_some(&self.app),
            // The local proof satisfied the challenge, even if trust changed meanwhile.
            evidence: Sso {
                mode: SsoMode::Rchat,
                amr: self.app.amr.clone(),
            },
            second: Some(second),
            created: false,
        };
        let display = if provider.sync_profile() {
            id.display.clone()
        } else {
            None
        };
        let (token, confirmation, changes) = session
            .issue(state, &mut tx, sealer, &mut user, display, t)
            .await?;
        tx.commit().await?;
        accounts::after_login(state, &user, &token, &id.provider, None, changes).await?;
        let end_session = provider.end_session(&state.sso).await;
        Ok(Json(AuthResp {
            token: crate::secret::Handed::new(token),
            user: me_payload(&state.db, &user, t).await?,
            confirmation,
            end_session: Some(end_session),
            device: None,
            trust: None,
        }))
    }
}

/// Clear pending challenges before deleting any existing sessions in the same transaction.
/// Provider ids are alphanumeric and opaque ids are hex, so no input can add SQL wildcards.
pub(crate) async fn cancel(
    conn: &mut AnyConnection,
    provider: &str,
    sid: Option<&OidcKey>,
    subject: Option<&OidcKey>,
) -> Result<(), ApiError> {
    let lookup = format!(
        "oidc/{}/{}/{}/%",
        provider,
        sid.map_or("%", OidcKey::as_str),
        subject.map_or("%", OidcKey::as_str)
    );
    // A retry takes the pending row and inserts it again under the account lock.
    // Wait for that transaction before looking up the row to delete. SQLite's
    // write transaction already serializes these operations.
    if conn.backend_name() == "PostgreSQL" {
        sqlx::query(
            "SELECT uid FROM users WHERE uid IN (
            SELECT uid FROM auth_pending WHERE kind='second_factor' AND lookup LIKE $1
        ) ORDER BY uid FOR UPDATE",
        )
        .bind(&lookup)
        .fetch_all(&mut *conn)
        .await?;
    }
    sqlx::query("DELETE FROM auth_pending WHERE kind='second_factor' AND lookup LIKE $1")
        .bind(lookup)
        .execute(conn)
        .await?;
    Ok(())
}
