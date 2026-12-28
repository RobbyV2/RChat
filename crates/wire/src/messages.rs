use super::*;
#[cfg(feature = "schema")]
use rchat_content::polls::PollReq;
use serde::{Deserialize, Serialize};
use serde::{Deserializer, de::Error as _};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

/// Subscription counts shown only to managers of a destination channel.
#[derive(Clone, Copy, Default, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct FollowCounts {
    /// Subscriptions currently delivering new publications.
    pub live: i64,
    /// Subscriptions waiting for a switch or for their owner's access.
    pub paused: i64,
    /// Subscriptions permanently stopped and retained until removal.
    pub ended: i64,
}

/// The source carried by a message delivered from a followed channel.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct MessageFollow {
    /// Subscription id, absent after removal.
    pub follow_id: Option<i64>,
    /// Original message id, absent after deletion or withdrawal.
    pub source_id: Option<i64>,
    /// Source server display name at delivery.
    pub server: String,
    /// Source channel name at delivery.
    pub channel: String,
    /// When the original was published, in Unix seconds.
    pub published_at: i64,
}

/// A reader's view of one file. No secret or operator address is included.
#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct MediaPlacement {
    /// The file type whose storage rule was used.
    #[cfg_attr(feature = "schema", schema(value_type = String))]
    pub class: rchat_placement::Class,
    /// The destination. Both database chunks and operator S3 use instance.
    #[cfg_attr(feature = "schema", schema(value_type = String))]
    pub store: rchat_placement::Store,
    /// Clear for plain bytes, ciphertext for sealed or end-to-end bytes.
    pub exposure: String,
    /// Content identifier, absent on the instance backend.
    pub cid: Option<String>,
    /// Storage tier, absent on the instance backend.
    pub tier: Option<String>,
    /// File size in bytes after public-store padding. Instance files have no padding.
    pub padded_size: u64,
}

/// A file attached to a message, stored on the server or shared peer to peer.
#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct MediaRef {
    /// 32 hex characters. For `server` media, download it from `/api/v1/media/{id}`; for `p2p`
    /// it is the id the hoster's browser shares the file under.
    #[cfg_attr(
        feature = "schema",
        schema(example = "9f86d081884c7d659a2feaa0c55ad015")
    )]
    pub id: String,
    /// Original file name.
    #[cfg_attr(feature = "schema", schema(example = "photo.png"))]
    pub filename: String,
    /// Where the bytes live.
    pub kind: MediaKind,
    /// Username of the user sharing a `p2p` file; `null` for `server` media.
    pub hoster: Option<String>,
    /// Unix seconds when the file goes away (`null`: kept until removed). For `server` media
    /// this follows the server's upload expiry (24 hours after upload by default; DMs always
    /// use the default). For `p2p` media it is the sender's chosen expiry. Both are
    /// capped by the carrying message's own deadline.
    pub expires_at: Option<i64>,
    /// Size in bytes; `null` when a `server` file is no longer stored.
    pub size: Option<i64>,
    /// MIME type, known for `p2p` media; `null` for `server` media. Declared by the sender and
    /// not verified: clients decide how to show a file from its bytes.
    pub mime: Option<String>,
    /// SHA-256 of a `p2p` file (64 lowercase hex characters), computed by the sender when
    /// attaching it, so recipients can check what the hoster serves. `null` for `server` media
    /// and for files sent by clients that predate it (unverified).
    #[serde(default)]
    pub sha256: Option<String>,
    /// The attachment is gone: it expired, or its author or a moderator removed it.
    pub removed: bool,
    /// The attachment was removed on purpose rather than expiring.
    pub removed_by_author: bool,
    /// Clients blur the attachment until it is clicked.
    pub spoiler: bool,
    /// A description of the image for people who can't see it, at most 1000 characters.
    /// Absent without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt: Option<String>,
    /// What shows while an image loads: its size and ThumbHash. Left out for other files,
    /// files of older uploads and P2P files (whose message carries its own).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<FilePlaceholder>,
    /// Storage information returned with a successful upload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schema(value_type = MediaPlacement, required = false))]
    pub placement: Option<Box<MediaPlacement>>,
}

