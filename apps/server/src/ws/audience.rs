use super::WsEvent;

/// Who an event is for. `Channel` events reach only those the channel's gate lets read it,
/// after the server rule of `wants`; every other event is `Routed` by `wants` and its own
/// checks alone. Every variant is listed, so a new event says which it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Audience<'a> {
    Channel { server: &'a str, channel: i64 },
    Routed,
}

impl<'a> Audience<'a> {
    pub(crate) fn channel(self) -> Option<(&'a str, i64)> {
        match self {
            Audience::Channel { server, channel } => Some((server, channel)),
            Audience::Routed => None,
        }
    }
}

fn scoped<'a>(server: &'a Option<String>, channel_id: &Option<i64>) -> Audience<'a> {
    match (server, channel_id) {
        (Some(s), Some(c)) => Audience::Channel {
            server: s.as_str(),
            channel: *c,
        },
        (_, _) => Audience::Routed,
    }
}

fn in_channel(server: &str, channel: i64) -> Audience<'_> {
    Audience::Channel { server, channel }
}

pub(crate) fn of(ev: &WsEvent) -> Audience<'_> {
    match ev {
        WsEvent::Message {
            server,
            channel_id,
            dm_id: _,
            dm_users: _,
            message: _,
        } => scoped(server, channel_id),
        WsEvent::MessageUpdated {
            server,
            channel_id,
            update: _,
            dm_users: _,
        } => scoped(server, channel_id),
        WsEvent::MessageDeleted {
            server,
            channel_id,
            dm_id: _,
            dm_users: _,
            id: _,
            thread_root_id: _,
            notice: _,
        } => scoped(server, channel_id),
        WsEvent::MessagesDeleted {
            server,
            channel_id,
            dm_id: _,
            dm_users: _,
            thread_root_id: _,
            ids: _,
            created: _,
            notices: _,
        } => scoped(server, channel_id),
        WsEvent::MediaRemoved {
            server,
            channel_id,
            dm_id: _,
            dm_users: _,
            message_id: _,
            removed_by_author: _,
        } => scoped(server, channel_id),
        WsEvent::EmbedsResolved {
            server,
            channel_id,
            dm_id: _,
            dm_users: _,
            message_id: _,
            embeds: _,
        } => scoped(server, channel_id),
        WsEvent::EmbedsRemoved {
            server,
            channel_id,
            dm_id: _,
            dm_users: _,
            message_id: _,
            ord: _,
            banner: _,
        } => scoped(server, channel_id),
        WsEvent::ReactionAdded {
            server,
            channel_id,
            dm_id: _,
            dm_users: _,
            message_id: _,
            thread_root_id: _,
            line: _,
            emoji: _,
            username: _,
            count: _,
        }
        | WsEvent::ReactionRemoved {
            server,
            channel_id,
            dm_id: _,
            dm_users: _,
            message_id: _,
            thread_root_id: _,
            line: _,
            emoji: _,
            username: _,
            count: _,
        }
        | WsEvent::PollUpdated {
            server,
            channel_id,
            dm_id: _,
            dm_users: _,
            message_id: _,
            thread_root_id: _,
            created_at: _,
            poll: _,
        } => scoped(server, channel_id),
        WsEvent::MessagePinned {
            server,
            channel_id,
            dm_id: _,
            dm_users: _,
            message_id: _,
            pinned_at: _,
            pinned_by: _,
        }
        | WsEvent::MessageUnpinned {
            server,
            channel_id,
            dm_id: _,
            dm_users: _,
            message_id: _,
        } => scoped(server, channel_id),
        WsEvent::FollowsChanged {
            server,
            channel_id,
            counts: _,
        }
        | WsEvent::FollowersChanged {
            server,
            channel_id,
            count: _,
        }
        | WsEvent::MessagePublished {
            server,
            channel_id,
            id: _,
            published_at: _,
            created_at: _,
        }
        | WsEvent::MessageUnpublished {
            server,
            channel_id,
            id: _,
            created_at: _,
        } => in_channel(server, *channel_id),
        WsEvent::ChannelCreated { server, channel }
        | WsEvent::ChannelRenamed { server, channel }
        | WsEvent::ChannelUpdated { server, channel } => in_channel(server, channel.id),
        WsEvent::VoiceState {
            server,
            channel_id,
            users: _,
            audio: _,
        } => in_channel(server, *channel_id),
        WsEvent::VoiceMuted {
            server,
            channel_id,
            username: _,
            muted: _,
            staff: _,
        }
        | WsEvent::VoiceAudio {
            server,
            channel_id,
            username: _,
            muted: _,
            deafened: _,
            camera: _,
            screen: _,
        } => in_channel(server, *channel_id),
        WsEvent::VoiceEnded {
            server,
            channel_id,
            dm_id: _,
            dm_users: _,
            reason: _,
        } => scoped(server, channel_id),
        WsEvent::Typing {
            server,
            channel_id,
            dm_id: _,
            dm_users: _,
            scope: _,
            username: _,
            display_name: _,
            until: _,
        } => scoped(server, channel_id),
        WsEvent::ChannelDeleted { .. } => Audience::Routed,
        WsEvent::ServerCreated { .. } => Audience::Routed,
        WsEvent::ServerRenamed { .. } => Audience::Routed,
        WsEvent::ServerUpdated { .. } => Audience::Routed,
        WsEvent::ServerDeleted { .. } => Audience::Routed,
        WsEvent::MemberJoined { .. } => Audience::Routed,
        WsEvent::MemberLeft { .. } => Audience::Routed,
        WsEvent::MemberKicked { .. } => Audience::Routed,
        WsEvent::MembersPurged { .. } => Audience::Routed,
        WsEvent::AdminChanged { .. } => Audience::Routed,
        WsEvent::RolesChanged { .. } => Audience::Routed,
        WsEvent::RoleUpdated { .. } => Audience::Routed,
        WsEvent::RolesReordered { .. } => Audience::Routed,
        WsEvent::MemberRolesChanged { .. } => Audience::Routed,
        WsEvent::UploadExpiryChanged { .. } => Audience::Routed,
        WsEvent::OnboardingChanged { .. } => Audience::Routed,
        WsEvent::ChannelPermsChanged { .. } => Audience::Routed,
        WsEvent::ChannelsPermsChanged { .. } => Audience::Routed,
        WsEvent::LayoutChanged { .. } => Audience::Routed,
        WsEvent::UserUpdated { .. } => Audience::Routed,
        WsEvent::UserRegistered { .. } => Audience::Routed,
        WsEvent::PresenceChanged { .. } => Audience::Routed,
        WsEvent::PresenceMode { .. } => Audience::Routed,
        WsEvent::PresenceChoice { .. } => Audience::Routed,
        WsEvent::PresenceSnapshot { .. } => Audience::Routed,
        WsEvent::ServerBanned { .. } => Audience::Routed,
        WsEvent::ReadUpdated { .. } => Audience::Routed,
        WsEvent::ReadMarkedUnread { .. } => Audience::Routed,
        WsEvent::Ping { .. } => Audience::Routed,
        WsEvent::PingCount { .. } => Audience::Routed,
        WsEvent::MemberTimeout { .. } => Audience::Routed,
        WsEvent::MemberProfile { .. } => Audience::Routed,
        WsEvent::ReportsChanged { .. } => Audience::Routed,
        WsEvent::CallState { .. } => Audience::Routed,
        WsEvent::P2pAvailability { .. } => Audience::Routed,
        WsEvent::RtcSignal { .. } => Audience::Routed,
        WsEvent::Error { .. } => Audience::Routed,
        WsEvent::GuestName { .. } => Audience::Routed,
        WsEvent::DmCreated { .. } => Audience::Routed,
        WsEvent::DmUpdated { .. } => Audience::Routed,
        WsEvent::DmClosed { .. } => Audience::Routed,
        WsEvent::DmReopened { .. } => Audience::Routed,
        WsEvent::GroupPingsSeen { .. } => Audience::Routed,
        WsEvent::UserBlocked { .. } => Audience::Routed,
        WsEvent::UserUnblocked { .. } => Audience::Routed,
        WsEvent::PollVoted { .. } => Audience::Routed,
        WsEvent::BulkDeleteProgress { .. } => Audience::Routed,
        WsEvent::P2pHookQueued { .. } => Audience::Routed,
        WsEvent::RoomContent {
            publication: _,
            channel: _,
            message: _,
        }
        | WsEvent::RoomUpdated { publication: _ } => Audience::Routed,
        WsEvent::RoomVoice { .. } => Audience::Routed,
        WsEvent::RoomRtc { .. } => Audience::Routed,
        WsEvent::Notice { .. } => Audience::Routed,
        WsEvent::ScheduledUpdated { .. } => Audience::Routed,
        WsEvent::ScheduledRemoved { .. } => Audience::Routed,
        WsEvent::StaffViewOpened { .. } => Audience::Routed,
        WsEvent::SealJobProgress { .. } => Audience::Routed,
        WsEvent::MemberGate { .. } => Audience::Routed,
        WsEvent::PendingCount { .. } => Audience::Routed,
        WsEvent::AutomationsChanged { .. } => Audience::Routed,
        WsEvent::FriendRequestAdded { .. } => Audience::Routed,
        WsEvent::FriendRequestRemoved { .. } => Audience::Routed,
        WsEvent::FriendAdded { .. } => Audience::Routed,
        WsEvent::FriendRemoved { .. } => Audience::Routed,
        WsEvent::FriendPresence { .. } => Audience::Routed,
        WsEvent::PrivacyChanged { .. } => Audience::Routed,
        WsEvent::UserShown { .. } => Audience::Routed,
        WsEvent::Banned { .. } => Audience::Routed,
        WsEvent::SettingsChanged { .. } => Audience::Routed,
        WsEvent::BrandChanged { .. } => Audience::Routed,
        WsEvent::SessionsChanged { .. } | WsEvent::TokensRevoked { .. } => Audience::Routed,
        WsEvent::E2eeDevice { .. }
        | WsEvent::E2eeIdentity { .. }
        | WsEvent::E2eeKeypackagesLow { .. }
        | WsEvent::E2eeHandshake { .. }
        | WsEvent::E2eeWelcome { .. }
        | WsEvent::E2eeCommitRequest { .. }
        | WsEvent::E2eeCreateRequest { .. }
        | WsEvent::E2eeApproval { .. }
        | WsEvent::E2eeVerify { .. }
        | WsEvent::E2eeCall { .. } => Audience::Routed,
        WsEvent::E2eeAnnotation { .. } | WsEvent::E2eeAnnotationRemoved { .. } => Audience::Routed,
        WsEvent::P2pHosted { .. } => Audience::Routed,
        WsEvent::P2pPeer { .. } => Audience::Routed,
        WsEvent::Resync => Audience::Routed,
    }
}
