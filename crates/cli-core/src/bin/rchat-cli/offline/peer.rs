//! Read the native identity's verified, visible history. Never persist signed
//! envelopes, hidden revisions, disappearing posts or attachment secrets.
use super::{Client, CopyInfo, Exit, Result, Scope, Store, Target, requests, store};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rchat_client::{Channel, Identity, Message, PeerOptions, PlaceKind};
use rchat_crypto::hash::sha256;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, net::IpAddr};

#[derive(clap::Args)]
pub(crate) struct Args {
    /// Existing identity slot. May be omitted if the account has only one.
    #[arg(long, global = true)]
    identity: Option<String>,
    /// Bind to this IP. Direct connections can reveal it to peers. Opening the identity retries queued messages.
    #[arg(long, global = true)]
    pub(super) interface: Option<IpAddr>,
    /// Require the instance's TURN relay and never fall back to a direct connection.
    #[arg(long, global = true)]
    relay_only: bool,
    /// Connect to this saved DM before taking the local snapshot.
    #[arg(long, global = true, value_name = "DM_ROOM")]
    via: Option<String>,
    /// Print progress while walking the local history.
    #[arg(long, global = true)]
    wait: bool,
    #[command(subcommand)]
    target: Selection,
}

#[derive(clap::Subcommand)]
enum Selection {
    /// Save one visible text channel from a joined peer server.
    Channel { room: String, channel: String },
    /// Save every visible text channel from a joined peer server.
    Server { room: String },
    /// Save one existing peer DM.
    Dm { room: String },
    /// Save every active peer DM for this identity.
    Dms,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Origin {
    pub(super) slot: String,
    identity: String,
    room: String,
    channel: String,
    relay_only: bool,
}

impl Origin {
    pub(super) fn scope(&self) -> Result<Scope> {
        let bytes = serde_json::to_vec(&(&self.slot, &self.identity, &self.room, &self.channel))
            .map_err(|_| Exit::Error)?;
        Ok(Scope::Peer(sha256(&bytes)))
    }
}

pub(super) fn key(id: [u8; 32]) -> String {
    format!("p2p:{}", URL_SAFE_NO_PAD.encode(id))
}

#[derive(Serialize, Deserialize)]
pub(super) struct Post {
    id: String,
    sequence: i64,
    author: String,
    content: String,
    created_at: i64,
    thread: Option<i64>,
    attachment_count: usize,
}

impl store::Row for Post {
    fn allowed(&self, scope: Scope) -> bool {
        matches!(scope, Scope::Peer(_)) && !self.id.is_empty()
    }

    fn id(&self) -> i64 {
        self.sequence
    }
    fn root(&self) -> Option<i64> {
        self.thread
    }
    fn created(&self) -> i64 {
        self.created_at
    }
}

fn post(message: &Message, root: Option<&Message>) -> Result<Option<Post>> {
    let raw = message.peer_raw().ok_or(Exit::Refused)?;
    let content = &raw["c"];
    if !message.peer_permanent()
        || !content["fwd"].is_null()
        || content["exp"].as_f64().is_some_and(|v| v != 0.)
    {
        return Ok(None);
    }
    if content["thread"].as_str() != root.map(Message::id) {
        return Err(Exit::Conflict);
    }
    Ok(Some(Post {
        id: message.id().into(),
        sequence: message.before(),
        author: message.author().username.clone(),
        content: message.content().into(),
        created_at: raw["ev"]["ts"].as_i64().ok_or(Exit::Conflict)? / 1000,
        thread: root.map(Message::before),
        attachment_count: content["att"].as_array().map_or(0, Vec::len),
    }))
}

// The native SDK pages roots and each thread independently. Merge by receipt
// sequence for stable --before reads regardless of when a reply arrived.
#[derive(Default)]
struct History {
    rows: BTreeMap<i64, Post>,
    bytes: usize,
    omitted: usize,
}

impl History {
    async fn page(
        &mut self,
        channel: &Channel,
        root: Option<&Message>,
        before: &mut Option<i64>,
    ) -> Result<Vec<Message>> {
        let rows = match root {
            None => channel.history(*before).await,
            Some(root) => root.replies(*before).await,
        }
        .map_err(requests::failure)?;
        let mut roots = Vec::new();
        for message in rows.into_iter().rev() {
            let n = message.before();
            if n <= 0
                || before.is_some_and(|end| n >= end)
                || message.channel().id() != channel.id()
                || message.channel().place().id() != channel.place().id()
            {
                return Err(Exit::Conflict);
            }
            *before = Some(n);
            let Some(row) = post(&message, root)? else {
                self.omitted += 1;
                continue;
            };
            self.bytes += row.id.len() + row.author.len() + row.content.len() + 128;
            if self.bytes > 32 * 1024 * 1024 || self.rows.len() >= 100_000 {
                return Err(Exit::Limit);
            }
            if self.rows.insert(n, row).is_some() {
                return Err(Exit::Conflict);
            }
            if root.is_none() {
                roots.push(message);
            }
        }
        Ok(roots)
    }

