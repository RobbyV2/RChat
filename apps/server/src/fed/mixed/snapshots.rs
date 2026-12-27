//! A peer may supply a device-signed forward, or reply to a signed forward it
//! received. Trust that root first. Its share names snapshots, not mailbox ids.
use super::*;
use crate::db::letters::forward::{self, Snapshots};

pub(crate) async fn attach_peer(
    state: &AppState,
    local: &str,
    root: &mut Plain,
    encoded: &[String],
) -> sqlx::Result<()> {
    if root.core.kind() != pb::LetterKind::Forward {
        return if encoded.is_empty() {
            Ok(())
        } else {
            Err(invalid())
        };
    }
    if encoded.len() != root.core.share.len() || encoded.len() > forward::MAX_ITEMS {
        return Err(invalid());
    }
    if root.core.author.starts_with("p2p:") {
        root.snapshots = forward::device_snapshots(root, encoded)?;
        return Ok(());
    }
    let wire = encoded
        .iter()
        .map(|s| {
            let raw = B64.decode(s).map_err(|_| invalid())?;
            pb::decode::<pb::Snapshot>(&raw, 150_000).map_err(|_| invalid())
        })
        .collect::<sqlx::Result<Vec<_>>>()?;
    let (_, host) = account(&root.core.author)?;
    if host == local {
        // A local author's returning object must be exactly the signed bytes
        // previously stored here. Never trust peer-supplied replacement text.
        let mut conn = state.db.acquire().await?;
        let stored = forward::stored(&mut conn, root).await?;
        if stored.encoded() != encoded {
            return Err(invalid());
        }
        root.snapshots = stored;
    } else {
        let issuer = peers::origin(host).ok_or_else(invalid)?;
        let keys = remembered(state, host).await?;
        let request = DeliverRequest {
            snapshots: wire,
            ..Default::default()
        };
        crate::fed::forward::validate(&issuer, &keys, &request, root)?;
        root.snapshots = Snapshots::checked(&root.core, request.snapshots)?;
    }
    Ok(())
}
