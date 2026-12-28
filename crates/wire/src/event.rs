use std::cell::Cell;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::*;
use crate::bounded::Bounded;

pub const ROOM_VOICE_MAX: usize = 128;

thread_local! {
    static BUS_WIRE: Cell<bool> = const { Cell::new(false) };
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserScope {
    pub servers: Vec<String>,
    pub views: Vec<String>,
    pub users: Vec<String>,
}

impl UserScope {
    pub fn is_empty(&self) -> bool {
        let UserScope {
            servers,
            views,
            users,
        } = self;
        servers.is_empty() && views.is_empty() && users.is_empty()
    }
}

fn routing_only<T>(_: &T) -> bool {
    !BUS_WIRE.with(Cell::get)
}

fn absent_or_client<T>(value: &Option<T>) -> bool {
    value.is_none() || routing_only(value)
}

pub fn to_bus_json<T: Serialize>(value: &T) -> serde_json::Result<String> {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            BUS_WIRE.with(|w| w.set(self.0));
        }
    }
    let _restore = Restore(BUS_WIRE.with(|w| w.replace(true)));
    serde_json::to_string(value)
}

/// What a `message_updated` carries: the whole message (DMs, call logs), or for an edit in a
/// server channel only which message changed, so viewers without read history of it learn
/// nothing; clients holding it re-read it through the gated REST list.
#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(untagged)]
pub enum Updated {
    Stub(EditStub),
    Full { message: Box<Message> },
}

#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct EditStub {
    pub id: i64,
    pub thread_root_id: Option<i64>,
    pub edited_at: Option<i64>,
    pub stub: bool,
}

impl Updated {
    pub fn full(message: Message) -> Self {
        Updated::Full {
            message: Box::new(message),
        }
    }

    pub fn stub(id: i64, thread_root_id: Option<i64>, edited_at: Option<i64>) -> Self {
        Updated::Stub(EditStub {
            id,
            thread_root_id,
            edited_at,
            stub: true,
        })
    }

    pub fn id(&self) -> i64 {
        match self {
            Updated::Stub(EditStub {
                id,
                thread_root_id: _,
                edited_at: _,
                stub: _,
            }) => *id,
            Updated::Full { message } => message.id,
        }
    }
}

/// What a user in a voice room says about their own mic and sound, and whether their camera
/// is on (`camera`) or they share their screen (`screen`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct SeatAudio {
    pub username: String,
    pub muted: bool,
    pub deafened: bool,
    #[serde(default)]
    pub camera: bool,
    #[serde(default)]
    pub screen: bool,
}

crate::text_enum! {
    /// Where a scheduled server event takes place.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
    #[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
    #[serde(rename_all = "lowercase")]
    pub enum RoomEventKind {
        /// A moderated stage, started by its host.
        #[default]
        Stage = "stage",
        /// A gathering in a voice channel.
        Voice = "voice",
        /// A gathering in a text channel.
        Channel = "channel",
        /// A gathering at a location supplied by the organizer.
        External = "external",
    }
}

/// An upcoming or live server event. Times are Unix seconds. The viewer fields are
/// personalized on HTTP reads and always false on a shared room broadcast.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct RoomEvent {
    /// Stable event id used for edits, cancellation and reminder choices.
    pub id: i64,
    /// Name of the server hosting the event.
    pub server: String,
    /// Id of the channel hosting the event or its announcement.
    pub channel_id: i64,
    /// Older events without a kind are stages.
    #[serde(default)]
    pub kind: RoomEventKind,
    /// Where to meet for an external event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schema(value_type = String, required = false))]
    pub location: Option<String>,
    /// Event title, also used as the default topic when the stage starts.
    pub title: String,
    /// Details from the organizer. Empty if the organizer provided none.
    pub description: String,
    /// Planned start in Unix seconds. Subscribers receive a reminder at this time.
    pub starts_at: i64,
    /// Planned end in Unix seconds, or null when no end was announced.
    pub ends_at: Option<i64>,
    /// The current state, one of `scheduled`, `live`, `ended` or `cancelled`.
    pub status: String,
    /// Number of members who requested reminders for this event.
    pub interested: i64,
    /// Username of the organizer, or null if their account was deleted.
    pub created_by: Option<String>,
    /// When the moderator scheduled the event, in Unix seconds.
    pub created_at: i64,
    /// When the event actually started, in Unix seconds, or null before it starts.
    pub started_at: Option<i64>,
    /// Whether the requesting member chose Notify me. Always false on shared broadcasts.
    pub mine: bool,
    /// Whether the caller can manage this room on a server or room list. False on Home and shared broadcasts.
    pub can_manage: bool,
}

