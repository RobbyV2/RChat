//! A persistent P2P device runs on the native host's local task set.
//! Value types and bounded queues cross the runtime boundary. No session
//! state, device key or pending local task is shared with a caller.
mod call;
pub use call::{PeerCall, PeerCallEvent};
mod device;
mod download;
mod receipts;
mod room;
mod runtime;
mod slots;
use slots::Slot;
#[cfg(test)]
mod tests;

use crate::{
    Author, Channel, Client, Error, Event, Member, Message, Place, PlaceKind, Response, Result,
    Secret,
};
use rchat_p2p_native::{
    core::{
        proto::{card, limits},
        server::codes,
    },
    peerjs::Config,
    run_identity,
};
use serde_json::{Value, json};
use std::{net::IpAddr, sync::Arc, time::Duration};
use tokio::sync::{broadcast, mpsc, oneshot, watch};

/// The caller explicitly selects the interface whose address peers may learn.
/// Additional relay hosts are accepted only with the owner's permission.
pub struct PeerOptions {
    pub slot: String,
    pub interface: IpAddr,
    pub allowed_relays: Vec<String>,
    /// Use only the signed-in instance's UDP TURN service, with no direct fallback.
    pub relay_only: bool,
    /// Disable file offers, including serving files from earlier sessions.
    pub attachments: bool,
}

impl PeerOptions {
    pub fn new(slot: impl Into<String>, interface: IpAddr) -> Self {
        Self {
            slot: slot.into(),
            interface,
            allowed_relays: vec![],
            relay_only: false,
            attachments: true,
        }
    }
}

#[derive(Clone)]
pub struct Identity(Arc<Inner>);

struct Inner {
    client: Client,
    public: Public,
    requests: mpsc::Sender<Request>,
    notices: broadcast::Sender<Arc<Notice>>,
    stopped: watch::Receiver<bool>,
}

pub struct PeerEvents {
    identity: Identity,
    incoming: broadcast::Receiver<Arc<Notice>>,
    stopped: watch::Receiver<bool>,
}

struct Public {
    id: String,
    device: String,
    card: String,
}

#[derive(Clone)]
struct Info {
    id: String,
    kind: PlaceKind,
    name: String,
    channels: Vec<(String, String)>,
}

pub(crate) struct PeerPlace {
    pub identity: Identity,
    pub id: String,
    pub name: String,
    pub kind: PlaceKind,
    pub channels: Vec<(String, String)>,
}

#[derive(Clone)]
pub(crate) struct PeerPost {
    pub id: String,
    pub author: Author,
    pub text: String,
    pub raw: Value,
    pub sequence: i64,
    pub expires: Option<i64>,
    pub local: bool,
}

struct Notice {
    raw: Value,
    post: Option<(Info, String, PeerPost)>,
}

type Reply<T> = oneshot::Sender<Result<T>>;
type Upload = (String, Vec<u8>);

enum Request {
    Call {
        room: String,
        answer_only: bool,
        answer: Reply<PeerCall>,
    },
    Contact(Value, Reply<Info>),
    Connect(String, Reply<()>),
    Join(Value, Reply<Info>),
    Place(String, Reply<Info>),
    Rooms(Reply<Vec<Info>>),
    Stored(String, String, Reply<watch::Receiver<bool>>),
    Pending(Reply<Vec<(String, String)>>),
    Download {
        room: String,
        id: String,
        index: usize,
        via: String,
        answer: Reply<(String, Secret<Vec<u8>>)>,
    },
    Members(String, Option<String>, Reply<Response<Vec<Member>>>),
    History(
        String,
        String,
        Option<String>,
        Option<i64>,
        Reply<Vec<PeerPost>>,
    ),
    Send {
        room: String,
        channel: String,
        kind: &'static str,
        body: Value,
        file: Option<Upload>,
        via: Option<String>,
        answer: Reply<Option<PeerPost>>,
    },
    Export(Secret<String>, Reply<Value>),
    Close,
}