impl MediaRef {
    pub fn server(
        id: String,
        filename: String,
        size: i64,
        spoiler: bool,
        expires_at: Option<i64>,
    ) -> MediaRef {
        MediaRef {
            id,
            filename,
            kind: MediaKind::Server,
            hoster: None,
            expires_at,
            size: Some(size),
            mime: None,
            sha256: None,
            removed: false,
            removed_by_author: false,
            spoiler,
            alt: None,
            placeholder: None,
            placement: None,
        }
    }
}

/// The size and the ThumbHash of an image, for the placeholder shown while it loads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct FilePlaceholder {
    /// Pixels across.
    pub width: u32,
    /// Pixels down.
    pub height: u32,
    /// The ThumbHash, base64url without padding, at most 64 characters.
    pub thumbhash: String,
}

/// A link preview built from a page's OpenGraph, Twitter card or `<title>` metadata. Up to 3
/// per message, fetched after the message is sent when link previews are on.
#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct Embed {
    /// Position of the link among the message's previewed links, from 0.
    pub ord: i64,
    /// The linked URL.
    #[cfg_attr(feature = "schema", schema(example = "https://example.com/post"))]
    pub url: String,
    /// Site name, at most 200 characters, or `null` if the page has none.
    pub site_name: Option<String>,
    /// Page title, at most 300 characters, or `null`.
    pub title: Option<String>,
    /// Page description, at most 600 characters, or `null`.
    pub description: Option<String>,
    /// Path on this instance that serves the preview image
    /// (`/api/messages/{id}/embeds/{ord}/image?v=...`), or `null` when there is none or it was
    /// removed. The instance fetches the image itself; the page's image host is never named.
    pub image_url: Option<String>,
    /// Dimensions and ThumbHash of the cached preview image, when one is available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<FilePlaceholder>,
    /// The preview image was removed; the text part stays.
    pub banner_removed: bool,
    /// The page's accent color as `#rrggbb` (lowercase), from its `theme-color` meta tag (the
    /// first one without a `media` condition, else the first with one) or its
    /// `msapplication-TileColor`; `null` when it has none. Clients pick a color of their own
    /// for a known site, and keep the bar readable on their theme.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schema(example = "#ff0000"))]
    pub color: Option<String>,
    /// Set when the link leads straight to a picture: `image`, or `gif` for a GIF. Its file is
    /// `image_url` through the preview proxy, and clients show it in place of a card (a message
    /// that is only the link shows only the picture). `null` for a page.
    #[serde(default)]
    pub media_kind: Option<PreviewKind>,
    /// A proxied video to play inline. Older readers can still show the original link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video: Option<PreviewVideo>,
}

/// A preview video fetched by the instance, behind the message's normal read permission.
#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct PreviewVideo {
    /// The message's local preview-media path.
    pub url: String,
    /// A muted loop from a GIF provider. Other videos have ordinary playback controls.
    pub looping: bool,
}

impl PreviewVideo {
    pub fn looping(stored: Option<&str>) -> Option<bool> {
        match stored? {
            "video" => Some(false),
            "gif_video" => Some(true),
            _ => None,
        }
    }

    pub fn take(stored: Option<&str>, source: &mut Option<String>) -> Option<Self> {
        let looping = Self::looping(stored)?;
        Some(Self {
            url: source.take()?,
            looping,
        })
    }
}

/// What a link preview shows when its link leads straight to a picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(rename_all = "lowercase")]
pub enum PreviewKind {
    Image,
    Gif,
}

impl PreviewKind {
    pub fn as_str(self) -> &'static str {
        match self {
            PreviewKind::Image => "image",
            PreviewKind::Gif => "gif",
        }
    }

    pub fn parse(stored: Option<&str>) -> Option<PreviewKind> {
        match stored? {
            "image" => Some(PreviewKind::Image),
            "gif" => Some(PreviewKind::Gif),
            _ => None,
        }
    }
}

