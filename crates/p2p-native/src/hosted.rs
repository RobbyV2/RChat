//! Download a hosted message's peer attachment without a long-lived device.
//! Send Fetch::request on the authenticated gateway, then supply the matching
//! P2pPeer reply to Fetch::save. A failure never publishes a partial file.
mod packet;
#[cfg(test)]
mod tests;

use crate::{
    blocking, local,
    peerjs::{Config, Peer},
    run_identity,
    vault::sync_parent,
};
use packet::{Packet, Stream};
use rchat_p2p::{
    host::{LinkInput, Links, Local},
    hosted::{Download, Error, IDLE_MS},
    proto::{
        bytes::hex,
        hosted::{TOKEN_MAX, valid_peer_id},
        rng::{Rng, SystemRng},
    },
};
use rchat_wire::ClientMsg;
use std::{
    io::Write,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tempfile::NamedTempFile;
use tokio::time::timeout;

/// The instance grants access to a particular host and requester tab.
/// The token is deliberately absent from any Debug representation.
pub struct Source {
    pub message_id: i64,
    pub peer_id: String,
    pub token: String,
    pub relays: Vec<String>,
}
#[derive(Debug, PartialEq, Eq)]
pub struct Receipt {
    pub bytes: u64,
    /// Older messages without a SHA-256 digest are unverified.
    pub verified: bool,
}
pub struct Fetch {
    message: i64,
    id: String,
    peer: String,
    expires: Option<i64>,
    download: Download,
}

fn error(e: Error) -> Local {
    Local::new(e.text())
}
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}
fn available(expires: Option<i64>) -> Result<(), Local> {
    if expires.is_some_and(|at| at <= now()) {
        Err(error(Error::Missing))
    } else {
        Ok(())
    }
}

impl Fetch {
    /// The attachment fields come from the original message. File names,
    /// MIME types and sizes announced by the other peer are untrusted.
    pub fn new(
        message_id: i64,
        id: String,
        size: Option<i64>,
        sha256: Option<String>,
        expires_at: Option<i64>,
    ) -> Result<Self, Local> {
        if message_id <= 0 || id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(error(Error::Missing));
        }
        available(expires_at)?;
        let size = size
            .map(u64::try_from)
            .transpose()
            .map_err(|_| error(Error::Large))?;
        Ok(Self {
            message: message_id,
            id,
            peer: hex(&SystemRng.bytes::<16>()),
            expires: expires_at,
            download: Download::new(size, sha256).map_err(error)?,
        })
    }

    pub fn request(&self) -> ClientMsg {
        ClientMsg::P2pPeer {
            message_id: self.message,
            peer_id: self.peer.clone(),
        }
    }

    /// Write to a private temporary file beside destination, verify it, then
    /// atomically publish it. Never replace an existing file. Dropping this
    /// future stops the transfer and drops the temporary file.
    pub async fn save(
        self,
        config: Config,
        source: Source,
        destination: PathBuf,
    ) -> Result<Receipt, Local> {
        if self.message != source.message_id
            || !valid_peer_id(&source.peer_id)
            || source.peer_id == self.peer
            || source.token.is_empty()
            || source.token.len() > TOKEN_MAX
        {
            return Err(error(Error::Missing));
        }
        available(self.expires)?;
        let destination = std::path::absolute(destination).map_err(local)?;
        let path = destination.clone();
        let file = blocking(move || {
            let dir = path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            NamedTempFile::new_in(dir).map_err(local)
        })
        .await?;
        let expires = self.expires;
        let task = run_identity(move || self.transfer(config, source, file));
        let (file, receipt) = match expires {
            Some(at) => timeout(
                Duration::from_secs(at.saturating_sub(now()).max(0) as u64),
                task,
            )
            .await
            .map_err(|_| error(Error::Missing))??,
            None => task.await?,
        };
        blocking(move || {
            file.as_file().sync_all().map_err(local)?;
            available(expires)?;
            file.persist_noclobber(&destination)
                .map_err(|e| local(e.error))?;
            sync_parent(&destination)?;
            Ok(receipt)
        })
        .await
    }

    async fn transfer(
        mut self,
        config: Config,
        source: Source,
        mut file: NamedTempFile,
    ) -> Result<(NamedTempFile, Receipt), Local> {
        let (peer, mut events, link) = Peer::download(config, self.peer, &source, &self.id).await?;
        peer.send(link, packet::get(&self.id, &source.token))?;
        let mut stream = Stream::default();
        let idle = Duration::from_millis(IDLE_MS);
        loop {
            let input = timeout(idle, events.recv())
                .await
                .map_err(|_| Local::new("P2P download timed out"))?;
            let frames = match input {
                Some(LinkInput::Drained { .. }) => continue,
                Some(LinkInput::Data {
                    link: origin,
                    frames,
                }) if origin == link => frames,
                _ => return Err(Local::new("P2P download interrupted")),
            };
            for frame in frames {
                let legacy_cap = if self.download.total().is_none() {
                    self.download.legacy_cap()
                } else {
                    0
                };
                let Some(packet) = stream.push(&frame, &self.id, legacy_cap).map_err(error)? else {
                    continue;
                };
                let legacy = matches!(packet, Packet::Legacy(_));
                match packet {
                    Packet::Meta(size) => {
                        self.download.meta(size, false).map_err(error)?;
                        continue;
                    }
                    Packet::Chunk(bytes) | Packet::Legacy(bytes) => {
                        let n = bytes.len() as u64;
                        if legacy {
                            self.download.meta(n, true).map_err(error)?
                        }
                        self.download.chunk(&bytes).map_err(error)?;
                        file = blocking(move || {
                            file.write_all(&bytes).map_err(local)?;
                            Ok(file)
                        })
                        .await?;
                        let stored = self.download.stored(n).map_err(error)?;
                        if !legacy {
                            peer.send(link, packet::ack(&self.id, stored))?;
                            continue;
                        }
                    }
                    Packet::End => (),
                }
                let bytes = self.download.received();
                let verified = self.download.finish().map_err(error)?;
                peer.close(link);
                return Ok((file, Receipt { bytes, verified }));
            }
        }
    }
}