enum Start {
    Create(String),
    Open,
    Import(Value, Secret<String>),
    Paired(Secret<Vec<u8>>),
}

impl Identity {
    pub async fn create(client: &Client, options: PeerOptions, name: &str) -> Result<Self> {
        Self::start(client, options, Start::Create(name.to_owned())).await
    }

    pub async fn open(client: &Client, options: PeerOptions) -> Result<Self> {
        Self::start(client, options, Start::Open).await
    }

    /// Import the encrypted P2P section of an account export. As in the
    /// browser, a move rotates the signing device and revokes its predecessor.
    pub async fn import(
        client: &Client,
        options: PeerOptions,
        section: Value,
        passphrase: Secret<String>,
    ) -> Result<Self> {
        Self::start(client, options, Start::Import(section, passphrase)).await
    }

    /// The compressed P2P dump received inside a verified pairing channel.
    /// The bytes include device secrets and must never be logged or stored in the clear.
    pub async fn paired(
        client: &Client,
        options: PeerOptions,
        dump: Secret<Vec<u8>>,
    ) -> Result<Self> {
        Self::start(client, options, Start::Paired(dump)).await
    }

    async fn start(client: &Client, options: PeerOptions, mode: Start) -> Result<Self> {
        let mut config = Config::direct(client.peer_origin()?, options.interface);
        config.allowed_relays = options.allowed_relays;
        if options.relay_only {
            if !config.allowed_relays.is_empty() {
                return Err(Error::Content);
            }
            let ice = client.api().ice().send().await?.value;
            config.servers = relays(ice, client.server_time_ms() / 1000)?;
            config.relay_only = true;
        }
        let slot = Slot::for_client(client, &options.slot).await?;
        Self::launch(client, config, slot, mode, options.attachments).await
    }

    async fn launch(
        client: &Client,
        config: Config,
        slot: Slot,
        mode: Start,
        attachments: bool,
    ) -> Result<Self> {
        let (requests, rx) = mpsc::channel(32);
        let (notices, _) = broadcast::channel(128);
        let (ready, started) = oneshot::channel();
        let (stop, stopped) = watch::channel(false);
        let owner = client.clone();
        let events = notices.clone();
        tokio::spawn(async move {
            let task = run_identity(move || {
                runtime::run(config, slot, mode, rx, ready, events, attachments)
            });
            tokio::select! {
                _ = owner.ended() => (),
                _ = task => (),
            }
            stop.send_replace(true);
        });
        let public = started.await.map_err(|_| Error::Peer)??;
        Ok(Self(Arc::new(Inner {
            client: client.clone(),
            public,
            requests,
            notices,
            stopped,
        })))
    }

    pub fn id(&self) -> &str {
        &self.0.public.id
    }
    pub fn device_id(&self) -> &str {
        &self.0.public.device
    }
    pub fn card(&self) -> &str {
        &self.0.public.card
    }

    pub fn events(&self) -> PeerEvents {
        PeerEvents {
            identity: self.clone(),
            incoming: self.0.notices.subscribe(),
            stopped: self.0.stopped.clone(),
        }
    }

    async fn ask<T>(&self, request: impl FnOnce(Reply<T>) -> Request) -> Result<T> {
        let (tx, rx) = oneshot::channel();
        let req = request(tx);
        tokio::time::timeout(Duration::from_secs(60), async {
            self.0.requests.send(req).await.map_err(|_| Error::Peer)?;
            rx.await.map_err(|_| Error::Peer)?
        })
        .await
        .map_err(|_| Error::Transport)?
    }

    fn place(&self, info: Info) -> Place {
        Place::from_peer(
            self.0.client.clone(),
            PeerPlace {
                identity: self.clone(),
                id: info.id,
                name: info.name,
                kind: info.kind,
                channels: info.channels,
            },
        )
    }

