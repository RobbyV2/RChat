//! Dispatch in gateway order with backpressure from the handler.
use crate::{Client, Error, Gateway, GatewayEvent, Message, Result, Subscriptions, wire::WsEvent};
use futures_util::StreamExt;
use std::time::Duration;

pub enum Event {
    Ready,
    Disconnected {
        code: u16,
    },
    Resumed {
        gap: Duration,
    },
    Message {
        message: Message,
        raw: Box<WsEvent>,
    },
    Raw(Box<WsEvent>),
    #[cfg(feature = "p2p")]
    Peer {
        message: Option<Message>,
        raw: serde_json::Value,
    },
}

pub struct Events {
    client: Client,
    gateway: Gateway,
    #[cfg(feature = "p2p")]
    peer: Option<crate::PeerEvents>,
}

impl Client {
    pub async fn events(&self, subscriptions: Subscriptions) -> Result<Events> {
        self.account().await?;
        Ok(Events {
            client: self.clone(),
            gateway: self.gateway(subscriptions).await?,
            #[cfg(feature = "p2p")]
            peer: None,
        })
    }
}

impl Events {
    pub fn gateway(&self) -> &Gateway {
        &self.gateway
    }

    /// Merge this identity's live notifications into the same ordered handler.
    #[cfg(feature = "p2p")]
    pub fn with_identity(mut self, identity: &crate::Identity) -> Self {
        self.peer = Some(identity.events());
        self
    }

    pub async fn next(&mut self) -> Option<Result<Event>> {
        #[cfg(feature = "p2p")]
        let next = if let Some(peer) = &mut self.peer {
            tokio::select! {
                event = peer.next() => match event {
                    Some(event) => return Some(event),
                    None => {
                        self.peer = None;
                        self.gateway.next().await?
                    }
                },
                event = self.gateway.next() => event?,
            }
        } else {
            self.gateway.next().await?
        };
        #[cfg(not(feature = "p2p"))]
        let next = self.gateway.next().await?;
        Some(next.and_then(|item| {
            Ok(match item {
                GatewayEvent::Connected => Event::Ready,
                GatewayEvent::Disconnected { code } => Event::Disconnected { code },
                GatewayEvent::Resumed { gap } => Event::Resumed { gap },
                GatewayEvent::Event { event, catch_up } => {
                    self.client.places().observe(&event);
                    if let WsEvent::Message { at, message } = event.as_ref() {
                        let message = self.client.received(at, message, catch_up)?;
                        Event::Message {
                            message,
                            raw: event,
                        }
                    } else {
                        Event::Raw(event)
                    }
                }
            })
        }))
    }

    /// Each event reaches the raw hook first, then its handler, then any command.
    /// An error goes to on_error without skipping the next hook or event.
    pub async fn run(&mut self, handler: &mut impl EventHandler, commands: &Commands) {
        while let Some(event) = self.next().await {
            match event {
                Ok(item) => item.dispatch(handler, commands).await,
                Err(error) => handler.on_error(error).await,
            }
        }
    }
}

#[derive(Clone, Default)]
pub struct Commands {
    prefix: String,
}

impl Commands {
    /// An empty prefix disables commands.
    pub fn new(prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into(),
        }
    }

    /// Only a live post by this account may run a command. In particular, a
    /// forwarded post or a history replay cannot trigger actions on its behalf.
    pub fn parse(&self, message: &Message) -> Option<Context> {
        if self.prefix.is_empty() || !message.command_source() {
            return None;
        }
        let text = message.content().strip_prefix(&self.prefix)?;
        let mut words = shlex::split(text)?.into_iter();
        let name = words.next().filter(|s| !s.is_empty())?;
        Some(Context {
            message: message.clone(),
            name,
            args: words.collect(),
        })
    }
}

#[derive(Clone)]
pub struct Context {
    pub message: Message,
    pub name: String,
    pub args: Vec<String>,
}

impl Context {
    pub async fn reply(&self, content: &str) -> Result<Message> {
        self.message.reply(content).await
    }
    pub async fn edit(&self, content: &str) -> Result<Message> {
        self.message.edit(content).await
    }
    pub async fn delete(&self) -> Result<()> {
        self.message.delete().await
    }
}

