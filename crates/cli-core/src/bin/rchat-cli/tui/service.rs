//! Keep device access, subscriptions and writes ordered on the client's async
//! runtime. The foreground can still leave while an instance isn't answering.
use super::{
    Action, Change, Exit, Place, Result,
    model::{Member, PAGE, Row, Server, Target, display, mark_similar, name},
    unreads,
};
use crate::messages::{Conversation, home};
use rchat_cli_core::output::api_error;
use rchat_client::{
    Client, Event, Events, Subscriptions, api,
    wire::{Message, Updated, WsEvent},
};
use std::{collections::HashSet, time::Duration};
use tokio::sync::{mpsc, watch};

fn failure(error: rchat_client::Error) -> Exit {
    api_error(&error).0
}

pub struct Source {
    client: Client,
    chat: Option<Conversation>,
    stream: Option<Events>,
    subscription: Option<String>,
    parent: Option<Place>,
}

impl Source {
    pub fn new(client: Client) -> Self {
        Self {
            client,
            chat: None,
            stream: None,
            subscription: None,
            parent: None,
        }
    }
    pub async fn close(&mut self) {
        self.stream = None;
        if let Some(device) = self.chat.take().and_then(|c| c.device) {
            device.close().await;
        }
    }

    async fn servers(&self) -> Result<Vec<Server>> {
        let mut rows = vec![Server {
            key: None,
            label: "Direct messages".into(),
        }];
        let mut q = api::ListMyServersParams::default();
        let mut seen = HashSet::new();
        loop {
            let page = self
                .client
                .api()
                .list_my_servers(&q)
                .send()
                .await
                .map_err(failure)?;
            for s in page.value {
                rows.push(Server {
                    label: display(&s.display_name, &s.name),
                    key: Some(s.name),
                });
            }
            let Some(cursor) = page.next_cursor else {
                break;
            };
            if rows.len() > 2000 || seen.len() >= 40 || !seen.insert(cursor.clone()) {
                return Err(Exit::Limit);
            }
            q.cursor = Some(cursor);
        }
        mark_similar(rows.iter_mut().map(|s| &mut s.label));
        Ok(rows)
    }

    async fn browse(&self, server: Option<String>) -> Result<Change> {
        let mut rows = vec![];
        if let Some(key) = server.as_deref() {
            let details = self
                .client
                .api()
                .get_server(key)
                .send()
                .await
                .map_err(failure)?
                .value;
            if details.name != key {
                return Err(Exit::Conflict);
            }
            for c in details.channels {
                if c.kind != api::ChannelKind::Text || c.id <= 0 {
                    continue;
                }
                rows.push(Target {
                    place: Place::Channel(c.id),
                    label: format!("#{}", name(&c.name)),
                    server: server.clone(),
                    sensitive: c.sensitive,
                });
            }
        } else {
            let mut q = api::ListDmsParams::default();
            let mut seen = HashSet::new();
            loop {
                let page = self
                    .client
                    .api()
                    .list_dms(&q)
                    .send()
                    .await
                    .map_err(failure)?;
                for dm in page.value {
                    if dm.closed || dm.id <= 0 {
                        continue;
                    }
                    rows.push(Target {
                        place: Place::Dm(dm.id),
                        label: display(&dm.other.display_name, &dm.other.username),
                        server: None,
                        sensitive: false,
                    });
                }
                let Some(cursor) = page.next_cursor else {
                    break;
                };
                if rows.len() > 2000 || seen.len() >= 40 || !seen.insert(cursor.clone()) {
                    return Err(Exit::Limit);
                }
                q.cursor = Some(cursor);
            }
        }
        mark_similar(rows.iter_mut().map(|s| &mut s.label));
        Ok(Change::Channels(server, rows))
    }

