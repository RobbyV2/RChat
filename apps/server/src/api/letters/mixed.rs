//! The authenticated account either authors a plain Letter or submits its
//! identity's already signed bytes. No peer contact list travels to the server.
use axum::{Json, extract::State, http::HeaderMap};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use prost::Message;
use rchat_fed::pb::{self, LetterCore, LetterObject, Seal, SealBody};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use utoipa::ToSchema;

use super::{db_error, keys, mixed_auth, writes_enabled};
use crate::{
    api::{
        ApiError, ApiErrorBody, Authed,
        access::{letters::resolve_letter, not_found},
    },
    db::{
        self,
        letters::{
            self, CreatedLetter,
            mixed::{self, Plain},
        },
    },
    state::AppState,
};

/// A plain account template or a device-signed LetterObject.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct MixedLetterReq {
    /// Base64url protobuf. Account templates omit the signature, uid and path proof.
    pub object: String,
    /// Account addresses and per-letter peer blinds in the private sender envelope.
    #[serde(default)]
    pub bcc: Vec<String>,
    /// Current badge of the account's own carrier for peer destinations.
    pub carrier: Option<String>,
    /// Original ancestors supplied by a P2P author, root first.
    #[serde(default)]
    pub path: Vec<String>,
    /// Signed Snapshot protobufs in the forward root's exact order, base64url.
    #[serde(default)]
    pub snapshots: Vec<String>,
    /// Private uploads, in signed order. A peer's reply appends any files
    /// of the shared forward root after the reply's own attachments.
    #[serde(default)]
    pub files: Vec<String>,
}

/// The hosted send result and signed path for the sender's device outbox.
#[derive(Serialize, ToSchema)]
pub struct MixedLetterResult {
    /// Account delivery states.
    pub created: CreatedLetter,
    /// Verified forward snapshots for a carrier, never source objects or envelopes.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schema(required = false)]
    pub snapshots: Vec<String>,
    /// Base64url LetterObjects, root first. No private recipient envelopes.
    pub path: Vec<String>,
}

fn invalid() -> ApiError {
    ApiError::invalid(
        "Check the mixed Letter, its recipients and the carrier's account badge.",
        "object",
    )
}

fn decode(encoded: &str) -> Result<LetterObject, ApiError> {
    let bytes = B64.decode(encoded).map_err(|_| invalid())?;
    pb::decode::<LetterObject>(&bytes, 150_000).map_err(|_| invalid())
}

fn signed(state: &AppState, origin: &str, core: LetterCore) -> LetterObject {
    let bytes = core.encode_to_vec();
    let id = letters::content_id(&bytes);
    let key = state.instance.keys.active();
    let body = SealBody {
        typ: "msg".into(),
        iss: origin.to_owned(),
        sub: core.author,
        uid: core.uid,
        id: id.clone(),
    }
    .encode_to_vec();
    let sig = key
        .federation_signing_key()
        .sign(&[b"rchat-letter-seal2\0".as_slice(), &body].concat())
        .encode();
    LetterObject {
        id,
        core: bytes,
        seal: Seal {
            body,
            kid: key.kid.clone(),
            sig,
        }
        .encode_to_vec(),
        ..Default::default()
    }
}

