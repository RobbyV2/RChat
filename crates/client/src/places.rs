//! Places and messages keep the client that obtained them.
use crate::{
    Client, Error, Response, Result, api,
    wire::{self, WsEvent},
};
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
            details,
        };
        Channel::new(place, channel, name).message(raw.clone(), Some(catch_up))
    }
}

impl Place {
    pub fn id(&self) -> &str {
        &self.details.id
    }
    pub fn name(&self) -> &str {
        &self.details.name
    }
    pub fn kind(&self) -> PlaceKind {
        self.details.kind
    }

    pub fn channels(&self) -> Vec<Channel> {
        self.details
            .channels
            .iter()
            .map(|(id, name)| Channel::new(self.clone(), *id, name.clone()))
            .collect()
    }

    /// Each page is requested separately. Use the returned cursor for the next page.
    pub async fn members(&self, cursor: Option<String>) -> Result<Response<Vec<Member>>> {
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
            raw: Arc::new(raw),
            delivery,
        })
    }

    pub async fn send(&self, content: &str) -> Result<Message> {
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
        let body = api::SendReq {
            content: content.to_owned(),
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
        };
        let api = client.api();
        let call = match thread {
            Some(root) => api.send_thread_message(root, &body),
            None if self.place.kind() == PlaceKind::Dm => api.send_dm_message(self.number, &body),
            None => api.send_channel_message(self.number, &body),
        };
        self.message(call.send().await?.value, None)
    }

    /// Up to 50 messages before the given id or the latest 50 if omitted.
    pub async fn history(&self, before: Option<i64>) -> Result<Vec<Message>> {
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
pub struct Message {
    channel: Channel,
    id: String,
    author: Author,
    raw: Arc<wire::Message>,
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
    pub fn content(&self) -> &str {
        &self.raw.content
    }
    pub fn catch_up(&self) -> bool {
        self.delivery == Some(true)
    }
    pub fn mentions(&self) -> Vec<String> {
        rchat_content::mentions::candidates(self.content())
    }
    pub fn raw(&self) -> &wire::Message {
        &self.raw
    }
    fn client(&self) -> &Client {
        &self.channel.place.client
    }

    pub(crate) fn command_source(&self) -> bool {
        self.delivery == Some(false)
            && self.raw.kind == "user"
            && self.raw.forward.is_none()
            && self.raw.webhook.is_none()
            && self.raw.follow.is_none()
            && !self.raw.unreadable
            && self.raw.e2ee.is_none()
            && self.raw.edited_at.is_none()
            && self
                .client()
                .places()
                .account
                .get()
                .is_some_and(|user| user.username == self.author.username)
    }

    fn plain(&self) -> Result<()> {
        if self.raw.e2ee.is_some() {
            return Err(Error::Encrypted);
        }
        Ok(())
    }

    pub async fn reply(&self, content: &str) -> Result<Self> {
        self.plain()?;
        self.channel
            .post(content, Some(self.raw.id), self.raw.thread_root_id)
            .await
    }

    /// Post under a top-level message or continue its existing thread.
    pub async fn thread(&self, content: &str) -> Result<Self> {
        self.plain()?;
        self.channel
            .post(
                content,
                None,
                Some(self.raw.thread_root_id.unwrap_or(self.raw.id)),
            )
            .await
    }

    pub async fn replies(&self, before: Option<i64>) -> Result<Vec<Self>> {
        let root = self.raw.thread_root_id.unwrap_or(self.raw.id);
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
        self.plain()?;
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
            .edit_message(self.raw.id, &body)
            .send()
            .await?;
        self.channel.message(changed.value, None)
    }

    pub async fn delete(&self) -> Result<()> {
        self.client()
            .api()
            .delete_message(self.raw.id)
            .send()
            .await?;
        Ok(())
    }

    pub async fn react(&self, emoji: &str) -> Result<()> {
        self.plain()?;
        self.client()
            .api()
            .add_reaction(self.raw.id, emoji)
            .send()
            .await?;
        Ok(())
    }

    pub async fn unreact(&self, emoji: &str) -> Result<()> {
        self.plain()?;
        self.client()
            .api()
            .remove_reaction(self.raw.id, emoji)
            .send()
            .await?;
        Ok(())
    }
}