/// The stage portion of a hosted voice room. This is separate from `VoiceState` so clients that
/// only understand ordinary voice rooms can ignore it while still receiving the room roster.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct VoiceStageState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_id: Option<i64>,
    pub mode: String,
    pub live: bool,
    pub topic: Option<String>,
    pub speakers: Vec<String>,
    pub hands: Vec<String>,
    pub muted: Vec<String>,
    pub spotlight: Vec<String>,
}

pub use crate::RefusedRequest;

/// Where the message an event is about lives: a channel of a server, or a DM with its two
/// people.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct At {
    pub server: Option<String>,
    pub channel_id: Option<i64>,
    pub dm_id: Option<i64>,
    pub dm_users: Option<Vec<String>>,
}

/// How widely to stagger a new read of the signed-in account's policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum PolicyScope {
    Account,
    Profile,
    All,
}

#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WsEvent {
    /// A holder event scoped to a remote subscription. Channel zero requests a host-wide refresh.
    Remote {
        host: String,
        channel_id: i64,
        #[cfg_attr(feature = "schema", schema(value_type = Object))]
        ev: serde_json::Value,
        #[serde(default, skip_serializing_if = "routing_only")]
        #[cfg_attr(feature = "schema", schema(ignore))]
        target: String,
    },
    Message {
        #[serde(flatten)]
        at: At,
        message: Box<Message>,
    },
    MessageUpdated {
        #[serde(default)]
        server: Option<String>,
        #[serde(default)]
        channel_id: Option<i64>,
        #[serde(flatten)]
        update: Updated,
        #[serde(default, skip_serializing_if = "routing_only")]
        #[cfg_attr(feature = "schema", schema(ignore))]
        dm_users: Vec<String>,
    },
    MessageDeleted {
        #[serde(flatten)]
        at: At,
        id: i64,
        thread_root_id: Option<i64>,
        /// A `join` or `leave` message, which outsiders of a server that keeps its members to
        /// itself never see. An absent flag leaves the message kind unknown.
        #[serde(default, skip_serializing_if = "absent_or_client")]
        #[cfg_attr(feature = "schema", schema(ignore))]
        notice: Option<bool>,
    },
    /// Messages of one channel, thread (`thread_root_id`) or DM deleted together by a bulk
    /// delete; ids only. A viewer without read history of some of them gets only the ids it
    /// could read (`created` is routing only).
    MessagesDeleted {
        #[serde(flatten)]
        at: At,
        thread_root_id: Option<i64>,
        ids: Vec<i64>,
        #[serde(default, skip_serializing_if = "routing_only")]
        #[cfg_attr(feature = "schema", schema(ignore))]
        created: Vec<i64>,
        /// All membership notice ids in the batch. An absent list leaves their kinds unknown.
        #[serde(default, skip_serializing_if = "absent_or_client")]
        #[cfg_attr(feature = "schema", schema(ignore))]
        notices: Option<Vec<i64>>,
    },
    MediaRemoved {
        #[serde(flatten)]
        at: At,
        message_id: i64,
        removed_by_author: bool,
    },
    EmbedsResolved {
        #[serde(flatten)]
        at: At,
        message_id: i64,
        embeds: Vec<Embed>,
    },
    EmbedsRemoved {
        #[serde(flatten)]
        at: At,
        message_id: i64,
        ord: i64,
        banner: bool,
    },
    /// An encrypted annotation of message `message_id`: an edit, reaction, vote or poll close.
    /// To the connections that announced `e2ee1` among those `reaction_added` reaches.
    E2eeAnnotation {
        #[serde(flatten)]
        at: At,
        message_id: i64,
        annotation: Box<Annotation>,
    },
    /// The encrypted annotation `id` of message `message_id` was taken back.
    E2eeAnnotationRemoved {
        #[serde(flatten)]
        at: At,
        message_id: i64,
        id: i64,
    },
    ReactionAdded {
        #[serde(flatten)]
        at: At,
        message_id: i64,
        #[serde(default, skip_serializing_if = "absent_or_client")]
        #[cfg_attr(feature = "schema", schema(ignore))]
        line: Option<ReactionLine>,
        thread_root_id: Option<i64>,
        emoji: String,
        username: String,
        count: i64,
    },
    ReactionRemoved {
        #[serde(flatten)]
        at: At,
        message_id: i64,
        #[serde(default, skip_serializing_if = "absent_or_client")]
        #[cfg_attr(feature = "schema", schema(ignore))]
        line: Option<ReactionLine>,
        thread_root_id: Option<i64>,
        emoji: String,
        username: String,
        count: i64,
    },
    PollUpdated {
        #[serde(flatten)]
        at: At,
        message_id: i64,
        thread_root_id: Option<i64>,
        created_at: i64,
        poll: Box<Poll>,
    },
    /// The receiving channel's subscriptions changed. Only its webhook managers see the counts.
    FollowsChanged {
        server: String,
        channel_id: i64,
        counts: FollowCounts,
    },
    /// The subscription count of an announcement channel changed, visible to channel managers.
    FollowersChanged {
        server: String,
        channel_id: i64,
        count: i64,
    },
    MessagePublished {
        server: String,
        channel_id: i64,
        id: i64,
        published_at: i64,
        #[serde(default, skip_serializing_if = "routing_only")]
        #[cfg_attr(feature = "schema", schema(ignore))]
        created_at: i64,
    },
    MessageUnpublished {
        server: String,
        channel_id: i64,
        id: i64,
        #[serde(default, skip_serializing_if = "routing_only")]
        #[cfg_attr(feature = "schema", schema(ignore))]
        created_at: i64,
    },
    MessagePinned {
        #[serde(flatten)]
        at: At,
        message_id: i64,
        pinned_at: i64,
        pinned_by: String,
    },
    MessageUnpinned {
        #[serde(flatten)]
        at: At,
        message_id: i64,
    },
    ChannelCreated {
        server: String,
        channel: Channel,
    },
    ChannelRenamed {
        server: String,
        channel: Channel,
    },
    ChannelUpdated {
        server: String,
        channel: Channel,
    },
    ChannelDeleted {
        server: String,
        channel_id: i64,
        #[serde(default, skip_serializing_if = "routing_only")]
        #[cfg_attr(feature = "schema", schema(ignore))]
        rules: Option<ViewRules>,
    },
    ServerCreated {
        server: ServerSummaryLite,
    },
    ServerRenamed {
        old_name: String,
        server: ServerSummaryLite,
    },
    ServerUpdated {
        server: ServerSummaryLite,
    },
    ServerDeleted {
        name: String,
    },
    MemberJoined {
        server: String,
        member: Box<Member>,
    },
    MemberLeft {
        server: String,
        username: String,
    },
    /// A batch changed the roster. Refresh its first page if this server is open.
    MembersChanged {
        server: String,
        #[serde(default, skip_serializing_if = "routing_only")]
        #[cfg_attr(feature = "schema", schema(ignore))]
        joined: Bounded<String, 200>,
        #[serde(default, skip_serializing_if = "routing_only")]
        #[cfg_attr(feature = "schema", schema(ignore))]
        left: Bounded<String, 200>,
    },
    MemberKicked {
        server: String,
        username: String,
        banned: bool,
    },
    MembersPurged {
        server: String,
        #[serde(default, skip_serializing_if = "routing_only")]
        #[cfg_attr(feature = "schema", schema(ignore))]
        usernames: Bounded<String, { PURGE_CHUNK }>,
    },
    AdminChanged {
        server: String,
        username: String,
        is_admin: bool,
        perms: i64,
    },
    RolesChanged {
        server: String,
    },
    /// A role's name, color, icon, mention setting or how it shows changed; its permissions did
    /// not.
    RoleUpdated {
        server: String,
        role: Role,
    },
    /// The rank order or the display order of a server's roles changed. `order` lists every
    /// role, the highest first, and `display` the display position of each in the same order.
    RolesReordered {
        server: String,
        order: Vec<i64>,
        display: Vec<Option<i64>>,
        version: i64,
    },
    /// A member was given or lost a role: `role_ids` are the roles they hold now.
    MemberRolesChanged {
        server: String,
        username: String,
        role_ids: Vec<i64>,
    },
    /// The server's upload expiry changed; clients load the server again.
    UploadExpiryChanged {
        server: String,
    },
    /// A server's onboarding was saved: read it again when its `version` is newer.
    OnboardingChanged {
        server: String,
        version: i64,
    },
    ChannelPermsChanged {
        server: String,
        channel_id: i64,
    },
    /// The permission rules of several channels changed at once (a category's rules reached the
    /// channels that copy them).
    ChannelsPermsChanged {
        server: String,
        channel_ids: Vec<i64>,
    },
    LayoutChanged {
        server: String,
        #[cfg_attr(feature = "schema", schema(value_type = ChannelLayout))]
        layout: Arc<ChannelLayout>,
        #[serde(default, skip_serializing_if = "routing_only")]
        #[cfg_attr(feature = "schema", schema(ignore))]
        created: Option<i64>,
        #[serde(default, skip_serializing_if = "routing_only")]
        #[cfg_attr(feature = "schema", schema(ignore))]
        deleted: Option<ViewRules>,
        /// The layout before a move or a category change: a connection that doesn't manage
        /// channels and sees no difference gets nothing.
        #[serde(default, skip_serializing_if = "routing_only")]
        #[cfg_attr(feature = "schema", schema(ignore))]
        before: Option<ChannelLayout>,
        /// The layout produced by this edit when `layout` carries a more recent snapshot.
        #[serde(default, skip_serializing_if = "absent_or_client")]
        #[cfg_attr(feature = "schema", schema(ignore))]
        after: Option<Arc<ChannelLayout>>,
    },
    UserUpdated {
        user: UserRef,
        #[serde(default, skip_serializing_if = "routing_only")]
        #[cfg_attr(feature = "schema", schema(ignore))]
        scope: UserScope,
    },
    UserRegistered {
        user: UserRef,
    },
    PresenceChanged {
        server: String,
        username: String,
        online: bool,
        online_count: i64,
    },
    PresenceMode {
        username: String,
        appear_offline: bool,
        // `users.presence_seq` of this value: the newest one wins.
        #[serde(default, skip_serializing_if = "routing_only")]
        #[cfg_attr(feature = "schema", schema(ignore))]
        seq: i64,
    },
    /// `username` chose how `server` shows them while they are connected: `default` (as their
    /// account's Appear offline setting says), `online` or `offline`. Only to that user's own
    /// connections.
    PresenceChoice {
        username: String,
        server: String,
        choice: rchat_place::presence::Choice,
    },
    PresenceSnapshot {
        server: String,
        online: Vec<String>,
        online_count: i64,
    },
    ServerBanned {
        server: String,
        username: String,
    },
    ReadUpdated {
        username: String,
        scope: String,
        last_read: i64,
        pings_until: i64,
    },
    ReadMarkedUnread {
        username: String,
        scope: String,
        last_read: i64,
    },
    Ping {
        username: String,
        ping: Ping,
    },
    PingCount {
        username: String,
        scope: String,
        pings: i64,
        pings_until: i64,
        /// Highest unseen direct-mention ping id outside threads, or 0 when there is none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "schema", schema(value_type = i64))]
        mention_until: Option<i64>,
        thread_pings: Vec<ThreadPings>,
    },
    /// Who is in a voice channel now. In the snapshot a connection gets when it opens or
    /// subscribes, `audio` also lists what each of them not at the default says about their own
    /// mic and sound; changes after that come as `voice_audio`.
    VoiceState {
        server: String,
        channel_id: i64,
        #[cfg_attr(feature = "schema", schema(value_type = Vec<String>))]
        users: Bounded<String, { rchat_settings::items::VOICE_ROOM_MAX.max() as usize }>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        audio: Option<Vec<SeatAudio>>,
    },
    /// A user in a voice channel is muted there (a timeout, or no Speak permission in the
    /// channel), or no longer is; or, with `staff`, staff muted a guest for everyone in the
    /// server's voice, or ended that. Apps stop sending and playing a muted user's audio.
    VoiceMuted {
        server: String,
        channel_id: i64,
        username: String,
        muted: bool,
        #[serde(default)]
        staff: bool,
    },
    /// What a user in a voice channel says about their own mic (`muted`), sound (`deafened`),
    /// camera (`camera`) and screen share (`screen`) changed.
    VoiceAudio {
        server: String,
        channel_id: i64,
        username: String,
        muted: bool,
        deafened: bool,
        #[serde(default)]
        camera: bool,
        #[serde(default)]
        screen: bool,
    },
    /// A scheduled event changed. A null event removes it from upcoming lists.
    RoomEvent {
        server: String,
        channel_id: i64,
        id: i64,
        event: Option<Box<RoomEvent>>,
    },
    /// Private notification for a member who requested an event reminder.
    Inbox {
        username: String,
        server: String,
        channel_id: i64,
        id: i64,
        title: String,
        what: String,
    },
    /// The stage mode and moderation state of a voice room changed.
    VoiceStage {
        server: String,
        channel_id: i64,
        stage: VoiceStageState,
    },
    /// A timeout of `username` in `server` started or changed (`until`, `remaining` seconds and
    /// the reason) or ended (`until` null). Only to that user and to members with the Timeout
    /// members permission; the user's own copy has no reason unless they hold it too.
    MemberTimeout {
        server: String,
        username: String,
        until: Option<i64>,
        remaining: i64,
        reason: Option<String>,
    },
    /// The name or avatar `username` shows in `server` changed: `profile` is the look now, null
    /// when they use the account's. `bio` says their description or banner color there changed:
    /// ask for the card again. To the server and to that user.
    MemberProfile {
        server: String,
        username: String,
        profile: Option<MemberLook>,
        bio: bool,
        #[serde(default, skip_serializing_if = "routing_only")]
        #[cfg_attr(feature = "schema", schema(ignore))]
        view_only: bool,
    },
    /// The reports of `server` changed, or without one the reports to the instance: ask for the
    /// open count again. Only to the members of the server who hold Manage reports, or to
    /// whoever handles the instance's reports. It never says what changed, and it never goes
    /// to someone who can't see the report that changed: the account it is about (`about`),
    /// or a moderator who can't view the channel of its message (`channel`: its id and
    /// whether it was private).
    /// How many members of `server` wait to be let in now. Only to the members of the server who
    /// act with Kick there.
    PendingCount {
        server: String,
        count: i64,
    },
    /// The command list may have changed. Members can refresh their own filtered list.
    CommandsChanged {
        server: String,
        version: i64,
    },
    /// The automations of `server` changed, or Pause all did: ask for them again. Only to the
    /// members of the server who hold Manage automations there.
    AutomationsChanged {
        server: String,
        version: i64,
    },
    ReportsChanged {
        server: Option<String>,
        #[serde(default, skip_serializing_if = "routing_only")]
        #[cfg_attr(feature = "schema", schema(ignore))]
        about: Option<String>,
        #[serde(default, skip_serializing_if = "routing_only")]
        #[cfg_attr(feature = "schema", schema(ignore))]
        channel: Option<(i64, bool)>,
    },
    CallState {
        dm_id: i64,
        dm_users: Vec<String>,
        state: CallPhase,
        from: String,
        kind: CallKind,
        /// The caller started with video on.
        #[serde(default)]
        video: bool,
        /// Active P2P calls only: the call's id, which the caller puts in the PeerJS metadata.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        call_id: Option<String>,
        /// Active calls only: when the call was answered, in unix seconds.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        answered_at: Option<i64>,
        /// Active P2P calls only: the peer id of the caller's tab and of the tab that accepted.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        peers: Vec<CallPeer>,
        /// P2P calls only: relay hosts a side declared (the caller's while ringing, both once
        /// active), so the other side can ask before it connects through them.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        relays: Vec<CallRelays>,
    },
    P2pAvailability {
        hoster: String,
        peer_id: Option<String>,
        #[cfg_attr(feature = "schema", schema(value_type = Vec<String>))]
        ids: Bounded<String, { P2P_IDS_CAP }>,
        online: bool,
        #[serde(default, skip_serializing_if = "routing_only")]
        #[cfg_attr(feature = "schema", schema(ignore))]
        scope_servers: Vec<String>,
        #[serde(default, skip_serializing_if = "routing_only")]
        #[cfg_attr(feature = "schema", schema(ignore))]
        scope_users: Vec<String>,
    },
    RtcSignal {
        to: String,
        from: String,
        channel_id: Option<i64>,
        dm_id: Option<i64>,
        #[cfg_attr(feature = "schema", schema(value_type = Object))]
        payload: serde_json::Value,
    },
    VoiceEnded {
        #[serde(flatten)]
        at: At,
        reason: String,
    },
    Error {
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request: Option<RefusedRequest>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<Box<crate::Reason>>,
    },
    /// The name a guest connection has in voice rooms, sent to it first.
    GuestName {
        name: String,
    },
    DmCreated {
        dm_id: i64,
        dm_users: Vec<String>,
    },
    /// Whether the DM stores new messages encrypted changed; to its participants only.
    DmUpdated {
        dm_id: i64,
        dm_users: Vec<String>,
        seal: SealView,
    },
    /// `username` closed the DM; to that user's connections only.
    DmClosed {
        username: String,
        dm_id: i64,
    },
    /// The DM is back in `username`'s list; to that user's connections only.
    DmReopened {
        username: String,
        dm_id: i64,
    },
    /// `username` marked these group-mentioned messages of channel `scope` seen in the inbox
    /// (at most 1000 ids); to that user's connections only.
    GroupPingsSeen {
        username: String,
        scope: String,
        message_ids: Vec<i64>,
    },
    /// `username` blocked a user; to that user's connections only.
    UserBlocked {
        username: String,
        blocked: BlockedUser,
    },
    /// `username` unblocked `blocked`; to that user's connections only.
    UserUnblocked {
        username: String,
        blocked: String,
    },
    /// `username` voted in or took back their vote in poll `message_id`; to their own
    /// connections only, so their other tabs load the poll again.
    PollVoted {
        username: String,
        message_id: i64,
    },
    /// A post waits for the webhook `hook_id` that `username` keeps for a P2P room, with how
    /// many wait now; to their own connections only.
    P2pHookQueued {
        username: String,
        hook_id: i64,
        pending: i64,
    },
    /// In channel `channel` of the published P2P server `publication` a message arrived
    /// (`message`), or what the channel holds changed and is to be read again (`message` null);
    /// to the connections that follow the publication.
    RoomContent {
        publication: String,
        channel: String,
        message: Option<Box<RoomMessage>>,
    },
    /// What visitors see of the published P2P server `publication` changed, or it is no longer
    /// readable; to the connections that follow the publication.
    RoomUpdated {
        publication: String,
    },
    /// Who is in the voice channel `channel` of the published P2P server `publication` where
    /// the guest connection `to` has a seat, at most 128 (the guest too); `hushed`: the P2P
    /// server's moderators muted it for everyone. With `ended` (why), the seat is gone or was
    /// refused and `users` is empty. To that guest connection only.
    RoomVoice {
        to: String,
        publication: String,
        channel: String,
        #[cfg_attr(feature = "schema", schema(value_type = Vec<RoomVoiceUser>))]
        users: Bounded<RoomVoiceUser, { ROOM_VOICE_MAX }>,
        hushed: bool,
        ended: Option<String>,
    },
    /// A WebRTC negotiation step for the guest connection `to` in a voice channel of a
    /// published P2P server, from a member (`from`, their P2P identity key) or another guest
    /// there. To that guest connection only.
    RoomRtc {
        to: String,
        from: String,
        publication: String,
        channel: String,
        #[cfg_attr(feature = "schema", schema(value_type = Object))]
        payload: serde_json::Value,
    },
    /// Progress of `username`'s bulk delete job; to their own connections only.
    BulkDeleteProgress {
        username: String,
        job: BulkJob,
    },
    /// A reply only `username` sees, from an automation of a server; to their own connections
    /// only.
    Notice {
        username: String,
        notice: Box<Notice>,
    },
    /// Someone signed in to `username`'s account with the backup phrase or a recovery code; to
    /// that account's connections only. The text is in the security notice.
    SecurityNotice {
        username: String,
        kind: Alert,
    },
    /// `username`'s scheduled message was scheduled, edited, held by slow mode or failed; to
    /// their own connections only. Its `place` is always null.
    ScheduledUpdated {
        username: String,
        scheduled: Box<ScheduledMessage>,
    },
    /// `username`'s scheduled message `id` is gone: deleted, or sent as `sent_message_id`; to
    /// their own connections only.
    ScheduledRemoved {
        username: String,
        id: i64,
        sent_message_id: Option<i64>,
    },
    /// The site admin `username` confirmed opening channel `channel_id` as staff; to their own
    /// connections only, so they deliver its events until it closes.
    StaffViewOpened {
        username: String,
        channel_id: i64,
    },
    /// Where `username` stands in `server` with its onboarding changed (`state`: `in`,
    /// `pending`, `held` or `rules`) and the kinds of what is left; to their own connections only.
    MemberGate {
        server: String,
        username: String,
        state: GateState,
        missing: Vec<String>,
    },
    /// Progress of a job over stored messages `username` started; to their own connections
    /// only.
    SealJobProgress {
        username: String,
        job: SealJob,
    },
    /// A friend request between `username` and `request.user` was sent or arrived; to
    /// `username`'s connections only.
    FriendRequestAdded {
        username: String,
        request: FriendRequest,
    },
    /// The friend request between `username` and `other` is gone (accepted, denied or
    /// cancelled); to `username`'s connections only.
    FriendRequestRemoved {
        username: String,
        other: String,
    },
    /// `friend.user` is now a friend of `username`; to `username`'s connections only.
    FriendAdded {
        username: String,
        friend: Friend,
    },
    /// `friend` is no longer a friend of `username`; to `username`'s connections only.
    FriendRemoved {
        username: String,
        friend: String,
    },
    /// `friend` (a friend of `username`) came online or went offline; to `username`'s
    /// connections only.
    FriendPresence {
        username: String,
        friend: String,
        online: bool,
    },
    /// One of the account's applications has changed. Refresh its settings.
    ApplicationChanged {
        username: String,
        application: String,
    },
    /// Refresh this account's connected applications. Only its own sessions receive this.
    GrantsChanged {
        username: String,
    },
    /// The account can refresh its sessions and sign-in notice.
    SessionsChanged {
        username: String,
    },
    /// Where the account stands with the site's required protections changed: whether it can only
    /// finish setting up, and the key to set up next; to that account's connections only.
    ProtectionsChanged {
        username: String,
        restricted: bool,
        next: Option<String>,
    },
    /// The account turned authenticator codes on or off; to that account's connections only.
    TwoFactorChanged {
        username: String,
        on: bool,
    },
    /// `username` changed their privacy settings; to that user's connections only.
    PrivacyChanged {
        username: String,
        privacy: Privacy,
    },
    /// Internal, never delivered: `username` became visible on the site (`online`), or stopped
    /// being visible (after the offline grace, or at once when they appear offline). The hub's
    /// replica emits it on every instance (`Hub::take_shown`), and each instance tells the
    /// friends connected to it (`friend_presence`).
    UserShown {
        username: String,
        online: bool,
    },
    Banned {
        username: String,
    },
    SettingsChanged {
        settings: PublicSettings,
    },
    /// Refetch this account's effective policy. Routing data stays on the bus.
    PolicyChanged {
        scope: PolicyScope,
        #[serde(default, skip_serializing_if = "absent_or_client")]
        #[cfg_attr(feature = "schema", schema(ignore))]
        username: Option<String>,
        #[serde(default, skip_serializing_if = "absent_or_client")]
        #[cfg_attr(feature = "schema", schema(ignore))]
        uid: Option<i64>,
        #[serde(default, skip_serializing_if = "absent_or_client")]
        #[cfg_attr(feature = "schema", schema(ignore))]
        profile_id: Option<i64>,
    },
    /// The account's new administration flag. Only other administrators get the name.
    SiteAdminChanged {
        admin: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        username: Option<String>,
        #[serde(default, skip_serializing_if = "absent_or_client")]
        #[cfg_attr(feature = "schema", schema(ignore))]
        uid: Option<i64>,
    },
    /// The instance's brand changed: its names, texts, links, suggested instances or images.
    BrandChanged {
        brand: Brand,
    },
    TokensRevoked {
        username: String,
    },
    /// An encryption device of `username` was registered or changed `state` (`pending`,
    /// `active` or `revoked`). To the account's connections and those of people it shares an
    /// encrypted DM with, when they announced `e2ee1`.
    E2eeDevice {
        username: String,
        device_id: String,
        state: String,
        #[serde(default, skip_serializing_if = "routing_only")]
        #[cfg_attr(feature = "schema", schema(ignore))]
        peers: Vec<String>,
    },
    /// The encryption identity key of `username` was set or replaced; `identity_seq` counts
    /// them. To the same connections as `e2ee_device`.
    E2eeIdentity {
        username: String,
        identity_seq: i64,
        #[serde(default, skip_serializing_if = "routing_only")]
        #[cfg_attr(feature = "schema", schema(ignore))]
        peers: Vec<String>,
    },
    /// Handshake `id` of encryption group `group` was logged at `epoch`: a `proposal` or a
    /// `commit`, `bytes` long, with its `data` (base64url) when at most 8 KiB. To the apps of the
    /// accounts with devices in the group or waiting to join it, when they announced `e2ee1`.
    E2eeHandshake {
        group: String,
        id: i64,
        epoch: i64,
        kind: String,
        bytes: i64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        data: Option<String>,
        #[serde(default, skip_serializing_if = "routing_only")]
        #[cfg_attr(feature = "schema", schema(ignore))]
        users: Vec<String>,
    },
    /// A Welcome `id` to encryption group `group` at `epoch` waits for the device `device_id`.
    /// To the apps of its account that announced `e2ee1`.
    E2eeWelcome {
        id: i64,
        group: String,
        epoch: i64,
        device_id: String,
        #[serde(default, skip_serializing_if = "routing_only")]
        #[cfg_attr(feature = "schema", schema(ignore))]
        username: String,
    },
    /// The device `device_id` is asked to commit the proposals `refs` of encryption group
    /// `group` at `epoch`, having read the log up to `after`, by `deadline` (Unix seconds);
    /// `reason` is `add` or `remove`. To the apps of its account that announced `e2ee1`.
    E2eeCommitRequest {
        group: String,
        epoch: i64,
        after: i64,
        refs: Vec<String>,
        reason: String,
        deadline: i64,
        device_id: String,
        #[serde(default, skip_serializing_if = "routing_only")]
        #[cfg_attr(feature = "schema", schema(ignore))]
        username: String,
    },
    /// The device `device_id` is asked to set up the reserved encryption group `group` of
    /// space `space` by `deadline`. To the apps of its account that announced `e2ee1`.
    E2eeCreateRequest {
        space: String,
        group: String,
        audience: String,
        compliance: bool,
        public: bool,
        deadline: i64,
        device_id: String,
        #[serde(default, skip_serializing_if = "routing_only")]
        #[cfg_attr(feature = "schema", schema(ignore))]
        username: String,
    },
    /// The pending encryption device `device_id` was approved by another device, whose bundle
    /// waits for it. To the apps of its account that announced `e2ee1`.
    E2eeApproval {
        device_id: String,
        #[serde(default, skip_serializing_if = "routing_only")]
        #[cfg_attr(feature = "schema", schema(ignore))]
        username: String,
    },
    /// A verification step from `from`'s device `device` to the account it was sent to, for
    /// its device `to_device` when the sender named one. To that account's connections that
    /// announced `e2ee1`.
    E2eeVerify {
        from: String,
        device: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to_device: Option<String>,
        txn: String,
        #[cfg_attr(feature = "schema", schema(value_type = Object))]
        payload: serde_json::Value,
        #[serde(default, skip_serializing_if = "routing_only")]
        #[cfg_attr(feature = "schema", schema(ignore))]
        username: String,
    },
    /// A signed call frame from `from`'s device `device` in the call of `scope` (`d:<dm id>`),
    /// to the call's other participants that announced `e2ee1`; a joiner gets the kept ones.
    E2eeCall {
        scope: String,
        from: String,
        device: String,
        #[cfg_attr(feature = "schema", schema(value_type = Object))]
        payload: serde_json::Value,
        #[serde(default, skip_serializing_if = "routing_only")]
        #[cfg_attr(feature = "schema", schema(ignore))]
        to: Vec<String>,
    },
    /// The encryption device `device_id` holds `count` usable KeyPackages, under half its
    /// stock: it uploads more. To the account's connections that announced `e2ee1`.
    E2eeKeypackagesLow {
        device_id: String,
        count: i64,
        #[serde(default, skip_serializing_if = "routing_only")]
        #[cfg_attr(feature = "schema", schema(ignore))]
        username: String,
    },
    /// Answer to `p2p_hosting`, to that connection only: which of the `checked` ids are still
    /// live P2P attachments of the sender, so its app stops serving removed ones.
    P2pHosted {
        #[cfg_attr(feature = "schema", schema(value_type = Vec<String>))]
        live: Bounded<String, { P2P_IDS_CAP }>,
        #[cfg_attr(feature = "schema", schema(value_type = Vec<String>))]
        checked: Bounded<String, { P2P_IDS_CAP }>,
        /// Hex key the hoster checks download tokens with, valid for `peer_id`.
        key: String,
        peer_id: String,
        /// Server time in unix seconds, so the hoster can check token expiry on a skewed clock.
        now: i64,
    },
    /// Answer to `p2p_peer`, to that connection only: where to fetch the attachment of
    /// `message_id` and the token for it, or `error`.
    P2pPeer {
        message_id: i64,
        peer_id: Option<String>,
        token: Option<String>,
        expires_at: Option<i64>,
        error: Option<String>,
        /// Relay hosts the hoster declared for this file.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        relays: Vec<String>,
    },
    Resync,
    /// Someone is typing in `scope` (`c{channel}`, `t{root}` or `d{dm}`) until `until` (unix
    /// seconds), or stopped when `until` is 0. Never sent to the typer's own connections.
    Typing {
        #[serde(flatten)]
        at: At,
        scope: String,
        username: String,
        display_name: String,
        until: i64,
    },
}