async fn dispatch_message(
    message: Message,
    handler: &mut impl EventHandler,
    commands: &Commands,
) -> Result<()> {
    if let Err(error) = handler.on_message(&message).await {
        handler.on_error(error).await;
    }
    if let Some(context) = commands.parse(&message) {
        handler.on_command(context).await?;
    }
    Ok(())
}

macro_rules! handlers {
    ($($variant:ident => $method:ident,)*) => {
        pub trait EventHandler: Send {
            fn on_ready(&mut self) -> impl Future<Output = Result<()>> + Send { async { Ok(()) } }
            fn on_resumed(&mut self, _gap: Duration) -> impl Future<Output = Result<()>> + Send { async { Ok(()) } }
            fn on_disconnected(&mut self, _code: u16) -> impl Future<Output = Result<()>> + Send { async { Ok(()) } }
            fn on_error(&mut self, _error: Error) -> impl Future<Output = ()> + Send { async {} }
            fn on_raw(&mut self, _event: &WsEvent) -> impl Future<Output = Result<()>> + Send { async { Ok(()) } }
            #[cfg(feature = "p2p")]
            fn on_peer_raw(&mut self, _event: &serde_json::Value) -> impl Future<Output = Result<()>> + Send { async { Ok(()) } }
            fn on_message(&mut self, _message: &Message) -> impl Future<Output = Result<()>> + Send { async { Ok(()) } }
            fn on_command(&mut self, _context: Context) -> impl Future<Output = Result<()>> + Send { async { Ok(()) } }
            $(
                fn $method(&mut self, _event: &WsEvent) -> impl Future<Output = Result<()>> + Send { async { Ok(()) } }
            )*
        }

        impl Event {
            pub async fn dispatch(self, handler: &mut impl EventHandler, commands: &Commands) {
                if let Self::Raw(raw) | Self::Message {raw, ..} = &self
                    && let Err(error) = handler.on_raw(raw).await {
                    handler.on_error(error).await;
                }
                #[cfg(feature = "p2p")]
                if let Self::Peer { raw, .. } = &self && let Err(error) = handler.on_peer_raw(raw).await {
                    handler.on_error(error).await;
                }
                let result = match self {
                    Self::Ready => handler.on_ready().await,
                    Self::Disconnected {code} => handler.on_disconnected(code).await,
                    Self::Resumed {gap} => handler.on_resumed(gap).await,
                    Self::Message { message, .. } => dispatch_message(message, handler, commands).await,
                    #[cfg(feature = "p2p")]
                    Self::Peer { message: Some(message), .. } => dispatch_message(message, handler, commands).await,
                    #[cfg(feature = "p2p")]
                    Self::Peer { message: None, .. } => Ok(()),
                    Self::Raw(raw) => match raw.as_ref() {
                        WsEvent::Message { .. } => Ok(()),
                        $(WsEvent::$variant { .. } => handler.$method(&raw).await,)*
                    },
                };
                if let Err(error) = result { handler.on_error(error).await; }
            }
        }
    }
}

