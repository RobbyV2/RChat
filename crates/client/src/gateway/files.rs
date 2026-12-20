use super::{Client, ClientMsg, Error, Result, WsEvent};
use crate::wire::{MediaKind, Message};
pub use rchat_p2p_native::hosted::Receipt;
use rchat_p2p_native::{
    hosted::{Fetch, Source},
    peerjs::Config,
};
use std::{collections::BTreeMap, net::IpAddr, path::PathBuf, time::Duration};
use tokio::{
    sync::{mpsc, oneshot},
    time::timeout,
};

struct Request {
    id: i64,
    frame: ClientMsg,
    response: oneshot::Sender<Result<Source>>,
}

/// A handle to the live gateway. Keep consuming its events during the download.
#[derive(Clone)]
pub struct PeerFiles {
    client: Client,
    tx: mpsc::Sender<Request>,
}

impl PeerFiles {
    /// Save an available peer attachment to a new file. Pass the network interface
    /// to use for a direct peer connection. A configured proxy may never be bypassed.
    pub async fn save(
        &self,
        message: &Message,
        interface: IpAddr,
        destination: PathBuf,
    ) -> Result<Receipt> {
        let media = message
            .media
            .as_ref()
            .filter(|m| matches!(m.kind, MediaKind::P2p) && !m.removed)
            .ok_or(Error::Attachment)?;
        let instance = self.client.peer_origin()?;
        let fetch = Fetch::new(
            message.id,
            media.id.clone(),
            media.size,
            media.sha256.clone(),
            media.expires_at,
        )
        .map_err(|_| Error::Attachment)?;
        let (response, rx) = oneshot::channel();
        let source = timeout(Duration::from_secs(20), async {
            self.tx
                .send(Request {
                    id: message.id,
                    frame: fetch.request(),
                    response,
                })
                .await
                .map_err(|_| Error::Transport)?;
            rx.await.map_err(|_| Error::Transport)?
        })
        .await
        .map_err(|_| Error::Transport)??;
        tokio::select! {
            _ = self.client.ended()=>Err(Error::Credential),
            result = fetch.save(Config::direct(instance,interface),source,destination)=>result.map_err(|_|Error::Attachment),
        }
    }
}

pub(super) struct Queue {
    rx: mpsc::Receiver<Request>,
    pending: BTreeMap<i64, oneshot::Sender<Result<Source>>>,
}

pub(super) fn channel(client: Client) -> (PeerFiles, Queue) {
    let (tx, rx) = mpsc::channel(16);
    (
        PeerFiles { client, tx },
        Queue {
            rx,
            pending: BTreeMap::new(),
        },
    )
}

impl Queue {
    pub fn disconnected(&mut self) {
        self.pending.clear();
    }

    pub async fn next(&mut self) -> Option<ClientMsg> {
        loop {
            let request = self.rx.recv().await?;
            self.pending.retain(|_, tx| !tx.is_closed());
            if request.response.is_closed() {
                continue;
            }
            if self.pending.contains_key(&request.id) || self.pending.len() >= 16 {
                let _ = request.response.send(Err(Error::Attachment));
                continue;
            }
            self.pending.insert(request.id, request.response);
            return Some(request.frame);
        }
    }

    pub fn deliver(&mut self, event: &WsEvent) -> bool {
        let WsEvent::P2pPeer {
            message_id,
            peer_id,
            token,
            error,
            relays,
            ..
        } = event
        else {
            return false;
        };
        let Some(tx) = self.pending.remove(message_id) else {
            return false;
        };
        let source = match (peer_id, token, error) {
            (Some(peer), Some(grant), None) => Ok(Source {
                message_id: *message_id,
                peer_id: peer.clone(),
                token: grant.clone(),
                relays: relays.clone(),
            }),
            _ => Err(Error::Attachment),
        };
        let _ = tx.send(source);
        true
    }
}
