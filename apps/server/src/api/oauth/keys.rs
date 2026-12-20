//! The provider keyring is shared by the API and job processes. The public
//! set contains both current and staged keys. Only the selected private key
//! for each algorithm is opened for signing.
pub(crate) mod pairwise;
mod signing;
#[cfg(test)]
mod tests;

use crate::api::SettingsExt as _;
use crate::{
    api::{
        ApiError, ApiErrorBody, OkResp, Settings,
        access::not_found,
        admin::SiteAdmin,
        instance_audit, ok,
        reauth::{self, AuthedSession, Purpose, ReAuthBody},
    },
    crypt::secrets::{Sealer, account::Slot},
    db,
    state::AppState,
};
use axum::{
    Json,
    extract::State,
    http::{StatusCode, header},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use rchat_identity::{
    jose::{Alg, JwkSet, SigningKey},
    subject::PairwiseKeys,
};
use serde::Deserialize;
use serde_json::json;
use sqlx::{AnyConnection, Row};
use std::sync::Arc;
use tokio::sync::Mutex;
use utoipa::ToSchema;
use zeroize::Zeroizing;

pub struct Snapshot {
    pub(super) public: JwkSet,
    signers: Vec<SigningKey>,
    pub pairwise: PairwiseKeys,
    expires: i64,
}

impl Snapshot {
    pub fn signing(&self, alg: Alg) -> Option<&SigningKey> {
        self.signers.iter().find(|k| k.alg() == alg)
    }
}

#[derive(Default)]
pub(crate) struct Cache(Mutex<Option<(u64, Arc<Snapshot>)>>);

/// A message from any copy invalidates the local cache immediately. The
/// minute deadline also covers a dropped message and scheduled transitions.
pub async fn current(state: &AppState) -> anyhow::Result<Arc<Snapshot>> {
    let mut cache = state.oauth_keys.0.lock().await;
    loop {
        let now = state.clock.unix();
        let generation = state.hub.oauth_generation();
        if let Some((seen, loaded)) = &*cache
            && *seen == generation
            && now < loaded.expires
        {
            return Ok(loaded.clone());
        }
        let mut conn = state.db.acquire().await?;
        let loaded = Arc::new(signing::load(&state.db, &mut conn, now).await?);
        if generation == state.hub.oauth_generation() {
            *cache = Some((generation, loaded.clone()));
            return Ok(loaded);
        }
    }
}

async fn lock(conn: &mut AnyConnection) -> sqlx::Result<()> {
    if conn.backend_name() == "PostgreSQL" {
        sqlx::query("SELECT COUNT(*) FROM pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind("oauth-keys")
            .execute(conn)
            .await?;
    }
    Ok(())
}

pub(crate) async fn initialize(
    state: &AppState,
    signing_spec: Option<&str>,
    pairwise_spec: Option<&str>,
) -> anyhow::Result<()> {
    let configured = signing::configured(signing_spec)?;
    let sealer = Sealer::of(&state.db).await?;
    let mut tx = db::begin_write(&state.db).await?;
    lock(&mut tx).await?;
    let now = state.clock.unix();
    let added = pairwise::reconcile(&state.db, &mut tx, &sealer, pairwise_spec, now).await?;
    let changed = signing::initialize(&mut tx, &sealer, &configured, now).await?;
    if added {
        let version: i64 = sqlx::query_scalar("SELECT MAX(version) FROM pairwise_keys")
            .fetch_one(&mut *tx)
            .await?;
        instance_audit::record_config(
            &mut tx,
            "oauth.pairwise_key_added",
            None,
            json!({"version":version}),
            now,
        )
        .await?;
    }
    if changed {
        instance_audit::record_config(
            &mut tx,
            "oauth.keys_rotated",
            None,
            json!({"algorithms":["RS256","ES256"],"source":if configured.is_empty(){"site"}else{"config"}}),
            now,
        )
        .await?;
    }
    tx.commit().await?;
    if changed || added {
        state.hub.oauth_keys_changed();
    }
    current(state).await?;
    Ok(())
}

#[derive(Clone, Copy)]
enum Turn {
    Due(u32),
    Schedule,
    StopOld,
}

async fn turn(state: &AppState, mode: Turn, actor: Option<&str>) -> Result<bool, ApiError> {
    let sealer = Sealer::of(&state.db).await.map_err(ApiError::internal)?;
    let mut tx = db::begin_write(&state.db).await?;
    lock(&mut tx).await?;
    if actor.is_some() {
        let managed:i64=sqlx::query_scalar("SELECT COUNT(*) FROM oauth_keys WHERE from_env=1 AND retired_at IS NULL AND retire_at IS NULL")
            .fetch_one(&mut *tx).await?;
        if managed > 0 {
            return Err(ApiError::conflict(
                StatusCode::CONFLICT,
                "Replace the signing keys in the site configuration",
            ));
        }
    }
    let now = state.clock.unix();
    let changed = signing::rotate(&mut tx, &sealer, mode, now)
        .await
        .map_err(ApiError::internal)?;
    if changed {
        let detail =
            json!({"algorithms":["RS256","ES256"],"stop_old":matches!(mode, Turn::StopOld)});
        if let Some(username) = actor {
            instance_audit::record_in(&mut tx, username, "oauth.keys_rotated", None, detail, now)
                .await?;
        } else {
            instance_audit::record_system(&mut tx, "oauth.keys_rotated", None, detail, now).await?;
        }
    }
    tx.commit().await?;
    if changed {
        state.hub.oauth_keys_changed();
    }
    Ok(changed)
}

pub(crate) async fn rotate_due(state: &AppState) -> Result<(), ApiError> {
    if state.instance.pinned() && Settings::cached(&state.db).await.oauth_provider {
        turn(state, Turn::Due(state.limits.oauth_key_rotate_days), None).await?;
    }
    Ok(())
}

/// Get the OpenID provider's public signing keys
///
/// Find the key whose `kid` matches the ID token. During rotation the set also
/// includes the incoming key and recently retired signing keys. Public readers
/// may cache the document for one hour.
#[utoipa::path(get,path="/oauth/jwks",tag="Applications",responses(
    (status=200,body=Object,description="JSON Web Key Set with RSA and P-256 public keys"),
    (status=404,body=ApiErrorBody,description="No provider is available at this address"),
    (status=429,body=ApiErrorBody,description="Too many requests")
),security(()))]
pub(crate) async fn oauth_jwks(
    State(state): State<AppState>,
) -> Result<([(header::HeaderName, &'static str); 1], Json<JwkSet>), ApiError> {
    if !state.instance.pinned() || !Settings::cached(&state.db).await.oauth_provider {
        return Err(not_found());
    }
    let keys = current(&state).await.map_err(ApiError::internal)?;
    Ok((
        [(header::CACHE_CONTROL, "public, max-age=3600")],
        Json(keys.public.clone()),
    ))
}

/// The choice between a scheduled rotation and immediate replacement.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RotateProviderKeys {
    /// Activate new keys immediately and remove the old keys from publication.
    #[serde(default)]
    stop_old: bool,
    /// Confirm the signed-in administrator before changing the signing keys.
    reauth: ReAuthBody,
}

/// Rotate the OpenID provider's signing keys
///
/// New keys appear in the public set immediately. They start signing after
/// seven days unless the administrator explicitly stops the old keys now.
#[utoipa::path(post,path="/api/v1/admin/oauth/keys/rotate",tag="Admin",request_body=RotateProviderKeys,responses(
    (status=200,body=OkResp,description="The requested rotation took effect"),
    (status=401,body=ApiErrorBody,description="Confirm the administrator account"),
    (status=404,body=ApiErrorBody,description="No such administrator operation"),
    (status=409,body=ApiErrorBody,description="Keys come from configuration or a rotation is already pending")
),security(("bearer"=[])))]
pub(crate) async fn rotate_provider_keys(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Json(body): Json<RotateProviderKeys>,
) -> Result<Json<OkResp>, ApiError> {
    SiteAdmin::of(session.user.clone())?;
    if !state.instance.pinned() || !Settings::cached(&state.db).await.oauth_provider {
        return Err(not_found());
    }
    reauth::check(
        &state,
        &session,
        body.reauth.try_into()?,
        Purpose::RotateKeys,
    )
    .await?;
    let mode = if body.stop_old {
        Turn::StopOld
    } else {
        Turn::Schedule
    };
    if !turn(&state, mode, Some(&session.user.username)).await? {
        return Err(ApiError::conflict(
            StatusCode::CONFLICT,
            "A rotation is already pending",
        ));
    }
    Ok(ok())
}