/// What happened to a direct-message call.
#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct CallLog {
    /// Username of the caller.
    pub from: String,
    /// Unix seconds when the call was answered; `null` if it was not (yet).
    pub answered_at: Option<i64>,
    /// Unix seconds when the call ended; `null` while it is still ringing or in progress.
    pub ended_at: Option<i64>,
    /// `completed`, `declined` or `missed` once ended; `null` before that.
    #[cfg_attr(feature = "schema", schema(example = "completed"))]
    pub outcome: Option<String>,
    /// `true` for a direct (P2P) call, `false` through the server; `null` for calls logged
    /// before this was recorded.
    #[serde(default)]
    pub p2p: Option<bool>,
    /// `true` when the call started with video; `null` for calls logged before this was
    /// recorded.
    #[serde(default)]
    pub video: Option<bool>,
}

/// The message a reply quotes, as shown above the reply.
#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct ReplyRef {
    /// Id of the quoted message.
    pub id: i64,
    /// Who wrote it; `null` when `deleted`.
    pub author: Option<UserRef>,
    /// First line of its text as plain text (formatting removed), at most 200 characters; empty
    /// when it has only an attachment or is `deleted`. Spoilers are wrapped in `||` (always
    /// closed, also when cut off), and a literal pipe or backslash has a backslash before it, so
    /// `||` only ever marks a spoiler.
    #[cfg_attr(feature = "schema", schema(example = "See you at 8"))]
    pub content: String,
    /// It has an attachment.
    pub has_media: bool,
    /// The quoted message was deleted or cannot be shown to you (sent before you joined and you
    /// cannot read the channel's history). Only `id` and `mention` are set then.
    pub deleted: bool,
    /// The reply pinged the quoted message's author (`mention_reply`).
    pub mention: bool,
    /// Only `id` and `mention` are set: WebSocket events never carry the quoted message.
    /// Clients fill it from a loaded copy of the original or by reading the reply through the
    /// message list (`around` = the reply's id).
    #[serde(default)]
    pub partial: bool,
    /// The quoted message is itself a forward (shown with a small "Forwarded" marker).
    #[serde(default)]
    pub forwarded: bool,
    /// For a quoted forward, its original as `Message.forward` describes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forward: Option<ForwardRef>,
}

