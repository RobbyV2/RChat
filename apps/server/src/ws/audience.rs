use super::WsEvent;

/// Who an event is for. `Channel` events reach only those the channel's gate lets read it,
/// after the server rule of `wants`. A `Schedule` requires ordinary joined access,
/// even in a waiting room or a channel opened as staff. Every other event is
/// `Routed` by `wants` and its own checks alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Audience<'a> {
    Channel { server: &'a str, channel: i64 },
    Schedule { server: &'a str, channel: i64 },
    Routed,
}

impl<'a> Audience<'a> {
    pub(crate) fn channel(self) -> Option<(&'a str, i64)> {
        match self {
            Audience::Channel { server, channel } | Audience::Schedule { server, channel } => {
                Some((server, channel))
            }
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
        WsEvent::Message { at, .. }
        | WsEvent::MessageDeleted { at, .. }
        | WsEvent::MessagesDeleted { at, .. }
        | WsEvent::MediaRemoved { at, .. }
        | WsEvent::EmbedsResolved { at, .. }
        | WsEvent::EmbedsRemoved { at, .. }
        | WsEvent::ReactionAdded { at, .. }
        | WsEvent::ReactionRemoved { at, .. }
        | WsEvent::PollUpdated { at, .. }
        | WsEvent::MessagePinned { at, .. }
        | WsEvent::MessageUnpinned { at, .. }
        | WsEvent::VoiceEnded { at, .. }
        | WsEvent::Typing { at, .. } => scoped(&at.server, &at.channel_id),
        WsEvent::MessageUpdated {
            server,
            channel_id,
            update: _,
            dm_users: _,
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
        WsEvent::RoomEvent {
            server, channel_id, ..
        }
        | WsEvent::Inbox {
            server, channel_id, ..
        } => Audience::Schedule {
            server,
            channel: *channel_id,
        },
        WsEvent::VoiceStage {
            server,
            channel_id,
            stage: _,
        } => in_channel(server, *channel_id),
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
        WsEvent::Remote { .. } | WsEvent::RoomVoice { .. } => Audience::Routed,
        WsEvent::RoomRtc { .. } => Audience::Routed,
        WsEvent::Notice { .. } | WsEvent::SecurityNotice { .. } => Audience::Routed,
        WsEvent::ScheduledUpdated { .. } => Audience::Routed,
        WsEvent::ScheduledRemoved { .. } => Audience::Routed,
        WsEvent::StaffViewOpened { .. } => Audience::Routed,
        WsEvent::SealJobProgress { .. } => Audience::Routed,
        WsEvent::MemberGate { .. } => Audience::Routed,
        WsEvent::PendingCount { .. } => Audience::Routed,
        WsEvent::AutomationsChanged { .. } | WsEvent::CommandsChanged { .. } => Audience::Routed,
        WsEvent::FriendRequestAdded { .. } => Audience::Routed,
        WsEvent::FriendRequestRemoved { .. } => Audience::Routed,
        WsEvent::FriendAdded { .. } => Audience::Routed,
        WsEvent::FriendRemoved { .. } => Audience::Routed,
        WsEvent::FriendPresence { .. } => Audience::Routed,
        WsEvent::PrivacyChanged { .. } => Audience::Routed,
        WsEvent::UserShown { .. } => Audience::Routed,
        WsEvent::Banned { .. } => Audience::Routed,
        WsEvent::SettingsChanged { .. } => Audience::Routed,
        WsEvent::PolicyChanged { .. }
        | WsEvent::SiteAdminChanged { .. }
        | WsEvent::MembersChanged { .. } => Audience::Routed,
        WsEvent::BrandChanged { .. } => Audience::Routed,
        WsEvent::ApplicationChanged { .. }
        | WsEvent::GrantsChanged { .. }
        | WsEvent::SessionsChanged { .. }
        | WsEvent::TwoFactorChanged { .. }
        | WsEvent::ProtectionsChanged { .. }
        | WsEvent::TokensRevoked { .. } => Audience::Routed,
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
