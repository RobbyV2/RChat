//! Every event has an explicit grant rule, including events only the server
//! sees. The ordinary audience check, server picks and device binding still apply.

use std::collections::BTreeSet;

use rchat_identity::events::Declared::{self, Device, Never, Scope};

use super::event::{Updated, WsEvent};
use crate::api::notices::NoticeKind;

const CHANNEL: Declared = Scope("messages.read");
const DM: Declared = Scope("dms.read");

fn read_scope(scope: &str) -> Declared {
    if scope == "friends" {
        return Scope("friends");
    }
    match crate::api::access::typing_scope(scope) {
        Some(("d", _)) => DM,
        Some(("c" | "t", _)) => CHANNEL,
        _ => Never,
    }
}

/// Classify from routing fields before serializing the client frame. In
/// particular, sharing the same event type does not share DM and channel access.
pub fn declared(event: &WsEvent) -> Declared {
    use WsEvent::*;
    match event {
        Message { at, .. }
        | MessageDeleted { at, .. }
        | MessagesDeleted { at, .. }
        | MediaRemoved { at, .. }
        | EmbedsResolved { at, .. }
        | EmbedsRemoved { at, .. }
        | E2eeAnnotation { at, .. }
        | E2eeAnnotationRemoved { at, .. }
        | ReactionAdded { at, .. }
        | ReactionRemoved { at, .. }
        | PollUpdated { at, .. }
        | MessagePinned { at, .. }
        | MessageUnpinned { at, .. } => {
            if at.dm_id.is_some() {
                DM
            } else {
                CHANNEL
            }
        }
        MessageUpdated { dm_users, .. } if !dm_users.is_empty() => DM,
        MessageUpdated {
            update: Updated::Full { message },
            ..
        } if message.dm_id.is_some() => DM,
        MessageUpdated { .. }
        | MessagePublished { .. }
        | MessageUnpublished { .. }
        | ScheduledRemoved { .. }
        | PollVoted { .. } => CHANNEL,
        ScheduledUpdated { scheduled, .. } => {
            if scheduled.dm_id.is_some() {
                DM
            } else {
                CHANNEL
            }
        }
        Notice { notice, .. } => match notice.kind {
            NoticeKind::Security => Never,
            NoticeKind::Automation | NoticeKind::Reminder => CHANNEL,
        },
        ReadUpdated { scope, .. }
        | ReadMarkedUnread { scope, .. }
        | GroupPingsSeen { scope, .. }
        | PingCount { scope, .. } => read_scope(scope),
        Ping { ping, .. } => read_scope(&ping.scope),
        DmCreated { .. } | DmUpdated { .. } | DmClosed { .. } | DmReopened { .. } => DM,
        Typing { at, .. } if at.dm_id.is_some() => DM,
        Typing { .. }
        | ChannelCreated { .. }
        | ChannelRenamed { .. }
        | ChannelUpdated { .. }
        | ChannelDeleted { .. }
        | ServerRenamed { .. }
        | ServerUpdated { .. }
        | ServerDeleted { .. }
        | MemberJoined { .. }
        | MemberLeft { .. }
        | MemberKicked { .. }
        | MembersPurged { .. }
        | AdminChanged { .. }
        | RolesChanged { .. }
        | RoleUpdated { .. }
        | RolesReordered { .. }
        | MemberRolesChanged { .. }
        | UploadExpiryChanged { .. }
        | OnboardingChanged { .. }
        | ChannelPermsChanged { .. }
        | ChannelsPermsChanged { .. }
        | LayoutChanged { .. }
        | UserUpdated { .. }
        | PresenceChanged { .. }
        | PresenceSnapshot { .. }
        | ServerBanned { .. }
        | MemberTimeout { .. }
        | MemberProfile { .. }
        | MemberGate { .. }
        | CommandsChanged { .. } => Scope("servers.read"),
        FollowsChanged { .. } | FollowersChanged { .. } | AutomationsChanged { .. } => {
            Scope("servers.manage")
        }
        ReportsChanged {
            server: Some(_), ..
        }
        | BulkDeleteProgress { .. }
        | PendingCount { .. } => Scope("moderation"),
        FriendRequestAdded { .. }
        | FriendRequestRemoved { .. }
        | FriendAdded { .. }
        | FriendRemoved { .. }
        | FriendPresence { .. }
        | UserBlocked { .. }
        | UserUnblocked { .. } => Scope("friends"),
        PresenceMode { .. } | PresenceChoice { .. } | PrivacyChanged { .. } => Scope("account"),
        VoiceState { .. }
        | VoiceAudio { .. }
        | VoiceMuted { .. }
        | VoiceEnded { .. }
        | RtcSignal { .. }
        | CallState { .. } => Scope("calls"),
        Error { .. } | SettingsChanged { .. } | BrandChanged { .. } | Resync => Scope("realtime"),
        E2eeDevice { .. }
        | E2eeHandshake { .. }
        | E2eeWelcome { .. }
        | E2eeKeypackagesLow { .. } => Device,
        // No credentials, account security, admin-only feeds, peer credentials,
        // bridge traffic or requests for a human device on application sockets.
        SessionsChanged { .. }
        | ProtectionsChanged { .. }
        | TwoFactorChanged { .. }
        | SecurityNotice { .. }
        | TokensRevoked { .. }
        | StaffViewOpened { .. }
        | UserRegistered { .. }
        | ServerCreated { .. }
        | ReportsChanged { server: None, .. }
        | Banned { .. }
        | UserShown { .. }
        | GuestName { .. }
        | SealJobProgress { .. }
        | E2eeIdentity { .. }
        | E2eeApproval { .. }
        | E2eeVerify { .. }
        | E2eeCommitRequest { .. }
        | E2eeCreateRequest { .. }
        | E2eeCall { .. }
        | P2pAvailability { .. }
        | P2pHookQueued { .. }
        | P2pHosted { .. }
        | P2pPeer { .. }
        | RoomVoice { .. }
        | RoomContent { .. }
        | RoomRtc { .. }
        | RoomUpdated { .. } => Never,
    }
}