impl WsEvent {
    /// The place of the message, voice session or typing an event is about, for the events that
    /// carry one.
    pub fn at(&self) -> Option<&At> {
        match self {
            WsEvent::Message { at, .. }
            | WsEvent::MessageDeleted { at, .. }
            | WsEvent::MessagesDeleted { at, .. }
            | WsEvent::MediaRemoved { at, .. }
            | WsEvent::EmbedsResolved { at, .. }
            | WsEvent::EmbedsRemoved { at, .. }
            | WsEvent::E2eeAnnotation { at, .. }
            | WsEvent::E2eeAnnotationRemoved { at, .. }
            | WsEvent::ReactionAdded { at, .. }
            | WsEvent::ReactionRemoved { at, .. }
            | WsEvent::PollUpdated { at, .. }
            | WsEvent::MessagePinned { at, .. }
            | WsEvent::MessageUnpinned { at, .. }
            | WsEvent::VoiceEnded { at, .. }
            | WsEvent::Typing { at, .. } => Some(at),
            _ => None,
        }
    }

    /// Only connections that announced `e2ee1` get it.
    pub fn needs_e2ee(&self) -> bool {
        matches!(
            self,
            WsEvent::E2eeDevice { .. }
                | WsEvent::E2eeIdentity { .. }
                | WsEvent::E2eeKeypackagesLow { .. }
                | WsEvent::E2eeHandshake { .. }
                | WsEvent::E2eeWelcome { .. }
                | WsEvent::E2eeCommitRequest { .. }
                | WsEvent::E2eeCreateRequest { .. }
                | WsEvent::E2eeApproval { .. }
                | WsEvent::E2eeVerify { .. }
                | WsEvent::E2eeCall { .. }
                | WsEvent::E2eeAnnotation { .. }
                | WsEvent::E2eeAnnotationRemoved { .. }
        )
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct CallPeer {
    pub user: String,
    pub peer_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct CallRelays {
    pub user: String,
    pub hosts: Vec<String>,
}