    async fn initial(&self, place: Place) -> Result<Target> {
        let api = self.client.api();
        let channel = match place {
            Place::Dm(id) => {
                return Ok(Target {
                    place,
                    server: None,
                    label: format!("DM {id}"),
                    sensitive: false,
                });
            }
            Place::Channel(id) => id,
            Place::Thread(id) => {
                let location = api
                    .message_lookup(
                        id,
                        &api::MessageLookupParams {
                            preview: Some(false),
                        },
                    )
                    .send()
                    .await
                    .map_err(failure)?
                    .value;
                let channel = match location {
                    api::LocationResult::MessagePlace(row) => row.channel_id,
                    api::LocationResult::MessageLocation(row) => row.channel_id,
                };
                match channel.flatten() {
                    Some(id) => id,
                    None => {
                        return Ok(Target {
                            place,
                            server: None,
                            label: format!("Thread {id}"),
                            sensitive: false,
                        });
                    }
                }
            }
        };
        match api
            .channel_location(channel)
            .send()
            .await
            .map_err(failure)?
            .value
        {
            api::LocatedRoom::Channel {
                channel_id,
                server,
                channel_name,
                sensitive,
                ..
            } if channel_id == channel => Ok(Target {
                place,
                server: Some(server.name),
                label: match place {
                    Place::Thread(id) => format!("Thread {id}"),
                    _ => format!("#{}", name(&channel_name)),
                },
                sensitive,
            }),
            _ => Err(Exit::Missing),
        }
    }

    async fn row(chat: &mut Conversation, message: &Message) -> Result<Row> {
        let value = chat.visible(message).await?;
        let viewer = &chat.client.account().await.map_err(failure)?.username;
        Row::new(&value, viewer)
    }

    async fn rows(
        chat: &mut Conversation,
        before: Option<i64>,
        after: Option<i64>,
    ) -> Result<Vec<Row>> {
        let mut out = Vec::new();
        for m in chat.history(before, after, Some(PAGE as i64)).await? {
            out.push(Self::row(chat, &m).await?);
        }
        Ok(out)
    }

    async fn unread(&mut self) -> Result<Change> {
        let chat = self.chat.as_mut().ok_or(Exit::Missing)?;
        let scope = unreads::scope(chat.place).ok_or(Exit::Missing)?;
        let api = self.client.api();
        let list = api
            .unreads(&api::UnreadsParams { all: Some(true) })
            .send()
            .await
            .map_err(failure)?
            .value;
        let Some(item) = list
            .items
            .into_iter()
            .find(|r| r.scope == scope && r.latest > r.last_read)
        else {
            return Ok(Change::CaughtUp);
        };
        let unread = api
            .unread_count(
                &scope,
                &api::UnreadCountParams {
                    after: Some(item.last_read),
                },
            )
            .send()
            .await
            .map_err(failure)?
            .value;
        if unread.count == 0 {
            return Ok(Change::CaughtUp);
        }
        let rows = Self::rows(chat, None, Some(item.last_read)).await?;
        if rows.is_empty() {
            return Ok(Change::CaughtUp);
        }
        Ok(Change::Unread(rows, unread.count, unread.more))
    }

    async fn perform(&mut self, action: Action) -> Result<Change> {
        match action {
            Action::Start(place) => {
                let servers = self.servers().await?;
                let target = match place {
                    Some(p) => Some(self.initial(p).await?),
                    None => None,
                };
                Ok(Change::Started(servers, target))
            }
            Action::Browse(server) => self.browse(server).await,
            Action::Members(key, cursor) => {
                let params = api::ListMembersParams {
                    limit: Some(PAGE as i64),
                    cursor,
                    ..Default::default()
                };
                let list = self
                    .client
                    .api()
                    .list_members(&key, &params)
                    .send()
                    .await
                    .map_err(failure)?;
                if list.next_cursor.is_some() && list.next_cursor == params.cursor {
                    return Err(Exit::Limit);
                }
                let members = list
                    .value
                    .into_iter()
                    .map(|m| Member {
                        label: display(&m.user.display_name, &m.user.username),
                        username: m.user.username,
                        similar: false,
                    })
                    .collect::<Vec<_>>();
                Ok(Change::Members(
                    members,
                    list.next_cursor,
                    params.cursor.is_some(),
                ))
            }
            Action::Open(target) => {
                // Keep the device in Source across awaits, so quitting during
                // a load still reaches close(). Roll back the place on error.
                let previous = self.chat.as_ref().map(|c| c.place);
                let chat = self.chat.get_or_insert_with(|| Conversation {
                    client: self.client.clone(),
                    place: target.place,
                    device: None,
                });
                chat.place = target.place;
                let load = async {
                    let parent = chat.parent().await?;
                    let rows = Self::rows(chat, None, None).await?;
                    Ok((parent, rows))
                };
                let (parent, rows) = match load.await {
                    Ok(opened) => opened,
                    Err(err) => {
                        if let Some(old) = previous {
                            chat.place = old;
                        } else {
                            self.close().await;
                        }
                        return Err(err);
                    }
                };
                self.parent = Some(parent);
                if self.subscription != target.server {
                    self.stream = None;
                    self.subscription = target.server.clone();
                }
                Ok(Change::Opened(target, rows))
            }
            Action::History(before) => {
                let chat = self.chat.as_mut().ok_or(Exit::Missing)?;
                Ok(Change::History(
                    Self::rows(chat, before, None).await?,
                    before.is_some(),
                ))
            }
            Action::Newer(after) => {
                let chat = self.chat.as_mut().ok_or(Exit::Missing)?;
                Ok(Change::Newer(Self::rows(chat, None, Some(after)).await?))
            }
            Action::Unread => self.unread().await,
            Action::Send(destination, content, reply) => {
                let chat = self
                    .chat
                    .as_mut()
                    .filter(|c| c.place == destination)
                    .ok_or(Exit::Conflict)?;
                let message = chat.send(&content, reply).await?;
                if !chat.matches(&message) {
                    return Err(Exit::UnknownOutcome);
                }
                Ok(Change::Sent(Self::row(chat, &message).await?))
            }
            Action::Reload(destination, id) => {
                let chat = self
                    .chat
                    .as_mut()
                    .filter(|c| c.place == destination)
                    .ok_or(Exit::Conflict)?;
                let row = match chat.at(id).await {
                    Ok(message) => Some(Self::row(chat, &message).await?),
                    Err(Exit::Missing) => None,
                    Err(exit) => return Err(exit),
                };
                Ok(Change::Reloaded(destination, id, row))
            }
            Action::Edit(destination, id, content) => {
                let chat = self
                    .chat
                    .as_mut()
                    .filter(|c| c.place == destination)
                    .ok_or(Exit::Conflict)?;
                let message = chat.edit(id, &content).await?;
                Ok(Change::Edited(Self::row(chat, &message).await?))
            }
            Action::Exit | Action::Switch(_) => Err(Exit::Cancelled),
        }
    }