handlers! {
    MessageUpdated => on_message_edit,
    MessageDeleted => on_message_delete,
    MessagesDeleted => on_messages_deleted,
    MediaRemoved => on_media_removed,
    EmbedsResolved => on_embeds_resolved,
    EmbedsRemoved => on_embeds_removed,
    E2eeAnnotation => on_e2ee_annotation,
    E2eeAnnotationRemoved => on_e2ee_annotation_removed,
    ReactionAdded => on_reaction_add,
    ReactionRemoved => on_reaction_remove,
    PollUpdated => on_poll_updated,
    FollowsChanged => on_follows_changed,
    FollowersChanged => on_followers_changed,
    MessagePublished => on_message_published,
    MessageUnpublished => on_message_unpublished,
    MessagePinned => on_message_pinned,
    MessageUnpinned => on_message_unpinned,
    ChannelCreated => on_channel_created,
    ChannelRenamed => on_channel_renamed,
    ChannelUpdated => on_channel_updated,
    ChannelDeleted => on_channel_deleted,
    ServerCreated => on_server_created,
    ServerRenamed => on_server_renamed,
    ServerUpdated => on_server_updated,
    ServerDeleted => on_server_deleted,
    MemberJoined => on_member_join,
    MemberLeft => on_member_leave,
    MembersChanged => on_members_changed,
    MemberKicked => on_member_kicked,
    MembersPurged => on_members_purged,
    AdminChanged => on_admin_changed,
    RolesChanged => on_roles_changed,
    RoleUpdated => on_role_updated,
    RolesReordered => on_roles_reordered,
    MemberRolesChanged => on_member_roles_changed,
    UploadExpiryChanged => on_upload_expiry_changed,
    OnboardingChanged => on_onboarding_changed,
    ChannelPermsChanged => on_channel_perms_changed,
    ChannelsPermsChanged => on_channels_perms_changed,
    LayoutChanged => on_layout_changed,
    UserUpdated => on_user_updated,
    UserRegistered => on_user_registered,
    PresenceChanged => on_presence_changed,
    PresenceMode => on_presence_mode,
    PresenceChoice => on_presence_choice,
    PresenceSnapshot => on_presence_snapshot,
    ServerBanned => on_server_banned,
    ReadUpdated => on_read_updated,
    ReadMarkedUnread => on_read_marked_unread,
    Ping => on_ping,
    PingCount => on_ping_count,
    VoiceState => on_voice_state,
    VoiceMuted => on_voice_muted,
    VoiceAudio => on_voice_audio,
    RoomEvent => on_room_event,
    Inbox => on_inbox,
    VoiceStage => on_voice_stage,
    MemberTimeout => on_member_timeout,
    MemberProfile => on_member_profile,
    PendingCount => on_pending_count,
    CommandsChanged => on_commands_changed,
    AutomationsChanged => on_automations_changed,
    ReportsChanged => on_reports_changed,
    CallState => on_call_state,
    P2pAvailability => on_p2p_availability,
    RtcSignal => on_rtc_signal,
    VoiceEnded => on_voice_ended,
    Error => on_gateway_error,
    GuestName => on_guest_name,
    DmCreated => on_dm_created,
    DmUpdated => on_dm_updated,
    DmClosed => on_dm_closed,
    DmReopened => on_dm_reopened,
    GroupPingsSeen => on_group_pings_seen,
    UserBlocked => on_user_blocked,
    UserUnblocked => on_user_unblocked,
    PollVoted => on_poll_voted,
    P2pHookQueued => on_p2p_hook_queued,
    Remote => on_remote,
    RoomContent => on_room_content,
    RoomUpdated => on_room_updated,
    RoomVoice => on_room_voice,
    RoomRtc => on_room_rtc,
    BulkDeleteProgress => on_bulk_delete_progress,
    Notice => on_notice,
    SecurityNotice => on_security_notice,
    ScheduledUpdated => on_scheduled_updated,
    ScheduledRemoved => on_scheduled_removed,
    StaffViewOpened => on_staff_view_opened,
    MemberGate => on_member_gate,
    SealJobProgress => on_seal_job_progress,
    FriendRequestAdded => on_friend_request_added,
    FriendRequestRemoved => on_friend_request_removed,
    FriendAdded => on_friend_added,
    FriendRemoved => on_friend_removed,
    FriendPresence => on_friend_presence,
    ApplicationChanged => on_application_changed,
    GrantsChanged => on_grants_changed,
    SessionsChanged => on_sessions_changed,
    ProtectionsChanged => on_protections_changed,
    TwoFactorChanged => on_two_factor_changed,
    PrivacyChanged => on_privacy_changed,
    UserShown => on_user_shown,
    Banned => on_banned,
    SettingsChanged => on_settings_changed,
    PolicyChanged => on_policy_changed,
    SiteAdminChanged => on_site_admin_changed,
    BrandChanged => on_brand_changed,
    TokensRevoked => on_tokens_revoked,
    E2eeDevice => on_e2ee_device,
    E2eeIdentity => on_e2ee_identity,
    E2eeHandshake => on_e2ee_handshake,
    E2eeWelcome => on_e2ee_welcome,
    E2eeCommitRequest => on_e2ee_commit_request,
    E2eeCreateRequest => on_e2ee_create_request,
    E2eeApproval => on_e2ee_approval,
    E2eeVerify => on_e2ee_verify,
    E2eeCall => on_e2ee_call,
    E2eeKeypackagesLow => on_e2ee_keypackages_low,
    P2pHosted => on_p2p_hosted,
    P2pPeer => on_p2p_peer,
    Resync => on_resync,
    Typing => on_typing,
}