/// A message in a channel, a direct-message conversation or a thread.
#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct Message {
    /// Message id, unique across the instance and increasing over time.
    pub id: i64,
    /// The channel it was sent in; `null` for direct messages.
    pub channel_id: Option<i64>,
    /// The direct-message conversation it was sent in; `null` for channel messages.
    pub dm_id: Option<i64>,
    /// For a thread reply, the id of the message the thread hangs off; `null` otherwise.
    pub thread_root_id: Option<i64>,
    /// Who sent it.
    pub author: UserRef,
    /// Text, at most `limits.message_chars` characters (by default 4000,
    /// `MESSAGE_MAX_CHARS`); may be empty when there is an attachment, and is empty
    /// for call logs.
    pub content: String,
    /// Unix seconds when it was sent.
    pub created_at: i64,
    /// Number of thread replies to this message.
    pub reply_count: i64,
    /// The attachment, or `null`.
    pub media: Option<MediaRef>,
    /// Link previews; empty until they are fetched, then delivered by the `embeds_resolved`
    /// WebSocket event and included in later reads.
    pub embeds: Vec<Embed>,
    /// Suppress generated link cards for this message.
    #[serde(default)]
    pub no_previews: bool,
    /// The author or a moderator hid the generated link previews. The author can show them again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub embeds_hidden: bool,
    /// `user` for a normal message, `poll` for a poll (`poll`; `content` is the question),
    /// `call` for a direct-message call log, `pin` when someone pinned a message
    /// (`pin_message_id`; empty `content`), or `join` / `leave` when the author joined or left
    /// the server (empty `content`; leaving includes kicks and bans).
    #[cfg_attr(feature = "schema", schema(example = "user"))]
    pub kind: String,
    /// Call details when `kind` is `call`; `null` otherwise.
    pub call: Option<CallLog>,
    /// Emoji reactions in the order they were first added, with `me` for the caller. Filled in
    /// message lists; empty in WebSocket events (clients apply `reaction_added` and
    /// `reaction_removed`).
    #[serde(default)]
    pub reactions: Vec<Reaction>,
    /// For an inline reply, the message it quotes; `null` otherwise and in search results.
    #[serde(default)]
    pub reply_to: Option<ReplyRef>,
    /// Unix seconds of the last edit; `null` if the message was never edited.
    #[serde(default)]
    pub edited_at: Option<i64>,
    /// For a forwarded message, where its content came from; `null` otherwise. The content,
    /// attachment and link previews above are a copy made when it was forwarded.
    #[serde(default)]
    pub forward: Option<ForwardRef>,
    /// When this message was published to the channel's followers, in Unix seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schema(value_type = i64, required = false))]
    pub published_at: Option<i64>,
    /// The announcement could not be published automatically due to the delivery limits.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub publish_missed: bool,
    /// The source of a message delivered from a followed channel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schema(value_type = MessageFollow, required = false))]
    pub follow: Option<MessageFollow>,
    /// Unix seconds when the message was pinned; `null` if it is not pinned.
    #[serde(default)]
    pub pinned_at: Option<i64>,
    /// For a `pin` message (someone pinned a message), the id of the pinned message; `null`
    /// once that message is deleted, when it was sent before you could read the channel's
    /// history, and for other kinds.
    #[serde(default)]
    pub pin_message_id: Option<i64>,
    /// `@everyone`, `@here` and role mentions that pinged when the message was sent (the author
    /// had the Mention everyone permission, or the role allows anyone to mention it). Only
    /// top-level channel messages have them; edits never change them. Empty otherwise.
    #[serde(default)]
    pub group_mentions: Vec<GroupMention>,
    /// For a `poll` message, the poll as you see it (counts only when you may see them; your
    /// own vote only in message lists and `GET /api/v1/polls/{id}`). For a forwarded poll, a frozen
    /// `snapshot` that takes no votes. `null` otherwise.
    #[serde(default)]
    pub poll: Option<Poll>,
    /// For a message posted through an incoming webhook, the webhook and its rich embeds;
    /// `null` otherwise. `author` then carries the name and avatar the webhook posted with (its
    /// `username` is `@webhook:<id>`, which no account can have). Clients show a WEBHOOK badge.
    #[serde(default)]
    pub webhook: Option<MessageWebhook>,
    /// Rich embeds (cards, see `RichEmbed`) the author attached, in order; empty when there are
    /// none. A webhook message carries the same in `webhook.embeds`.
    #[serde(default)]
    pub rich_embeds: Vec<RichEmbed>,
    /// The stored message can't be opened: its encryption key is missing or the stored record
    /// is damaged. `content` is empty then. Left out otherwise.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unreadable: bool,
    /// For an end-to-end encrypted message, what apps that open it need. `content` then holds
    /// a line for apps that can't, and `media` is `null`: the encrypted file is `e2ee.media`.
    /// Left out for other messages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schema(value_type = MessageE2ee, required = false))]
    pub e2ee: Option<MessageE2ee>,
    /// The encrypted edits, reactions and votes of an encrypted message: the newest edit and
    /// up to 200 others, oldest first. Left out when there are none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "schema", schema(required = false))]
    pub annotations: Vec<Annotation>,
    /// There are more `annotations` than listed. Left out otherwise.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "schema", schema(required = false))]
    pub annotations_more: bool,
    /// Unix seconds when the post stops being readable. The shortest channel or
    /// sender role timer at acceptance wins. Replies end no later than the thread
    /// root. Edits never extend a deadline. Omitted for messages without a deadline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schema(required = false))]
    pub expires_at: Option<i64>,
    /// The buttons and menus of an automation's message, row by row, each as the automation
    /// defines it (`type` `button` or `select`, with its `cid`); left out when it has none. A
    /// press is `POST /api/v1/messages/{id}/components/{cid}`; `link` and `jump` buttons are
    /// followed by the app.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "read_components"
    )]
    #[cfg_attr(feature = "schema", schema(required = false, value_type = Vec<Vec<Object>>))]
    pub components: Vec<Vec<rchat_automation::model::Component>>,
}