    async fn event(&mut self, event: Event, dirty: &mpsc::Sender<()>) -> Option<Change> {
        let raw = match event {
            Event::Ready | Event::Resumed { .. } => {
                let _ = dirty.try_send(());
                return Some(Change::Online);
            }
            Event::Disconnected { .. } => return Some(Change::Offline),
            Event::Message { raw, .. } | Event::Raw(raw) => raw,
            #[allow(unreachable_patterns)]
            _ => return None,
        };
        if matches!(
            &*raw,
            WsEvent::Message { .. }
                | WsEvent::MessageDeleted { .. }
                | WsEvent::MessagesDeleted { .. }
                | WsEvent::ReadUpdated { .. }
                | WsEvent::ReadMarkedUnread { .. }
                | WsEvent::DmClosed { .. }
                | WsEvent::DmReopened { .. }
                | WsEvent::Resync
        ) {
            // Even a post outside the open conversation can change its badge.
            let _ = dirty.try_send(());
        }
        let chat = self.chat.as_mut()?;
        let parent = self.parent?;
        let server = self.subscription.as_deref();
        if let WsEvent::Message { at, message } = *raw {
            if !routed(&at, parent, server)
                || home(message.channel_id, message.dm_id).ok()? != parent
            {
                return None;
            }
            if chat.matches(&message) {
                let row = Self::row(chat, &message).await.ok()?;
                return Some(Change::Live(chat.place, row));
            }
            // Server messages carry the reply count on the root, not on a
            // new reply. Refresh just that root if it is currently loaded.
            return (chat.place == parent)
                .then_some(Change::Invalidated(parent, message.thread_root_id?));
        }
        metadata(chat.place, parent, server, *raw)
    }

    pub async fn run(
        &mut self,
        actions: mpsc::Receiver<Action>,
        changes: mpsc::Sender<Change>,
        visible: watch::Receiver<Vec<String>>,
    ) {
        let (dirty, refresh) = mpsc::channel(1);
        let badges = unreads::follow(self.client.clone(), visible, refresh, changes.clone());
        // Both readers end with this display. Switching accounts cannot leave
        // behind a polling task or deliver a late result to the next account.
        tokio::select! {
            _ = badges => {}
            _ = self.drive(actions, changes, dirty) => {}
        }
    }

