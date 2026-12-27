//! Mixed Letters share the authenticated Deliver method and immutable
//! LetterObjects with peer sessions. Look up only keys already held here.
use axum::{
    Json,
    extract::{Path, State},
    http::HeaderMap,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use prost::Message;
use rchat_fed::{
    call::Origin,
    keys::{KeySet, verified},
    pb::{self, DeliverRequest, Delivery, LetterObject, Seal, SealBody},
};
use serde::Serialize;
use utoipa::ToSchema;

use super::peers;
mod receive;
pub(crate) mod snapshots;
use crate::{
    api::{ApiError, ApiErrorBody, Authed, access::not_found, letters::mixed_auth},
    db::{
        self,
        letters::{
            self,
            mixed::{self, Plain, account},
            sealed::invalid,
        },
    },
    identity::BindingClaims,
    state::AppState,
};
pub(super) use receive::validate;

/// One hybrid signing key remembered by the caller's own instance.
#[derive(Serialize, ToSchema)]
pub struct LetterIssuerKey {
    /// Locally computed JWK thumbprint.
    pub kid: String,
    /// Base64url verifying key, including its suite byte.
    pub public: String,
}

/// Public signing material for checking account Letters and carrier badges.
#[derive(Serialize, ToSchema)]
pub struct LetterIssuerKeys {
    /// Exact issuer origin.
    pub issuer: String,
    /// Active or retained verification keys.
    pub keys: Vec<LetterIssuerKey>,
}

pub(super) async fn remembered(state: &AppState, host: &str) -> sqlx::Result<KeySet> {
    let record = peers::read(&state.db, host).await?.ok_or_else(invalid)?;
    let mut keys = record.keys();
    keys.retain(|id, _| record.health.keys.contains_key(id));
    if keys.is_empty() {
        return Err(invalid());
    }
    Ok(keys)
}

/// Read known Letter verification keys without contacting another server.
///
/// Returns the local issuer's keys or the keys already stored for a remote
/// issuer. Use the key ID to select the key for the Letter or carrier badge.
#[utoipa::path(get,path="/api/v1/fed/keys/{host}",tag="Letters",operation_id="fed_letter_keys",
    params(("host"=String,Path,description="Account issuer host")),
    responses((status=200,description="Remembered signing keys",body=LetterIssuerKeys),
    (status=404,description="Issuer not known",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn keys(
    State(state): State<AppState>,
    Authed(_user): Authed,
    Path(host): Path<String>,
    headers: HeaderMap,
) -> Result<Json<LetterIssuerKeys>, ApiError> {
    let origin = state.instance.origin(None, &headers);
    let (issuer, keys) = if state.instance.host(&origin) == host {
        (
            origin,
            state
                .instance
                .keys
                .jwks()
                .keys
                .into_iter()
                .filter_map(|k| {
                    Some(LetterIssuerKey {
                        kid: k.kid?,
                        public: k.public,
                    })
                })
                .collect(),
        )
    } else {
        let origin = peers::origin(&host).ok_or_else(not_found)?;
        let keys = remembered(&state, &host).await.map_err(|_| not_found())?;
        (
            origin.as_str().to_owned(),
            keys.into_iter()
                .map(|(kid, key)| LetterIssuerKey {
                    kid,
                    public: B64.encode(key.encode()),
                })
                .collect(),
        )
    };
    Ok(Json(LetterIssuerKeys { issuer, keys }))
}

fn check_seal(issuer: &Origin, keys: &KeySet, msg: &Plain) -> sqlx::Result<()> {
    let s = pb::decode::<Seal>(&msg.wire.seal, 8192).map_err(|_| invalid())?;
    let b = pb::decode::<SealBody>(&s.body, 2048).map_err(|_| invalid())?;
    if b.typ != "msg"
        || b.iss != issuer.as_str()
        || b.sub != msg.core.author
        || b.uid != msg.core.uid
        || b.id != msg.wire.id
        || account(&b.sub)?.1 != issuer.authority()
        || !keys.get(&s.kid).is_some_and(|k| {
            verified(
                k,
                &[b"rchat-letter-seal2\0".as_slice(), &s.body].concat(),
                &s.sig,
            )
        })
    {
        return Err(invalid());
    }
    Ok(())
}

/// An ancestor returning to its origin must be byte-identical to the stored
/// signed copy. For another origin only its already remembered keys are used.
pub(crate) async fn ancestor(
    state: &AppState,
    local: &str,
    wire: LetterObject,
) -> sqlx::Result<Plain> {
    let msg = Plain::parse(wire)?;
    let w = &msg.wire;
    if sqlx::query("SELECT 1 FROM letter_objects WHERE id=$1 AND core=$2 AND seal=$3 AND certs=$4 AND binding=$5 AND salt IS NOT NULL AND verified=1")
        .bind(&w.id).bind(&w.core).bind(&w.seal).bind(&w.certs).bind(&w.binding).fetch_optional(&state.db).await?.is_some() {
        return Ok(msg);
    }
    if msg.core.author.starts_with("p2p:") {
        // This claim only selects an existing key ring. Verification below
        // checks the complete signed token and the device's identity.
        let payload = w.binding.split('.').nth(1).ok_or_else(invalid)?;
        let hint: BindingClaims =
            serde_json::from_slice(&B64.decode(payload).map_err(|_| invalid())?)
                .map_err(|_| invalid())?;
        let host = account(&hint.sub)?.1;
        if host == local {
            return Err(invalid());
        }
        let issuer = peers::origin(host).ok_or_else(invalid)?;
        let keys = remembered(state, host).await?;
        mixed_auth::verify_past(state, issuer.as_str(), &keys, w).map_err(|_| invalid())?;
    } else {
        let host = account(&msg.core.author)?.1;
        if host == local {
            return Err(invalid());
        }
        let issuer = peers::origin(host).ok_or_else(invalid)?;
        check_seal(&issuer, &remembered(state, host).await?, &msg)?;
    }
    Ok(msg)
}

pub(super) async fn land(
    state: &AppState,
    origin: &Origin,
    request: &DeliverRequest,
    delivery: &Delivery,
    wire: &LetterObject,
) -> sqlx::Result<()> {
    let base = state.instance.public_url.as_ref().ok_or_else(invalid)?;
    let local = state.instance.host(&base.origin().ascii_serialization());
    let now = state.clock.unix();
    if request.rcpt.len() > 50
        || !delivery.wraps.is_empty()
        || delivery.to.contains('@')
        || !db::setting_on(&state.db, "letters").await?
        || matches!(letters::remote_mode(&state.db).await?.as_str(), "off" | "0")
    {
        return Err(invalid());
    }
    let mut msg = Plain::parse(wire.clone())?;
    let address = format!("{}@{local}", delivery.to);
    let (name, _) = account(&address)?;
    if msg.via(&address) != delivery.via()
        || msg.core.ts > now.saturating_add(300)
        || wire.id != delivery.object
    {
        return Err(invalid());
    }
    let keys = remembered(state, origin.authority()).await?;
    let carrier = receive::check_direct(state, origin, &keys, &msg)?;
    let (prefix, mut path) = receive::branch(state, &local, name, request, &msg).await?;
    super::forward::attach(state, &local, request, &mut msg, &mut path).await?;
    let salt = prefix.salt(&msg, &path);
    let mut tx = db::begin_write(&state.db).await?;
    for m in path.iter().chain(std::iter::once(&msg)) {
        m.store(&mut tx, None, salt, now).await?;
    }
    mixed::deliver(
        &mut tx,
        name,
        &local,
        &carrier,
        &msg,
        &prefix,
        Some(origin.authority()),
        now,
    )
    .await?;
    tx.commit().await
}

pub(crate) async fn pull_file(
    state: &AppState,
    host: &str,
    user: &str,
    id: &str,
    hash: &str,
    size: i64,
) -> Option<Vec<u8>> {
    let base = state.instance.public_url.as_ref()?;
    let local = state.instance.host(&base.origin().ascii_serialization());
    if host == local || !(0..=25 * 1024 * 1024).contains(&size) {
        return None;
    }
    let peer = peers::origin(host)?;
    let mut data = Vec::new();
    while data.len() < size as usize || data.is_empty() {
        let limit = 1024 * 1024;
        let req = pb::PullFileRequest {
            recipient: format!("{user}@{local}"),
            sha256: hex::decode(hash).ok()?,
            offset: data.len() as u64,
            max: limit as u32,
            via: id.into(),
        };
        let raw = super::outgoing::call(
            state,
            &peer,
            super::PULL_FILE_METHOD,
            req.encode_to_vec(),
            limit + 128,
        )
        .await
        .ok()?;
        let response = pb::decode::<pb::PullFileResponse>(&raw, limit + 128).ok()?;
        if response.missing
            || response.size != size as u64
            || response.data.len() > limit
            || data.len() + response.data.len() > size as usize
        {
            return None;
        }
        if size == 0 {
            break;
        }
        if response.data.is_empty() {
            return None;
        }
        data.extend_from_slice(&response.data);
    }
    crate::api::letters::mixed::files::valid_hash(&data, hash).then_some(data)
}

// The caller's authority and its exact (user,via) grant were checked by PullFile.
pub(super) async fn file_chunk(
    state: &AppState,
    request: &pb::PullFileRequest,
    max: usize,
) -> Option<pb::PullFileResponse> {
    let hash = hex::encode(&request.sha256);
    let (token, size, expires): (Option<String>, i64, Option<i64>) = sqlx::query_as(
        "SELECT f.media_id,f.size,f.expires_at FROM letter_files f
        JOIN letter_objects o ON o.id=f.id AND o.salt IS NOT NULL WHERE f.id=$1 AND f.sha256=$2",
    )
    .bind(&request.via)
    .bind(&hash)
    .fetch_optional(&state.db)
    .await
    .ok()??;
    let missing = || pb::PullFileResponse {
        missing: true,
        ..Default::default()
    };
    let Some(token) = token.filter(|_| expires.is_some_and(|t| t > state.clock.unix())) else {
        return Some(missing());
    };
    let Ok(data) = crate::api::letters::mixed::files::local(state, &token, size, &hash).await
    else {
        return Some(missing());
    };
    let start = usize::try_from(request.offset).unwrap_or(usize::MAX);
    let Some(chunk) = data.get(start..start.saturating_add(max).min(data.len())) else {
        return Some(missing());
    };
    Some(pb::PullFileResponse {
        size: size as u64,
        data: chunk.to_vec(),
        missing: false,
    })
}

#[cfg(test)]
mod tests;
