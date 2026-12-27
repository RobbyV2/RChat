//! Plain snapshots are the forwarder's signed account of the source, never
//! a signature or delivery receipt from the person who wrote the original.
use rchat_fed::{
    call::Origin,
    keys::{KeySet, verified},
    pb::{self, DeliverRequest, LetterKind, Seal, SealBody, Snapshot},
};

use super::{mixed::remembered, peers};
use crate::{
    db::letters::{
        forward::{self, Snapshots},
        mixed::{Plain, account},
        sealed::invalid,
    },
    state::AppState,
};

fn listed(request: &DeliverRequest, msg: &Plain) -> sqlx::Result<Vec<Snapshot>> {
    if request.snapshots.len() > forward::MAX_ITEMS {
        return Err(invalid());
    }
    let mut wire = Vec::<Snapshot>::with_capacity(msg.core.share.len());
    for id in &msg.core.share {
        let mut matches = request.snapshots.iter().filter(|s| &s.id == id);
        let snap = matches.next().ok_or_else(invalid)?;
        if matches.next().is_some() {
            return Err(invalid());
        }
        wire.push(snap.clone());
    }
    Ok(wire)
}

fn checked(
    issuer: &Origin,
    keys: &KeySet,
    request: &DeliverRequest,
    msg: &Plain,
) -> sqlx::Result<Snapshots> {
    let wire = listed(request, msg)?;
    if msg.core.author.starts_with("p2p:") {
        return forward::device_signed(msg, wire);
    }
    if account(&msg.core.author)?.1 != issuer.authority() {
        return Err(invalid());
    }
    for snap in &wire {
        let seal = pb::decode::<Seal>(&snap.seal, 8192).map_err(|_| invalid())?;
        let body = pb::decode::<SealBody>(&seal.body, 2048).map_err(|_| invalid())?;
        if body.typ != "snap"
            || body.iss != issuer.as_str()
            || body.id != snap.id
            || body.sub != msg.core.author
            || body.uid != msg.core.uid
            || !keys.get(&seal.kid).is_some_and(|key| {
                verified(
                    key,
                    &[b"rchat-letter-seal2\0".as_slice(), &seal.body].concat(),
                    &seal.sig,
                )
            })
        {
            return Err(invalid());
        }
    }
    Snapshots::checked(&msg.core, wire)
}

/// Preflight only the caller's own signed data. This result must not depend
/// on whether any of the requested recipients exist or hold the source.
pub(super) fn validate(
    issuer: &Origin,
    keys: &KeySet,
    request: &DeliverRequest,
    msg: &Plain,
) -> sqlx::Result<()> {
    if msg.core.kind() == LetterKind::Forward {
        checked(issuer, keys, request, msg)?;
    }
    Ok(())
}

/// A forward can also be the root carried by an ordinary reply. An ancestor
/// returning to this instance must match its already verified original.
pub(crate) async fn attach(
    state: &AppState,
    local: &str,
    request: &DeliverRequest,
    msg: &mut Plain,
    path: &mut [Plain],
) -> sqlx::Result<()> {
    let root = path.first_mut().unwrap_or(msg);
    if root.core.kind() != LetterKind::Forward {
        return Ok(());
    }
    let peer = root.core.author.starts_with("p2p:");
    let host = if peer {
        None
    } else {
        Some(account(&root.core.author)?.1)
    };
    root.snapshots = if host == Some(local) || request.snapshots.is_empty() {
        let mut conn = state.db.acquire().await?;
        forward::stored(&mut conn, root).await?
    } else if peer {
        forward::device_signed(root, listed(request, root)?)?
    } else {
        let host = host.ok_or_else(invalid)?;
        let origin = peers::origin(host).ok_or_else(invalid)?;
        let keys = remembered(state, host).await?;
        checked(&origin, &keys, request, root)?
    };
    Ok(())
}

#[cfg(test)]
mod tests;
