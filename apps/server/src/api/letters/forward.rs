//! Hosted account forwards are signed here, from the sender's accepted
//! copies. No identity, source text, envelope, or upload handle comes from UI.
pub(crate) mod files;

use axum::{Json, extract::State, http::HeaderMap};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use prost::Message;
use rchat_fed::pb::{
    LetterCore, LetterEntry, LetterKind, LetterObject, P2pEntry, Snapshot, letter_entry::Who,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use utoipa::ToSchema;

use super::{db_error, keys, sealed::sign, writes_enabled};
use crate::{
    api::{ApiError, ApiErrorBody, Authed, access::not_found},
    db::{
        self,
        letters::{
            self, CreatedLetter, LocalDelivery, RemoteDelivery, forward,
            mixed::{self, Plain},
        },
    },
    state::AppState,
};

/// One source in the caller's own accepted Letters.
#[derive(Clone, Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ForwardItem {
    /// Source conversation.
    pub cid: String,
    /// Selected message in this conversation.
    pub id: String,
}

/// Forward selected plain messages into a separate conversation.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ForwardReq {
    /// Current badge of the sender's own P2P carrier, only for peer destinations.
    #[serde(default)]
    pub carrier: Option<String>,
    /// Fresh 16-byte blinding salt as base64url, only for peer destinations.
    #[serde(default)]
    pub salt: Option<String>,
    /// Selected sources. The combined selection is limited to 200 messages.
    pub items: Vec<ForwardItem>,
    /// Include each source's held ancestors. Defaults to the selected messages only.
    #[serde(default)]
    pub history: bool,
    /// Include the selected sources' files. Defaults to text only.
    #[serde(default)]
    pub files: bool,
    /// Recipients of the new letter.
    pub to: Vec<String>,
    /// Carbon copies for the new letter.
    #[serde(default)]
    pub cc: Vec<String>,
    /// Blind copies in the new author's private envelope.
    #[serde(default)]
    pub bcc: Vec<String>,
    /// Subject of the new letter.
    #[serde(default)]
    pub subject: String,
    /// Optional cover message written by the forwarder.
    #[serde(default)]
    pub body: String,
}

/// Hosted delivery result, plus the signed bytes a peer carrier needs.
#[derive(Serialize, ToSchema)]
pub struct ForwardResult {
    /// New conversation id.
    pub cid: String,
    /// Signed forward id.
    pub id: String,
    /// Local account delivery states.
    pub local: Vec<LocalDelivery>,
    /// Queued remote hosts.
    pub remote: Vec<RemoteDelivery>,
    /// Base64url LetterObject. Present only for the authorized peer carrier.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(required = false, value_type = String)]
    pub object: Option<String>,
    /// The carrier's original signed Snapshot objects, in share order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[schema(required = false)]
    pub snapshots: Vec<String>,
}

fn qualify(addresses: Vec<String>, host: &str) -> Result<Vec<String>, ApiError> {
    addresses
        .into_iter()
        .map(|s| {
            if let Some(blind) = s.strip_prefix("p2p~") {
                if blind.len() == 22
                    && blind
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
                {
                    return Ok(s);
                }
                return Err(ApiError::invalid("Check the peer recipient.", "to"));
            }
            let (user, peer) = letters::address_parts(&s)
                .ok_or_else(|| ApiError::invalid("Check the recipient address.", "to"))?;
            let address = format!("{user}@{}", peer.as_deref().unwrap_or(host));
            mixed::account(&address)
                .map_err(|_| ApiError::invalid("Use an account address.", "to"))?;
            Ok(address)
        })
        .collect()
}

fn entries(values: Vec<String>) -> Vec<LetterEntry> {
    values
        .into_iter()
        .map(|address| LetterEntry {
            who: Some(match address.strip_prefix("p2p~") {
                Some(blind) => Who::P2p(P2pEntry {
                    blind: blind.into(),
                }),
                None => Who::Acct(address),
            }),
        })
        .collect()
}

