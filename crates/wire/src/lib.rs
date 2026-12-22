//! Messages shared by the server and clients.
pub mod backoff;
pub mod bounded;
#[cfg(feature = "pacing")]
pub mod bucket;
mod client;
pub mod close;
mod error;
pub mod peerjs;

#[cfg(feature = "events")]
pub mod event;
#[cfg(feature = "events")]
mod messages;
#[cfg(feature = "events")]
mod people;
#[cfg(feature = "events")]
mod places;
#[cfg(feature = "events")]
mod settings;
mod stored;

#[cfg(feature = "events")]
pub use {
    event::*,
    messages::*,
    people::*,
    places::*,
    rchat_content::polls::{
        OptionCount, PollKind, PollOptionReq, PollReq, PollResults, RunoffRound, ShowResults,
    },
    rchat_notify::{GroupKind, PingKind},
    rchat_place::{
        join::Mode as JoinMode,
        layout::{CategoryStyle, SeparatorStyle},
        presence::Choice as PresenceChoice,
    },
    settings::*,
};

pub use client::*;
pub use error::*;

pub const SCHEMAS: &[&str] = &[
    "AddressPolicy",
    "Alert",
    "Annotation",
    "ApiErrorBody",
    "At",
    "AvatarKind",
    "BlockedUser",
    "Brand",
    "Builtin",
    "BulkJob",
    "CallKind",
    "CallLog",
    "CallPeer",
    "CallPhase",
    "CallRelays",
    "CategoryStyle",
    "Channel",
    "ChannelKind",
    "ChannelLayout",
    "ClientMsg",
    "DeviceSignIn",
    "ProxyApps",
    "Direction",
    "DmCreation",
    "DmPolicy",
    "EditStub",
    "Embed",
    "EmbedAuthor",
    "EmbedField",
    "EmbedFooter",
    "FeatureChoice",
    "FeedbackJump",
    "FeedbackSpan",
    "FilePlaceholder",
    "FollowCounts",
    "ForwardRef",
    "Friend",
    "FriendRequest",
    "GateState",
    "GroupKind",
    "GroupMention",
    "IconKind",
    "JobState",
    "JobStatus",
    "JoinMode",
    "JoinPause",
    "JoinedVia",
    "LayoutCategory",
    "Level",
    "Link",
    "MediaKind",
    "MediaRef",
    "Member",
    "MemberLook",
    "MemberTimeout",
    "Message",
    "MessageE2ee",
    "MessageFollow",
    "MessageWebhook",
    "Notice",
    "NoticeKind",
    "OptionCount",
    "Ping",
    "PingKind",
    "Poll",
    "PollKind",
    "PollOption",
    "PollOptionReq",
    "PollReq",
    "PollResults",
    "PowWho",
    "PresenceChoice",
    "PreviewKind",
    "PreviewVideo",
    "Privacy",
    "Problem",
    "ProfanityTargets",
    "ProfileChoices",
    "ProfilePolicy",
    "ProfilesMode",
    "ProtectionScope",
    "PublicSettings",
    "Reaction",
    "Reason",
    "ReasonKind",
    "RefusedRequest",
    "Registration",
    "RelaySet",
    "ReplyPreference",
    "ReplyRef",
    "RequestPolicy",
    "RichEmbed",
    "Role",
    "RoomAuthor",
    "RoomMessage",
    "RoomQuote",
    "RoomVoiceUser",
    "RunoffRound",
    "ScheduledMedia",
    "ScheduledMessage",
    "ScheduledPlace",
    "ScheduledStatus",
    "SealJob",
    "SealView",
    "SeatAudio",
    "SecondFactorStep",
    "Separator",
    "SeparatorStyle",
    "ServerCreation",
    "ServerJoining",
    "ServerSummaryLite",
    "Settings",
    "ShowResults",
    "Suggestion",
    "SuggestionMode",
    "Suggestions",
    "TempChange",
    "ThreadPings",
    "Updated",
    "UserRef",
    "VoiceStageAction",
    "VoiceStageState",
    "WsEvent",
];
