//! Places and messages keep the client that obtained them.
#[cfg(feature = "p2p")]
use crate::peer::{PeerPlace, PeerPost};
use crate::{
    Client, Error, Response, Result, api,
    wire::{self, WsEvent},
};
#[cfg(feature = "p2p")]
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use tokio::sync::OnceCell;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlaceKind {
    Server,
    Dm,
    Room,
    PeerDm,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Author {
    pub username: String,
    pub display_name: String,
}

impl From<&wire::UserRef> for Author {
    fn from(user: &wire::UserRef) -> Self {
        Self {
            username: user.username.clone(),
            display_name: user.display_name.clone(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Member {
    pub author: Author,
    pub online: bool,
}

impl From<&wire::Member> for Member {
    fn from(member: &wire::Member) -> Self {
        Self {
            author: (&member.user).into(),
            online: member.online,
        }
    }
}

#[derive(Default)]
pub(crate) struct Cache {
    account: OnceCell<Author>,
    known: Mutex<VecDeque<Arc<Details>>>,
}

#[derive(Clone)]
struct Details {
    id: String,
    name: String,
    kind: PlaceKind,
    channels: Vec<(i64, String)>,
    people: Vec<Author>,
}

impl Cache {
    fn remember(&self, details: Details) -> Arc<Details> {
        let details = Arc::new(details);
        let mut known = self.known.lock().unwrap_or_else(|e| e.into_inner());
        known.retain(|p| p.kind != details.kind || p.id != details.id);
        known.push_front(details.clone());
        known.truncate(64);
        details
    }

    pub(crate) fn observe(&self, event: &WsEvent) {
        let mut known = self.known.lock().unwrap_or_else(|e| e.into_inner());
        match event {
            WsEvent::ChannelCreated { server, channel }
            | WsEvent::ChannelRenamed { server, channel }
            | WsEvent::ChannelUpdated { server, channel } => {
                if let Some(p) = known
                    .iter_mut()
                    .find(|p| p.kind == PlaceKind::Server && &p.id == server)
                {
                    let channels = &mut Arc::make_mut(p).channels;
                    if let Some((_, name)) = channels.iter_mut().find(|(id, _)| *id == channel.id) {
                        name.clone_from(&channel.name);
                    } else {
                        channels.push((channel.id, channel.name.clone()));
                    }
                }
            }
            WsEvent::ChannelDeleted {
                server, channel_id, ..
            } => {
                if let Some(p) = known
                    .iter_mut()
                    .find(|p| p.kind == PlaceKind::Server && &p.id == server)
                {
                    Arc::make_mut(p).channels.retain(|(id, _)| id != channel_id);
                }
            }
            WsEvent::ServerDeleted { name } | WsEvent::ServerRenamed { old_name: name, .. } => {
                known.retain(|p| p.kind != PlaceKind::Server || &p.id != name)
            }
            WsEvent::DmClosed { dm_id, .. } => {
                known.retain(|p| p.kind != PlaceKind::Dm || p.id != dm_id.to_string())
            }
            WsEvent::Resync => known.clear(),
            _ => {}
        }
    }
}

#[derive(Clone)]
pub struct Place {
    client: Client,
    details: Arc<Details>,
    #[cfg(feature = "p2p")]
    pub(crate) peer: Option<Arc<PeerPlace>>,
}

impl Client {
    pub async fn account(&self) -> Result<&Author> {
        self.places()
            .account
            .get_or_try_init(|| async {
                let (username, display_name) = match self.api().me().send().await?.value {
                    api::AccountView::Me(user) => (user.username, user.display_name),
                    api::AccountView::GrantProfile(user) => (user.username, user.display_name),
                };
                Ok(Author {
                    username,
                    display_name,
                })
            })
            .await
    }

    fn remember(&self, details: Details) -> Place {
        Place {
            client: self.clone(),
            #[cfg(feature = "p2p")]
            peer: None,
            details: self.places().remember(details),
        }
    }

    /// Fetch current channels without loading the membership list.
    pub async fn server(&self, name: &str) -> Result<Place> {
        let detail = self.api().get_server(name).send().await?.value;
        Ok(self.remember(Details {
            id: detail.name,
            name: detail.display_name,
            kind: PlaceKind::Server,
            channels: detail
                .channels
                .into_iter()
                .map(|c| (c.id, c.name))
                .collect(),
            people: vec![],
        }))
    }

    pub async fn dm(&self, username: &str) -> Result<Place> {
        let me = self.account().await?;
        let dm = self
            .api()
            .open_dm(&api::OpenDmReq {
                username: username.to_owned(),
            })
            .send()
            .await?
            .value;
        let mut people = vec![me.clone()];
        if !dm.is_self {
            people.push((&dm.other).into());
        }
        Ok(self.remember(Details {
            id: dm.id.to_string(),
            name: dm.other.display_name.clone(),
            kind: PlaceKind::Dm,
            channels: vec![(dm.id, dm.other.username)],
            people,
        }))
    }

    pub(crate) fn received(
        &self,
        at: &wire::At,
        raw: &wire::Message,
        catch_up: bool,
    ) -> Result<Message> {
        let (kind, id, channel) = match (at.server.as_deref(), at.channel_id, at.dm_id) {
            (Some(server), Some(channel), None) => (PlaceKind::Server, server.to_string(), channel),
            (None, None, Some(dm)) => (PlaceKind::Dm, dm.to_string(), dm),
            _ => return Err(Error::Decode),
        };
        let cached = self
            .places()
            .known
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|p| p.kind == kind && p.id == id)
            .cloned();
        let name = cached
            .as_ref()
            .and_then(|p| p.channels.iter().find(|(n, _)| *n == channel))
            .map(|(_, name)| name.clone())
            .unwrap_or_else(|| channel.to_string());
        let details = cached.unwrap_or_else(|| {
            let people = at
                .dm_users
                .iter()
                .flatten()
                .map(|user| {
                    if user == &raw.author.username {
                        Author::from(&raw.author)
                    } else {
                        Author {
                            username: user.clone(),
                            display_name: user.clone(),
                        }
                    }
                })
                .collect();
            Arc::new(Details {
                name: id.clone(),
                id,
                kind,
                channels: vec![(channel, name.clone())],
                people,
            })
        });
        let place = Place {
            client: self.clone(),
            #[cfg(feature = "p2p")]
            peer: None,
            details,
        };
        Channel::new(place, channel, name).message(raw.clone(), Some(catch_up))
    }
}

impl Place {
    #[cfg(feature = "p2p")]
    pub(crate) fn from_peer(client: Client, data: PeerPlace) -> Self {
        let details = Details {
            id: data.id.clone(),
            name: data.name.clone(),
            kind: data.kind,
            channels: Vec::new(),
            people: Vec::new(),
        };
        Self {
            client,
            details: Arc::new(details),
            peer: Some(Arc::new(data)),
        }
    }

    pub fn id(&self) -> &str {
        &self.details.id
    }
    pub fn name(&self) -> &str {
        &self.details.name
    }
    pub fn kind(&self) -> PlaceKind {
        self.details.kind
    }

    /// Send text to this DM only after the device has joined its encryption group.
    #[cfg(feature = "e2ee")]
    pub async fn send_encrypted(
        &self,
        device: &crate::encryption::Device,
        content: &str,
    ) -> Result<Message> {
        if self.kind() != PlaceKind::Dm {
            return Err(Error::Path);
        }
        let channel = self.channels().into_iter().next().ok_or(Error::Decode)?;
        let sealed = device.seal(&self.client, channel.number, content).await?;
        let body = api::SendReq {
            e2ee: Some(Some(sealed)),
            ..Channel::body(String::new(), None)
        };
        let sent = self
            .client
            .api()
            .send_dm_message(channel.number, &body)
            .send()
            .await?
            .value;
        if sent.e2ee.is_none() {
            return Err(Error::Encrypted);
        }
        channel.message(sent, None)
    }

    pub fn channels(&self) -> Vec<Channel> {
        #[cfg(feature = "p2p")]
        if let Some(peer) = &self.peer {
            return peer
                .channels
                .iter()
                .map(|(id, name)| Channel {
                    place: self.clone(),
                    number: 0,
                    id: id.clone(),
                    name: name.clone(),
                })
                .collect();
        }
        self.details
            .channels
            .iter()
            .map(|(id, name)| Channel::new(self.clone(), *id, name.clone()))
            .collect()
    }

    /// Each page is requested separately. Use the returned cursor for the next page.
    pub async fn members(&self, cursor: Option<String>) -> Result<Response<Vec<Member>>> {
        #[cfg(feature = "p2p")]
        if let Some(peer) = &self.peer {
            return peer.identity.members(self.id(), cursor).await;
        }
        if self.kind() == PlaceKind::Dm {
            if cursor.is_some() {
                return Err(Error::Path);
            }
            return Ok(Response {
                value: self
                    .details
                    .people
                    .iter()
                    .cloned()
                    .map(|author| Member {
                        author,
                        online: false,
                    })
                    .collect(),
                next_cursor: None,
            });
        }
        let query = api::ListMembersParams {
            limit: Some(50),
            cursor,
            ..Default::default()
        };
        let page = self
            .client
            .api()
            .list_members(self.id(), &query)
            .send()
            .await?;
        if page.value.len() > 50 {
            return Err(Error::Decode);
        }
        Ok(Response {
            value: page.value.iter().map(Member::from).collect(),
            next_cursor: page.next_cursor,
        })
    }
}

#[derive(Clone)]
pub struct Channel {
    place: Place,
    number: i64,
    id: String,
    name: String,
}

impl Channel {
    fn new(place: Place, number: i64, name: String) -> Self {
        Self {
            place,
            number,
            id: number.to_string(),
            name,
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn place(&self) -> &Place {
        &self.place
    }

    fn message(&self, raw: wire::Message, delivery: Option<bool>) -> Result<Message> {
        let address = match self.place.kind() {
            PlaceKind::Server => (Some(self.number), None),
            PlaceKind::Dm => (None, Some(self.number)),
            _ => return Err(Error::Decode),
        };
        if (raw.channel_id, raw.dm_id) != address {
            return Err(Error::Decode);
        }
        Ok(Message {
            id: raw.id.to_string(),
            author: (&raw.author).into(),
            channel: self.clone(),
            source: Source::Hosted(Arc::new(raw)),
            delivery,
        })
    }

    #[cfg(feature = "p2p")]
    pub(crate) fn peer_message(&self, post: PeerPost, delivery: Option<bool>) -> Message {
        Message {
            id: post.id.clone(),
            author: post.author.clone(),
            channel: self.clone(),
            source: Source::Peer(Arc::new(post)),
            delivery,
        }
    }

    /// Share a file with the authenticated peer, using the same signed post as text.
    #[cfg(feature = "p2p")]
    pub async fn send_file(&self, content: &str, name: &str, bytes: Vec<u8>) -> Result<Message> {
        let peer = self.place.peer.as_ref().ok_or(Error::Attachment)?;
        peer.identity.send_file(self, content, name, bytes).await
    }

    pub async fn send(&self, content: &str) -> Result<Message> {
        #[cfg(feature = "p2p")]
        if let Some(peer) = &self.place.peer {
            return peer.identity.post(self, json!({"body":content})).await;
        }
        self.post(content, None, None).await
    }

    async fn post(
        &self,
        content: &str,
        reply: Option<i64>,
        thread: Option<i64>,
    ) -> Result<Message> {
        let client = &self.place.client;
        client.validate(content).await?;
        let body = Self::body(content.to_owned(), reply);
        let api = client.api();
        let call = match thread {
            Some(root) => api.send_thread_message(root, &body),
            None if self.place.kind() == PlaceKind::Dm => api.send_dm_message(self.number, &body),
            None => api.send_channel_message(self.number, &body),
        };
        self.message(call.send().await?.value, None)
    }

    fn body(content: String, reply: Option<i64>) -> api::SendReq {
        api::SendReq {
            content,
            reply_to: reply.map(Some),
            e2ee: None,
            embeds: None,
            expires_in: None,
            forward_of: None,
            include_attachments: None,
            media_alt: None,
            media_id: None,
            media_spoiler: None,
            mention_reply: None,
            no_previews: None,
            p2p: None,
            poll: None,
            show_source: None,
        }
    }

    /// Up to 50 messages before the given id or the latest 50 if omitted.
    pub async fn history(&self, before: Option<i64>) -> Result<Vec<Message>> {
        #[cfg(feature = "p2p")]
        if let Some(peer) = &self.place.peer {
            return peer.identity.history(self, None, before).await;
        }
        let api = self.place.client.api();
        let call = if self.place.kind() == PlaceKind::Dm {
            api.dm_messages(
                self.number,
                &api::DmMessagesParams {
                    before,
                    limit: Some(50),
                    ..Default::default()
                },
            )
        } else {
            api.channel_messages(
                self.number,
                &api::ChannelMessagesParams {
                    before,
                    limit: Some(50),
                    ..Default::default()
                },
            )
        };
        call.send()
            .await?
            .value
            .into_iter()
            .map(|m| self.message(m, None))
            .collect()
    }
}

#[derive(Clone)]
enum Source {
    Hosted(Arc<wire::Message>),
    #[cfg(feature = "p2p")]
    Peer(Arc<PeerPost>),
}

#[derive(Clone)]
pub struct Message {
    channel: Channel,
    id: String,
    author: Author,
    source: Source,
    delivery: Option<bool>,
}

impl Message {
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn channel(&self) -> &Channel {
        &self.channel
    }
    pub fn author(&self) -> &Author {
        &self.author
    }
    /// Verify the sending device and decrypt the message without changing the wire payload.
    #[cfg(feature = "e2ee")]
    pub async fn decrypt(&self, device: &crate::encryption::Device) -> Result<String> {
        device
            .open(
                &self.channel.place.client,
                self.raw().ok_or(Error::Encrypted)?,
            )
            .await
    }

    pub fn content(&self) -> &str {
        match &self.source {
            Source::Hosted(raw) => &raw.content,
            #[cfg(feature = "p2p")]
            Source::Peer(post) => &post.text,
        }
    }
    pub fn catch_up(&self) -> bool {
        self.delivery == Some(true)
    }
    pub fn mentions(&self) -> Vec<String> {
        rchat_content::mentions::candidates(self.content())
    }
    /// The hosted payload, if this message came from the instance.
    pub fn raw(&self) -> Option<&wire::Message> {
        match &self.source {
            Source::Hosted(raw) => Some(raw),
            #[cfg(feature = "p2p")]
            Source::Peer(_) => None,
        }
    }
    #[cfg(feature = "p2p")]
    pub fn peer_raw(&self) -> Option<&Value> {
        match &self.source {
            Source::Peer(post) => Some(&post.raw),
            _ => None,
        }
    }
    /// A value to pass to history or replies as the exclusive upper bound.
    pub fn before(&self) -> i64 {
        match &self.source {
            Source::Hosted(raw) => raw.id,
            #[cfg(feature = "p2p")]
            Source::Peer(post) => post.sequence,
        }
    }
    fn client(&self) -> &Client {
        &self.channel.place.client
    }

    pub(crate) fn command_source(&self) -> bool {
        if self.delivery != Some(false) {
            return false;
        }
        #[cfg(feature = "p2p")]
        if let Source::Peer(post) = &self.source {
            return post.local && post.raw["c"]["fwd"].is_null();
        }
        let Some(raw) = self.raw() else {
            return false;
        };
        raw.kind == "user"
            && raw.forward.is_none()
            && raw.webhook.is_none()
            && raw.follow.is_none()
            && !raw.unreadable
            && raw.e2ee.is_none()
            && raw.edited_at.is_none()
            && self
                .client()
                .places()
                .account
                .get()
                .is_some_and(|user| user.username == self.author.username)
    }

    fn plain(&self) -> Result<&wire::Message> {
        let raw = self.raw().ok_or(Error::Decode)?;
        if raw.e2ee.is_some() {
            return Err(Error::Encrypted);
        }
        Ok(raw)
    }

    #[cfg(feature = "p2p")]
    fn peer_thread(&self) -> Option<&str> {
        self.peer_raw()?["c"]["thread"].as_str()
    }

    pub async fn reply(&self, content: &str) -> Result<Self> {
        #[cfg(feature = "p2p")]
        if let Some(peer) = &self.channel.place.peer {
            let mut body = json!({"body":content,"reply":self.id()});
            if let Some(thread) = self.peer_thread() {
                body["thread"] = thread.into();
            }
            return peer.identity.post(&self.channel, body).await;
        }
        let raw = self.plain()?;
        self.channel
            .post(content, Some(raw.id), raw.thread_root_id)
            .await
    }

    /// Post under a top-level message or continue its existing thread.
    pub async fn thread(&self, content: &str) -> Result<Self> {
        #[cfg(feature = "p2p")]
        if let Some(peer) = &self.channel.place.peer {
            return peer
                .identity
                .post(
                    &self.channel,
                    json!({"body":content, "thread":self.peer_thread().unwrap_or(self.id())}),
                )
                .await;
        }
        let raw = self.plain()?;
        self.channel
            .post(content, None, Some(raw.thread_root_id.unwrap_or(raw.id)))
            .await
    }

    pub async fn replies(&self, before: Option<i64>) -> Result<Vec<Self>> {
        #[cfg(feature = "p2p")]
        if let Some(peer) = &self.channel.place.peer {
            return peer
                .identity
                .history(
                    &self.channel,
                    Some(self.peer_thread().unwrap_or(self.id())),
                    before,
                )
                .await;
        }
        let raw = self.raw().ok_or(Error::Decode)?;
        let root = raw.thread_root_id.unwrap_or(raw.id);
        let query = api::ThreadMessagesParams {
            before,
            limit: Some(50),
            ..Default::default()
        };
        let page = self
            .client()
            .api()
            .thread_messages(root, &query)
            .send()
            .await?;
        page.value
            .into_iter()
            .map(|m| self.channel.message(m, None))
            .collect()
    }

    pub async fn edit(&self, content: &str) -> Result<Self> {
        #[cfg(feature = "p2p")]
        if let Some(peer) = &self.channel.place.peer {
            return peer.identity.edit(self, content).await;
        }
        let raw = self.plain()?;
        self.client().validate(content).await?;
        let body = api::EditReq {
            content: Some(Some(content.to_owned())),
            e2ee: None,
            embeds: None,
            embeds_hidden: None,
            media_alt: None,
        };
        let changed = self
            .client()
            .api()
            .edit_message(raw.id, &body)
            .send()
            .await?;
        self.channel.message(changed.value, None)
    }

    pub async fn delete(&self) -> Result<()> {
        #[cfg(feature = "p2p")]
        if let Some(peer) = &self.channel.place.peer {
            return peer.identity.mark(self, "redact", json!({})).await;
        }
        let raw = self.raw().ok_or(Error::Decode)?;
        self.client().api().delete_message(raw.id).send().await?;
        Ok(())
    }

    pub async fn react(&self, emoji: &str) -> Result<()> {
        #[cfg(feature = "p2p")]
        if let Some(peer) = &self.channel.place.peer {
            return peer
                .identity
                .mark(self, "react", json!({"key":emoji,"on":true}))
                .await;
        }
        let raw = self.plain()?;
        self.client()
            .api()
            .add_reaction(raw.id, emoji)
            .send()
            .await?;
        Ok(())
    }

    pub async fn unreact(&self, emoji: &str) -> Result<()> {
        #[cfg(feature = "p2p")]
        if let Some(peer) = &self.channel.place.peer {
            return peer
                .identity
                .mark(self, "react", json!({"key":emoji,"on":false}))
                .await;
        }
        let raw = self.plain()?;
        self.client()
            .api()
            .remove_reaction(raw.id, emoji)
            .send()
            .await?;
        Ok(())
    }
}