/// The original of a forwarded message. The copy never changes when the original is edited or
/// deleted.
#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct ForwardRef {
    /// Title of the opening post when forwarded, independent of later edits to the source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schema(required = false))]
    pub post_title: Option<String>,
    /// Who wrote the original; `null` once that account is deleted or banned (shown as a
    /// deleted user). The copy itself stays.
    pub author: Option<UserRef>,
    /// Unix seconds when the original was sent.
    pub created_at: i64,
    /// Id of the forwarded message. `GET /api/v1/messages/{id}/location` tells where it is, if you
    /// can read it.
    pub source_id: i64,
    /// Where it came from, as a label: `Direct message`, `#channel - Server` when forwarded
    /// inside the same server, or the server's display name when that server had no password
    /// or when its sender chose to show it. `null` otherwise (a password-protected server's name
    /// never leaves it unless its sender chose to show it). Kept for older clients; use
    /// `origin_dm`, `origin_channel`, `origin_server` and `origin_server_channel`. Fixed at
    /// forward time: later renames or password changes do not update it.
    #[cfg_attr(feature = "schema", schema(example = "#general - Rustaceans"))]
    pub origin: Option<String>,
    /// Whether it came from a direct message.
    #[serde(default)]
    pub origin_dm: bool,
    /// Name of the channel it came from, without `#`, when forwarded inside the same server
    /// and everyone there may see that channel; `null` otherwise.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schema(example = "general"))]
    pub origin_channel: Option<String>,
    /// Stable ID when the origin channel is public within the destination server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_channel_id: Option<i64>,
    /// The channel named by `origin_channel_id` carries the shared sensitive-content label.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub origin_sensitive: bool,
    /// Display name of the server it came from, when forwarded inside the same server, when
    /// that server had no password or when its sender chose to show it; `null` otherwise.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schema(example = "Rustaceans"))]
    pub origin_server: Option<String>,
    /// Name of the channel in `origin_server` it came from, for a copy from another server whose
    /// sender chose to show where it is from, when everyone in that server may see the channel;
    /// `null` otherwise. Copies inside one server use `origin_channel`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_server_channel: Option<String>,
    /// File name of an attachment of the original that was not forwarded: a peer-to-peer
    /// attachment, or a file that already travels in 50 messages.
    #[cfg_attr(feature = "schema", schema(example = "notes.pdf"))]
    pub dropped: Option<String>,
}

/// The components of a message from another copy, leaving out those this build can't read.
fn read_components<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<rchat_automation::model::Components, D::Error> {
    let rows = Vec::<Vec<serde_json::Value>>::deserialize(d)?;
    Ok(rows
        .into_iter()
        .map(|row| {
            row.into_iter()
                .filter_map(|c| serde_json::from_value(c).ok())
                .collect::<Vec<_>>()
        })
        .filter(|row| !row.is_empty())
        .collect())
}

/// A notification for one user, delivered live as the `ping` WebSocket event. Unseen pings are
/// counted per scope in `GET /api/v1/unreads` and marked seen by `POST /api/v1/read`.
#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct Ping {
    /// Ping id, increasing over time.
    pub id: i64,
    /// What caused the ping.
    pub kind: PingKind,
    /// `c<channel id>` (thread replies use their channel and set `thread_root_id`), `d<dm id>`,
    /// or `friends` for friend requests and accepted requests.
    #[cfg_attr(feature = "schema", schema(example = "c12"))]
    pub scope: String,
    /// Server of a channel scope; `null` for DMs.
    pub server: Option<String>,
    /// The message that pinged, or that was reacted to; 0 in the `friends` scope.
    pub message_id: i64,
    /// Root message when the ping is about a thread reply. Thread pings count toward their
    /// channel scope but are only marked seen by reading the thread (`t<root id>`).
    pub thread_root_id: Option<i64>,
    /// Who caused the ping.
    pub actor: UserRef,
    /// The reaction emoji for `reaction` pings.
    pub emoji: Option<String>,
    /// Start of the message text, at most 200 characters.
    pub excerpt: String,
    /// When the ping was created.
    pub created_at: i64,
}

/// An `@everyone`, `@here` or role mention that pinged.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct GroupMention {
    /// Who it addresses.
    pub kind: GroupKind,
    /// The role for `role` mentions; `null` otherwise.
    pub role_id: Option<i64>,
}

