//! The gateway may also deliver events from other joined servers or DMs.
//! Keep the event selection separate from the authorized snapshot read.
use super::{Place, Topic, Watch, Window, WsEvent};
use WsEvent::*;
use rchat_client::wire::{At, CallPhase, Updated};
use serde_json::json;

impl Window {
    fn location(
        &self,
        server: Option<&str>,
        channel: Option<i64>,
        dm: Option<i64>,
        expected: Option<&str>,
    ) -> bool {
        match self.parent {
            Place::Channel(id) => {
                channel == Some(id) && dm.is_none() && server.is_some() && server == expected
            }
            Place::Dm(id) => dm == Some(id) && channel.is_none() && server.is_none(),
            Place::Thread(_) => false,
        }
    }

    pub(super) fn changed(&self, event: &WsEvent, expected: Option<&str>) -> bool {
        let matches =
            |at: &At| self.location(at.server.as_deref(), at.channel_id, at.dm_id, expected);
        let thread = |root| match self.chat.place {
            Place::Thread(id) => root == Some(id),
            // A reply changes its top-level post's reply count.
            _ => true,
        };
        match event {
            Message { at, message } => {
                matches(at)
                    && at.channel_id == message.channel_id
                    && at.dm_id == message.dm_id
                    && thread(message.thread_root_id)
            }
            MessageUpdated {
                server,
                channel_id,
                update,
                ..
            } => match update {
                Updated::Full { message } => {
                    *channel_id == message.channel_id
                        && self.location(server.as_deref(), *channel_id, message.dm_id, expected)
                        && self.chat.matches(message)
                }
                Updated::Stub(stub) => {
                    self.location(server.as_deref(), *channel_id, None, expected)
                        && thread(stub.thread_root_id)
                }
            },
            MessageDeleted {
                at,
                id,
                thread_root_id,
                ..
            } => matches(at) && (thread(*thread_root_id) || self.chat.place == Place::Thread(*id)),
            MessagesDeleted {
                at,
                ids,
                thread_root_id,
                ..
            } => {
                matches(at)
                    && (thread(*thread_root_id)
                        || matches!(self.chat.place, Place::Thread(root) if ids.contains(&root)))
            }
            ReactionAdded {
                at, thread_root_id, ..
            }
            | ReactionRemoved {
                at, thread_root_id, ..
            }
            | PollUpdated {
                at, thread_root_id, ..
            } => matches(at) && thread(*thread_root_id),
            MediaRemoved { at, .. }
            | EmbedsResolved { at, .. }
            | EmbedsRemoved { at, .. }
            | MessagePinned { at, .. }
            | MessageUnpinned { at, .. }
            | E2eeAnnotation { at, .. }
            | E2eeAnnotationRemoved { at, .. } => matches(at),
            MessagePublished {
                server, channel_id, ..
            }
            | MessageUnpublished {
                server, channel_id, ..
            }
            | ChannelDeleted {
                server, channel_id, ..
            }
            | ChannelPermsChanged { server, channel_id } => {
                self.location(Some(server), Some(*channel_id), None, expected)
            }
            ChannelsPermsChanged {
                server,
                channel_ids,
            } => {
                Some(server.as_str()) == expected
                    && matches!(self.parent, Place::Channel(id) if channel_ids.contains(&id))
            }
            DmUpdated { dm_id, .. } | DmClosed { dm_id, .. } => self.parent == Place::Dm(*dm_id),
            _ => false,
        }
    }
}