    /// Active direct conversations and joined P2P servers on this identity.
    pub async fn rooms(&self) -> Result<Vec<Place>> {
        Ok(self
            .ask(Request::Rooms)
            .await?
            .into_iter()
            .map(|info| self.place(info))
            .collect())
    }

    /// Wait for any recipient of a recent message to acknowledge storing its
    /// event. This does not confirm that a file was downloaded or a message read.
    pub async fn wait_stored(&self, room: &str, event_id: &str) -> Result<()> {
        tokio::time::timeout(Duration::from_secs(60), async {
            let mut stored = self
                .ask(|tx| Request::Stored(room.into(), event_id.into(), tx))
                .await?;
            stored
                .wait_for(|ready| *ready)
                .await
                .map_err(|_| Error::Transport)?;
            Ok(())
        })
        .await
        .map_err(|_| Error::Transport)?
    }

    /// Pin the signed device certificates in a contact card and allow
    /// incoming sessions from that identity. Use connect to dial it.
    pub async fn add_contact(&self, code: &str) -> Result<Place> {
        let card = card::decode_card(code).ok_or(Error::Content)?;
        if card["sig_host"] != self.0.client.peer_origin()?.authority() {
            return Err(Error::Origin);
        }
        self.ask(|tx| Request::Contact(card, tx))
            .await
            .map(|info| self.place(info))
    }

    /// Dial a saved DM. The remote must also have accepted this contact.
    pub async fn connect(&self, room: &str) -> Result<()> {
        self.ask(|tx| Request::Connect(room.into(), tx)).await
    }

    /// Commit a signed post and its retry destination together. The destination
    /// is a mutual contact's DM ID even when sending to a shared server.
    pub async fn enqueue(
        &self,
        room: &str,
        channel: &str,
        via: &str,
        text: &str,
        file: Option<(String, Vec<u8>)>,
    ) -> Result<String> {
        self.ask(|answer| Request::Send {
            room: room.into(),
            channel: channel.into(),
            kind: "msg",
            body: json!({"body":text}),
            file,
            via: Some(via.into()),
            answer,
        })
        .await?
        .map(|p| p.id)
        .ok_or(Error::Peer)
    }

    /// (Room, event) pairs still waiting for storage acknowledgments.
    pub async fn pending(&self) -> Result<Vec<(String, String)>> {
        self.ask(Request::Pending).await
    }

    /// Fetch one attachment from a connected contact. The index is zero based.
    /// The name is untrusted. Only verified, complete data is returned.
    pub async fn download(
        &self,
        room: &str,
        id: &str,
        index: usize,
        via: &str,
    ) -> Result<(String, Secret<Vec<u8>>)> {
        self.ask(|answer| Request::Download {
            room: room.into(),
            id: id.into(),
            index,
            via: via.into(),
            answer,
        })
        .await
    }

    /// Redeem a server invitation, verify its ACL and wait for admission.
    pub async fn join(&self, code: &str) -> Result<Place> {
        let invite = codes::parse(code, false).ok_or(Error::Content)?;
        self.ask(|tx| Request::Join(invite, tx))
            .await
            .map(|info| self.place(info))
    }

    pub async fn room(&self, id: &str) -> Result<Place> {
        self.ask(|tx| Request::Place(id.into(), tx))
            .await
            .map(|info| self.place(info))
    }

    pub async fn export(&self, passphrase: Secret<String>) -> Result<Value> {
        self.ask(|tx| Request::Export(passphrase, tx)).await
    }

    pub async fn close(&self) {
        let mut stopped = self.0.stopped.clone();
        let _ = self.0.requests.send(Request::Close).await;
        let _ = stopped.wait_for(|stopped| *stopped).await;
    }

    pub(crate) async fn members(
        &self,
        room: &str,
        cursor: Option<String>,
    ) -> Result<Response<Vec<Member>>> {
        self.ask(|tx| Request::Members(room.into(), cursor, tx))
            .await
    }