/// Unseen pings of one thread in a scope.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct ThreadPings {
    /// The thread's root message.
    pub root_id: i64,
    /// Unseen pings on its replies.
    pub pings: i64,
    /// Highest unseen ping id among them.
    pub pings_until: i64,
    /// Highest unseen direct-mention ping id in this thread, or 0 when there is none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schema(value_type = i64))]
    pub mention_until: Option<i64>,
}

/// One option of a poll.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct PollOption {
    /// Option id, used in votes and counts.
    pub id: i64,
    /// The option text.
    pub text: String,
    /// The emoji shown before the text, or `null`.
    pub emoji: Option<String>,
}

/// A poll as one viewer sees it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct Poll {
    /// What kind of vote it takes.
    pub kind: PollKind,
    /// The question (also the message's `content`).
    #[cfg_attr(feature = "schema", schema(example = "Where do we eat?"))]
    pub question: String,
    /// In display order; empty for `rating`.
    pub options: Vec<PollOption>,
    /// Nobody can list who voted for what.
    pub anonymous: bool,
    /// Who may see the counts.
    pub show_results: ShowResults,
    /// Voters may change or take back their vote while it is open.
    pub allow_change: bool,
    /// Members who can vote may add options while it is open.
    pub allow_add: bool,
    /// For `multiple` the fewest options a vote must pick; 1 for other kinds.
    pub min_choices: i64,
    /// For `multiple` the most options a vote may pick; 1 for other kinds.
    pub max_choices: i64,
    /// For `rating`, 5 or 10; `null` otherwise.
    pub scale: Option<i64>,
    /// Unix seconds of the deadline; `null` without one.
    pub closes_at: Option<i64>,
    /// No more votes: closed early or past the deadline.
    pub closed: bool,
    /// How many people voted.
    pub voters: i64,
    /// The counts, or `null` while they are hidden from this viewer (see `show_results`).
    pub results: Option<PollResults>,
    /// The viewer's own vote: option ids (in rank order for `ranked`), or the score for
    /// `rating`. `null` when they did not vote, and in WebSocket events.
    pub mine: Option<Vec<i64>>,
    /// A copy made when the poll was forwarded: it never changes and takes no votes.
    #[serde(default)]
    pub snapshot: bool,
}

/// One emoji on a message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct Reaction {
    /// The emoji, as sent by the reactors (skin tones included), for example U+1F44D (thumbs
    /// up).
    pub emoji: String,
    /// How many users reacted with it.
    pub count: i64,
    /// Whether the caller is one of them.
    pub me: bool,
    /// When the first of them reacted; reactions are listed in this order.
    pub first_at: i64,
}

/// A field of a rich embed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct EmbedField {
    /// At most 256 characters, not blank.
    pub name: String,
    /// At most 1024 characters, not blank.
    pub value: String,
    /// Shown next to other inline fields. Defaults to `false`.
    #[serde(default)]
    pub inline: bool,
}

/// The footer of a rich embed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct EmbedFooter {
    /// At most 2048 characters, not blank.
    pub text: String,
}

/// The line above a rich embed's title.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct EmbedAuthor {
    /// At most 256 characters, not blank.
    pub name: String,
    /// An `http(s)` link for the name, at most 2048 characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// A rich embed: a card with an author line, a title (linked when `url` is set), text, fields, a
/// footer and a time. Webhooks post them, and members attach them to their messages. All text
/// counts toward 6000 characters per message, and passes the profanity filter like message text
/// in server channels. Nothing in it is fetched: it names no images.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct RichEmbed {
    /// At most 256 characters.
    #[serde(default)]
    pub title: Option<String>,
    /// At most 4096 characters. Rendered like message text (markdown, so `[text](https://...)`
    /// links).
    #[serde(default)]
    pub description: Option<String>,
    /// An `http(s)` link for the title, at most 2048 characters.
    #[serde(default)]
    pub url: Option<String>,
    /// Accent color as an integer `0xRRGGBB` (0 to 16777215).
    #[serde(default)]
    pub color: Option<i64>,
    /// At most 25.
    #[serde(default)]
    pub fields: Vec<EmbedField>,
    /// Small text at the bottom.
    #[serde(default)]
    pub footer: Option<EmbedFooter>,
    /// The line above the title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<EmbedAuthor>,
    /// A time shown next to the footer, in Unix seconds from 0 to 253402300799. An RFC 3339 date
    /// (`2026-11-27T10:00:00Z`) is also taken, and stored as seconds.
    #[serde(
        default,
        deserialize_with = "seconds",
        skip_serializing_if = "Option::is_none"
    )]
    #[cfg_attr(feature = "schema", schema(value_type = Option<i64>, example = 1795773600))]
    pub timestamp: Option<i64>,
}

