//! A separate endpoint prevents a server that predates sealed mail from
//! interpreting a submission as a plain Letter with empty fields.
use axum::{
    Json,
    extract::{Path, State},
    http::HeaderMap,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use prost::Message;
use rchat_fed::pb::{self, KeyWrap, LetterObject, Seal, SealBody, Snapshot};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::Row;
use std::collections::{BTreeMap, BTreeSet};
use utoipa::ToSchema;

use super::{db_error, keys, writes_enabled};
use crate::api::{
    ApiError, ApiErrorBody, Authed,
    access::{letters::resolve_letter, not_found},
    e2ee::E2eeOn,
};
use crate::db::{
    self,
    letters::{
        self, CreatedLetter,
        sealed::{self, Object},
    },
};
use crate::state::AppState;

/// The key wrap for one holder of a sealed message.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct LetterRecipient {
    /// Fully qualified user@host address of the holder.
    pub address: String,
    /// Serialized KeyWrap, base64url.
    pub wrap: String,
}

/// Encrypted content, files and recipient key wraps for a single sealed Letter.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SealedLetterReq {
    /// Exact LetterCore protobuf, base64url. Contains no plaintext body or subject.
    pub core: String,
    /// One entry for each To, Cc and Bcc address and the sender.
    pub recipients: Vec<LetterRecipient>,
    /// Blind-copy addresses. They are kept only in each sender's private envelope.
    #[serde(default)]
    pub bcc: Vec<String>,
    /// Ciphertext blobs in core order, then any snapshot's blobs in snapshot order.
    pub files: Vec<String>,
    /// A single encrypted forward, encoded as a Snapshot protobuf.
    pub snapshot: Option<String>,
}

fn invalid() -> ApiError {
    ApiError::invalid("Invalid sealed Letter or changed recipient key.", "core")
}

pub(super) fn sign(
    state: &AppState,
    origin: &str,
    author: &str,
    uid: &str,
    id: &str,
    typ: &str,
) -> Vec<u8> {
    let key = state.instance.keys.active();
    let body = SealBody {
        typ: typ.into(),
        iss: origin.into(),
        sub: author.into(),
        uid: uid.into(),
        id: id.into(),
    }
    .encode_to_vec();
    let sig = key
        .federation_signing_key()
        .sign(&[b"rchat-letter-seal2\0".as_slice(), &body].concat())
        .encode();
    Seal {
        body,
        kid: key.kid.clone(),
        sig,
    }
    .encode_to_vec()
}