    pub(crate) async fn history(
        &self,
        channel: &Channel,
        thread: Option<&str>,
        before: Option<i64>,
    ) -> Result<Vec<Message>> {
        let posts = self
            .ask(|tx| {
                Request::History(
                    channel.place().id().into(),
                    channel.id().into(),
                    thread.map(str::to_owned),
                    before,
                    tx,
                )
            })
            .await?;
        Ok(posts
            .into_iter()
            .map(|post| channel.peer_message(post, None))
            .collect())
    }

    async fn send(
        &self,
        channel: &Channel,
        kind: &'static str,
        body: Value,
        file: Option<Upload>,
    ) -> Result<Option<Message>> {
        let post = self
            .ask(|answer| Request::Send {
                room: channel.place().id().into(),
                channel: channel.id().into(),
                kind,
                body,
                file,
                via: None,
                answer,
            })
            .await?;
        Ok(post.map(|post| channel.peer_message(post, None)))
    }

    pub(crate) async fn post(&self, channel: &Channel, body: Value) -> Result<Message> {
        self.send(channel, "msg", body, None)
            .await?
            .ok_or(Error::Peer)
    }
    pub(crate) async fn send_file(
        &self,
        channel: &Channel,
        text: &str,
        name: &str,
        bytes: Vec<u8>,
    ) -> Result<Message> {
        self.send(
            channel,
            "msg",
            json!({"body":text}),
            Some((name.into(), bytes)),
        )
        .await?
        .ok_or(Error::Peer)
    }
    pub(crate) async fn edit(&self, message: &Message, content: &str) -> Result<Message> {
        self.send(
            message.channel(),
            "edit",
            json!({"target":message.id(),"body":content}),
            None,
        )
        .await?
        .ok_or(Error::Peer)
    }
    pub(crate) async fn mark(
        &self,
        message: &Message,
        kind: &'static str,
        mut body: Value,
    ) -> Result<()> {
        body["target"] = message.id().into();
        self.send(message.channel(), kind, body, None)
            .await
            .map(|_| ())
    }
}

fn relays(ice: crate::api::IceServers, now: i64) -> Result<Vec<rchat_route::rtc::Server>> {
    use rchat_route::rtc::{Credentials, Server};
    if ice.expires_at <= now {
        return Err(Error::Transport);
    }
    let mut servers = Vec::new();
    for entry in ice.ice_servers {
        let (Some(user), Some(pass)) = (entry.username.flatten(), entry.credential.flatten())
        else {
            continue;
        };
        for url in entry.urls {
            if url.starts_with("turn:")
                && !url.contains("?transport=tcp")
                && let Some(credentials) = Credentials::new(user.clone(), pass.clone())
                && let Some(server) = Server::parse(&url, Some(credentials))
            {
                servers.push(server);
                if servers.len() > 32 {
                    return Err(Error::Content);
                }
            }
        }
    }
    if servers.is_empty() {
        return Err(Error::Transport);
    }
    Ok(servers)
}

impl PeerEvents {
    pub async fn next(&mut self) -> Option<Result<Event>> {
        let notification = tokio::select! {
            _ = self.stopped.wait_for(|stop| *stop) => return None,
            next = self.incoming.recv() => next,
        };
        let notice = match notification {
            Ok(item) => item,
            Err(broadcast::error::RecvError::Lagged(_)) => return Some(Err(Error::Peer)),
            Err(broadcast::error::RecvError::Closed) => return None,
        };
        let message = notice.post.as_ref().and_then(|(info, id, post)| {
            self.identity
                .place(info.clone())
                .channels()
                .into_iter()
                .find(|c| c.id() == id)
                .map(|ch| ch.peer_message(post.clone(), Some(false)))
        });
        Some(Ok(Event::Peer {
            raw: notice.raw.clone(),
            message,
        }))
    }
}