fn seconds<'de, D: Deserializer<'de>>(d: D) -> Result<Option<i64>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Stamp {
        Seconds(i64),
        Date(String),
    }
    match Option::<Stamp>::deserialize(d)? {
        None => Ok(None),
        Some(Stamp::Seconds(s)) => Ok(Some(s)),
        Some(Stamp::Date(text)) => OffsetDateTime::parse(&text, &Rfc3339)
            .map(|t| Some(t.unix_timestamp()))
            .map_err(|_| D::Error::custom("timestamp must be Unix seconds or an RFC 3339 date")),
    }
}

/// Who wrote a message of a published P2P server.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct RoomAuthor {
    /// Their P2P identity key, or `hook:` and a webhook's id.
    pub id: String,
    /// The name they show in the P2P server. Not filtered.
    pub name: String,
    /// Whether a webhook of the P2P server posted it.
    #[serde(default)]
    pub hook: bool,
    /// Whether a guest posted it through the bridge. `id` is then `guest:` and the guest's id.
    #[serde(default)]
    pub guest: bool,
}

/// The message a message of a published P2P server answers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct RoomQuote {
    /// The quoted message's id.
    pub id: String,
    /// The name of who wrote it, or null when the bridge does not hold it.
    #[serde(default)]
    pub author: Option<String>,
    /// Its first line, at most 300 characters; null when it was deleted or is not held.
    #[serde(default)]
    pub content: Option<String>,
}

/// A message of a published P2P server as a visitor reads it. The instance passes it on as its
/// bridge shows it and filters nothing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct RoomMessage {
    /// The message's id in the P2P server.
    pub id: String,
    /// Who wrote it.
    pub author: RoomAuthor,
    /// The text, at most 16384 characters.
    pub content: String,
    /// When it was sent, Unix seconds.
    pub created_at: i64,
    /// When a timed post disappears, Unix seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schema(required = false))]
    pub expires_at: Option<i64>,
    /// When it was last edited, Unix seconds.
    #[serde(default)]
    pub edited_at: Option<i64>,
    /// The message it answers.
    #[serde(default)]
    pub reply_to: Option<RoomQuote>,
}

/// Where a scheduled message is: `waiting` for its time (also while slow mode holds it, with
/// `error` saying so), `sending` right now, `failed` with `error` saying why, or `paused`: held
/// back since the account's sessions were ended, until its owner resumes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum ScheduledStatus {
    Waiting,
    Sending,
    Failed,
    Paused,
}

/// Names of the place of a scheduled message that you can open now.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct ScheduledPlace {
    /// Lowercase name of the server; `null` for a DM.
    pub server: Option<String>,
    /// The server's name as shown; `null` for a DM.
    pub server_name: Option<String>,
    /// The channel's name (for a thread, its root's channel); `null` for a DM.
    pub channel_name: Option<String>,
    /// The other person of a DM; `null` in a server.
    pub dm_user: Option<UserRef>,
}