/// This is the permission check only. The caller must also prove that a device
/// event is for this grant's own device and that any server or chat was selected.
pub fn permits(event: &WsEvent, grant: &BTreeSet<String>, own_device: bool) -> bool {
    grant.contains("realtime")
        && match declared(event) {
            Never => false,
            Device => own_device && grant.contains("encrypted.read"),
            Scope(scope) => grant.contains(scope),
        }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rchat_identity::scopes;
    use serde_json::Value;

    fn all() -> BTreeSet<String> {
        scopes::all_scopes().into_iter().map(String::from).collect()
    }

    #[test]
    fn ws_event_walk() {
        let vectors: Value = serde_json::from_str(include_str!("tests/wire_vectors.json")).unwrap();
        for (tag, wire) in vectors.as_object().unwrap() {
            let event: WsEvent = serde_json::from_str(wire["bus"].as_str().unwrap()).unwrap();
            let declared = declared(&event);
            // The generated samples include both DM and channel ids on mixed events.
            // Security, staff and device events have the same rule for every target.
            if let Some(model @ (Never | Device)) = rchat_identity::events::declared(tag) {
                assert_eq!(declared, model, "{tag}");
            }
            match tag.as_str() {
                "staff_view_opened"
                | "e2ee_create_request"
                | "e2ee_approval"
                | "e2ee_verify"
                | "e2ee_identity"
                | "banned" => assert_eq!(declared, Never, "{tag}"),
                "e2ee_device" => assert_eq!(declared, Device),
                "commands_changed" => assert_eq!(declared, Scope("servers.read")),
                _ => {}
            }
            let mut grant = all();
            match declared {
                Never => assert!(!permits(&event, &grant, true), "{tag}"),
                Device => {
                    assert!(!permits(&event, &grant, false), "{tag}");
                    assert!(permits(&event, &grant, true), "{tag}");
                    grant.remove("encrypted.read");
                    assert!(!permits(&event, &grant, true), "{tag}");
                }
                Scope(scope) => {
                    assert!(grant.contains(scope), "{tag}: {scope}");
                    assert!(permits(&event, &grant, true), "{tag}");
                    grant.remove(scope);
                    assert!(!permits(&event, &grant, true), "{tag}");
                }
            }
            let mut grant = all();
            grant.remove("realtime");
            assert!(!permits(&event, &grant, true), "{tag}");
        }
    }

    #[test]
    fn security_notices_and_site_reports_never_follow_ordinary_notices() {
        let vectors: Value = serde_json::from_str(include_str!("tests/wire_vectors.json")).unwrap();
        let mut event: WsEvent =
            serde_json::from_str(vectors["notice"]["bus"].as_str().unwrap()).unwrap();
        let WsEvent::Notice { notice, .. } = &mut event else {
            unreachable!()
        };
        notice.kind = NoticeKind::Security;
        assert_eq!(declared(&event), Never);
        assert_eq!(
            declared(&WsEvent::ReportsChanged {
                server: None,
                about: None,
                channel: None
            }),
            Never
        );
    }

    #[test]
    fn a_channel_read_permission_cannot_receive_direct_messages() {
        let mut event = WsEvent::MessageUnpinned {
            at: super::super::At {
                server: None,
                channel_id: None,
                dm_id: Some(7),
                dm_users: None,
            },
            message_id: 3,
        };
        let grant = BTreeSet::from(["realtime".to_owned(), "messages.read".to_owned()]);
        assert_eq!(declared(&event), DM);
        assert!(!permits(&event, &grant, false));
        if let WsEvent::MessageUnpinned { at, .. } = &mut event {
            at.server = Some("town".into());
            at.channel_id = Some(7);
            at.dm_id = None;
        }
        assert!(permits(&event, &grant, false));
        assert_eq!(read_scope("d7"), DM);
        assert_eq!(read_scope("friends"), Scope("friends"));
        assert_eq!(read_scope("c7"), CHANNEL);
        assert_eq!(read_scope("direct"), Never);
        assert_eq!(read_scope("call"), Never);
        assert_eq!(read_scope(""), Never);
        assert_eq!(
            declared(&WsEvent::MessageUpdated {
                server: None,
                channel_id: None,
                update: Updated::stub(5, None, None),
                dm_users: vec!["alice".into(), "bob".into()],
            }),
            DM
        );
    }
}