    async fn walk(&mut self, channel: &Channel, wait: bool) -> Result<()> {
        let mut before = None;
        loop {
            let last = before;
            let roots = self.page(channel, None, &mut before).await?;
            if before == last {
                return Ok(());
            }
            for root in &roots {
                let mut cursor = None;
                loop {
                    let previous = cursor;
                    self.page(channel, Some(root), &mut cursor).await?;
                    if cursor == previous {
                        break;
                    }
                }
            }
            if wait {
                eprintln!(
                    "{} peer messages, {} omitted",
                    self.rows.len(),
                    self.omitted
                );
            }
        }
    }
}

async fn open(client: &Client, slot: &str, ip: IpAddr, relay_only: bool) -> Result<Identity> {
    let settings = client
        .api()
        .get_settings()
        .send()
        .await
        .map_err(requests::failure)?
        .value
        .settings;
    let policy = client
        .api()
        .account_policy()
        .send()
        .await
        .map_err(requests::failure)?
        .value;
    if !settings.p2p
        || policy
            .values
            .get("p2p")
            .and_then(serde_json::Value::as_bool)
            != Some(true)
    {
        return Err(Exit::Disabled);
    }
    let mut options = PeerOptions::new(slot, ip);
    options.relay_only = relay_only;
    // Taking a snapshot never authorizes a file offer or transfer.
    options.attachments = false;
    if !relay_only {
        eprintln!("Direct P2P connections can reveal {ip} to peers.");
    }
    Identity::open(client, options)
        .await
        .map_err(requests::failure)
}

async fn save(
    peer: &Identity,
    store: &mut Store<'_>,
    origin: &Origin,
    wait: bool,
) -> Result<CopyInfo> {
    let scope = origin.scope()?;
    if peer.id() != origin.identity {
        store.deny(scope)?;
        return Err(Exit::Refused);
    }
    let room = match peer.room(&origin.room).await {
        Ok(room) => room,
        Err(rchat_client::Error::Peer) => {
            store.deny(scope)?;
            return Err(Exit::Missing);
        }
        Err(e) => return Err(requests::failure(e)),
    };
    let Some(channel) = room
        .channels()
        .into_iter()
        .find(|c| c.id() == origin.channel)
    else {
        store.deny(scope)?;
        return Err(Exit::Missing);
    };
    let mut history = History::default();
    let result = history.walk(&channel, wait).await;
    let visible = peer
        .rooms()
        .await
        .map_err(requests::failure)?
        .into_iter()
        .any(|r| r.id() == origin.room && r.channels().iter().any(|c| c.id() == origin.channel));
    if !visible {
        store.deny(scope)?;
        return Err(Exit::Refused);
    }
    result?;
    let label = format!("{}#{}", room.name(), channel.name());
    let mut pending = store.start(Target { scope, label })?;
    pending.info.peer = Some(origin.clone());
    let rows = history.rows.into_values().rev().collect::<Vec<_>>();
    store.append(&mut pending, &rows, history.omitted)?;
    store.commit(pending)
}

pub(super) async fn download(
    client: &Client,
    store: &mut Store<'_>,
    args: &Args,
    ip: IpAddr,
) -> Result<(Vec<CopyInfo>, bool)> {
    let slots = Identity::list(client).await.map_err(requests::failure)?;
    let slot = crate::p2p::select(&slots, args.identity.clone(), false)?;
    let peer = open(client, &slot, ip, args.relay_only).await?;
    let result = async {
        if let Some(dm) = &args.via {
            if peer.room(dm).await.map_err(requests::failure)?.kind() != PlaceKind::PeerDm {
                return Err(Exit::Usage);
            }
            peer.connect(dm).await.map_err(requests::failure)?;
        }
        let mut saved = Vec::new();
        for room in peer.rooms().await.map_err(requests::failure)? {
            let wanted = match &args.target {
                Selection::Dms if room.kind() == PlaceKind::PeerDm => None,
                Selection::Dm { room: id }
                    if room.id() == id && room.kind() == PlaceKind::PeerDm =>
                {
                    None
                }
                Selection::Server { room: id }
                    if room.id() == id && room.kind() == PlaceKind::Room =>
                {
                    None
                }
                Selection::Channel { room: id, channel }
                    if room.id() == id && room.kind() == PlaceKind::Room =>
                {
                    Some(channel)
                }
                _ => continue,
            };
            for channel in room.channels() {
                if wanted.is_some_and(|id| channel.id() != id) {
                    continue;
                }
                let origin = Origin {
                    slot: slot.clone(),
                    identity: peer.id().into(),
                    room: room.id().into(),
                    channel: channel.id().into(),
                    relay_only: args.relay_only,
                };
                match save(&peer, store, &origin, args.wait).await {
                    Ok(copy) => saved.push(copy),
                    Err(_) if !saved.is_empty() => return Ok((saved, true)),
                    Err(e) => return Err(e),
                }
            }
        }
        if saved.is_empty() && !matches!(args.target, Selection::Dms) {
            return Err(Exit::Missing);
        }
        Ok((saved, false))
    }
    .await;
    peer.close().await;
    result
}

pub(super) async fn refresh(
    client: &Client,
    store: &mut Store<'_>,
    origins: &[Origin],
    interface: IpAddr,
    wait: bool,
) -> Result<(Vec<CopyInfo>, bool)> {
    let slots = Identity::list(client).await.map_err(requests::failure)?;
    let mut groups = BTreeMap::new();
    let mut failure = None;
    let mut saved = Vec::new();
    for origin in origins {
        if slots.contains(&origin.slot) {
            groups
                .entry((&origin.slot, origin.relay_only))
                .or_insert_with(Vec::new)
                .push(origin);
        } else {
            store.deny(origin.scope()?)?;
            failure = Some(Exit::Missing);
        }
    }
    for ((slot, relay_only), copies) in groups {
        let peer = match open(client, slot, interface, relay_only).await {
            Ok(peer) => peer,
            Err(e) => {
                if e == Exit::Disabled {
                    for origin in copies {
                        store.deny(origin.scope()?)?;
                    }
                }
                failure = Some(e);
                continue;
            }
        };
        for origin in copies {
            match save(&peer, store, origin, wait).await {
                Ok(copy) => saved.push(copy),
                Err(e) => failure = Some(e),
            }
        }
        peer.close().await;
    }
    if saved.is_empty()
        && let Some(e) = failure
    {
        return Err(e);
    }
    Ok((saved, failure.is_some()))
}
