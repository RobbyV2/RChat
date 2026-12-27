//! Transactional single-use codes. A failed redemption commits the burn.
//! Only a *previously successful* redemption can identify a session to end.
use axum::http::StatusCode;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rchat_identity::pkce;
use sqlx::{Acquire, AnyConnection};

use super::super::lock_config;
use super::{HandoffExchange, HandoffMint, invalid_grant, pairs::Here, session};
use crate::api::{
    ApiError,
    access::not_found,
    auth::{self, AuthResp},
    reauth::Session,
    sessions,
};
use crate::db::{self, Db, User};
use crate::secret::Handed;
use crate::state::AppState;

const LIFE: i64 = 60;
const PER_MINUTE: i64 = 20;

pub(super) fn code_hash(code: &str) -> Option<String> {
    pkce::challenge_shape(code).then(|| db::secret_key(code))
}

pub(super) async fn mint(
    state: &AppState,
    here: &Here,
    session: &Session,
    input: &HandoffMint,
) -> Result<Handed, ApiError> {
    if session.user.principal.grant().is_some() || !crate::api::grant_shaped(&session.token) {
        return Err(not_found());
    }
    let mut tx = db::begin_write(&state.db).await?;
    lock_config(&mut tx).await?;
    let now = state.clock.unix();
    let pair = here
        .outgoing(&mut tx, &input.to, now)
        .await?
        .ok_or_else(not_found)?;
    let stored = db::secret_key(&session.token);
    let source = session::source(&mut tx, state, &pair, session.user.uid, &stored, now)
        .await?
        .ok_or_else(not_found)?;
    if input.prompt != "consent" {
        return Err(ApiError::invalid("consent_required", "prompt"));
    }
    if !pkce::challenge_shape(&input.challenge) {
        return Err(ApiError::invalid("Invalid S256 challenge", "challenge"));
    }
    let (count, oldest): (i64, Option<i64>) = sqlx::query_as(
        "SELECT COUNT(*),MIN(created_at) FROM handoff_codes
        WHERE source_token=$1 AND created_at>$2",
    )
    .bind(&stored)
    .bind(now.saturating_sub(60))
    .fetch_one(&mut *tx)
    .await?;
    if count >= PER_MINUTE {
        let wait = oldest
            .unwrap_or(now)
            .saturating_add(60)
            .saturating_sub(now)
            .clamp(1, 60);
        return Err(ApiError::rate(
            "Too many sign-in requests",
            Some(wait as u64),
        ));
    }
    if !source.permitted(&mut tx, here, &pair, now).await? {
        return Err(ApiError::profile_off_at(
            StatusCode::BAD_REQUEST,
            "This account can't sign in on that domain.",
            "signin_rule",
        ));
    }
    let family = source.family(&mut tx, &stored).await?;
    // An account lock can have taken time even though its policy did not change.
    let now = state.clock.unix();
    if !source.live(now) || !pair.fresh(now) {
        return Err(not_found());
    }
    let random = rchat_crypto::random::array::<32>()
        .map_err(|_| ApiError::unavailable("Sign-in unavailable", None))?;
    let code = Handed::new(URL_SAFE_NO_PAD.encode(random));
    sqlx::query(
        "INSERT INTO handoff_codes(hash,uid,source_token,family,from_domain,to_domain,generation,
        from_origin,to_origin,challenge,amr,auth_time,created_at,expires_at)
        VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14)",
    )
    .bind(db::secret_key(code.expose()))
    .bind(source.user.uid)
    .bind(stored)
    .bind(family)
    .bind(pair.from.id)
    .bind(pair.to.id)
    .bind(&pair.generation)
    .bind(&pair.from.origin)
    .bind(&pair.to.origin)
    .bind(&input.challenge)
    .bind(&source.amr)
    .bind(source.auth_time)
    .bind(now)
    .bind(now.saturating_add(LIFE))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(code)
}

#[derive(sqlx::FromRow)]
struct Grant {
    uid: i64,
    source_token: String,
    family: String,
    from_domain: i64,
    to_domain: i64,
    generation: String,
    from_origin: String,
    to_origin: String,
    challenge: String,
    amr: String,
    auth_time: i64,
    created_at: i64,
    expires_at: i64,
}

struct Issued {
    id: String,
    token: Handed,
    user: User,
}

impl Grant {
    fn live(&self, now: i64) -> bool {
        self.created_at <= now
            && now < self.expires_at
            && self.expires_at == self.created_at.saturating_add(LIFE)
    }