/// A message this site sends for you later.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct ScheduledMessage {
    /// Its id.
    pub id: i64,
    /// Where it goes: `c<channel_id>`, `t<root_id>` for a thread reply or `d<dm_id>`.
    #[cfg_attr(feature = "schema", schema(example = "c12"))]
    pub scope: String,
    /// The channel; for a thread reply in a channel, the root's channel. `null` in a DM.
    pub channel_id: Option<i64>,
    /// The DM conversation; for a thread reply in a DM, the root's. `null` in a channel.
    pub dm_id: Option<i64>,
    /// For a thread reply, the thread's root message.
    pub thread_root_id: Option<i64>,
    /// The message it replies to.
    pub reply_to: Option<i64>,
    /// With `reply_to`: whether the reply pings the quoted message's author.
    pub mention_reply: bool,
    /// Its text.
    pub content: String,
    /// The uploaded file it carries.
    #[serde(default)]
    pub media: Option<ScheduledMedia>,
    /// Its poll, as it was given.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schema(value_type = Option<PollReq>))]
    pub poll: Option<serde_json::Value>,
    /// The rich embeds attached to the draft.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub embeds: Vec<RichEmbed>,
    /// When it is sent (unix seconds), as you picked it.
    pub at: i64,
    /// When the server looks at it next (unix seconds): `at`, or later while slow mode holds it
    /// or after a server failure.
    pub next_at: i64,
    /// Where it is.
    pub status: ScheduledStatus,
    /// Why it failed, or `Waiting for slow mode` while slow mode holds it.
    pub error: Option<String>,
    /// Names of its place you can open now; `null` when you can't open it, and in events.
    pub place: Option<ScheduledPlace>,
    /// When it was scheduled.
    pub created_at: i64,
    /// When it last changed.
    pub updated_at: i64,
}

/// The uploaded file of a scheduled message.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct ScheduledMedia {
    /// The file's id, from `POST /api/v1/media`.
    pub id: String,
    /// Its name.
    pub filename: String,
    /// Whether it is sent behind a spoiler.
    pub spoiler: bool,
    /// The description of the image.
    pub alt: Option<String>,
}

/// The webhook part of a message.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct MessageWebhook {
    /// Id of the webhook that posted it (it may have been deleted since).
    pub id: i64,
    /// Rich embeds it posted, in order.
    #[serde(default)]
    pub embeds: Vec<RichEmbed>,
}

/// Where the person can go next.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct FeedbackJump {
    /// The channel to open.
    pub channel_id: i64,
    /// The message to show there, if one.
    pub message_id: Option<i64>,
}

/// A part of `text` (UTF-16 code units) that came from what the person typed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct FeedbackSpan {
    /// Where it starts.
    pub start: u32,
    /// Where it ends, exclusive.
    pub end: u32,
    /// The argument it came from.
    pub arg: String,
}

/// What an end-to-end encrypted message carries for apps that open it.
#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct MessageE2ee {
    /// The encryption group it was sent in, 32 lowercase hex characters.
    #[cfg_attr(
        feature = "schema",
        schema(example = "6f1c0e3a9b2d4f5a8c7e1d0b3a2f4e5d")
    )]
    pub group: String,
    /// The group epoch it was sealed under.
    pub epoch: i64,
    /// The sender's leaf in the group at that epoch.
    pub sender_leaf: i64,
    /// The sending device, 32 lowercase hex characters.
    pub device: String,
    /// Seconds until it disappears, from the timer set; 0 when it does not.
    pub timer: i64,
    /// The envelope, base64url without padding.
    pub env: String,
    /// The franking commitment in lowercase hexadecimal. Senders use HMAC-SHA512.
    pub frank: String,
    /// Unix seconds when the server deletes it; `null` without a timer.
    pub expires_at: Option<i64>,
    /// The encrypted file, whose key and name are inside the envelope; `null` without one.
    #[serde(default)]
    pub media: Option<MediaRef>,
}

/// An encrypted edit, reaction, vote or poll close of an encrypted message.
#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct Annotation {
    /// Annotation id, increasing over time.
    pub id: i64,
    /// `edit`, `react`, `vote` or `poll_close`.
    #[cfg_attr(feature = "schema", schema(example = "react"))]
    pub kind: String,
    /// Username of the account that wrote it.
    pub author: String,
    /// The writing device, 32 lowercase hex characters.
    pub device: String,
    /// The encryption group it was sealed in.
    pub group: String,
    /// The group epoch it was sealed under.
    pub epoch: i64,
    /// The writer's leaf in the group at that epoch.
    pub sender_leaf: i64,
    /// The envelope, base64url without padding.
    pub env: String,
    /// The franking commitment in lowercase hexadecimal. Senders use HMAC-SHA512.
    pub frank: String,
    /// Unix seconds when it was written.
    pub created_at: i64,
}