impl Watch {
    pub(super) fn changed(&mut self, event: &WsEvent) -> bool {
        let server = self.args.server.as_deref();
        let here = |s: &str| Some(s) == server;
        let mine = |s: &str| s == self.me;
        // A role or policy change can remove previously visible rows even
        // when no individual message, member or channel was changed.
        if self.args.topic != Topic::Calls && matches!(event, PolicyChanged { .. }) {
            return true;
        }
        if match event {
            ServerDeleted { name } | ServerRenamed { old_name: name, .. } => here(name),
            ServerUpdated { server } => here(&server.name),
            MemberLeft { server, username }
            | MemberKicked {
                server, username, ..
            }
            | ServerBanned { server, username }
            | MemberRolesChanged {
                server, username, ..
            }
            | AdminChanged {
                server, username, ..
            } => here(server) && mine(username),
            RolesChanged { server } | MembersPurged { server, .. } => here(server),
            _ => false,
        } {
            return true;
        }
        let roster = || match event {
            MemberJoined { server, .. }
            | MemberLeft { server, .. }
            | MembersChanged { server, .. }
            | MemberKicked { server, .. }
            | MembersPurged { server, .. }
            | ServerBanned { server, .. }
            | AdminChanged { server, .. }
            | MemberRolesChanged { server, .. }
            | MemberTimeout { server, .. }
            | MemberProfile { server, .. }
            | PresenceSnapshot { server, .. }
            | RolesChanged { server } => here(server),
            PresenceChanged {
                server, username, ..
            } => here(server) && (self.args.users.is_empty() || self.args.users.contains(username)),
            _ => false,
        };
        let memberships = || match event {
            MemberJoined { member, .. } => mine(&member.user.username),
            MemberLeft { username, .. }
            | MemberKicked { username, .. }
            | AdminChanged { username, .. }
            | MemberTimeout { username, .. }
            | ServerBanned { username, .. } => mine(username),
            MembersPurged { .. } | MembersChanged { .. } => true,
            _ => false,
        };
        match self.args.topic {
            Topic::Me => match event {
                UserUpdated { user, .. } => mine(&user.username),
                PresenceMode { username, .. } => mine(username),
                _ => false,
            },
            Topic::Instance => matches!(event, BrandChanged { .. } | SettingsChanged { .. }),
            Topic::Settings => matches!(event, SettingsChanged { .. }),
            Topic::Servers => {
                memberships()
                    || matches!(
                        event,
                        ServerCreated { .. }
                            | ServerRenamed { .. }
                            | ServerUpdated { .. }
                            | ServerDeleted { .. }
                    )
            }
            Topic::Server => {
                roster()
                    || match event {
                        ChannelCreated { server, .. }
                        | ChannelRenamed { server, .. }
                        | ChannelUpdated { server, .. }
                        | ChannelDeleted { server, .. }
                        | ChannelPermsChanged { server, .. }
                        | ChannelsPermsChanged { server, .. }
                        | RoleUpdated { server, .. }
                        | RolesReordered { server, .. }
                        | UploadExpiryChanged { server }
                        | OnboardingChanged { server, .. }
                        | LayoutChanged { server, .. } => here(server),
                        _ => false,
                    }
            }
            Topic::Members => roster() || matches!(event, UserUpdated { .. }),
            Topic::Presence => roster(),
            Topic::Dms => match event {
                Message { at, .. } | MessageDeleted { at, .. } | MessagesDeleted { at, .. } => {
                    at.dm_id.is_some()
                }
                DmClosed { username, .. }
                | DmReopened { username, .. }
                | FriendAdded { username, .. }
                | FriendRemoved { username, .. }
                | UserBlocked { username, .. }
                | UserUnblocked { username, .. } => mine(username),
                DmCreated { .. } | DmUpdated { .. } | UserUpdated { .. } => true,
                _ => false,
            },
            Topic::Unreads => {
                memberships()
                    || match event {
                        ReadUpdated { username, .. }
                        | ReadMarkedUnread { username, .. }
                        | Ping { username, .. }
                        | PingCount { username, .. }
                        | GroupPingsSeen { username, .. } => mine(username),
                        Message { .. }
                        | MessageDeleted { .. }
                        | MessagesDeleted { .. }
                        | ChannelDeleted { .. }
                        | DmClosed { .. }
                        | DmReopened { .. } => true,
                        _ => false,
                    }
            }
            Topic::Friends => match event {
                FriendAdded { username, .. }
                | FriendRemoved { username, .. }
                | FriendPresence { username, .. } => mine(username),
                UserUpdated { .. } => true,
                _ => false,
            },
            Topic::Messages => self
                .window
                .as_ref()
                .is_some_and(|window| window.changed(event, server)),
            Topic::Calls => {
                // A call can carry peer IDs, relay hosts and private signaling.
                // Retain only the public call state, never the wire payload.
                let CallState {
                    dm_id,
                    dm_users,
                    from,
                    state,
                    kind,
                    video,
                    answered_at,
                    ..
                } = event
                else {
                    return false;
                };
                if *dm_id <= 0 || !dm_users.contains(&self.me) {
                    return false;
                }
                if *state == CallPhase::Ended {
                    self.calls.remove(dm_id);
                } else {
                    self.calls.insert(
                        *dm_id,
                        json!({
                            "dm_id":dm_id, "dm_users":dm_users, "from":from, "state":state,
                            "kind":kind, "video":video, "answered_at":answered_at
                        }),
                    );
                }
                true
            }
        }
    }
}