/// Submit a mixed Letter
///
/// A signed P2P message must carry the sending account's current badge. For an
/// account author the server constructs the path from this account's own copies.
#[utoipa::path(post,path="/api/v1/letters/mixed",tag="Letters",operation_id="letters_mixed_send",request_body=MixedLetterReq,
    responses((status=200,description="Signed Letter and account delivery states",body=MixedLetterResult),
    (status=400,description="Invalid object, recipients or badge",body=ApiErrorBody),
    (status=404,description="Parent or feature unavailable",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn send(
    State(state): State<AppState>,
    Authed(user): Authed,
    headers: HeaderMap,
    Json(req): Json<MixedLetterReq>,
) -> Result<Json<MixedLetterResult>, ApiError> {
    if !writes_enabled(&state).await? {
        return Err(not_found());
    }
    let (origin, host) = keys::origin(&state, &headers);
    let now = state.clock.unix();
    let object = decode(&req.object)?;
    let mut c = pb::decode::<LetterCore>(&object.core, 128 * 1024).map_err(|_| invalid())?;
    let peer_author = c.author.starts_with("p2p:");
    let peers =
        c.to.iter()
            .chain(&c.cc)
            .any(|e| matches!(&e.who, Some(pb::letter_entry::Who::P2p(_))))
            || req.bcc.iter().any(|a| a.starts_with("p2p~"));
    if req.bcc.len() > 50
        || req.path.len() >= 500
        || c.ts.abs_diff(now) > 300
        || user.username.contains('@')
        || (c.kind() != pb::LetterKind::Message
            && !(peer_author && c.kind() == pb::LetterKind::Forward))
        || req.snapshots.len() > letters::forward::MAX_ITEMS
        || !mixed::valid_files(&c.files)
        || req.files.len() > 20
        || !c.kc.is_empty()
        || !c.sealed.is_empty()
    {
        return Err(invalid());
    }
    if (peer_author || peers)
        && (!db::setting_on(&state.db, "p2p").await?
            || !crate::api::access_profiles::enabled(
                &state.db,
                &user.username,
                rchat_access_policy::Switch::P2p,
                true,
            )
            .await?)
    {
        return Err(not_found());
    }
    let mut path = Vec::new();
    let mut prefix = mixed::history::Prefix::default();
    let mut verified = None;
    if peer_author {
        if req.carrier.is_some() {
            return Err(invalid());
        }
        mixed_auth::verify(&state, &user.username, &object)?;
        let mut direct = Plain::parse(object).map_err(db_error)?;
        if req.path.len() != direct.ancestors().len() {
            return Err(invalid());
        }
        for encoded in &req.path {
            let ancestor = crate::fed::mixed::ancestor(&state, &host, decode(encoded)?)
                .await
                .map_err(db_error)?;
            ancestor.check_path(&path).map_err(db_error)?;
            path.push(ancestor);
        }
        direct.check_path(&path).map_err(db_error)?;
        crate::fed::mixed::snapshots::attach_peer(
            &state,
            &host,
            path.first_mut().unwrap_or(&mut direct),
            &req.snapshots,
        )
        .await
        .map_err(db_error)?;
        verified = Some(direct);
    } else {
        if c.author != format!("{}@{host}", user.username)
            || !c.uid.is_empty()
            || !object.seal.is_empty()
            || !object.binding.is_empty()
            || !object.certs.is_empty()
            || !object.id.is_empty()
            || !req.path.is_empty()
            || !req.snapshots.is_empty()
            || !c.share.is_empty()
            || !c.parent_proof.is_empty()
            || c.parent.is_empty() != c.cid.is_empty()
            || (c.parent.is_empty() && !peers && c.files.is_empty())
        {
            return Err(invalid());
        }
        if peers {
            mixed_auth::badge(
                &state,
                &user.username,
                req.carrier.as_deref().ok_or_else(invalid)?,
            )?;
        }
        if !c.parent.is_empty() {
            resolve_letter(&state.db, &user.username, &c.cid)
                .await?
                .require_message(&state.db, &c.parent)
                .await?;
        }
    }
    let remote =
        c.to.iter()
            .chain(&c.cc)
            .filter_map(|e| match &e.who {
                Some(pb::letter_entry::Who::Acct(a)) => Some(a),
                _ => None,
            })
            .chain(&req.bcc)
            .filter_map(|a| a.split_once('@'))
            .any(|(_, peer)| peer != host);
    if remote && matches!(letters::remote_mode(&state.db).await?.as_str(), "off" | "0") {
        return Err(ApiError::invalid(
            "Letters to other instances are off on this instance.",
            "to",
        ));
    }
    // A peer replying to a forward must provide verified local copies to
    // its delivering host. No recipient list is sent to the root's origin.
    let forwarded = verified
        .as_ref()
        .filter(|m| m.core.kind() == pb::LetterKind::Forward)
        .map(|root| root.snapshots.files());
    let direct_files = forwarded.as_deref().unwrap_or(&c.files);
    let earlier = path
        .first()
        .map(|m| m.snapshots.files())
        .unwrap_or_default();
    if req.files.len() != direct_files.len() + earlier.len() {
        return Err(invalid());
    }
    let (tokens, relay_tokens) = req.files.split_at(direct_files.len());
    files::check(&state, &user.username, direct_files, tokens).await?;
    files::check(&state, &user.username, &earlier, relay_tokens).await?;
    let copies = if peer_author {
        vec![]
    } else {
        relay::prepare(&state, &user, &c.cid, &c.parent).await?
    };
    let mut tx = db::begin_write(&state.db).await?;
    let msg = if let Some(direct) = verified {
        mixed_auth::verify(&state, &user.username, &direct.wire)?;
        direct
    } else {
        if peers {
            mixed_auth::badge(
                &state,
                &user.username,
                req.carrier.as_deref().ok_or_else(invalid)?,
            )?;
        }
        (prefix, path) = mixed::history::held(&mut tx, &user.username, &c.cid, &c.parent)
            .await
            .map_err(db_error)?;
        let created = sqlx::query_scalar::<_, i64>(
            "SELECT created_at FROM users WHERE username=$1 AND uid=$2",
        )
        .bind(&user.username)
        .bind(user.uid)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(not_found)?;
        c.uid = B64.encode(Sha256::digest(
            [
                b"rchat-letter-uid1\0".as_slice(),
                state.instance.id.as_bytes(),
                &[0],
                user.username.as_bytes(),
                &[0],
                created.to_string().as_bytes(),
            ]
            .concat(),
        ))[..22]
            .to_string();
        c.ts = now;
        if peers && !prefix.complete() {
            return Err(ApiError::invalid(
                "This branch cannot be delivered over P2P. Start a new letter.",
                "parent",
            ));
        }
        prefix.reply(&mut c, &path);
        Plain::parse(signed(&state, &origin, c)).map_err(db_error)?
    };
    relay::commit(&mut tx, &user, &path, copies, now).await?;
    let created = mixed::send_on(
        &mut tx,
        &user.username,
        &host,
        &msg,
        &path,
        &prefix,
        &req.bcc,
        now,
    )
    .await
    .map_err(db_error)?;
    files::attach(&mut tx, &user.username, &msg.wire.id, tokens, now).await?;
    if !relay_tokens.is_empty() {
        relay::peer_files(&mut tx, &user.username, &path[0], relay_tokens, now).await?;
    }
    // Only the certified carrier or the original device needs the signed
    // quote bytes. These are immutable copies, never their source objects.
    let snapshots = if peers || peer_author {
        path.first().unwrap_or(&msg).snapshots.encoded()
    } else {
        vec![]
    };
    let path = path
        .iter()
        .chain(std::iter::once(&msg))
        .map(|p| B64.encode(p.wire.encode_to_vec()))
        .collect();
    tx.commit().await?;
    Ok(Json(MixedLetterResult {
        created,
        path,
        snapshots,
    }))
}

pub(crate) mod files;
mod relay;

/// Verified plain attachment bytes for this recipient only.
#[derive(Serialize, ToSchema)]
pub struct MixedLetterBlob {
    /// The checked file contents, base64url.
    pub data: String,
}

/// Download a plain attachment from an accepted mixed Letter
///
/// Only the current registration's own, readable copy grants access. Remote
/// downloads go through this instance and are checked against the signed file.
#[utoipa::path(get,path="/api/v1/letters/{cid}/messages/{id}/mixed-files/{ord}",tag="Letters",operation_id="letters_mixed_file",
    params(("cid"=String,Path,description="Letter content id"),("id"=String,Path,description="Message content id"),("ord"=i64,Path,description="Zero-based file number")),
    responses((status=200,description="Plain file contents",body=MixedLetterBlob),
        (status=404,description="File unavailable",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn file(
    State(state): State<AppState>,
    Authed(user): Authed,
    axum::extract::Path((cid, id, ord)): axum::extract::Path<(String, String, i64)>,
) -> Result<Json<MixedLetterBlob>, ApiError> {
    resolve_letter(&state.db, &user.username, &cid)
        .await?
        .require_message(&state.db, &id)
        .await?;
    let bytes = files::download(&state, &user, &cid, &id, ord).await?;
    Ok(Json(MixedLetterBlob {
        data: B64.encode(bytes),
    }))
}

#[cfg(test)]
mod tests;