/// Forward plain Letter snapshots
///
/// The instance verifies each selected copy and signs its snapshot as the
/// forwarder's statement. No recipient from the source is included implicitly.
#[utoipa::path(post,path="/api/v1/letters/forward",tag="Letters",operation_id="letters_forward",request_body=ForwardReq,
    responses((status=200,description="New conversation and delivery states",body=ForwardResult),
    (status=400,description="Invalid selection, files or recipients",body=ApiErrorBody),
    (status=404,description="Source unavailable to this account",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn send(
    State(state): State<AppState>,
    Authed(user): Authed,
    headers: HeaderMap,
    Json(req): Json<ForwardReq>,
) -> Result<Json<ForwardResult>, ApiError> {
    if !writes_enabled(&state).await? {
        return Err(not_found());
    }
    if !(1..=forward::MAX_ITEMS).contains(&req.items.len()) {
        return Err(ApiError::invalid(
            "Select 1 to 200 messages to forward.",
            "items",
        ));
    }
    let (origin, host) = keys::origin(&state, &headers);
    let input = letters::SendInput {
        to: qualify(req.to, &host)?,
        cc: qualify(req.cc, &host)?,
        bcc: qualify(req.bcc, &host)?,
        subject: req.subject,
        body: req.body,
        files: Vec::new(),
    };
    letters::check_input(&input).map_err(|e| db_error(sqlx::Error::Protocol(e.into())))?;
    let peers = input
        .to
        .iter()
        .chain(&input.cc)
        .chain(&input.bcc)
        .any(|a| a.starts_with("p2p~"));
    let salt = if peers {
        if !db::setting_on(&state.db, "p2p").await?
            || !crate::api::access_profiles::enabled(
                &state.db,
                &user.username,
                rchat_access_policy::Switch::P2p,
                true,
            )
            .await?
        {
            return Err(not_found());
        }
        let badge = req
            .carrier
            .as_deref()
            .filter(|s| s.len() <= 12000)
            .ok_or_else(|| ApiError::invalid("Use your current account badge.", "carrier"))?;
        super::mixed_auth::badge(&state, &user.username, badge)?;
        req.salt
            .as_deref()
            .and_then(|s| B64.decode(s).ok())
            .filter(|b| b.len() == 16)
            .ok_or_else(|| ApiError::invalid("Use a fresh peer blinding salt.", "salt"))?
    } else {
        if req.carrier.is_some() || req.salt.is_some() {
            return Err(ApiError::invalid(
                "Choose a peer recipient for this carrier.",
                "carrier",
            ));
        }
        rchat_crypto::random::array::<16>()
            .map_err(ApiError::internal)?
            .to_vec()
    };
    let hosts: std::collections::BTreeSet<_> = input
        .to
        .iter()
        .chain(&input.cc)
        .chain(&input.bcc)
        .filter_map(|a| a.split_once('@').map(|(_, h)| h))
        .filter(|h| *h != host)
        .collect();
    if hosts.len() > 10 {
        return Err(db_error(sqlx::Error::Protocol("too_many_hosts".into())));
    }
    if !hosts.is_empty() && matches!(letters::remote_mode(&state.db).await?.as_str(), "off" | "0") {
        return Err(db_error(sqlx::Error::Protocol("remote_off".into())));
    }
    let items: Vec<_> = req
        .items
        .into_iter()
        .map(|item| (item.cid, item.id))
        .collect();
    // Never hold the database's write lock during a remote file pull. Recheck
    // the exact selection before signing, including its per-copy file grants.
    let prepared = if req.files {
        if !db::setting_on(&state.db, "letters_files").await? {
            return Err(ApiError::invalid(
                "Letter attachments are disabled.",
                "files",
            ));
        }
        let mut conn = state.db.acquire().await?;
        if !crate::api::access_profiles::letters_allowed(
            &mut conn,
            &user.username,
            hosts.iter().copied(),
            true,
        )
        .await?
        {
            return Err(db_error(sqlx::Error::Protocol("letters_off".into())));
        }
        let selected = forward::selection(&mut conn, &user, &host, &items, req.history, true)
            .await
            .map_err(db_error)?;
        drop(conn);
        let tokens = files::copies(&state, &user, &selected).await?;
        Some((selected, tokens))
    } else {
        None
    };
    let mut tx = db::begin_write(&state.db).await?;
    let selected = forward::selection(&mut tx, &user, &host, &items, req.history, req.files)
        .await
        .map_err(db_error)?;
    let tokens = match prepared {
        Some((earlier, tokens)) if earlier == selected => tokens,
        Some(_) => return Err(not_found()),
        None => Vec::new(),
    };
    let now = state.clock.unix();
    if let Some(badge) = &req.carrier {
        // A badge can expire while a selected remote file is being copied.
        super::mixed_auth::badge(&state, &user.username, badge)?;
    }
    let author = format!("{}@{host}", user.username);
    // Same stable registration id as ordinary hosted protobuf messages.
    let uid = B64.encode(Sha256::digest(
        [
            b"rchat-letter-uid1\0".as_slice(),
            state.instance.id.as_bytes(),
            &[0],
            user.username.as_bytes(),
            &[0],
            user.created_at.to_string().as_bytes(),
        ]
        .concat(),
    ))[..22]
        .to_string();
    let snapshots: Vec<_> = selected
        .into_iter()
        .map(|(_, snapshot)| {
            let core = snapshot.encode_to_vec();
            let id = forward::snapshot_id(&core);
            let seal = sign(&state, &origin, &author, &uid, &id, "snap");
            Snapshot { id, core, seal }
        })
        .collect();
    let c = LetterCore {
        v: 1,
        kind: LetterKind::Forward as i32,
        to: entries(input.to),
        cc: entries(input.cc),
        subject: input.subject,
        body: input.body,
        author,
        uid,
        ts: now,
        share: snapshots.iter().map(|s| s.id.clone()).collect(),
        salt,
        ..Default::default()
    };
    let core = c.encode_to_vec();
    let id = letters::content_id(&core);
    let seal = sign(&state, &origin, &c.author, &c.uid, &id, "msg");
    let mut msg = Plain::parse(LetterObject {
        id,
        core,
        seal,
        ..Default::default()
    })
    .map_err(db_error)?;
    msg.snapshots = forward::Snapshots::checked(&msg.core, snapshots).map_err(db_error)?;
    let created = mixed::send(&mut tx, &user.username, &host, &msg, &[], &input.bcc, now)
        .await
        .map_err(db_error)?;
    super::mixed::files::attach(&mut tx, &user.username, &created.id, &tokens, now).await?;
    tx.commit().await?;
    let CreatedLetter {
        cid,
        id,
        local,
        remote,
    } = created;
    Ok(Json(ForwardResult {
        cid,
        id,
        local,
        remote,
        object: peers.then(|| B64.encode(msg.wire.encode_to_vec())),
        snapshots: if peers {
            msg.snapshots.encoded()
        } else {
            vec![]
        },
    }))
}

#[cfg(test)]
mod tests;