    async fn redeem(
        &self,
        conn: &mut AnyConnection,
        state: &AppState,
        here: &Here,
        input: &HandoffExchange,
    ) -> Result<Issued, ApiError> {
        if !self.live(state.clock.unix())
            || self.to_domain != here.domain.id
            || self.to_origin != here.domain.origin
            || !pkce::verifier_ok(input.verifier.expose(), &self.challenge)
        {
            return Err(invalid_grant());
        }
        let label = match &input.label {
            None => sessions::RequestClient::label(),
            Some(s) => {
                crate::api::brand::clean_text(s, 1, 80, false).map_err(|_| invalid_grant())?
            }
        };
        lock_config(conn).await?;
        let now = state.clock.unix();
        let pair = here
            .pairs(conn, now)
            .await?
            .into_iter()
            .find(|p| {
                p.from.id == self.from_domain
                    && p.to.id == self.to_domain
                    && p.from.origin == self.from_origin
                    && p.to.origin == self.to_origin
                    && p.generation == self.generation
            })
            .ok_or_else(invalid_grant)?;
        let source = session::source(conn, state, &pair, self.uid, &self.source_token, now)
            .await?
            .ok_or_else(invalid_grant)?;
        if source.family.as_deref() != Some(self.family.as_str())
            || source.auth_time != self.auth_time
            || source.amr != self.amr
            || !source.permitted(conn, here, &pair, now).await?
        {
            return Err(invalid_grant());
        }
        let id = sessions::reserve_id();
        let token = source.issue(conn, &self.family, &id, &label, now).await?;
        // Recheck all deadlines after any waits inside issuance. The savepoint
        // undoes the new token and its notices while keeping the code spent.
        let issued_at = state.clock.unix();
        if !self.live(issued_at) || !source.live(issued_at) || !pair.fresh(issued_at) {
            return Err(invalid_grant());
        }
        Ok(Issued {
            id,
            token: Handed::new(token),
            user: source.user,
        })
    }
}

/// A burned code has no made_session. Never follow the source session or
/// the family when handling a replay, even if the original session is gone.
async fn revoke_made(conn: &mut AnyConnection, hash: &str) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("DELETE FROM tokens WHERE sign_in_method='handoff'
        AND session_id=(SELECT made_session FROM handoff_codes WHERE hash=$1 AND used_at IS NOT NULL)
        AND username=(SELECT u.username FROM users u JOIN handoff_codes c ON u.uid=c.uid WHERE c.hash=$1)
        RETURNING username")
        .bind(hash).fetch_optional(conn).await
}

async fn notify_revoked(state: &AppState, username: Option<String>) {
    if let Some(user) = username {
        sessions::revoked(state, &user);
        crate::e2ee::sessions::ended(state).await;
    }
}

pub(super) async fn exchange(
    state: &AppState,
    here: Option<&Here>,
    hash: &str,
    input: Option<&HandoffExchange>,
) -> Result<AuthResp, ApiError> {
    let mut tx = db::begin_write(&state.db).await?;
    let now = state.clock.unix();
    let Some(grant) = sqlx::query_as::<_,Grant>(
        "UPDATE handoff_codes SET burned_at=$1 WHERE hash=$2 AND burned_at IS NULL AND used_at IS NULL
         RETURNING uid,source_token,family,from_domain,to_domain,generation,from_origin,to_origin,
                   challenge,amr,auth_time,created_at,expires_at"
    ).bind(now).bind(hash).fetch_optional(&mut *tx).await? else {
        let revoked = revoke_made(&mut tx,hash).await?;
        tx.commit().await?;
        notify_revoked(state,revoked).await;
        return Err(invalid_grant());
    };
    let (Some(here), Some(input)) = (here, input) else {
        tx.commit().await?;
        return Err(invalid_grant());
    };
    // Preserve the outer claim even if a late policy check rejects the
    // session. Partial notice, binding and session writes roll back together.
    let mut attempt = tx.begin().await?;
    let issued = match grant.redeem(&mut attempt, state, here, input).await {
        Ok(issued) => {
            attempt.commit().await?;
            issued
        }
        Err(error) => {
            attempt.rollback().await?;
            tx.commit().await?;
            return Err(if error.failed() {
                error
            } else {
                invalid_grant()
            });
        }
    };
    sqlx::query(
        "UPDATE handoff_codes SET burned_at=NULL, used_at=$1, made_session=$2 WHERE hash=$3",
    )
    .bind(now)
    .bind(&issued.id)
    .bind(hash)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    sessions::changed(state, &issued.user.username);
    let user = match auth::me_payload(&state.db, &issued.user, state.clock.unix()).await {
        Ok(user) => user,
        Err(error) => {
            let mut conn = state.db.acquire().await?;
            let revoked = revoke_made(&mut conn, hash).await?;
            drop(conn);
            notify_revoked(state, revoked).await;
            return Err(error);
        }
    };
    Ok(AuthResp {
        end_session: None,
        confirmation: None,
        token: issued.token,
        user,
        trust: None,
        device: None,
    })
}

/// Keep an hour of replay markers, without retaining the raw code or verifier.
pub(crate) async fn sweep(db: &Db, now: i64) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM handoff_codes WHERE created_at<$1")
        .bind(now.saturating_sub(3600))
        .execute(db)
        .await?;
    Ok(())
}