    async fn drive(
        &mut self,
        mut actions: mpsc::Receiver<Action>,
        changes: mpsc::Sender<Change>,
        dirty: mpsc::Sender<()>,
    ) {
        let mut retry = tokio::time::interval(Duration::from_secs(15));
        retry.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            let live = self.stream.is_some();
            let change = tokio::select! {
                action = actions.recv() => {
                    let Some(action) = action else { return };
                    if matches!(action, Action::Start(_) | Action::Browse(_) | Action::History(None)) {
                        let _ = dirty.try_send(());
                    }
                    let reload = match &action {
                        Action::Reload(place, _) => Some(*place),
                        _ => None,
                    };
                    let result = self.perform(action).await;
                    if matches!(result, Ok(Change::Opened(..))) { retry.reset_immediately(); }
                    Some(result.unwrap_or_else(|exit| match reload {
                        Some(place) => Change::ReloadFailed(place),
                        None => Change::Failed(exit),
                    }))
                }
                // Only the cancel-safe receive races a command. Once a message
                // is consumed, finish processing it through the shared device.
                incoming = async { self.stream.as_mut()?.next().await }, if live => match incoming {
                    Some(Ok(event)) => self.event(event, &dirty).await,
                    _ => {
                        self.stream = None;
                        Some(Change::Offline)
                    }
                },
                _ = retry.tick(), if !live && self.chat.is_some() => {
                    let mut sub = Subscriptions::default();
                    if let Some(server) = &self.subscription {
                        sub = sub.subscribe(server);
                    }
                    self.stream = tokio::time::timeout(Duration::from_secs(3), self.client.events(sub))
                        .await.ok().and_then(|r|r.ok());
                    self.stream.is_none().then_some(Change::Offline)
                }
            };
            if let Some(change) = change
                && changes.send(change).await.is_err()
            {
                return;
            }
        }
    }
}

fn routed(at: &rchat_client::wire::At, parent: Place, server: Option<&str>) -> bool {
    at.server.as_deref() == server && home(at.channel_id, at.dm_id).ok() == Some(parent)
}

// WebSocket metadata can omit per-viewer fields (my reaction, my vote,
// hidden poll totals, partial quotes). Re-read via Conversation::at instead
// of rendering unfiltered event contents or patching a stale display string.
pub(super) fn metadata(
    place: Place,
    parent: Place,
    server: Option<&str>,
    event: WsEvent,
) -> Option<Change> {
    if event.at().is_some_and(|at| !routed(at, parent, server)) {
        return None;
    }
    let target = |root: Option<i64>| root.map_or(parent, Place::Thread);
    let refresh = |id| Some(Change::Invalidated(place, id));
    let deleted = |root, ids| {
        if target(root) == place {
            Some(Change::Removed(ids))
        } else if place == parent {
            refresh(root?)
        } else {
            None
        }
    };
    match event {
        WsEvent::MessageUpdated {
            server: key,
            channel_id,
            update,
            ..
        } if key.as_deref() == server => {
            let id = match update {
                Updated::Full { message }
                    if home(message.channel_id, message.dm_id).ok() == Some(parent)
                        && channel_id == message.channel_id
                        && target(message.thread_root_id) == place =>
                {
                    message.id
                }
                Updated::Stub(stub)
                    if channel_id.map(Place::Channel) == Some(parent)
                        && target(stub.thread_root_id) == place =>
                {
                    stub.id
                }
                _ => return None,
            };
            refresh(id)
        }
        WsEvent::MessageDeleted {
            id, thread_root_id, ..
        } => deleted(thread_root_id, vec![id]),
        WsEvent::MessagesDeleted {
            ids,
            thread_root_id,
            ..
        } => deleted(thread_root_id, ids),
        WsEvent::ReactionAdded {
            message_id,
            thread_root_id,
            ..
        }
        | WsEvent::ReactionRemoved {
            message_id,
            thread_root_id,
            ..
        }
        | WsEvent::PollUpdated {
            message_id,
            thread_root_id,
            ..
        } if target(thread_root_id) == place => refresh(message_id),
        // These events have no thread id. Instance-wide message ids are
        // checked against the loaded rows before a gated reload is scheduled.
        WsEvent::MediaRemoved { message_id, .. }
        | WsEvent::EmbedsResolved { message_id, .. }
        | WsEvent::EmbedsRemoved { message_id, .. }
        | WsEvent::E2eeAnnotation { message_id, .. }
        | WsEvent::E2eeAnnotationRemoved { message_id, .. }
        | WsEvent::PollVoted { message_id, .. } => refresh(message_id),
        WsEvent::Resync => Some(Change::Online),
        _ => None,
    }
}