/// Send a sealed Letter, forward or reply
///
/// Submit an encrypted message with one key wrap for each recipient and
/// the sender. The instance validates delivery addresses and queues remote copies.
#[utoipa::path(post,path="/api/v1/letters/sealed",tag="Letters",operation_id="letters_send_sealed",request_body=SealedLetterReq,
    responses((status=200,description="The Letter and delivery states",body=CreatedLetter),
    (status=400,description="Invalid core, unavailable key or incompatible instance",body=ApiErrorBody),
    (status=404,description="Parent unavailable",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn send(
    State(state): State<AppState>,
    _on: E2eeOn,
    Authed(user): Authed,
    headers: HeaderMap,
    Json(req): Json<SealedLetterReq>,
) -> Result<Json<CreatedLetter>, ApiError> {
    if !writes_enabled(&state).await? {
        return Err(not_found());
    }
    let (origin, host) = keys::origin(&state, &headers);
    let author = format!("{}@{host}", user.username);
    let now = state.clock.unix();
    let core = B64.decode(req.core).map_err(|_| invalid())?;
    let id = letters::content_id(&core);
    let snapshot = req
        .snapshot
        .map(|s| {
            let raw = B64.decode(s).map_err(|_| invalid())?;
            pb::decode::<Snapshot>(&raw, sealed::MAX_CORE).map_err(|_| invalid())
        })
        .transpose()?;
    let mut msg = Object::parse(
        LetterObject {
            id: id.clone(),
            core,
            ..Default::default()
        },
        snapshot,
    )
    .map_err(db_error)?;
    let c = &msg.core;
    if c.author != author
        || c.uid != user.uid.to_string()
        || c.ts.abs_diff(now) > 300
        || req.files.len() != msg.files().count()
        || !(2..=51).contains(&req.recipients.len())
        || req.bcc.len() > 50
    {
        return Err(invalid());
    }
    if !c.parent.is_empty() {
        resolve_letter(&state.db, &user.username, &msg.cid)
            .await?
            .require_message(&state.db, &c.parent)
            .await?;
    }
    let files = req
        .files
        .into_iter()
        .zip(msg.files())
        .map(|(text, meta)| {
            let raw = B64.decode(text).map_err(|_| invalid())?;
            if raw.len() as u64 != meta.size || Sha256::digest(&raw)[..] != meta.sha256 {
                return Err(invalid());
            }
            Ok(raw)
        })
        .collect::<Result<Vec<_>, ApiError>>()?;
    let mut wraps = BTreeMap::new();
    let mut hosts = BTreeSet::new();
    for recipient in req.recipients {
        let address = recipient.address.to_ascii_lowercase();
        let (_, peer) = sealed::parts(&address).map_err(db_error)?;
        if peer != host {
            hosts.insert(peer.to_string());
        }
        let bytes = B64.decode(recipient.wrap).map_err(|_| invalid())?;
        let wrap = pb::decode::<KeyWrap>(&bytes, 4096).map_err(|_| invalid())?;
        if wraps.insert(address, wrap).is_some() {
            return Err(invalid());
        }
    }
    let mut bcc = Vec::new();
    for address in req.bcc {
        let address = address.to_ascii_lowercase();
        let (_, peer) = sealed::parts(&address).map_err(db_error)?;
        if peer != host {
            hosts.insert(peer.to_string());
        }
        bcc.push(address);
    }
    bcc.sort();
    bcc.dedup();
    if bcc
        .iter()
        .any(|a| a == &author || msg.to.iter().chain(msg.cc.iter()).any(|x| x == a))
    {
        return Err(invalid());
    }
    let expected = std::iter::once(&author)
        .chain(msg.to.iter())
        .chain(msg.cc.iter())
        .chain(bcc.iter())
        .collect::<BTreeSet<_>>();
    if hosts.len() > 10
        || wraps.len() != expected.len()
        || expected.iter().any(|a| !wraps.contains_key(*a))
    {
        return Err(invalid());
    }
    if !hosts.is_empty() && matches!(letters::remote_mode(&state.db).await?.as_str(), "off" | "0") {
        return Err(db_error(sqlx::Error::Protocol("remote_off".into())));
    }
    // Do network work before taking the database write lock.
    for (address, w) in &wraps {
        let (name, peer) = sealed::parts(address).map_err(db_error)?;
        if peer == host {
            continue;
        }
        let key = crate::fed::sealed::lookup(&state, name, peer)
            .await?
            .ok_or_else(invalid)?;
        let binding = keys::check(&key, address, now).ok_or_else(invalid)?;
        if !sealed::valid_wrap(w, &id, &B64.encode(binding.r#pub)) {
            return Err(invalid());
        }
    }
    msg.object.seal = sign(&state, &origin, &author, &c.uid, &id, "msg");
    if let Some(s) = &mut msg.snapshot {
        s.seal = sign(&state, &origin, &author, &c.uid, &s.id, "snap");
    }
    let mut tx = db::begin_write(&state.db).await?;
    let result = sealed::send(
        &mut tx,
        &user.username,
        &host,
        &msg,
        &wraps,
        &bcc,
        &files,
        now,
    )
    .await
    .map_err(db_error)?;
    tx.commit().await?;
    Ok(Json(result))
}

/// One encrypted attachment from a sealed Letter.
#[derive(Serialize, ToSchema)]
pub struct LetterBlob {
    /// Padded encrypted file, base64url.
    pub data: String,
}

/// Read a sealed file on a held, accepted message
///
/// Returns the encrypted attachment at the requested position. The caller
/// must hold the message and must have accepted any pending request.
#[utoipa::path(get,path="/api/v1/letters/{cid}/messages/{id}/files/{ord}",tag="Letters",operation_id="letters_sealed_file",
    params(("cid"=String,Path,description="Letter id"),("id"=String,Path,description="Message id"),("ord"=i64,Path,description="Zero-based position")),
    responses((status=200,description="Encrypted bytes",body=LetterBlob),
    (status=404,description="File unavailable",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn file(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((cid, id, ord)): Path<(String, String, i64)>,
) -> Result<Json<LetterBlob>, ApiError> {
    resolve_letter(&state.db, &user.username, &cid)
        .await?
        .require_message(&state.db, &id)
        .await?;
    // Pull shared files only from the host that sent this holder the path.
    // Contacting the original author would identify a private reply's recipients.
    let row = sqlx::query(
        "SELECT d.data,f.sha256,f.size,
            CASE WHEN b.reasons='chain' THEN via.author ELSE o.author END AS source,
            CASE WHEN b.reasons='chain' THEN via.local_author ELSE o.local_author END AS local_source
        FROM letter_box b JOIN letter_files f ON f.id=b.id
        JOIN letter_sealed s ON s.id=b.id JOIN letter_objects o ON o.id=b.id AND o.cid=b.cid
        LEFT JOIN letter_sealed_files d ON d.id=b.id AND d.ord=f.ord
        LEFT JOIN letter_box direct ON direct.username=b.username AND direct.cid=b.cid
            AND direct.id=b.by_id AND direct.request=0 AND direct.hidden=0 AND direct.mod_removed=0
        LEFT JOIN letter_share a ON a.id=direct.id AND a.shared=b.id
        LEFT JOIN letter_objects via ON via.id=a.id AND via.cid=b.cid
        WHERE b.username=$1 AND b.cid=$2 AND b.id=$3 AND f.ord=$4
            AND b.hidden=0 AND b.request=0 AND b.mod_removed=0 AND b.files=1",
    )
    .bind(&user.username)
    .bind(&cid)
    .bind(&id)
    .bind(ord)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(not_found)?;
    let data = match row.try_get::<Option<Vec<u8>>, _>("data")? {
        Some(data) => data,
        None => {
            if row.try_get::<Option<String>, _>("local_source")?.is_some() {
                return Err(not_found());
            }
            let source = row
                .try_get::<Option<String>, _>("source")?
                .ok_or_else(not_found)?;
            let (_, host) = sealed::parts(&source).map_err(db_error)?;
            let hash: String = row.try_get("sha256")?;
            let size: i64 = row.try_get("size")?;
            let data = crate::fed::sealed::pull_file(&state, host, &user.username, &id, &hash)
                .await
                .filter(|bytes| bytes.len() as i64 == size)
                .ok_or_else(not_found)?;
            // Re-host only the verified ciphertext. A future path shared with
            // another holder can then be served by this instance.
            sqlx::query(
                "INSERT INTO letter_sealed_files(id,ord,data)
                 SELECT f.id,f.ord,$3 FROM letter_files f
                 WHERE f.id=$1 AND f.ord=$2 AND f.sha256=$4
                 ON CONFLICT(id,ord) DO NOTHING",
            )
            .bind(&id)
            .bind(ord)
            .bind(&data)
            .bind(hash)
            .execute(&state.db)
            .await?;
            data
        }
    };
    Ok(Json(LetterBlob {
        data: B64.encode(data),
    }))
}
