use crate::api::SettingsExt as _;
use std::collections::HashMap;
use tokio::time::Instant;

use axum::Json;
use axum::extract::{Path, Query, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use serde::{Deserialize, Serialize};
use sqlx::Row;
use sqlx::any::AnyRow;
use utoipa::{IntoParams, ToSchema};

use crate::api::access::keys::ChannelKey;
use crate::api::access::overwrite_sql::overwrite_sql;
use crate::api::access::perms::held;
use crate::api::access::switches::{On, Switches};
use crate::api::access::{
    Dest, HistoryFloor, Proof, ResolvedChannel, ResolvedMessage, ThreadHome,
    channel_manager_servers, granted_servers, member_channel_rights, resolve_channel, resolve_dm,
    resolve_message, resolve_server,
};
use crate::api::access_profiles::content::author as author_settings;
use crate::api::admin::like_pattern;
use crate::api::audit;
use crate::api::budget::slow_down;
use crate::api::disappearing;
use crate::api::pings::{
    GroupMention, GroupPing, PingScope, ScopePings, SeenScope, ThreadPings, announce_counts,
    group_mentions, group_unseen, mark_seen, parse_group_mentions, ping_message, pinged_by,
    store_group_pings, stored_group_mentions, unseen_counts,
};
use crate::api::reactions::attach_reactions;
use crate::api::rich_embeds::{Cards, RichEmbed};
use crate::api::text::Text;
use crate::api::{
    ApiError, ApiErrorBody, Authed, CallLog, Embed, ForwardRef, LIST_MAX, LIST_PAGE, MaybeAuthed,
    MediaRef, Message, OkResp, Origin, Paged, ProfanityTarget, ReplyRef, Settings, UserRef,
    allowed, check_len, cursor_int, decode_cursor, dms, embeds, encode_cursor, ok, placeholders,
    require_guest_ok, unique_capped, user_from, user_refs, yes,
};
use crate::automations::guard;
use crate::crypt::body::{Opened, Opener, Parts, Scope as SealScope, Writer};
use crate::db::messages::{Pinned, Run, Span, slice};
use crate::db::{
    ChannelKind, Db, LIVE_MESSAGE, MediaKind, Tokenizer, User, has_channel_index, has_fts,
    is_sqlite, now, pool_key, touch_interaction,
};
use crate::limits::bucket::{Keyed, Policy};
use crate::limits::shared::Rate;
use crate::state::AppState;
use crate::ws::{Updated, WsEvent};
use rchat_perms::masks;
use rchat_settings::features::{self as fs, AssetUploads, P2pAttachments};

pub(crate) use crate::db::messages::COLS;
/// Top-level messages of a DM.
const DM_TOP: &str = "m.dm_id = $1 AND m.thread_root_id IS NULL";

const SNIPPET_MAX: usize = 200;

/// Message-id paging for message lists. Give at most one of `before`, `after` and `around`;
/// if several are given, `around` wins over `after`, which wins over `before`.
#[derive(Clone, Copy, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct PageQuery {
    /// Return the newest messages with an id lower than this one. Omit all three anchors for the
    /// latest messages.
    before: Option<i64>,
    /// Return the oldest messages with an id higher than this one.
    after: Option<i64>,
    /// Return a window centred on this id: `limit / 2` older messages, then this id (if it
    /// exists) and newer ones up to `limit` in total. The id itself does not need to exist.
    around: Option<i64>,
    /// Page size. Default 50, clamped to 1..=100.
    #[param(example = 50)]
    limit: Option<i64>,
}

/// A new message. It needs non-blank `content` or an attachment; `media_id` and `p2p` are
/// mutually exclusive.
#[derive(Deserialize, ToSchema)]
pub struct SendReq {
    /// Message text, at most `limits.message_chars` characters (Unicode code points; by default
    /// 4000, `MESSAGE_MAX_CHARS`). May be empty or blank when
    /// an attachment is given. Up to 3 `http(s)` links in it (invite links excluded) get link
    /// previews after the message is posted.
    #[schema(example = "Hello https://example.com")]
    pub(crate) content: String,
    /// Optional id of a file from `POST /api/v1/media` to attach. The caller must be its uploader
    /// and it must not already be attached to another message. Omit for no server-hosted file.
    pub(crate) media_id: Option<String>,
    /// Optional; blur the attachment behind a spoiler. Defaults to `false`.
    pub(crate) media_spoiler: Option<bool>,
    /// Optional description of the attached image for people who can't see it: at most 1000
    /// characters (code points) after cleanup (trimmed, control characters other than newlines
    /// dropped, runs of 3 or more newlines cut to 2), checked by the profanity filter in server
    /// channels. Blank is none. Needs `media_id` or `p2p` (`400 Image description needs an
    /// attachment`).
    #[serde(default)]
    pub(crate) media_alt: Option<String>,
    /// Optional peer-to-peer attachment hosted by the sender's client instead of the server.
    /// Omit for no P2P file.
    pub(crate) p2p: Option<P2pAttachment>,
    /// Optional id of a message to reply to inline (quoted above the new message). It must be a
    /// `user` message you can read in the same place: the same channel outside threads, the
    /// same thread (or its root) for thread replies, or the same DM. Anything else, including
    /// ids that do not exist, gives the same `400 Cannot reply to that message`. Replies
    /// must be enabled at the destination.
    #[schema(example = 42)]
    #[serde(default)]
    pub(crate) reply_to: Option<i64>,
    /// With `reply_to`: ping the quoted message's author (a `reply` ping, if they can see the
    /// message and are not you). Defaults to `true`; ignored without `reply_to`.
    #[serde(default = "yes")]
    #[schema(default = true)]
    pub(crate) mention_reply: bool,
    /// Optional id of a message to forward here. The server makes the new message as a copy: its
    /// text, its server-hosted attachment (unless removed, expired, uploads are off, or 50
    /// messages already carry that file; P2P attachments are not forwarded) and its link
    /// previews. `forward` names the original author and time. `content`, the attachment fields
    /// and `reply_to` are then ignored. It must be a `user` message you can read. Unknown and
    /// unreadable sources both give `400 Cannot forward that message`. Forwarding must be
    /// enabled at both the source and the destination. Forwards never ping anyone.
    #[schema(example = 42)]
    #[serde(default)]
    pub(crate) forward_of: Option<i64>,
    /// With `forward_of`: whether the copy names where the original is. `true` names its server,
    /// and its channel when everyone in that server may see the channel; `false` names nothing
    /// (people who can read the original still find it with
    /// `GET /api/v1/messages/{id}/location`). Omit for the default: the channel inside its own
    /// server, another server only when anyone may read it. A direct message is always named as
    /// one. Ignored without `forward_of`.
    #[serde(default)]
    pub(crate) show_source: Option<bool>,
    /// With `forward_of`, include the original attachment and its description. Defaults to
    /// true. False copies neither the file nor its name, including on a forward of a copy.
    #[serde(default)]
    pub(crate) include_attachments: Option<bool>,
    /// Optional poll: the message becomes a `poll` message whose text is the question
    /// (`content` is ignored). It cannot have an attachment. Ignored with `forward_of`.
    #[serde(default)]
    pub(crate) poll: Option<crate::api::polls::PollReq>,
    /// Optional rich embeds (cards, see `RichEmbed`), at most 5; the message may then have no
    /// text. In server channels they need Embed links (`403 No permission to embed links in
    /// this channel`), are refused in text-only channels (`400 This channel only accepts text`)
    /// and pass the profanity filter. Not with `poll` (`400 Polls cannot have embeds`); ignored
    /// with `forward_of`.
    #[serde(default)]
    pub(crate) embeds: Vec<RichEmbed>,
    /// Optional; `true` posts the message without link previews, as its author chose. Defaults
    /// to `false`. Ignored with `forward_of`.
    #[serde(default)]
    pub(crate) no_previews: bool,
    /// An end-to-end encrypted message, for a DM whose encryption group holds this session's
    /// device. `content` is then empty, and `poll`, `forward_of`, `embeds` and attachments are
    /// left out. Others see `content` as a line saying the message is encrypted.
    #[serde(default)]
    pub(crate) e2ee: Option<crate::api::e2ee::send::E2eeSend>,
    /// In a DM the sender can choose 300, 3600, 28800, 86400, 604800 or 2592000
    /// seconds. With `e2ee` this must match `e2ee.expires_in`. Omit for channels and
    /// forwards. A channel and its sender's roles set their own message deadlines.
    #[serde(default)]
    pub(crate) expires_in: Option<u32>,
}

impl SendReq {
    pub(crate) fn text(content: String, reply_to: Option<i64>) -> Self {
        Self {
            content,
            reply_to,
            mention_reply: false,
            media_id: None,
            media_spoiler: None,
            media_alt: None,
            p2p: None,
            forward_of: None,
            show_source: None,
            include_attachments: None,
            poll: None,
            embeds: Vec::new(),
            no_previews: false,
            e2ee: None,
            expires_in: None,
        }
    }
}

/// A file offered peer to peer by the sender, who becomes its `hoster`. The server stores only
/// this metadata, never the file.
#[derive(Deserialize, ToSchema)]
pub struct P2pAttachment {
    /// File name shown to recipients, stored like an upload's: path parts, control and bidi
    /// override characters dropped, at most 255 bytes. The profanity filter does not read it.
    #[schema(example = "notes.pdf")]
    filename: String,
    /// File size in bytes, from 0 to 2^53 - 1. There is no other size limit: the bytes never
    /// reach the server.
    #[schema(example = 48213)]
    size: i64,
    /// MIME type as reported by the sender, not verified; at most 255 characters.
    #[schema(example = "application/pdf")]
    mime: String,
    /// SHA-256 of the file's bytes as 64 hexadecimal characters (stored lowercase), computed
    /// when attaching it. Recipients check downloads against it. Optional for older clients;
    /// files without it are shown as unverified.
    #[schema(example = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08")]
    #[serde(default)]
    sha256: Option<String>,
    /// Transfer id chosen by the sender: exactly 32 hexadecimal characters.
    #[schema(example = "0123456789abcdef0123456789abcdef")]
    p2p_id: String,
    /// Optional file lifetime in seconds from now. Must be positive. A disappearing
    /// message can shorten this lifetime, even when the sender omits it.
    #[schema(example = 86400)]
    expires_in_seconds: Option<i64>,
}

impl P2pAttachment {
    /// The attachment of an encrypted message: its real name and type are inside the envelope.
    fn neutral(self) -> Self {
        Self {
            filename: "file".to_string(),
            mime: "application/octet-stream".to_string(),
            ..self
        }
    }
}

/// Message search filters. All are optional and combine with AND; unknown parameters are
/// ignored.
#[derive(Clone, Default, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct SearchQuery {
    /// Text the message content must contain, case-insensitive substring match after trimming.
    /// Omit or leave blank to match every message. Must not contain NUL.
    #[param(example = "release")]
    q: Option<String>,
    /// Only search this server (name, case-insensitive). Must not contain NUL.
    server: Option<String>,
    /// Only search this channel id.
    channel_id: Option<i64>,
    /// Only messages by this username (case-insensitive). Must not contain NUL.
    from: Option<String>,
    /// The narrowing filters (`not`, `not_from`, `has`, `not_has`, `mentions`, `pinned`).
    #[param(ignore)]
    narrow: narrow::Narrow,
    /// Only messages with an id lower than this (exclusive). Replaced by `cursor` when both are
    /// given.
    before: Option<i64>,
    /// Only messages with an id higher than this (exclusive).
    after: Option<i64>,
    /// Only messages created before this Unix time in seconds (exclusive).
    before_ts: Option<i64>,
    /// Only messages created after this Unix time in seconds (exclusive).
    after_ts: Option<i64>,
    /// Legacy: skip this many results, capped at 500. Ignored when `cursor` is given. Prefer
    /// `cursor`.
    offset: Option<i64>,
    /// Opaque cursor from the previous page's `X-Next-Cursor` header. A blank value is ignored.
    cursor: Option<String>,
    /// Guests only (ignored for signed-in callers, who search every server they are a member
    /// of): the servers to search, as repeated parameters (`servers=a&servers=b`). Names are
    /// trimmed and lowercased, duplicates dropped, at most 100 used. A guest who passes none
    /// gets an empty result. Must not contain NUL.
    servers: Option<Vec<String>>,
}

impl SearchQuery {
    fn parse(raw: &str) -> Result<SearchQuery, ApiError> {
        let int = |v: &str| {
            v.parse::<i64>()
                .map_err(|_| ApiError::invalid("Invalid number", "q"))
        };
        let mut sq = SearchQuery::default();
        for (key, value) in url::form_urlencoded::parse(raw.as_bytes()) {
            match key.as_ref() {
                "q" => sq.q = Some(value.into_owned()),
                "server" => sq.server = Some(value.into_owned()),
                "channel_id" => sq.channel_id = Some(int(&value)?),
                "from" => sq.from = Some(value.into_owned()),
                "before" => sq.before = Some(int(&value)?),
                "after" => sq.after = Some(int(&value)?),
                "before_ts" => sq.before_ts = Some(int(&value)?),
                "after_ts" => sq.after_ts = Some(int(&value)?),
                "offset" => sq.offset = Some(int(&value)?),
                "cursor" if !value.trim().is_empty() => sq.cursor = Some(value.into_owned()),
                "servers" => sq
                    .servers
                    .get_or_insert_with(Vec::new)
                    .push(value.into_owned()),
                key => {
                    sq.narrow.take(key, &value);
                }
            }
        }
        Ok(sq)
    }
}

/// One search hit with where it was posted.
#[derive(Serialize, ToSchema)]
pub struct SearchResult {
    /// The matching message, with its link previews. It can be a thread reply (then
    /// `thread_root_id` is set).
    pub message: Message,
    /// Lowercase name of the server the message is in.
    #[schema(example = "rust")]
    pub server: String,
    /// Name of the channel the message is in.
    #[schema(example = "general")]
    pub channel_name: String,
}

/// Read position of one channel or DM.
#[derive(Serialize, ToSchema)]
pub struct Unread {
    /// `c<channel id>` for a text channel or `d<dm id>` for a DM.
    #[schema(example = "c12")]
    pub scope: String,
    /// Lowercase server name for a channel scope; `null` for a DM.
    #[schema(example = "rust")]
    pub server: Option<String>,
    /// Last message id the caller marked read with `POST /api/v1/read`; 0 if never.
    #[schema(example = 340)]
    pub last_read: i64,
    /// Id of the newest top-level message from someone else (thread replies are not counted).
    #[schema(example = 352)]
    pub latest: i64,
    /// Unseen pings (mentions, replies and reactions for the caller) in this scope, including
    /// its thread replies. A scope with pings is listed even when it is read.
    #[schema(example = 2)]
    pub pings: i64,
    /// Highest unseen ping id outside threads (0: none). Send it as `pings_until` to
    /// `POST /api/v1/read` for this scope.
    #[schema(example = 918)]
    pub pings_until: i64,
    /// Highest unseen direct-mention ping id outside threads, or 0 when there is none.
    #[serde(default)]
    pub mention_until: i64,
    /// Unseen pings on thread replies in this channel or DM, per thread (included in `pings`).
    /// Read with scope `t<root id>`.
    pub thread_pings: Vec<ThreadPings>,
    /// Unread messages in this channel that ping the caller through `@everyone`, `@here` or a
    /// role they hold, newest first (not included in `pings`; at most 1000 over all scopes).
    /// They stop counting once the read position reaches them. Empty for DMs.
    #[serde(default)]
    pub group_pings: Vec<GroupPing>,
}

/// The caller's unread channels and DMs.
#[derive(Serialize, ToSchema)]
pub struct Unreads {
    /// Unread scopes, newest `latest` first and at most 500. With `all=true`: every scope with
    /// messages from others, read or not, in no particular order and without a cap.
    pub items: Vec<Unread>,
    /// `true` when more than 500 scopes were unread and the list was cut; always `false` with
    /// `all=true`.
    pub more: bool,
}

/// Mark a channel, DM or thread read up to a message.
#[derive(Deserialize, ToSchema)]
pub struct ReadReq {
    /// `c<channel id>`, `d<dm id>` or `t<thread root id>`: the letter followed by one or more
    /// ASCII digits.
    #[schema(example = "c12")]
    scope: String,
    /// Id of the last message read. A value lower than the stored one leaves it unchanged.
    /// For channel threads send the last reply id, or 0 to clear only pings.
    #[schema(example = 352)]
    last_read: i64,
    /// Highest ping id the client has shown for this scope: only pings up to it are marked
    /// seen, so a ping that arrives meanwhile keeps its badge. Omitted: every unseen ping.
    #[serde(default)]
    #[schema(example = 918)]
    pings_until: Option<i64>,
}

/// The stored read position of a scope.
#[derive(Serialize, ToSchema)]
pub struct ReadState {
    /// The scope from the request, as given.
    #[schema(example = "c12")]
    pub scope: String,
    /// The stored last-read message id: the higher of the previous value and the request.
    #[schema(example = 352)]
    pub last_read: i64,
}

fn valid_scope(scope: &str) -> bool {
    let bytes = scope.as_bytes();
    bytes.len() >= 2
        && matches!(bytes[0], b'c' | b'd' | b't')
        && bytes[1..].iter().all(|b| b.is_ascii_digit())
}

/// Sets `origin_sensitive` from the current shared label of each named origin channel.
pub(crate) async fn label_origins<'a>(
    db: &Db,
    forwards: impl IntoIterator<Item = &'a mut ForwardRef>,
) -> Result<(), ApiError> {
    let mut forwards: Vec<&mut ForwardRef> = forwards
        .into_iter()
        .filter(|f| f.origin_channel_id.is_some())
        .collect();
    let mut ids: Vec<i64> = forwards
        .iter()
        .filter_map(|f| f.origin_channel_id)
        .collect();
    if ids.is_empty() {
        return Ok(());
    }
    ids.sort_unstable();
    ids.dedup();
    let sql = format!(
        "SELECT id FROM channels WHERE sensitive <> 0 AND id IN ({})",
        placeholders(1, ids.len())
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
    for id in &ids {
        query = query.bind(*id);
    }
    let marked = query
        .fetch_all(db)
        .await?
        .iter()
        .map(|r| r.try_get::<i64, _>(0))
        .collect::<Result<std::collections::HashSet<i64>, _>>()?;
    for fwd in forwards.iter_mut() {
        fwd.origin_sensitive = fwd.origin_channel_id.is_some_and(|id| marked.contains(&id));
    }
    Ok(())
}

/// Where `COLS` has `m.body`.
pub(crate) const BODY_COL: usize = 42;
/// Where `COLS` has `m.e2ee`.
const E2EE_COL: usize = 44;
/// Where `COLS` has `m.expires_at`.
const EXPIRES_COL: usize = 45;
/// Where `COLS` has the components of an automation's post.
const COMPONENTS_COL: usize = 46;
const FORWARD_TITLE_COL: usize = 47;

/// The stored components of an automation's post; none when there are none or they don't read.
pub(crate) fn components_of(stored: Option<&str>) -> rchat_automation::model::Components {
    stored
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default()
}

fn row_message(
    r: &AnyRow,
    refs: &HashMap<String, UserRef>,
    opener: &Opener,
) -> Result<Message, ApiError> {
    let (channel_id, dm_id): (Option<i64>, Option<i64>) = (r.try_get(1)?, r.try_get(2)?);
    let Opened {
        parts:
            Parts {
                content,
                embeds: cards,
                filename,
                dropped,
                alt,
            },
        unreadable,
    } = opener.message(
        r.try_get(0)?,
        SealScope::of(channel_id, dm_id),
        &r.try_get::<String, _>(4)?,
        r.try_get::<Option<Vec<u8>>, _>(BODY_COL)?.as_deref(),
        Parts {
            content: r.try_get(5)?,
            embeds: r.try_get::<Option<String>, _>(39).ok().flatten(),
            filename: r.try_get(7)?,
            dropped: r.try_get(28)?,
            alt: r.try_get(41)?,
        },
    );
    let media = match (r.try_get::<Option<String>, _>(6)?, filename) {
        // A delivered copy stores just a filename until follows::attach resolves it.
        // A shared upload waiting for local approval has an explicit removal marker.
        (None, Some(filename)) => Some(MediaRef {
            id: String::new(),
            filename,
            kind: MediaKind::Server,
            hoster: None,
            expires_at: None,
            size: None,
            mime: None,
            sha256: None,
            removed: r.try_get::<i64, _>(8)? != 0,
            removed_by_author: false,
            spoiler: false,
            alt,
            placeholder: None,
            placement: None,
        }),
        (None, None) => None,
        (Some(id), filename) => {
            let removed = r.try_get::<i64, _>(8)?;
            Some(MediaRef {
                id,
                filename: filename.unwrap_or_default(),
                kind: crate::db::media_kind(&r.try_get::<String, _>(12)?)?,
                hoster: r.try_get(13)?,
                expires_at: r
                    .try_get::<Option<i64>, _>(14)?
                    .into_iter()
                    .chain(r.try_get::<Option<i64>, _>(EXPIRES_COL)?)
                    .min(),
                size: r.try_get(15)?,
                mime: r.try_get(16)?,
                sha256: r.try_get(32)?,
                removed: removed != 0,
                removed_by_author: removed == 2,
                spoiler: r.try_get::<i64, _>(9)? != 0,
                alt: match removed {
                    0 => alt,
                    _ => None,
                },
                placeholder: None,
                placement: None,
            })
        }
    };
    let kind: String = r.try_get(17)?;
    let call = match kind.as_str() {
        "call" => Some(CallLog {
            from: r.try_get(4)?,
            answered_at: r.try_get(18)?,
            ended_at: r.try_get(19)?,
            outcome: r.try_get(20)?,
            p2p: r.try_get::<Option<String>, _>(33)?.map(|k| k == "p2p"),
            video: r.try_get::<Option<i64>, _>(34)?.map(|v| v != 0),
        }),
        _ => None,
    };
    let hook: Option<i64> = r.try_get(36)?;
    let poster: String = r.try_get(4)?;
    let persona = (
        r.try_get::<Option<String>, _>(37)?,
        r.try_get::<Option<String>, _>(38)?,
    );
    let author = match (hook, crate::automations::automation_of(&poster), persona) {
        (Some(id), _, (name, avatar)) => {
            crate::api::webhooks::author_ref(id, name.as_deref(), avatar.as_deref())
        }
        (None, Some(id), (Some(name), avatar)) => {
            crate::automations::author_ref(id, Some(&name), avatar.as_deref())
        }
        (None, _, _) => user_from(refs, &poster),
    };
    let embeds_hidden = r.try_get::<i64, _>(43)? != 0;
    Ok(Message {
        id: r.try_get(0)?,
        channel_id,
        dm_id,
        thread_root_id: r.try_get(3)?,
        author,
        content,
        unreadable,
        created_at: r.try_get(10)?,
        reply_count: r.try_get(11)?,
        media,
        embeds: Vec::new(),
        no_previews: r.try_get::<i64, _>(40)? != 0 || embeds_hidden,
        embeds_hidden,
        kind,
        call,
        reactions: Vec::new(),
        reply_to: match r.try_get::<Option<i64>, _>(21)? {
            Some(id) => Some(ReplyRef {
                id,
                author: None,
                content: String::new(),
                has_media: false,
                deleted: true,
                mention: r.try_get::<i64, _>(22)? != 0,
                partial: false,
                forwarded: false,
                forward: None,
            }),
            None => None,
        },
        edited_at: r.try_get(23)?,
        forward: match (
            r.try_get::<Option<String>, _>(24)?,
            r.try_get::<Option<i64>, _>(25)?,
            r.try_get::<Option<i64>, _>(26)?,
        ) {
            (author, Some(created_at), Some(source_id)) => Some(ForwardRef {
                post_title: r.try_get(FORWARD_TITLE_COL)?,
                ..crate::api::forward_ref(
                    author.map(|a| user_from(refs, &a)),
                    created_at,
                    source_id,
                    r.try_get::<Option<String>, _>(27)?.as_deref(),
                    dropped,
                )
            }),
            (_, _, _) => None,
        },
        pinned_at: r.try_get(29)?,
        published_at: None,
        follow: None,
        publish_missed: false,
        pin_message_id: match r.try_get::<Option<i64>, _>(31)? {
            Some(_) => r.try_get(30)?,
            None => None,
        },
        group_mentions: parse_group_mentions(r.try_get::<Option<String>, _>(35)?.as_deref()),
        poll: None,
        webhook: hook.map(|id| crate::api::webhooks::MessageWebhook {
            id,
            embeds: Cards::stored(cards.as_deref()).list().to_vec(),
        }),
        rich_embeds: Cards::stored(cards.as_deref()).list().to_vec(),
        e2ee: None,
        annotations: Vec::new(),
        annotations_more: false,
        expires_at: r.try_get(EXPIRES_COL)?,
        components: components_of(r.try_get::<Option<String>, _>(COMPONENTS_COL)?.as_deref()),
    })
}

/// Which quoted messages to fill in: none (search results, internal lookups), only the
/// reference (`Partial`, for WebSocket events, which reach viewers with different read-history
/// limits), or those the viewer may read (`Since(floor)`: what `floor` admits).
#[derive(Clone, Copy)]
pub(crate) enum Quotes<'a> {
    Skip,
    Partial,
    Since(&'a HistoryFloor),
}

/// `message` as WebSocket events carry it: the quote keeps only its id and `mention`.
pub(crate) fn partial_quote(mut message: Message) -> Message {
    message.reply_to = message.reply_to.map(
        |ReplyRef {
             id,
             author: _,
             content: _,
             has_media: _,
             deleted: _,
             mention,
             partial: _,
             forwarded: _,
             forward: _,
         }| ReplyRef {
            id,
            author: None,
            content: String::new(),
            has_media: false,
            deleted: false,
            mention,
            partial: true,
            forwarded: false,
            forward: None,
        },
    );
    message
}

pub(crate) async fn rows_messages(
    reader: crate::e2ee::content::Reader<'_>,
    db: &Db,
    rows: &[AnyRow],
    quotes: Quotes<'_>,
) -> Result<Vec<Message>, ApiError> {
    let mut authors = Vec::with_capacity(rows.len());
    for r in rows {
        authors.push(r.try_get::<String, _>(4)?);
        if let Some(original) = r.try_get::<Option<String>, _>(24)? {
            authors.push(original);
        }
    }
    let refs = user_refs(db, &authors).await;
    let opener = Opener::of_rows(db, rows, BODY_COL).await?;
    let mut msgs = rows
        .iter()
        .map(|r| row_message(r, &refs, &opener))
        .collect::<Result<Vec<_>, _>>()?;
    let encrypted = rows
        .iter()
        .map(|r| Ok(r.try_get::<i64, _>(E2EE_COL)? != 0))
        .collect::<Result<Vec<_>, ApiError>>()?;
    crate::e2ee::content::attach(db, reader, &mut msgs, &encrypted).await?;
    crate::api::polls::attach(db, &mut msgs).await?;
    super::follows::attach(db, &mut msgs).await?;
    label_origins(db, msgs.iter_mut().filter_map(|m| m.forward.as_mut())).await?;
    if let Quotes::Since(floor) = quotes {
        for (m, r) in msgs.iter_mut().zip(rows) {
            if r.try_get::<Option<i64>, _>(31)?
                .is_some_and(|t| !floor.admits(t, ""))
            {
                m.pin_message_id = None;
            }
        }
    }
    match quotes {
        Quotes::Skip => msgs.iter_mut().for_each(|m| m.reply_to = None),
        Quotes::Partial => return Ok(msgs.into_iter().map(partial_quote).collect()),
        Quotes::Since(floor) => attach_quotes(db, &mut msgs, floor).await?,
    }
    Ok(msgs)
}

/// The first line of `content` with text left, as plain text: code fences, quote, heading and
/// subtext markers, emphasis, strikethrough, inline code and link targets are removed. Spoilers
/// (read by `crate::spoilers`) are wrapped in `||`, always closed, also when cut; a literal pipe
/// or backslash gets a backslash before it. At most 200 characters.
pub fn reply_snippet(content: &str) -> String {
    use crate::spoilers::{CLOSE, OPEN};
    let marked = crate::spoilers::marked(content);
    let line = marked
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("```") && !l.starts_with("~~~"))
        .map(|mut l| {
            loop {
                let next = l
                    .strip_prefix("-# ")
                    .or_else(|| l.strip_prefix('>'))
                    .or_else(|| {
                        let hashes = l.len() - l.trim_start_matches('#').len();
                        match (1..=6).contains(&hashes) {
                            true => l[hashes..].strip_prefix(' '),
                            false => None,
                        }
                    });
                match next {
                    Some(rest) => l = rest.trim_start(),
                    None => return l,
                }
            }
        })
        .find_map(|line| {
            let mut plain = String::new();
            push_plain(&line.chars().collect::<Vec<char>>(), &mut plain);
            let text = plain
                .chars()
                .any(|c| !matches!(c, OPEN | CLOSE) && !c.is_whitespace());
            text.then_some((line, plain))
        });
    let Some((line, plain)) = line else {
        return String::new();
    };
    let before = &marked[..line.as_ptr() as usize - marked.as_ptr() as usize];
    let mut out = String::new();
    if before.matches(OPEN).count() > before.matches(CLOSE).count() {
        out.push(OPEN);
    }
    out.push_str(plain.trim());
    let mut snippet = String::new();
    let mut shown = 0;
    let mut opened: Option<usize> = None;
    let mut rest = out.trim().chars();
    while let Some(c) = rest.next() {
        match c {
            OPEN | CLOSE => {
                match (c, opened) {
                    (OPEN, None) => {
                        opened = Some(snippet.len());
                        snippet.push_str("||");
                    }
                    (CLOSE, Some(at)) if at + 2 == snippet.trim_end().len() => {
                        snippet.truncate(at);
                        opened = None;
                    }
                    (CLOSE, Some(_)) => {
                        let kept = snippet.trim_end().len();
                        snippet.truncate(kept);
                        snippet.push_str("||");
                        opened = None;
                    }
                    _ => {}
                }
                continue;
            }
            _ if shown == SNIPPET_MAX => break,
            '\\' => {
                snippet.push(c);
                snippet.extend(rest.next());
            }
            c => snippet.push(c),
        }
        shown += 1;
    }
    let kept = snippet.trim_end().len();
    snippet.truncate(kept);
    match opened {
        Some(at) if at + 2 == snippet.len() => snippet.truncate(at),
        Some(_) => snippet.push_str("||"),
        None => {}
    }
    snippet.trim_end().to_string()
}

/// Appends `chars` as plain text: markdown marks dropped, spoiler marks (`OPEN`, `CLOSE`) kept,
/// also those inside a link target that is dropped, literal pipes and backslashes escaped.
fn push_plain(chars: &[char], out: &mut String) {
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        match c {
            '\\' if next.is_some_and(|n| n.is_ascii_punctuation()) => {
                if let Some(n @ ('|' | '\\')) = next {
                    out.push('\\');
                    out.push(n);
                } else {
                    out.push(next.unwrap_or(c));
                }
                i += 2;
                continue;
            }
            '|' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            '*' | '`' => {}
            '~' if next == Some('~') => i += 1,
            '_' => {
                let prev = i.checked_sub(1).map(|p| chars[p]);
                let inner = prev.is_some_and(char::is_alphanumeric)
                    && next.is_some_and(char::is_alphanumeric);
                if inner {
                    out.push(c);
                }
            }
            '[' => {
                let close = chars[i + 1..]
                    .iter()
                    .position(|&x| x == ']')
                    .map(|p| p + i + 1);
                let target = close.filter(|&e| chars.get(e + 1) == Some(&'('));
                let end = target.and_then(|e| {
                    chars[e + 2..]
                        .iter()
                        .position(|&x| x == ')')
                        .map(|p| (e, p + e + 2))
                });
                match end {
                    Some((label_end, link_end)) => {
                        use crate::spoilers::{CLOSE, OPEN};
                        push_plain(&chars[i + 1..label_end], out);
                        let target = &chars[label_end + 2..link_end];
                        out.extend(target.iter().filter(|c| matches!(**c, OPEN | CLOSE)));
                        i = link_end + 1;
                        continue;
                    }
                    None => out.push(c),
                }
            }
            '<' => {
                let close = chars[i + 1..]
                    .iter()
                    .position(|&x| x == '>')
                    .map(|p| p + i + 1);
                let inner: Option<String> = close.map(|e| chars[i + 1..e].iter().collect());
                match (close, inner) {
                    (Some(e), Some(url))
                        if url.starts_with("http://") || url.starts_with("https://") =>
                    {
                        for u in url.chars() {
                            if matches!(u, '|' | '\\') {
                                out.push('\\');
                            }
                            out.push(u);
                        }
                        i = e + 1;
                        continue;
                    }
                    _ => out.push(c),
                }
            }
            c if c.is_whitespace() => {
                if !out.ends_with(' ') {
                    out.push(' ');
                }
            }
            c if hidden_char(c) => {}
            c => out.push(c),
        }
        i += 1;
    }
}

/// Control characters and bidirectional formatting marks, which a one-line preview drops.
fn hidden_char(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

struct Original {
    channel_id: Option<i64>,
    dm_id: Option<i64>,
    author: String,
    hook: Option<UserRef>,
    content: String,
    has_media: bool,
    created_at: i64,
    forward: Option<ForwardRef>,
}

/// Fills in `reply_to` of `msgs` from the quoted messages in one query. A quoted message that
/// is gone, by an account being deleted, outside the reply's channel or DM, or sent before
/// `floor` stays `deleted`.
async fn attach_quotes(
    db: &Db,
    msgs: &mut [Message],
    floor: &HistoryFloor,
) -> Result<(), ApiError> {
    let mut ids: Vec<i64> = msgs
        .iter()
        .filter_map(|m| m.reply_to.as_ref().map(|q| q.id))
        .collect();
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return Ok(());
    }
    let visible_media = crate::db::room_file_field!("media_id");
    let sql = format!(
        "SELECT m.id, m.channel_id, m.dm_id, m.author, m.content, {visible_media} AS media_id, m.created_at, m.fwd_source_id, m.webhook_id, m.webhook_name, m.webhook_avatar, m.fwd_created_at, CASE WHEN EXISTS(SELECT 1 FROM users fu WHERE fu.username = m.fwd_author AND fu.password_hash = '!purging') THEN NULL ELSE m.fwd_author END, m.fwd_origin, m.fwd_dropped, m.body, m.expires_at, m.fwd_post_title FROM messages m WHERE m.id IN ({}) AND {LIVE_MESSAGE}",
        placeholders(1, ids.len())
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
    for id in &ids {
        query = query.bind(*id);
    }
    let rows = query.fetch_all(db).await?;
    let opener = Opener::of_rows(db, &rows, 15).await?;
    let mut names = Vec::with_capacity(rows.len() * 2);
    for r in &rows {
        names.push(r.try_get::<String, _>(3)?);
        names.extend(r.try_get::<Option<String>, _>(12)?);
    }
    let refs = user_refs(db, &names).await;
    let mut found: HashMap<i64, Original> = HashMap::with_capacity(rows.len());
    for r in &rows {
        let (id, channel_id, dm_id): (i64, Option<i64>, Option<i64>) =
            (r.try_get(0)?, r.try_get(1)?, r.try_get(2)?);
        let author: String = r.try_get(3)?;
        let temporary = r.try_get::<Option<i64>, _>(16)?.is_some();
        let Parts {
            content, dropped, ..
        } = if temporary {
            Parts::text(disappearing::PLACEHOLDER.to_owned())
        } else {
            opener
                .message(
                    id,
                    SealScope::of(channel_id, dm_id),
                    &author,
                    r.try_get::<Option<Vec<u8>>, _>(15)?.as_deref(),
                    Parts {
                        dropped: r.try_get(14)?,
                        ..Parts::text(r.try_get::<String, _>(4)?)
                    },
                )
                .parts
        };
        found.insert(
            id,
            Original {
                channel_id,
                dm_id,
                author,
                hook: match r.try_get::<Option<i64>, _>(8)? {
                    Some(id) => Some(crate::api::webhooks::author_ref(
                        id,
                        r.try_get::<Option<String>, _>(9)?.as_deref(),
                        r.try_get::<Option<String>, _>(10)?.as_deref(),
                    )),
                    None => None,
                },
                content,
                has_media: !temporary && r.try_get::<Option<String>, _>(5)?.is_some(),
                created_at: r.try_get(6)?,
                forward: match (
                    r.try_get::<Option<i64>, _>(11)?.filter(|_| !temporary),
                    r.try_get::<Option<i64>, _>(7)?,
                ) {
                    (Some(at), Some(source)) => Some(ForwardRef {
                        post_title: r.try_get(17)?,
                        ..crate::api::forward_ref(
                            r.try_get::<Option<String>, _>(12)?
                                .map(|a| user_from(&refs, &a)),
                            at,
                            source,
                            r.try_get::<Option<String>, _>(13)?.as_deref(),
                            dropped,
                        )
                    }),
                    _ => None,
                },
            },
        );
    }
    label_origins(db, found.values_mut().filter_map(|f| f.forward.as_mut())).await?;
    for m in msgs.iter_mut() {
        let (channel_id, dm_id) = (m.channel_id, m.dm_id);
        let Some(quote) = m.reply_to.as_mut() else {
            continue;
        };
        let Some(Original {
            channel_id: qc,
            dm_id: qd,
            author,
            hook,
            content,
            has_media,
            created_at,
            forward,
        }) = found.get(&quote.id)
        else {
            continue;
        };
        let same = *qc == channel_id && *qd == dm_id;
        if !same || !floor.admits(*created_at, author) {
            continue;
        }
        quote.author = Some(match hook {
            Some(hook) => hook.clone(),
            None => user_from(&refs, author),
        });
        quote.content = reply_snippet(content);
        quote.has_media = *has_media;
        quote.forwarded = forward.is_some();
        quote.forward = forward.clone();
        quote.deleted = false;
    }
    Ok(())
}

/// One message, with no access check. `quotes` decides how much of a quoted message is
/// included: `Partial` for anything broadcast, `Since` only with the viewer's floor.
pub(crate) async fn load_message(
    db: &Db,
    id: i64,
    quotes: Quotes<'_>,
) -> Result<Option<Message>, ApiError> {
    let rows = crate::db::messages::one(db, id).await?;
    Ok(
        rows_messages(crate::e2ee::content::Reader::Internal, db, &rows, quotes)
            .await?
            .pop(),
    )
}

/// A message for a WebSocket event: link previews attached, quote reduced to its reference.
pub(crate) async fn load_broadcast(db: &Db, id: i64) -> Result<Option<Message>, ApiError> {
    let Some(message) = load_message(db, id, Quotes::Partial).await? else {
        return Ok(None);
    };
    let mut msgs = [message];
    attach_embeds(db, &mut msgs).await?;
    let [message] = msgs;
    Ok(Some(message))
}

/// Attaches stored link previews. A preview of a link the text now hides in a spoiler (stored by
/// an older build) is left out.
/// Fills the placeholders of the server files `msgs` carry: from the file's row, or its sealed
/// facts when the file is stored encrypted. A file with none, or whose facts do not open, keeps
/// none.
pub(crate) async fn attach_placeholders(db: &Db, msgs: &mut [Message]) -> Result<(), ApiError> {
    let ids: Vec<String> = msgs
        .iter()
        .filter_map(|m| m.media.as_ref())
        .filter(|m| m.kind == MediaKind::Server && !m.removed)
        .map(|m| m.id.clone())
        .collect();
    if ids.is_empty() {
        return Ok(());
    }
    let ph: Vec<String> = (1..=ids.len()).map(|n| format!("${n}")).collect();
    let sql = format!(
        "SELECT id, thumbhash, width, height, seal_key, name_sealed FROM media WHERE id IN ({}) AND (thumbhash IS NOT NULL OR seal_key IS NOT NULL)",
        ph.join(", ")
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
    for id in &ids {
        query = query.bind(id);
    }
    let mut found: HashMap<String, crate::api::FilePlaceholder> = HashMap::new();
    for r in query.fetch_all(db).await? {
        let id: String = r.try_get(0)?;
        let plain = match (
            r.try_get::<Option<String>, _>(1)?,
            r.try_get::<Option<i64>, _>(2)?,
            r.try_get::<Option<i64>, _>(3)?,
        ) {
            (Some(thumbhash), Some(w), Some(h)) => Some((thumbhash, w, h)),
            (_, _, _) => None,
        };
        let shown = match (plain, r.try_get::<Option<i64>, _>(4)?) {
            (Some(plain), _) => Some(plain),
            (None, Some(key)) => {
                let record: Option<Vec<u8>> = r.try_get(5)?;
                let key = crate::crypt::media::MediaKey::named(db, key as u32)
                    .await
                    .map_err(ApiError::internal)?;
                key.zip(record)
                    .and_then(|(key, record)| key.open_facts(&id, &record))
                    .and_then(|facts| facts.placeholder())
            }
            (None, None) => None,
        };
        if let Some((thumbhash, w, h)) = shown
            && rchat_avatar::placeholder_ok(&thumbhash)
        {
            found.insert(
                id,
                crate::api::FilePlaceholder {
                    width: u32::try_from(w).unwrap_or(0),
                    height: u32::try_from(h).unwrap_or(0),
                    thumbhash,
                },
            );
        }
    }
    for m in msgs.iter_mut() {
        if let Some(media) = m.media.as_mut() {
            media.placeholder = found.get(&media.id).cloned();
        }
    }
    Ok(())
}

pub(crate) async fn attach_embeds(db: &Db, msgs: &mut [Message]) -> Result<(), ApiError> {
    attach_placeholders(db, msgs).await?;
    if msgs.is_empty() {
        return Ok(());
    }
    // A page mixes authors. Resolve their current overrides in the same
    // query as the stored cards, including when previews default to off.
    let default = Settings::cached(db).await.asset_previews;
    let ph: Vec<String> = (1..=msgs.len()).map(|n| format!("${n}")).collect();
    let sql = format!(
        "SELECT me.message_id, me.ord, me.url, me.banner_removed, e.site_name, e.title, e.description, e.image_url, e.color, e.media_kind,
         CASE WHEN u.profile_id IS NOT NULL AND p.id IS NULL THEN 'false' ELSE COALESCE(a.value,v.value) END
         FROM message_embeds me JOIN embeds e ON e.url = me.url JOIN messages m ON m.id = me.message_id
         LEFT JOIN users u ON u.username=m.author LEFT JOIN profiles p ON p.id=u.profile_id
         LEFT JOIN user_policy a ON a.uid=u.uid AND a.key='asset_previews'
         LEFT JOIN profile_values v ON v.profile_id=p.id AND v.key='asset_previews'
         WHERE me.removed=0 AND m.embeds_hidden=0 AND me.message_id IN ({}) ORDER BY me.message_id, me.ord",
        ph.join(", ")
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
    for m in msgs.iter() {
        query = query.bind(m.id);
    }
    let rows = query.fetch_all(db).await?;
    let mut map: HashMap<i64, Vec<Embed>> = HashMap::new();
    for r in &rows {
        let setting: Option<String> = r.try_get(10)?;
        if !setting.map_or(default, |raw| serde_json::from_str(&raw).unwrap_or(false)) {
            continue;
        }
        let message_id: i64 = r.try_get(0)?;
        let ord: i64 = r.try_get(1)?;
        let banner_removed = r.try_get::<i64, _>(3)? != 0;
        let mut source: Option<String> = r.try_get(7)?;
        let stored: Option<String> = r.try_get(9)?;
        map.entry(message_id).or_default().push(Embed {
            ord,
            url: r.try_get(2)?,
            site_name: r.try_get(4)?,
            title: r.try_get(5)?,
            description: r.try_get(6)?,
            video: super::PreviewVideo::take(stored.as_deref(), &mut source),
            image_url: source,
            placeholder: None,
            banner_removed,
            color: r.try_get(8)?,
            media_kind: crate::api::PreviewKind::parse(stored.as_deref()),
        });
    }
    super::preview_images::show_images(
        db,
        map.iter_mut()
            .flat_map(|(message, embeds)| embeds.iter_mut().map(move |embed| (*message, embed)))
            .collect(),
    )
    .await?;
    for m in msgs.iter_mut() {
        if let Some(mut embeds) = map.remove(&m.id) {
            if m.content.contains("||") {
                let hidden = crate::api::embeds::spoilered_urls(&m.content);
                embeds.retain(|e| !hidden.contains(&e.url));
            }
            m.embeds = embeds;
        }
    }
    Ok(())
}

async fn page(
    viewer: Option<&User>,
    db: &Db,
    current: &Db,
    stream: Run<'_>,
    q: &PageQuery,
    min_ts: &HistoryFloor,
) -> Result<Vec<Message>, ApiError> {
    let PageQuery {
        before,
        after,
        around,
        limit,
    } = *q;
    let limit = limit.unwrap_or(LIST_PAGE).clamp(1, LIST_MAX);
    let rows = match (around, after) {
        (Some(id), _) => {
            let older = limit / 2;
            let mut out = match older {
                0 => Vec::new(),
                n => slice(db, stream, Span::Before, id, min_ts, n).await?,
            };
            out.extend(slice(db, stream, Span::From, id, min_ts, limit - older).await?);
            out
        }
        (None, Some(id)) => slice(db, stream, Span::After, id, min_ts, limit).await?,
        (None, None) => {
            let edge = before.unwrap_or(i64::MAX);
            slice(db, stream, Span::Before, edge, min_ts, limit).await?
        }
    };
    let mut msgs = rows_messages(
        crate::e2ee::content::Reader::Viewer(viewer),
        current,
        &rows,
        Quotes::Since(min_ts),
    )
    .await?;
    attach_embeds(current, &mut msgs).await?;
    Ok(msgs)
}

/// Pinned top-level messages of a channel or DM that `floor` admits, newest pin first, with
/// link previews and quotes the viewer may read.
pub(crate) async fn pinned_messages(
    viewer: Option<&User>,
    db: &Db,
    place: Pinned<'_>,
    floor: &HistoryFloor,
    limit: i64,
) -> Result<Vec<Message>, ApiError> {
    let rows = crate::db::messages::pinned(db, place, floor, limit).await?;
    let mut msgs = rows_messages(
        crate::e2ee::content::Reader::Viewer(viewer),
        db,
        &rows,
        Quotes::Since(floor),
    )
    .await?;
    attach_embeds(db, &mut msgs).await?;
    Ok(msgs)
}

/// Invite previews can be held outside the conversation. Only untimed top-level
/// messages are included, without quotes.
pub(crate) async fn recent_channel_messages(
    db: &Db,
    channel: ChannelKey<'_>,
    limit: i64,
) -> Result<Vec<Message>, ApiError> {
    page(
        None,
        db,
        db,
        Run::Said(channel),
        &PageQuery {
            before: None,
            after: None,
            around: None,
            limit: Some(limit),
        },
        &HistoryFloor::NONE,
    )
    .await
    .map(|msgs| {
        msgs.into_iter()
            .map(|m| Message {
                reply_to: None,
                ..m
            })
            .collect()
    })
}

/// Attaches upload `id` of `username` to the new message, kept per `keep`: its `media.ttl`
/// (`None` the instance default, `Some(0)` until removed, else seconds after upload) and the
/// server charged for a time longer than the default. An end-to-end encrypted upload attaches
/// only to an encrypted message (`sealed`), and a plain one only to a plain message.
#[allow(clippy::too_many_arguments)]
async fn claim_media(
    db: &Db,
    _on: (&On<'_, fs::Attachments>, &On<'_, AssetUploads>),
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    id: &str,
    username: &str,
    spoiler: bool,
    keep: &crate::api::upload_expiry::Keep,
    sealed: bool,
) -> Result<MediaRef, ApiError> {
    let crate::api::upload_expiry::Keep { ttl, server } = keep;
    let ttl = *ttl;
    let claimed = sqlx::query(
        "UPDATE media SET uploader = $1, ttl = $3, kept_by = $4 WHERE id = $2 AND uploader = $1 AND disappear_at IS NULL",
    )
    .bind(username)
    .bind(id)
    .bind(ttl)
    .bind(server.clone())
    .execute(&mut **tx)
    .await?
    .rows_affected();
    let row = sqlx::query(
        "SELECT filename, uploaded_at, size, seal_key, name_sealed FROM media WHERE id = $1 AND e2ee = $2 AND disappear_at IS NULL",
    )
    .bind(id)
    .bind(i64::from(sealed))
    .fetch_optional(&mut **tx)
    .await?;
    type Claimed = (String, i64, i64, Option<i64>, Option<Vec<u8>>);
    let (filename, uploaded_at, size, seal_key, record): Claimed = match &row {
        Some(r) => (
            r.try_get(0)?,
            r.try_get(1)?,
            r.try_get(2)?,
            r.try_get(3)?,
            r.try_get(4)?,
        ),
        None => {
            return Err(ApiError::invalid("Unknown media", "media_id"));
        }
    };
    let filename = crate::api::media::sealed::facts_on(
        db,
        &mut *tx,
        id,
        filename,
        seal_key,
        record.as_deref(),
    )
    .await?
    .name;
    if claimed == 0 {
        return Err(ApiError::perm(
            "You can only attach files you uploaded",
            "author",
        ));
    }
    let attached =
        sqlx::query("SELECT 1 FROM messages WHERE media_id = $1 AND media_kind = 'server'")
            .bind(id)
            .fetch_optional(&mut **tx)
            .await?
            .is_some();
    if attached {
        return Err(ApiError::conflict(
            StatusCode::BAD_REQUEST,
            "This file is already attached to a message",
        ));
    }
    Ok(MediaRef::server(
        id.to_string(),
        filename,
        size,
        spoiler,
        crate::api::upload_expiry::deadline(uploaded_at, ttl),
    ))
}

/// The plain upload `id` of `user` that a verified plain copy of an encrypted message carries:
/// their own, not end-to-end encrypted, and on no message yet.
async fn plain_copy_file(db: &Db, id: &str, user: &User) -> Result<MediaRef, ApiError> {
    let row = sqlx::query("SELECT filename, uploaded_at, size, seal_key, name_sealed, ttl FROM media WHERE id = $1 AND uploader = $2 AND e2ee = 0 AND disappear_at IS NULL AND NOT EXISTS(SELECT 1 FROM messages WHERE media_id = $1 AND media_kind = 'server')")
        .bind(id)
        .bind(&user.username)
        .fetch_optional(db)
        .await?
        .ok_or_else(|| ApiError::invalid("Unknown media", "media_id"))?;
    type Upload = (String, i64, i64, Option<i64>, Option<Vec<u8>>, Option<i64>);
    let (filename, uploaded_at, size, seal_key, record, ttl): Upload = (
        row.try_get(0)?,
        row.try_get(1)?,
        row.try_get(2)?,
        row.try_get(3)?,
        row.try_get(4)?,
        row.try_get(5)?,
    );
    let mut conn = db.acquire().await?;
    let filename = crate::api::media::sealed::facts_on(
        db,
        &mut conn,
        id,
        filename,
        seal_key,
        record.as_deref(),
    )
    .await?
    .name;
    Ok(MediaRef::server(
        id.to_string(),
        filename,
        size,
        false,
        crate::api::upload_expiry::deadline(uploaded_at, ttl),
    ))
}

/// Largest P2P file size a client can describe exactly (2^53 - 1, JavaScript's safe integers).
const P2P_SIZE_MAX: i64 = (1 << 53) - 1;
const P2P_MIME_MAX: usize = 255;

/// The switches a server file needs in the place it is posted in.
pub(in crate::api) fn server_files(
    switches: &Switches,
) -> Result<(On<'_, fs::Attachments>, On<'_, AssetUploads>), ApiError> {
    match attachments_allowed(switches, Some(String::new()), None)? {
        Attachment::Server(_, files, uploads) => Ok((files, uploads)),
        Attachment::None | Attachment::Peer(..) => Err(attachments_off("File uploads")),
    }
}

fn attachments_off(what: &str) -> ApiError {
    ApiError::off_server(
        StatusCode::FORBIDDEN,
        format!("{what} are turned off on this server"),
        "uploads",
    )
}

/// The attachments the instance takes: server files need uploads on, P2P files need P2P
/// attachments on; with both off nothing but text is accepted.
enum Attachment<'a> {
    None,
    Server(String, On<'a, fs::Attachments>, On<'a, AssetUploads>),
    Peer(
        P2pAttachment,
        On<'a, fs::Attachments>,
        On<'a, P2pAttachments>,
    ),
}

fn attachments_allowed(
    switches: &Switches,
    server: Option<String>,
    peer: Option<P2pAttachment>,
) -> Result<Attachment<'_>, ApiError> {
    let uploads = switches.part::<AssetUploads>();
    let files = switches.part::<P2pAttachments>();
    match (server, peer) {
        (None, None) => Ok(Attachment::None),
        _ if uploads.is_none() && files.is_none() => Err(attachments_off("Attachments")),
        (Some(_), _) if uploads.is_none() => Err(attachments_off("File uploads")),
        (_, Some(_)) if files.is_none() => Err(attachments_off("P2P attachments")),
        (Some(_), Some(_)) => Err(ApiError::invalid(
            "Choose server or P2P attachment, not both",
            "media_id",
        )),
        (Some(id), None) => Ok(Attachment::Server(
            id,
            switches.on::<fs::Attachments>()?,
            uploads.ok_or_else(|| attachments_off("File uploads"))?,
        )),
        (None, Some(file)) => Ok(Attachment::Peer(
            file,
            switches.on::<fs::Attachments>()?,
            files.ok_or_else(|| attachments_off("P2P attachments"))?,
        )),
    }
}

fn valid_sha256(hash: &str) -> bool {
    hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Checks a P2P attachment. Its id must not name a stored server file, so a P2P message can
/// never stand in as a reference to someone else's upload, nor a P2P file another user hosts,
/// so nobody can post their own bytes under someone else's attachment id.
async fn p2p_media(
    _on: (&On<'_, fs::Attachments>, &On<'_, P2pAttachments>),
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    p2p: P2pAttachment,
    user: &User,
    spoiler: bool,
) -> Result<MediaRef, ApiError> {
    super::access_profiles::p2p::attachments(tx, &user.username).await?;
    let P2pAttachment {
        filename,
        size,
        mime,
        sha256,
        p2p_id,
        expires_in_seconds,
    } = p2p;
    let valid_id = p2p_id.len() == 32 && p2p_id.chars().all(|c| c.is_ascii_hexdigit());
    let p2p_id = p2p_id.to_ascii_lowercase();
    if !valid_id {
        return Err(ApiError::invalid("Invalid p2p_id", "p2p_id"));
    }
    let valid = (0..=P2P_SIZE_MAX).contains(&size)
        && mime.chars().count() <= P2P_MIME_MAX
        && !mime.chars().any(char::is_control)
        && sha256.as_deref().is_none_or(valid_sha256)
        && expires_in_seconds.is_none_or(|s| s > 0);
    if !valid {
        return Err(ApiError::invalid("Invalid P2P attachment", "p2p"));
    }
    let taken = sqlx::query("SELECT 1 FROM media WHERE id = $1")
        .bind(&p2p_id)
        .fetch_optional(&mut **tx)
        .await?
        .is_some();
    let foreign = sqlx::query("SELECT 1 FROM messages WHERE media_kind = 'p2p' AND (media_id = $1 OR media_id = $2) AND media_hoster <> $3 LIMIT 1")
        .bind(&p2p_id)
        .bind(p2p_id.to_ascii_uppercase())
        .bind(&user.username)
        .fetch_optional(&mut **tx)
        .await?
        .is_some();
    if taken || foreign {
        return Err(ApiError::invalid("Invalid p2p_id", "p2p_id"));
    }
    Ok(MediaRef {
        id: p2p_id,
        filename: crate::api::media::clean_filename(&filename),
        kind: MediaKind::P2p,
        hoster: Some(user.username.clone()),
        expires_at: expires_in_seconds.map(|s| now().saturating_add(s)),
        size: Some(size),
        mime: Some(mime),
        sha256: sha256.map(|h| h.to_ascii_lowercase()),
        removed: false,
        removed_by_author: false,
        spoiler,
        alt: None,
        placeholder: None,
        placement: None,
    })
}

/// Where a new message goes, for checking what it may reply to.
#[derive(Clone, Copy)]
pub(crate) enum Place {
    Channel(i64),
    Thread(i64),
    Dm(i64),
}

/// The message a reply quotes, checked.
pub(crate) struct Quoted {
    pub(crate) id: i64,
    pub(crate) author: String,
    pub(crate) mention: bool,
}

pub(crate) fn cannot_reply() -> ApiError {
    ApiError::invalid("Cannot reply to that message", "reply_to")
}

/// Checks `reply_to` of a new message going to `place`: the sender must be able to read it
/// (through the access gate) and it must be a `user` message in the same channel or DM (outside
/// threads), or the same thread or its root. Every refusal is the same 400, so it
/// tells nothing about messages the sender cannot read.
async fn quoted(
    db: &Db,
    user: &User,
    place: Place,
    reply_to: Option<(On<'_, fs::Replies>, i64)>,
    mention: bool,
) -> Result<Option<Quoted>, ApiError> {
    let Some((_on, id)) = reply_to else {
        return Ok(None);
    };
    let target = allowed(resolve_message(db, id, Some(user), &Proof::none()).await)?
        .ok_or_else(cannot_reply)?;
    let scope = target.scope();
    let here = match place {
        Place::Channel(cid) => scope.channel_id() == Some(cid) && scope.thread_root_id().is_none(),
        Place::Thread(root) => id == root || scope.thread_root_id() == Some(root),
        Place::Dm(did) => scope.dm_id() == Some(did) && scope.thread_root_id().is_none(),
    };
    if !here {
        return Err(cannot_reply());
    }
    let kind: Option<String> = sqlx::query("SELECT kind FROM messages WHERE id = $1")
        .bind(id)
        .fetch_optional(db)
        .await?
        .map(|r| r.try_get(0))
        .transpose()?;
    if !matches!(kind.as_deref(), Some("user" | "poll")) {
        return Err(cannot_reply());
    }
    Ok(Some(Quoted {
        id,
        mention: mention && scope.author() != user.username,
        author: scope.author().to_string(),
    }))
}

pub(crate) fn replied(quote: &Option<Quoted>) -> Option<&str> {
    quote
        .as_ref()
        .filter(|q| q.mention)
        .map(|q| q.author.as_str())
}

/// Begins the transaction that writes a message of a channel or DM and reads, held until it
/// ends, what the write follows: whether the channel is text only, and the writer of a place
/// that stores its messages sealed.
pub(crate) async fn begin_message_write(
    db: &Db,
    channel_id: Option<i64>,
    dm_id: Option<i64>,
    source: rchat_content::follows::Writer,
    rich: bool,
) -> Result<(sqlx::Transaction<'static, sqlx::Any>, bool, Option<Writer>), ApiError> {
    let mut tx = crate::db::begin_write(db).await?;
    let Some(scope) = SealScope::of(channel_id, dm_id) else {
        return Ok((tx, false, None));
    };
    let (text_only, writer) = place_writer(db, &mut tx, scope, source, rich).await?;
    Ok((tx, text_only, writer))
}

pub(super) fn check_member_posts(
    members: bool,
    source: rchat_content::follows::Writer,
) -> Result<(), ApiError> {
    let intake = rchat_content::follows::Intake {
        members,
        webhooks: true,
        followed: true,
    };
    if intake.takes(source) {
        Ok(())
    } else {
        Err(ApiError::off_channel(
            StatusCode::FORBIDDEN,
            "Only followed channels and webhooks post here",
            "member_posts",
        ))
    }
}

/// The channel's current posting policy and sealer, held through the content write.
pub(super) async fn place_writer(
    db: &Db,
    tx: &mut sqlx::AnyConnection,
    scope: SealScope,
    source: rchat_content::follows::Writer,
    rich: bool,
) -> Result<(bool, Option<Writer>), ApiError> {
    let sqlite = is_sqlite(db);
    let (text_only, floors) = match scope {
        SealScope::Channel(id) => {
            let (text_only, members, floors) =
                crate::api::seal::channel_place(tx, sqlite, id).await?;
            check_member_posts(members, source)?;
            if matches!(source, rchat_content::follows::Writer::Webhook) {
                crate::api::webhooks::takes_hook(tx, id).await?;
            }
            if matches!(source, rchat_content::follows::Writer::Follow) {
                super::follows::takes_follows(tx, id).await?;
            }
            (text_only, floors)
        }
        SealScope::Dm(id) => (false, crate::api::seal::dm_place(tx, sqlite, id).await?),
    };
    if text_only && rich {
        return Err(crate::api::access::switches::text_only());
    }
    let writer = crate::api::seal::writer(&crate::db::ring(db), tx, scope, floors).await?;
    Ok((text_only, writer))
}

/// The posting entry point determines which channel rule admits a new message.
pub(in crate::api) enum PostSource<'a> {
    Member(Option<&'a super::forum::delivery::Write>),
    /// A member's end-to-end encrypted message.
    Sealed(&'a crate::api::e2ee::send::Sealed),
    Frame,
    Webhook(&'a crate::api::webhooks::HookPost),
    Follow(&'a super::follows::FollowSend<'a>),
    /// An automation's post for its owner (`auto_posts`).
    Automation(&'a crate::automations::exec::AutoPost),
}

impl PostSource<'_> {
    fn writer(&self) -> rchat_content::follows::Writer {
        match self {
            Self::Member(_) | Self::Sealed(_) | Self::Automation(_) => {
                rchat_content::follows::Writer::Member
            }
            Self::Frame => rchat_content::follows::Writer::Frame,
            Self::Webhook(_) => rchat_content::follows::Writer::Webhook,
            Self::Follow(_) => rchat_content::follows::Writer::Follow,
        }
    }
}

/// Delivery receipts and their message must commit together.
#[derive(Clone, Copy)]
pub(in crate::api) enum Claim<'a> {
    Scheduled(&'a crate::api::scheduled::Claim),
    Mesh(&'a crate::infrastructure::mesh::MeshSend),
}

fn message_length(text: &str, max: i64) -> Result<(), ApiError> {
    let max = u32::try_from(max).unwrap_or(0);
    check_len(text, max as usize, "Message")
        .map_err(|e| ApiError::account_limit(e.status(), e.error(), "message_chars", max))
}

#[allow(clippy::too_many_arguments)]
pub(in crate::api) async fn insert_message(
    state: &AppState,
    channel_id: Option<i64>,
    dm_id: Option<i64>,
    thread_root_id: Option<i64>,
    user: &User,
    text: crate::api::text::Text,
    req: SendReq,
    quote: Option<&Quoted>,
    groups: Vec<GroupMention>,
    source: PostSource<'_>,
    cards: Cards,
    plain: bool,
    claim: Option<Claim<'_>>,
    switches: &Switches,
) -> Result<Message, ApiError> {
    let SendReq {
        content: _,
        media_id,
        media_spoiler,
        media_alt,
        p2p,
        reply_to: _,
        mention_reply: _,
        forward_of: _,
        show_source: _,
        include_attachments: _,
        poll: _,
        embeds: _,
        no_previews: _,
        e2ee: _,
        expires_in,
    } = req;
    let crate::api::text::TextParts {
        content: text,
        poll,
        after,
        observed,
    } = text.into_parts();
    let db = &state.db;
    let hook = match &source {
        PostSource::Webhook(hook) => Some(*hook),
        PostSource::Follow(send) => Some(&send.persona),
        PostSource::Member(_)
        | PostSource::Sealed(_)
        | PostSource::Frame
        | PostSource::Automation(_) => None,
    };
    let persona = match (&source, hook) {
        (_, Some(h)) => Some((h.name.clone(), h.avatar.clone())),
        (PostSource::Automation(post), None) => {
            Some((post.name().to_string(), post.avatar().to_string()))
        }
        (_, None) => None,
    };
    let settings = switches.settings();
    let poll = match poll {
        Some(_) if media_id.is_some() || p2p.is_some() => {
            return Err(ApiError::invalid("Polls cannot have attachments", "poll"));
        }
        Some(_) if !cards.is_empty() => {
            return Err(ApiError::invalid("Polls cannot have embeds", "poll"));
        }
        Some(req) => Some(crate::api::polls::validate(
            req,
            channel_id.map(|_| &settings),
            switches.on::<fs::Polls>()?,
        )?),
        None => None,
    };
    let content = match &poll {
        Some(spec) => spec.question().to_string(),
        None => text,
    };
    let max = super::access_profiles::account_limit(
        &mut *db.acquire().await?,
        &user.username,
        rchat_access_policy::Limit::Message,
        state.limits.message_max_chars as i64,
    )
    .await?;
    message_length(&content, max)?;
    let spoiler = media_spoiler.unwrap_or(false);
    let attachment = attachments_allowed(switches, media_id, p2p)?;
    let budget = super::follows::AutoBudget::prepare(
        state,
        &settings,
        channel_id,
        thread_root_id,
        source.writer(),
        switches,
    )
    .await?;
    let rich_copy = matches!(&source, PostSource::Follow(send) if send.has_rich_copy());
    #[cfg(feature = "server-plugins")]
    let (content, groups, after, observed, plugin) =
        if matches!(source, PostSource::Member(_) | PostSource::Frame)
            && let Some(channel) =
                crate::server_plugins::messages::target(state, user, channel_id).await?
        {
            let attached = !matches!(attachment, Attachment::None);
            if content.trim().is_empty() && !attached && cards.is_empty() && poll.is_none() {
                return Err(ApiError::invalid("Message is empty", "content"));
            }
            let write =
                crate::server_plugins::messages::begin(state, user, &channel, &content, None)
                    .await?;
            let proposed = write.text()?;
            if proposed == content {
                (content, groups, after, observed, Some(write))
            } else {
                if poll.is_some() {
                    return Err(ApiError::invalid(
                        "A plugin cannot rewrite a poll question",
                        "poll",
                    ));
                }
                message_length(proposed, max)?;
                let (text, groups) = crate::server_plugins::messages::screen_rewrite(
                    state,
                    &channel,
                    &settings,
                    switches,
                    proposed,
                    guard::Shape {
                        thread: thread_root_id.is_some(),
                        reply: quote.is_some(),
                        attachments: u32::from(attached),
                        ..Default::default()
                    },
                )
                .await?;
                (text.content, groups, text.after, text.observed, Some(write))
            }
        } else {
            (content, groups, after, observed, None)
        };
    let (mut tx, text_only, writer) = begin_message_write(
        db,
        channel_id,
        dm_id,
        source.writer(),
        !matches!(attachment, Attachment::None) || poll.is_some() || !cards.is_empty() || rich_copy,
    )
    .await?;
    let auto = super::follows::AutoPublish::for_write(
        &mut tx,
        channel_id,
        thread_root_id,
        source.writer(),
        switches,
    )
    .await?;
    let sealed = match &source {
        PostSource::Sealed(sealed) => Some(*sealed),
        PostSource::Member(_)
        | PostSource::Frame
        | PostSource::Webhook(_)
        | PostSource::Follow(_)
        | PostSource::Automation(_) => None,
    };
    let mut media = match attachment {
        Attachment::Server(id, on, uploads) => {
            let keep = match channel_id {
                Some(channel) => {
                    crate::api::upload_expiry::keep_in(
                        &mut tx,
                        channel,
                        &id,
                        settings.upload_expiry_max_days,
                        crate::api::upload_expiry::KeptLimits::of(&state.limits),
                    )
                    .await?
                }
                None => crate::api::upload_expiry::Keep::default(),
            };
            Some(
                claim_media(
                    db,
                    (&on, &uploads),
                    &mut tx,
                    &id,
                    &user.username,
                    spoiler,
                    &keep,
                    sealed.is_some(),
                )
                .await?,
            )
        }
        Attachment::Peer(file, on, files) => {
            let file = match sealed {
                Some(_) => file.neutral(),
                None => file,
            };
            Some(p2p_media((&on, &files), &mut tx, file, user, spoiler).await?)
        }
        Attachment::None => None,
    };
    if let Some(file) = media.as_ref().filter(|file| file.kind == MediaKind::Server) {
        crate::infrastructure::stores::at_send(&mut tx, channel_id, &file.id).await?;
    }
    // P2P files are never checked by the instance filter, even when offered in a channel.
    if let (Some(_), Some(media)) = (channel_id, &media)
        && media.kind == MediaKind::Server
    {
        settings.check_profanity(ProfanityTarget::FileNames, &media.filename)?;
    }
    let alt = crate::api::alt_text::alt_to_store(
        &settings,
        media_alt.as_deref(),
        media.is_some(),
        channel_id.is_some(),
    )?;
    if content.trim().is_empty()
        && media.is_none()
        && cards.is_empty()
        && poll.is_none()
        && !rich_copy
    {
        return Err(ApiError::invalid("Message is empty", "content"));
    }
    let t = state.clock.unix();
    let expires_at = disappearing::accepted(
        &mut tx,
        SealScope::of(channel_id, dm_id).ok_or_else(crate::api::access::not_found)?,
        thread_root_id,
        &user.username,
        expires_in,
        t,
        media.as_mut().map(disappearing::Attachment::Original),
    )
    .await?;
    let no_previews = text_only
        || plain
        || sealed.is_some()
        || expires_at.is_some()
        || switches.part::<fs::AssetPreviews>().is_none();
    let copied = match &source {
        PostSource::Follow(send) => send.file(),
        PostSource::Member(_)
        | PostSource::Sealed(_)
        | PostSource::Frame
        | PostSource::Webhook(_)
        | PostSource::Automation(_) => None,
    };
    let parts = Parts {
        content: content.clone(),
        embeds: cards.stored_form(),
        filename: media.as_ref().or(copied).map(|m| m.filename.clone()),
        dropped: None,
        alt: alt.clone().or_else(|| copied.and_then(|m| m.alt.clone())),
    };
    let stored = crate::api::seal::columns(writer.as_ref(), &parts);
    let reserved =
        crate::api::seal::reserve(&mut tx, is_sqlite(db), "messages", writer.as_ref()).await?;
    const INTO: &str = "channel_id, dm_id, thread_root_id, author, content, media_id, media_filename, media_removed, media_spoiler, media_kind, media_hoster, media_expires_at, media_size, media_mime, media_sha256, reply_to, reply_mention, group_mentions, created_at, kind, webhook_id, webhook_name, webhook_avatar, webhook_embeds, no_previews, media_alt, expires_at";
    const VALUES: &str = "$1, $2, $3, $4, $5, $6, $7, 0, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21, $22, $23, $24, $25, $26";
    let sql = match reserved {
        Some(_) => format!(
            "INSERT INTO messages({INTO}, id, body, grams) OVERRIDING SYSTEM VALUE VALUES({VALUES}, $27, $28, {}) RETURNING id",
            crate::api::seal::grams_value(29)
        ),
        None => format!("INSERT INTO messages({INTO}) VALUES({VALUES}) RETURNING id"),
    };
    let insert = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(channel_id)
        .bind(dm_id)
        .bind(thread_root_id)
        .bind(&user.username)
        .bind(&stored.content)
        .bind(media.as_ref().map(|m| m.id.clone()))
        .bind(&stored.filename)
        .bind(spoiler as i64)
        .bind(
            media
                .as_ref()
                .map_or(MediaKind::Server, |m| m.kind)
                .as_str(),
        )
        .bind(media.as_ref().and_then(|m| m.hoster.clone()))
        .bind(media.as_ref().and_then(|m| m.expires_at))
        .bind(media.as_ref().and_then(|m| m.size))
        .bind(media.as_ref().and_then(|m| m.mime.clone()))
        .bind(media.as_ref().and_then(|m| m.sha256.clone()))
        .bind(quote.map(|q| q.id))
        .bind(quote.is_some_and(|q| q.mention) as i64)
        .bind(stored_group_mentions(&groups))
        .bind(t)
        .bind(match poll {
            Some(_) => "poll",
            None => "user",
        })
        .bind(hook.map(|h| h.id))
        .bind(persona.as_ref().map(|p| p.0.clone()))
        .bind(persona.as_ref().map(|p| p.1.clone()))
        .bind(&stored.embeds)
        .bind(i64::from(no_previews))
        .bind(&stored.alt)
        .bind(expires_at);
    let insert = match (reserved, &writer) {
        (Some(id), Some(writer)) => insert
            .bind(id)
            .bind(writer.message(id, &user.username, &parts))
            .bind(writer.grams(&parts)),
        (_, _) => insert,
    };
    let id: i64 = insert.fetch_one(&mut *tx).await?.try_get(0)?;
    if let (None, Some(writer)) = (reserved, &writer) {
        let record = writer.message(id, &user.username, &parts);
        crate::api::seal::set_body(&mut tx, "messages", "id", id, record).await?;
    }
    if let Some(spec) = &poll {
        crate::api::polls::insert(&mut tx, id, spec, t, writer.as_ref()).await?;
    }
    if let PostSource::Member(Some(forum)) = &source {
        Box::pin(forum.record(&mut tx, user, id, t, &content, poll.is_some())).await?;
    }
    if let Some(sealed) = sealed {
        sealed.store(&mut tx, id, t).await?;
    }
    let later = crate::api::media::sealed::at_send(
        db,
        &mut tx,
        media.as_ref().or(copied),
        writer.is_some(),
    )
    .await?;
    if let PostSource::Follow(send) = &source {
        send.record(&mut tx, id, t, writer.as_ref(), no_previews)
            .await?;
    }
    if let PostSource::Automation(post) = &source
        && !post.record(&mut tx, id, t).await?
    {
        return Err(ApiError::invalid("Posted already", "automation"));
    }
    match claim {
        Some(Claim::Mesh(send)) => send.finish_in(&mut tx, id, t).await?,
        Some(Claim::Scheduled(c)) => {
            crate::api::scheduled::finish_in(&mut tx, Some(c), id, t).await?
        }
        None => {}
    }
    if let Some(channel) = channel_id {
        Box::pin(crate::fed::rooms::post(
            state,
            &mut tx,
            channel,
            id,
            &user.username,
            matches!(source, PostSource::Member(_)) && cards.is_empty() && claim.is_none(),
        ))
        .await?;
    }
    let auto = auto.filter(|_| expires_at.is_none());
    let (published_at, publish_missed) = budget.finish(state, &mut tx, auto, id, t).await?;
    if let Some(channel) = channel_id {
        crate::fed::servers::activity::queue(&mut tx, channel, id, t).await?;
        let webhook = hook.is_some();
        let text = sealed.is_none().then_some(content.as_str());
        Box::pin(crate::automations::produce::message_sent(
            &mut tx,
            state,
            channel,
            id,
            &user.username,
            webhook,
            text,
            observed,
        ))
        .await?;
        if let Some(after) = &after {
            crate::automations::guard::after_post(&mut tx, after, id).await?;
        }
    }
    #[cfg(feature = "server-plugins")]
    if let Some(write) = &plugin {
        write.current()?;
    }
    tx.commit().await?;
    #[cfg(feature = "server-plugins")]
    if let Some(write) = plugin {
        write.committed(id).await;
    }
    let media = media.map(|m| MediaRef { alt, ..m });
    if let Some(file) = later {
        crate::api::media::sealed::seal_later(state, file);
    }
    // An encrypted message carries its file inside `e2ee`, as loaded ones do.
    let (media, e2ee) = match sealed {
        Some(s) => (
            None,
            Some(crate::e2ee::content::MessageE2ee { media, ..s.body(t) }),
        ),
        None => (media, None),
    };
    let mut msgs = [Message {
        unreadable: false,
        id,
        channel_id,
        dm_id,
        thread_root_id,
        author: UserRef::from(user),
        content,
        created_at: t,
        reply_count: 0,
        media,
        embeds: Vec::new(),
        no_previews,
        embeds_hidden: false,
        kind: match poll {
            Some(_) => "poll",
            None => "user",
        }
        .to_string(),
        call: None,
        reactions: Vec::new(),
        reply_to: quote.map(|q| ReplyRef {
            id: q.id,
            author: None,
            content: String::new(),
            has_media: false,
            deleted: true,
            mention: q.mention,
            partial: false,
            forwarded: false,
            forward: None,
        }),
        edited_at: None,
        forward: None,
        pinned_at: None,
        published_at,
        publish_missed,
        follow: None,
        pin_message_id: None,
        group_mentions: groups,
        poll: None,
        webhook: hook.map(|h| crate::api::webhooks::MessageWebhook {
            id: h.id,
            embeds: cards.list().to_vec(),
        }),
        rich_embeds: cards.list().to_vec(),
        e2ee,
        annotations: Vec::new(),
        annotations_more: false,
        expires_at,
        components: match &source {
            PostSource::Automation(post) => post.components().clone(),
            PostSource::Member(_)
            | PostSource::Sealed(_)
            | PostSource::Frame
            | PostSource::Webhook(_)
            | PostSource::Follow(_) => Vec::new(),
        },
    }];
    attach_quotes(db, &mut msgs, &HistoryFloor::NONE).await?;
    attach_placeholders(db, &mut msgs).await?;
    crate::api::polls::attach(db, &mut msgs).await?;
    let [message] = msgs;
    Ok(message)
}

fn cannot_forward() -> ApiError {
    ApiError::invalid("Cannot forward that message", "forward_of")
}

/// A message to forward, checked and read. `media` is the server-hosted attachment to share;
/// `dropped` names an attachment that is not forwarded (peer to peer).
struct Forwarded {
    id: i64,
    post_title: Option<String>,
    content: String,
    media: Option<MediaRef>,
    author: Option<String>,
    created_at: i64,
    origin: Option<Origin>,
    dropped: Option<String>,
    snapshot: Option<String>,
}

/// What a forward that shows where it is from may name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct ShownSource {
    /// Display name of the server.
    #[schema(example = "Rustaceans")]
    pub server: String,
    /// Name of the channel, without `#`, when everyone in the server may see it; absent
    /// otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(example = "general")]
    pub channel: Option<String>,
}

/// What a forward of a message in `channel` names when its sender shows where it is from: the
/// server, and the channel when everyone in that server may see it. `None` for a server read only
/// through staff access, whose copies keep the default naming.
pub(crate) async fn shown_source(
    db: &Db,
    channel: &crate::api::access::ResolvedChannel,
) -> Result<Option<ShownSource>, ApiError> {
    use crate::api::access::Via;
    let server = channel.server();
    match server.via() {
        Via::Staff => Ok(None),
        Via::Public | Via::Member | Via::Password | Via::Grant | Via::Joinable | Via::Managed => {
            Ok(Some(ShownSource {
                server: server.lite().display_name.clone(),
                channel: match channel.restricted(db).await? {
                    true => None,
                    false => Some(channel.name().to_string()),
                },
            }))
        }
    }
}

impl Forwarded {
    fn omit_attachments(self) -> Self {
        Self {
            media: None,
            dropped: None,
            ..self
        }
    }

    /// The plain copy of an encrypted message carrying `media`, the sender's plain upload of
    /// its file.
    fn with_file(self, media: MediaRef) -> Forwarded {
        Forwarded {
            media: Some(media),
            dropped: None,
            ..self
        }
    }

    /// The copy for a place that takes no file from its sender: the file is left out by name.
    fn without_file(self) -> Forwarded {
        let dropped = match &self.media {
            Some(media) => Some(media.filename.clone()),
            None => self.dropped.clone(),
        };
        Forwarded {
            media: None,
            dropped,
            ..self
        }
    }
}

/// The origin a forward names by default: the channel inside its own server (when everyone there
/// may see it), another server only when anyone may read it.
async fn default_origin(
    db: &Db,
    channel: &crate::api::access::ResolvedChannel,
    same: bool,
) -> Result<Option<Origin>, ApiError> {
    let server = channel.server();
    if !same
        && !crate::api::access::Reading::now(db)
            .await
            .reads(server.lite())
    {
        return Ok(None);
    }
    let name = server.lite().display_name.clone();
    Ok(Some(match (same, channel.restricted(db).await?) {
        (true, false) => Origin::Channel {
            id: Some(channel.id()),
            channel: channel.name().to_string(),
            server: name,
        },
        (true, true) | (false, _) => Origin::Server {
            server: name,
            channel: None,
        },
    }))
}

/// Checks and reads `id` for a forward into `dest` (the destination's server, `None` for a
/// DM). The sender must be able to read it through the access gate and it must be a `user`
/// message with something left to forward. Inaccessible and missing sources give the same 400.
/// A readable source must allow forwarding when the copy is made. `show_source` names nothing, or what `shown_source`
/// allows wherever the copy goes; otherwise, and for staff reads, the default naming applies.
async fn forwarded(
    db: &Db,
    user: &User,
    (_destination, id): (On<'_, fs::Forwarding>, i64),
    dest: Option<&str>,
    show_source: Option<bool>,
    settings: &Settings,
    revealed: Option<&crate::e2ee::frank::Revealed>,
) -> Result<Forwarded, ApiError> {
    let source = allowed(resolve_message(db, id, Some(user), &Proof::none()).await)?
        .ok_or_else(cannot_forward)?;
    if !user.principal.media(db, source.scope()).await? || source.scope().expires_at().is_some() {
        return Err(cannot_forward());
    }
    let revealed = revealed.filter(|r| r.message_id() == id);
    match revealed {
        Some(_) => source.sealed()?,
        None => source.plain()?,
    };
    source.switches(settings).on::<fs::Forwarding>()?;
    let origin = match (source.channel(), source.scope().dm_id()) {
        (Some(channel), _) => {
            let same = dest == Some(channel.server().name());
            let asked = match show_source {
                Some(true) => shown_source(db, channel).await?,
                Some(false) | None => None,
            };
            match (show_source, asked) {
                (Some(false), _) => None,
                (
                    Some(true),
                    Some(ShownSource {
                        server,
                        channel: shown,
                    }),
                ) => Some(match (same, shown) {
                    (true, Some(name)) => Origin::Channel {
                        id: Some(channel.id()),
                        channel: name,
                        server,
                    },
                    (true, None) => Origin::Server {
                        server,
                        channel: None,
                    },
                    (false, shown) => Origin::Server {
                        server,
                        channel: shown,
                    },
                }),
                (Some(true), None) | (None, _) => default_origin(db, channel, same).await?,
            }
        }
        (None, Some(_)) => Some(Origin::Dm),
        (None, None) => return Err(cannot_forward()),
    };
    if let Some(revealed) = revealed {
        if revealed.text().trim().is_empty() {
            return Err(cannot_forward());
        }
        return Ok(Forwarded {
            id,
            post_title: None,
            content: revealed.text().to_string(),
            media: None,
            author: Some(revealed.author().to_string()),
            created_at: revealed.created_at(),
            origin,
            dropped: None,
            snapshot: None,
        });
    }
    let row = sqlx::query("SELECT m.content, m.kind, m.media_id, m.media_filename, m.media_removed, m.media_spoiler, m.media_kind, m.media_hoster, m.media_expires_at, COALESCE(m.media_size, (SELECT md.size FROM media md WHERE md.id = m.media_id)), m.media_mime, m.author, m.created_at, CASE WHEN EXISTS(SELECT 1 FROM users fu WHERE fu.username = m.fwd_author AND fu.password_hash = '!purging') THEN NULL ELSE m.fwd_author END, m.fwd_created_at, m.fwd_dropped, m.body, m.channel_id, m.dm_id, m.media_alt,
        COALESCE((SELECT p.title FROM forum_posts p WHERE p.message_id=m.id AND p.channel_id=m.channel_id AND p.op_deleted_at IS NULL), m.fwd_post_title)
        FROM messages m WHERE m.id = $1 AND COALESCE(m.channel_id,0)=$2 AND m.e2ee=0 AND m.expires_at IS NULL")
        .bind(id)
        .bind(source.scope().channel_id().unwrap_or_default())
        .fetch_optional(db)
        .await?
        .ok_or_else(cannot_forward)?;
    let Opened {
        parts:
            Parts {
                content,
                embeds: _,
                filename,
                dropped: left_behind,
                alt,
            },
        unreadable,
    } = crate::crypt::body::open_body(
        db,
        id,
        SealScope::of(row.try_get(17)?, row.try_get(18)?),
        &row.try_get::<String, _>(11)?,
        row.try_get(16)?,
        Parts {
            content: row.try_get(0)?,
            embeds: None,
            filename: row.try_get(3)?,
            dropped: row.try_get(15)?,
            alt: row.try_get(19)?,
        },
    )
    .await?;
    if unreadable {
        return Err(cannot_forward());
    }
    let kind: String = row.try_get(1)?;
    if !matches!(kind.as_str(), "user" | "poll") {
        return Err(cannot_forward());
    }
    let snapshot = crate::api::polls::snapshot_of(db, id).await?;
    let filename = filename.unwrap_or_default();
    let uploads = Settings::cached(db).await.asset_uploads;
    let (media, dropped) = match (
        row.try_get::<Option<String>, _>(2)?,
        row.try_get::<i64, _>(4)?,
        crate::db::media_kind(&row.try_get::<String, _>(6)?)?,
    ) {
        (Some(_), 0, MediaKind::Server) if !uploads => (None, Some(filename)),
        (Some(media_id), 0, MediaKind::Server) => {
            let stored = sqlx::query("SELECT 1 FROM media WHERE id = $1")
                .bind(&media_id)
                .fetch_optional(db)
                .await?
                .is_some();
            let media = MediaRef {
                id: media_id,
                filename,
                kind: MediaKind::Server,
                hoster: None,
                expires_at: row.try_get(8)?,
                size: row.try_get(9)?,
                mime: row.try_get(10)?,
                sha256: None,
                removed: false,
                removed_by_author: false,
                spoiler: row.try_get::<i64, _>(5)? != 0,
                alt,
                placeholder: None,
                placement: None,
            };
            (stored.then_some(media), None)
        }
        (Some(_), 0, MediaKind::P2p) => (None, Some(filename)),
        (None, 1, MediaKind::Server) if filename == crate::fed::rooms::FILE_UNAVAILABLE => {
            (None, Some(filename))
        }
        (None, _, _) if !filename.is_empty() => {
            match crate::api::follows::copied(db, id, filename.clone(), alt).await? {
                Some(_) if !uploads => (None, Some(filename)),
                media => (media, None),
            }
        }
        (_, _, _) => (None, left_behind),
    };
    let forwarded_at: Option<i64> = row.try_get(14)?;
    if content.trim().is_empty() && media.is_none() && dropped.is_none() && forwarded_at.is_none() {
        return Err(cannot_forward());
    }
    let (author, created_at) = match forwarded_at {
        Some(created_at) => (row.try_get::<Option<String>, _>(13)?, created_at),
        None => (Some(row.try_get::<String, _>(11)?), row.try_get(12)?),
    };
    Ok(Forwarded {
        id,
        post_title: row.try_get(20)?,
        content,
        media,
        author,
        created_at,
        origin,
        dropped,
        snapshot,
    })
}

/// Copy only previews allowed at the receiving channel, preserving hidden cards.
pub(super) async fn copy_previews(
    conn: &mut sqlx::AnyConnection,
    source_id: i64,
    id: i64,
    no_previews: bool,
    gifs: bool,
) -> Result<u64, sqlx::Error> {
    Ok(sqlx::query("INSERT INTO message_embeds(message_id, ord, url, banner_removed, removed) SELECT $1, ord, url, banner_removed, removed FROM message_embeds WHERE message_id = $2 AND CAST($3 AS BIGINT) = 0 AND (CAST($4 AS BIGINT) != 0 OR NOT EXISTS (SELECT 1 FROM embeds e WHERE e.url = message_embeds.url AND e.media_kind = 'gif'))")
        .bind(id)
        .bind(source_id)
        .bind(i64::from(no_previews))
        .bind(i64::from(gifs))
        .execute(conn)
        .await?
        .rows_affected())
}

/// Stores the forwarded copy and copies the original's link previews. Returns the message and
/// whether the original had any previews (otherwise the copy's links are resolved anew).
async fn insert_forward(
    state: &AppState,
    channel_id: Option<i64>,
    dm_id: Option<i64>,
    thread_root_id: Option<i64>,
    user: &User,
    copy: (Forwarded, Text),
    features: (&Switches, bool, Option<&super::forum::delivery::Write>),
) -> Result<(Message, bool), ApiError> {
    let (fwd, text) = copy;
    let (switches, plain, forum) = features;
    let gifs = switches.part::<fs::Gifs>();
    let db = &state.db;
    let crate::api::text::TextParts {
        content,
        poll: _,
        after,
        observed,
    } = text.into_parts();
    let Forwarded {
        id: source_id,
        post_title,
        content: _,
        media,
        author,
        created_at,
        origin,
        dropped,
        snapshot,
    } = fwd;
    let snapshot = switches.with::<fs::Polls, _>(snapshot)?;
    let settings = switches.settings();
    if channel_id.is_some()
        && let Some(title) = &post_title
    {
        settings.check_profanity(ProfanityTarget::Messages, title)?;
    }
    let budget = super::follows::AutoBudget::prepare(
        state,
        &settings,
        channel_id,
        thread_root_id,
        rchat_content::follows::Writer::Member,
        switches,
    )
    .await?;
    if channel_id.is_some() {
        if let Some(media) = media.as_ref().filter(|m| m.kind == MediaKind::Server) {
            settings.check_profanity(ProfanityTarget::FileNames, &media.filename)?;
        }
        if let Some(alt) = media.as_ref().and_then(|m| m.alt.as_deref()) {
            settings.check_profanity(ProfanityTarget::Messages, alt)?;
        }
        if let Some((_, data)) = &snapshot {
            crate::api::polls::check_snapshot(&settings, data)?;
        }
    }
    #[cfg(feature = "server-plugins")]
    let plugin = if let Some(channel) =
        crate::server_plugins::messages::target(state, user, channel_id).await?
    {
        let write =
            crate::server_plugins::messages::begin(state, user, &channel, &content, None).await?;
        if write.text()? != content {
            return Err(cannot_forward());
        }
        Some(write)
    } else {
        None
    };
    let (mut tx, text_only, writer) = begin_message_write(
        db,
        channel_id,
        dm_id,
        rchat_content::follows::Writer::Member,
        media.is_some() || dropped.is_some() || snapshot.is_some(),
    )
    .await?;
    let auto = super::follows::AutoPublish::for_write(
        &mut tx,
        channel_id,
        thread_root_id,
        rchat_content::follows::Writer::Member,
        switches,
    )
    .await?;
    let mut media = media;
    let attachment = match &mut media {
        Some(file) => {
            crate::api::media::forward_file(&mut tx, is_sqlite(db), file, &user.username).await?
        }
        None => None,
    };
    let carried = attachment.is_some();
    if let Some(disappearing::Attachment::Original(file) | disappearing::Attachment::Shared(file)) =
        &attachment
    {
        crate::infrastructure::stores::at_send(&mut tx, channel_id, &file.id).await?;
    }
    let t = state.clock.unix();
    let expires_at = disappearing::accepted(
        &mut tx,
        SealScope::of(channel_id, dm_id).ok_or_else(crate::api::access::not_found)?,
        thread_root_id,
        &user.username,
        None,
        t,
        attachment,
    )
    .await?;
    let (media, dropped) = match media {
        Some(file) if !carried => (None, Some(file.filename)),
        media => (media, dropped),
    };
    let text_only = text_only || plain || expires_at.is_some();
    let parts = Parts {
        content: content.clone(),
        embeds: None,
        filename: media.as_ref().map(|m| m.filename.clone()),
        dropped: dropped.clone(),
        alt: media.as_ref().and_then(|m| m.alt.clone()),
    };
    let stored = crate::api::seal::columns(writer.as_ref(), &parts);
    let reserved =
        crate::api::seal::reserve(&mut tx, is_sqlite(db), "messages", writer.as_ref()).await?;
    const INTO: &str = "channel_id, dm_id, thread_root_id, author, content, media_id, media_filename, media_removed, media_spoiler, media_kind, media_hoster, media_expires_at, media_size, media_mime, fwd_author, fwd_created_at, fwd_source_id, fwd_origin, fwd_dropped, created_at, no_previews, media_alt, expires_at, fwd_post_title";
    const VALUES: &str = "$1, $2, $3, $4, $5, $6, $7, 0, $8, 'server', NULL, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19, $20, $21";
    let sql = match reserved {
        Some(_) => format!(
            "INSERT INTO messages({INTO}, id, body, grams) OVERRIDING SYSTEM VALUE VALUES({VALUES}, $22, $23, {}) RETURNING id",
            crate::api::seal::grams_value(24)
        ),
        None => format!("INSERT INTO messages({INTO}) VALUES({VALUES}) RETURNING id"),
    };
    let insert = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(channel_id)
        .bind(dm_id)
        .bind(thread_root_id)
        .bind(&user.username)
        .bind(&stored.content)
        .bind(media.as_ref().map(|m| m.id.clone()))
        .bind(&stored.filename)
        .bind(media.as_ref().is_some_and(|m| m.spoiler) as i64)
        .bind(media.as_ref().and_then(|m| m.expires_at))
        .bind(media.as_ref().and_then(|m| m.size))
        .bind(media.as_ref().and_then(|m| m.mime.clone()))
        .bind(&author)
        .bind(created_at)
        .bind(source_id)
        .bind(origin.as_ref().map(Origin::stored))
        .bind(&stored.dropped)
        .bind(t)
        .bind(i64::from(text_only))
        .bind(&stored.alt)
        .bind(expires_at)
        .bind(&post_title);
    let insert = match (reserved, &writer) {
        (Some(id), Some(writer)) => insert
            .bind(id)
            .bind(writer.message(id, &user.username, &parts))
            .bind(writer.grams(&parts)),
        (_, _) => insert,
    };
    let id: i64 = insert.fetch_one(&mut *tx).await?.try_get(0)?;
    if let (None, Some(writer)) = (reserved, &writer) {
        let record = writer.message(id, &user.username, &parts);
        crate::api::seal::set_body(&mut tx, "messages", "id", id, record).await?;
    }
    let previews = copy_previews(&mut tx, source_id, id, text_only, gifs.is_some()).await?;
    if let Some((on, data)) = &snapshot {
        crate::api::polls::store_snapshot(on, &mut tx, id, data, writer.as_ref()).await?;
    }
    if let Some(forum) = forum {
        Box::pin(forum.record(&mut tx, user, id, t, &content, snapshot.is_some())).await?;
    }
    let later =
        crate::api::media::sealed::at_send(db, &mut tx, media.as_ref(), writer.is_some()).await?;
    let auto = auto.filter(|_| expires_at.is_none());
    let (published_at, publish_missed) = budget.finish(state, &mut tx, auto, id, t).await?;
    if let Some(channel) = channel_id {
        crate::fed::servers::activity::queue(&mut tx, channel, id, t).await?;
        Box::pin(crate::automations::produce::message_sent(
            &mut tx,
            state,
            channel,
            id,
            &user.username,
            false,
            Some(content.as_str()),
            observed,
        ))
        .await?;
        if let Some(after) = &after {
            crate::automations::guard::after_post(&mut tx, after, id).await?;
        }
    }
    #[cfg(feature = "server-plugins")]
    if let Some(write) = &plugin {
        write.current()?;
    }
    tx.commit().await?;
    #[cfg(feature = "server-plugins")]
    if let Some(write) = plugin {
        write.committed(id).await;
    }
    if let Some(file) = later {
        crate::api::media::sealed::seal_later(state, file);
    }
    let refs = user_refs(db, author.as_slice()).await;
    let mut msgs = [Message {
        unreadable: false,
        id,
        channel_id,
        dm_id,
        thread_root_id,
        author: UserRef::from(user),
        content,
        created_at: t,
        reply_count: 0,
        media,
        embeds: Vec::new(),
        no_previews: text_only,
        embeds_hidden: false,
        kind: "user".to_string(),
        call: None,
        reactions: Vec::new(),
        reply_to: None,
        edited_at: None,
        forward: Some(ForwardRef {
            post_title,
            ..crate::api::forward_ref(
                author.as_ref().map(|a| user_from(&refs, a)),
                created_at,
                source_id,
                origin.as_ref().map(Origin::stored).as_deref(),
                dropped,
            )
        }),
        pinned_at: None,
        published_at,
        publish_missed,
        follow: None,
        pin_message_id: None,
        group_mentions: Vec::new(),
        poll: None,
        webhook: None,
        rich_embeds: Vec::new(),
        e2ee: None,
        annotations: Vec::new(),
        annotations_more: false,
        expires_at,
        components: Vec::new(),
    }];
    attach_embeds(db, &mut msgs).await?;
    crate::api::polls::attach(db, &mut msgs).await?;
    label_origins(db, msgs.iter_mut().filter_map(|m| m.forward.as_mut())).await?;
    let [message] = msgs;
    Ok((message, previews > 0))
}

/// The answer past the per-account message rate.
pub const SENDING_TOO_FAST: &str = "Sending too fast, try again in a moment";

/// Messages per account: channel, thread and DM messages, forwards, polls and switches of
/// encrypted storage; and guest text per client address.
static MESSAGE_RATE: std::sync::LazyLock<Rate> =
    std::sync::LazyLock::new(|| Rate::new("messages", 100_000));

/// Counts one message of `user` against `MESSAGE_RATE_BURST` and `MESSAGE_RATE_PER_MINUTE`,
/// across copies when the instance has Redis.
pub(crate) async fn message_rate(state: &AppState, user: &User) -> Result<(), ApiError> {
    sender_rate(state, &user.username).await
}

/// Counts one guest message against the message rate of the guest's client address (an IPv6
/// /64 counts as one), like an account's.
pub(crate) async fn guest_message_rate(state: &AppState) -> Result<(), ApiError> {
    let address = crate::api::budget::client()
        .map(|ip| crate::api::budget::group(ip).to_string())
        .unwrap_or_default();
    sender_rate(state, &format!("guest\n{address}")).await
}

async fn sender_rate(state: &AppState, sender: &str) -> Result<(), ApiError> {
    let Some(policy) = state.limits.message_rate() else {
        return Ok(());
    };
    MESSAGE_RATE
        .take(state, sender, policy, 1.0)
        .await
        .map_err(|wait| {
            crate::api::lookup::limited("MESSAGE_RATE_PER_MINUTE", SENDING_TOO_FAST, wait)
        })
}

/// What a message carries beyond its request: nothing, an encrypted body that passed its
/// checks, or the verified text of the encrypted message it forwards.
pub(crate) enum Carried<'a> {
    Plain,
    Sealed(&'a crate::api::e2ee::send::Sealed),
    Revealed(crate::e2ee::frank::Revealed),
}

/// Stores a message sent to `place` after the access gate allowed it, and its group pings
/// before the `message` event (a client reloading its unread counts on it finds them), then
/// announces it: link previews, the `message` event and pings (forwards ping nobody).
/// Where a decided destination files the message, and whose pings it may raise.
fn placed<'a>(dest: &'a Dest<'a>) -> (Place, PingScope<'a>) {
    match dest {
        Dest::Channel(right) | Dest::Frame(right) => (
            Place::Channel(right.channel().id()),
            PingScope::Channel(right.channel()),
        ),
        Dest::Thread(right) => (
            Place::Thread(right.root()),
            PingScope::Channel(right.channel()),
        ),
        Dest::Dm(write) => (Place::Dm(write.id()), PingScope::Dm(write)),
        Dest::DmThread(write, root, _) => (Place::Thread(*root), PingScope::Dm(write)),
    }
}

/// A sender-selected timer is for DMs only, from the timer set, never on a forward,
/// and for an encrypted message the one its envelope carries.
pub(crate) fn timer_of(
    req: &SendReq,
    place: &Place,
    sealed: Option<&crate::api::e2ee::send::Sealed>,
) -> Result<Option<u32>, ApiError> {
    let sealed = sealed.map(|s| u32::try_from(s.timer).unwrap_or(0));
    match (req.expires_in, sealed) {
        (None, None) => Ok(None),
        (asked, Some(timer)) if asked.is_none_or(|a| a == timer) => {
            Ok((timer > 0).then_some(timer))
        }
        (_, Some(_)) => Err(ApiError::invalid("Timer mismatch", "expires_in")),
        (Some(_), None) if req.forward_of.is_some() => Err(ApiError::invalid(
            "A forward can't set its own timer",
            "expires_in",
        )),
        (Some(secs), None) => match place {
            Place::Dm(_) if rchat_e2ee::ephemeral::TIMERS.contains(&secs) => Ok(Some(secs)),
            Place::Dm(_) => Err(ApiError::invalid(
                "Pick a timer from the list",
                "expires_in",
            )),
            Place::Channel(_) | Place::Thread(_) => Err(ApiError::invalid(
                "Only DMs accept a sender-selected timer",
                "expires_in",
            )),
        },
    }
}

#[allow(clippy::too_many_arguments)]
async fn deliver(
    state: &AppState,
    user: &User,
    mut req: SendReq,
    dest: Dest<'_>,
    settings: &Settings,
    switches: &Switches,
    claim: Option<Claim<'_>>,
    carried: Carried<'_>,
    forum: Option<&super::forum::delivery::Write>,
) -> Result<Message, ApiError> {
    let (place, scope) = placed(&dest);
    let (sealed, revealed) = match &carried {
        Carried::Plain => (None, None),
        Carried::Sealed(sealed) => (Some(*sealed), None),
        Carried::Revealed(revealed) => (None, Some(revealed)),
    };
    req.expires_in = timer_of(&req, &place, sealed)?;
    if claim.is_some() && req.forward_of.is_some() {
        return Err(ApiError::invalid(
            "A scheduled message cannot be a forward",
            "forward_of",
        ));
    }
    message_rate(state, user).await?;
    let thread_root_id = match place {
        Place::Thread(root) => Some(root),
        Place::Channel(_) | Place::Dm(_) => None,
    };
    let (server, channel_id, dm_id, dm_users) = match &scope {
        PingScope::Channel(channel) => (
            Some(channel.server().name().to_string()),
            Some(channel.id()),
            None,
            None,
        ),
        PingScope::Dm(dm) => (None, None, Some(dm.id()), Some(dm.users().to_vec())),
    };
    let db = &state.db;
    let rights = match &scope {
        PingScope::Channel(channel) => Some(channel.member_rights(db).await?),
        PingScope::Dm(_) => None,
    };
    let lacks = |bits| rights.is_some_and(|held| !held.holds(bits));
    let plain =
        req.no_previews || lacks(held::EMBED) || switches.part::<fs::AssetPreviews>().is_none();
    let (message, quote, previews) = match switches.with::<fs::Forwarding, _>(req.forward_of)? {
        Some(source) => {
            let fwd = forwarded(
                db,
                user,
                source,
                server.as_deref(),
                req.show_source,
                settings,
                revealed,
            )
            .await?;
            let fwd = match (revealed, req.media_id.take()) {
                (Some(_), Some(file)) => fwd.with_file(plain_copy_file(db, &file, user).await?),
                (_, _) => fwd,
            };
            let fwd = if req.include_attachments == Some(false) {
                fwd.omit_attachments()
            } else {
                fwd
            };
            if fwd.media.is_some() {
                switches.on::<fs::Attachments>()?;
            }
            let fwd = if lacks(held::ATTACH) {
                fwd.without_file()
            } else {
                fwd
            };
            let shape = guard::Shape {
                thread: thread_root_id.is_some(),
                poll: fwd.snapshot.is_some(),
                attachments: u32::from(fwd.media.is_some()),
                ..guard::Shape::default()
            };
            let shown = match &fwd.snapshot {
                Some(data) => crate::api::polls::snapshot_words(data),
                None => Vec::new(),
            };
            let copied = Screen {
                content: fwd.content.clone(),
                poll: None,
                shown,
            };
            let text = decided(state, &dest, user, settings, shape, copied).await?;
            let (message, previews) = Box::pin(insert_forward(
                state,
                channel_id,
                dm_id,
                thread_root_id,
                user,
                (fwd, text),
                (switches, plain, forum),
            ))
            .await?;
            (message, None, previews)
        }
        None => {
            if (req.media_id.is_some() || req.p2p.is_some()) && lacks(held::ATTACH) {
                return Err(ApiError::perm(
                    "No permission to attach files in this channel",
                    "AttachFiles",
                ));
            }
            if req.poll.is_some() && lacks(held::POLLS) {
                return Err(ApiError::perm(
                    "No permission to create polls in this channel",
                    "CreatePolls",
                ));
            }
            let reply = switches.with::<fs::Replies, _>(req.reply_to)?;
            let quote = quoted(db, user, place, reply, req.mention_reply).await?;
            let groups = match (&scope, place) {
                (PingScope::Channel(channel), Place::Channel(_)) => {
                    let roles_max = state.limits.message_role_mentions_max;
                    group_mentions(db, channel, &req.content, switches.part(), roles_max).await?
                }
                (_, _) => Vec::new(),
            };
            let cards = Cards::member(
                std::mem::take(&mut req.embeds),
                rights.as_ref(),
                settings,
                switches,
            )?;
            let written = Screen {
                content: std::mem::take(&mut req.content),
                poll: req.poll.take(),
                shown: Vec::new(),
            };
            let shape = guard::Shape {
                reply: req.reply_to.is_some(),
                thread: thread_root_id.is_some(),
                poll: written.poll.is_some(),
                attachments: u32::from(req.media_id.is_some() || req.p2p.is_some()),
                encrypted: sealed.is_some(),
                groups: group_tokens(&groups),
            };
            let text = decided(state, &dest, user, settings, shape, written).await?;
            let message = Box::pin(insert_message(
                state,
                channel_id,
                dm_id,
                thread_root_id,
                user,
                text,
                req,
                quote.as_ref(),
                groups,
                match (&dest, sealed) {
                    (_, Some(sealed)) => PostSource::Sealed(sealed),
                    (Dest::Frame(_), None) => PostSource::Frame,
                    (_, None) => PostSource::Member(forum),
                },
                cards,
                plain,
                claim,
                switches,
            ))
            .await?;
            (message, quote, false)
        }
    };
    if let Some(server) = &server
        && let Err(e) = touch_interaction(db, server, &user.username).await
    {
        tracing::warn!(
            "recording the interaction for message {} failed: {e}",
            message.id
        );
    }
    if !previews && !message.no_previews {
        embeds::spawn_unfurl(
            state,
            server.clone(),
            channel_id,
            dm_id,
            dm_users.clone(),
            (message.id, &message.content),
            switches.part::<fs::Gifs>(),
        );
    }
    if let (None, PingScope::Channel(channel)) = (&message.forward, &scope) {
        store_group_pings(state, channel, &message).await;
    }
    if let (Some(id), Some(users)) = (dm_id, &dm_users) {
        dms::reopen_for(state, id, &user.username, users).await;
    }
    state.hub.broadcast(WsEvent::Message {
        at: crate::ws::At {
            server,
            channel_id,
            dm_id,
            dm_users,
        },
        message: Box::new(partial_quote(message.clone())),
    });
    if message.forward.is_none() {
        ping_message(state, scope, &message, user, replied(&quote)).await;
    }
    super::push::message(state, &message).await;
    Ok(message)
}

/// What a member writes or copies into a place: the text, the poll it makes and the other
/// words it shows.
struct Screen {
    content: String,
    poll: Option<crate::api::polls::PollReq>,
    shown: Vec<String>,
}

/// A member's message as `dest` decides it: read by the channel's guards after the instance's
/// filter, or exempt from both in a DM.
async fn decided(
    state: &AppState,
    dest: &Dest<'_>,
    user: &User,
    settings: &Settings,
    shape: guard::Shape,
    screen: Screen,
) -> Result<Text, ApiError> {
    let Screen {
        content,
        poll,
        shown,
    } = screen;
    let channel = match dest {
        Dest::Channel(right) | Dest::Frame(right) => right.channel(),
        Dest::Thread(right) => right.channel(),
        Dest::Dm(write) | Dest::DmThread(write, _, _) => {
            return Ok(Text::exempt(write, content, poll));
        }
    };
    let sent = guard::Sent {
        server: channel.server().name(),
        channel: channel.id(),
        writer: guard::Writer::Member(&user.username),
        shape,
        edit: None,
    };
    let screened = Text::screened(settings, content)?
        .with_poll(poll)
        .showing(shown);
    Ok(Text::guarded(
        Box::pin(guard::message(state, sent, screened)).await?,
    ))
}

/// Group mentions as `messages.group_mentions` keeps them, one token each.
pub(crate) fn group_tokens(groups: &[GroupMention]) -> Vec<String> {
    stored_group_mentions(groups)
        .map(|g| g.split_whitespace().map(str::to_string).collect())
        .unwrap_or_default()
}

/// A signed-in widget participant posts text in its already resolved channel.
pub(super) async fn post_frame(
    state: &AppState,
    channel: &ResolvedChannel,
    user: &User,
    content: String,
    reply_to: Option<i64>,
) -> Result<Message, ApiError> {
    let settings = author_settings(&state.db, &user.username, false).await?;
    let switches = channel.switches(&settings);
    let send = channel.send_right(&state.db).await?;
    deliver(
        state,
        user,
        SendReq::text(content, reply_to),
        Dest::Frame(send),
        &settings,
        &switches,
        None,
        Carried::Plain,
        None,
    )
    .await
}

/// Where a message is sent: a channel, the thread of a root message, or a DM.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SendTo {
    Channel(i64),
    Thread(i64),
    Dm(i64),
}

/// Sends a message of `user` to `to` through the access gate: the profanity filter in
/// channels and threads, the place's resolve, its send gate (slow mode included) or the DM
/// block check, then `deliver`. A scheduled message passes its `claim`, which its row gives
/// up as sent in the message's own transaction.
pub(crate) async fn send_to(
    state: &AppState,
    user: &User,
    to: SendTo,
    req: SendReq,
    claim: Option<&crate::api::scheduled::Claim>,
) -> Result<Message, ApiError> {
    Box::pin(send_carrying(
        state,
        user,
        to,
        req,
        claim.map(Claim::Scheduled),
        Carried::Plain,
        None,
    ))
    .await
}

pub(crate) async fn send_mesh(
    state: &AppState,
    user: &User,
    to: SendTo,
    req: SendReq,
    send: &crate::infrastructure::mesh::MeshSend,
) -> Result<Message, ApiError> {
    Box::pin(send_carrying(
        state,
        user,
        to,
        req,
        Some(Claim::Mesh(send)),
        Carried::Plain,
        None,
    ))
    .await
}

/// Sends a new hosted forum post after applying its configured type and tag gate.  Forum posts
/// still use the ordinary message storage and delivery path, while this extra context lets the
/// shared sender validate the fields that are specific to the forum opening request.
pub(crate) async fn send_forum_post(
    state: &AppState,
    user: &User,
    channel_id: i64,
    req: SendReq,
    opening: super::forum::delivery::Opening,
) -> Result<Message, ApiError> {
    Box::pin(send_carrying(
        state,
        user,
        SendTo::Channel(channel_id),
        req,
        None,
        Carried::Plain,
        Some(opening),
    ))
    .await
}

/// `send_to` with what the message carries. Verified text of an encrypted message goes only
/// to a DM or to a server without end-to-end encryption.
async fn send_carrying(
    state: &AppState,
    user: &User,
    to: SendTo,
    req: SendReq,
    claim: Option<Claim<'_>>,
    carried: Carried<'_>,
    forum_post: Option<super::forum::delivery::Opening>,
) -> Result<Message, ApiError> {
    let db = &state.db;
    let channel: ResolvedChannel;
    let root;
    let settings = author_settings(db, &user.username, req.media_id.is_some()).await?;
    let switches;
    let dest = match to {
        SendTo::Channel(id) => {
            channel = resolve_channel(db, id, Some(user), &Proof::none()).await?;
            switches = channel.switches(&settings);
            Dest::Channel(channel.send_right(db).await?)
        }
        SendTo::Thread(id) => {
            root = resolve_message(db, id, Some(user), &Proof::none()).await?;
            user.principal.at_message("send_thread_message", &root)?;
            match root.reply_home()? {
                ThreadHome::Channel(channel) => {
                    crate::api::forum::config::reply_gate(db, channel, user, id).await?;
                    switches = channel.switches(&settings);
                    Dest::Thread(root.thread_right(db, id, &switches).await?)
                }
                ThreadHome::Dm { id: dm, users: _ } => {
                    let access = resolve_dm(db, dm, user).await?;
                    switches = access.switches(&settings);
                    Dest::DmThread(access.writable(db).await?, id, switches.on()?)
                }
            }
        }
        SendTo::Dm(id) => {
            let write = resolve_dm(db, id, user).await?.writable(db).await?;
            switches = write.switches(&settings);
            Dest::Dm(write)
        }
    };
    let board = match &dest {
        Dest::Channel(right) => Some((right.channel(), None)),
        Dest::Thread(right) => Some((right.channel(), Some(right.root()))),
        _ => None,
    };
    let forum = match board {
        Some((channel, root)) if channel.kind() == ChannelKind::Forum => Some(
            Box::pin(super::forum::delivery::prepare(
                db, channel, user, root, forum_post,
            ))
            .await?,
        ),
        _ => None,
    };
    if req.e2ee.is_some() {
        return Err(ApiError::invalid(
            "This place doesn't take encrypted messages",
            "e2ee",
        ));
    }
    let server = match &dest {
        Dest::Channel(right) | Dest::Frame(right) => Some(right.channel().server().name()),
        Dest::Thread(right) => Some(right.channel().server().name()),
        Dest::Dm(_) | Dest::DmThread(_, _, _) => None,
    };
    if let (Carried::Revealed(_), Some(server)) = (&carried, server) {
        let encrypted = sqlx::query("SELECT 1 FROM e2ee_spaces WHERE server = $1 AND state = 'on'")
            .bind(server)
            .fetch_optional(db)
            .await?;
        if encrypted.is_some() {
            return Err(ApiError::invalid("Forward it encrypted here", "target"));
        }
    }
    let message = Box::pin(deliver(
        state,
        user,
        req,
        dest,
        &settings,
        &switches,
        claim,
        carried,
        forum.as_ref(),
    ))
    .await?;
    crate::api::grants::record::posted(message.id);
    Ok(message)
}

/// Checks `reply_to` for a message `user` would send to `to`, as sending does.
pub(crate) async fn check_reply(
    db: &Db,
    user: &User,
    to: SendTo,
    reply_to: Option<(On<'_, fs::Replies>, i64)>,
) -> Result<(), ApiError> {
    let place = match to {
        SendTo::Channel(id) => Place::Channel(id),
        SendTo::Thread(id) => Place::Thread(id),
        SendTo::Dm(id) => Place::Dm(id),
    };
    quoted(db, user, place, reply_to, false).await.map(|_| ())
}

/// Where a message is, as far as the caller can read it.
#[derive(Serialize, ToSchema)]
pub struct MessageLocation {
    /// The message id.
    pub id: i64,
    /// Lowercase name of the message's server; `null` for a DM message.
    #[schema(example = "rust")]
    pub server: Option<String>,
    /// The channel; `null` for a DM message.
    pub channel_id: Option<i64>,
    /// The DM conversation; `null` for a channel message.
    pub dm_id: Option<i64>,
    /// For a thread reply, the thread's root message; `null` otherwise.
    pub thread_root_id: Option<i64>,
    /// Who wrote it (for a pin notice, who pinned; for a call log, who called).
    pub author: UserRef,
    /// Unix seconds.
    pub created_at: i64,
    /// First line of its text as plain text, like a reply quote (see `ReplyRef.content`).
    #[schema(example = "See you at 8")]
    pub content: String,
    /// It has an attachment.
    pub has_media: bool,
    /// `user` for a normal message, `call` for a call log, `pin` for a pin notice.
    #[schema(example = "user")]
    pub kind: String,
    /// It is a forwarded copy of another message.
    pub forwarded: bool,
    /// For a forwarded copy, its original as `Message.forward` describes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub forward: Option<ForwardRef>,
}

/// The destination of a readable message.
#[derive(Serialize, ToSchema)]
pub struct MessagePlace {
    /// Canonical server name for a channel message.
    #[schema(example = "garden")]
    server: Option<String>,
    /// Destination channel ID for a channel message.
    channel_id: Option<i64>,
    /// Destination conversation ID for a direct message.
    dm_id: Option<i64>,
    /// Root message ID for a thread reply.
    thread_root_id: Option<i64>,
    /// What a forward of this message with `show_source: true` would name: its server, and its
    /// channel when everyone in that server may see it. `null` for a direct message and for a
    /// server you read only through staff access, whose forwards keep the default naming.
    shown: Option<ShownSource>,
}

#[derive(Deserialize)]
pub struct LocationQuery {
    preview: Option<bool>,
}

/// The readable destination, optionally including a preview of the message.
#[derive(Serialize, ToSchema)]
#[serde(untagged)]
pub enum LocationResult {
    /// Routing fields only.
    Place(MessagePlace),
    /// Routing fields and the message preview.
    Preview(Box<MessageLocation>),
}

async fn locate_message(
    db: &Db,
    id: i64,
    user: Option<&User>,
    proof: &Proof<'_>,
    channel: Option<&super::access::ResolvedChannel>,
    expected: Option<&str>,
) -> Result<MessageLocation, ApiError> {
    let in_channel;
    let resolved;
    let scope = match channel {
        Some(channel) => {
            in_channel = channel.message_scope(db, id).await?;
            &in_channel
        }
        None => {
            resolved = resolve_message(db, id, user, proof).await?;
            resolved.scope()
        }
    };
    if let Some(viewer) = user {
        viewer.principal.require(
            "message_locations",
            crate::api::oauth::narrow::place(scope.dm_id().is_some(), false),
        )?;
    }
    location_of(db, scope, expected).await
}

pub(super) async fn location_of(
    db: &Db,
    msg: &super::access::MsgScope,
    expected: Option<&str>,
) -> Result<MessageLocation, ApiError> {
    let id = msg.id();
    let (channel_id, dm_id, thread_root_id, kind, author, media_id, server) = (
        msg.channel_id(),
        msg.dm_id(),
        msg.thread_root_id(),
        msg.kind().to_string(),
        msg.author().to_string(),
        msg.media_id().map(str::to_string),
        msg.server().map(str::to_string),
    );
    if let Some(expected) = expected {
        let scope = channel_id
            .map(|id| format!("c{id}"))
            .or_else(|| dm_id.map(|id| format!("d{id}")));
        if scope.as_deref() != Some(expected) {
            return Err(crate::api::access::not_found());
        }
    }
    if channel_id.is_none() && dm_id.is_none() {
        return Err(crate::api::access::not_found());
    }
    // Message link cards can outlive the channel view that requested them. Preserve
    // navigation without copying timed text, media or forward metadata into the card.
    if msg.expires_at().is_some() {
        return Ok(MessageLocation {
            id,
            server,
            channel_id,
            dm_id,
            thread_root_id,
            author: user_from(&user_refs(db, std::slice::from_ref(&author)).await, &author),
            created_at: msg.created_at(),
            content: disappearing::PLACEHOLDER.to_owned(),
            has_media: false,
            kind,
            forwarded: false,
            forward: None,
        });
    }
    let row = sqlx::query(
        "SELECT m.content, m.created_at, m.fwd_created_at, m.fwd_source_id, CASE WHEN EXISTS(SELECT 1 FROM users fu WHERE fu.username = m.fwd_author AND fu.password_hash = '!purging') THEN NULL ELSE m.fwd_author END, m.fwd_origin, m.fwd_dropped, m.body, m.fwd_post_title FROM messages m WHERE m.id = $1",
    )
    .bind(id)
    .fetch_optional(db)
    .await?
    .ok_or_else(crate::api::access::not_found)?;
    let Parts {
        content,
        embeds: _,
        filename: _,
        dropped,
        alt: _,
    } = crate::crypt::body::open_body(
        db,
        id,
        SealScope::of(channel_id, dm_id),
        &author,
        row.try_get(7)?,
        Parts {
            dropped: row.try_get(6)?,
            ..Parts::text(row.try_get::<String, _>(0)?)
        },
    )
    .await?
    .parts;
    let original: Option<String> = row.try_get(4)?;
    let mut names = vec![author.clone()];
    names.extend(original.clone());
    let refs = user_refs(db, &names).await;
    let mut forward = match (
        row.try_get::<Option<i64>, _>(2)?,
        row.try_get::<Option<i64>, _>(3)?,
    ) {
        (Some(created_at), Some(source_id)) => Some(ForwardRef {
            post_title: row.try_get(8)?,
            ..crate::api::forward_ref(
                original.map(|a| user_from(&refs, &a)),
                created_at,
                source_id,
                row.try_get::<Option<String>, _>(5)?.as_deref(),
                dropped,
            )
        }),
        _ => None,
    };
    label_origins(db, forward.as_mut()).await?;
    Ok(MessageLocation {
        id,
        server,
        channel_id,
        dm_id,
        thread_root_id,
        author: user_from(&refs, &author),
        created_at: row.try_get(1)?,
        content: reply_snippet(&content),
        has_media: media_id.is_some(),
        kind,
        forwarded: forward.is_some(),
        forward,
    })
}

/// Locate a message
///
/// Tells where a message is (server and channel, thread, or DM) with a short preview (author,
/// time, first line), for opening it from a forwarded copy or a message link. Access is checked exactly like reading the message: guests are allowed when
/// guest access is on (with `X-Guest-Grant` for password-protected servers), signed-in callers
/// need to be able to read it (a server without a password can be read without joining).
/// With `preview=false` only the server, channel, DM and thread IDs are returned, with `shown`:
/// what a forward of the message would name when its sender shows where it is from.
/// Every refusal is the same `404 Not found` as for an id that does not exist. General
/// rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/messages/{id}/location", tag = "Messages", params(("id" = i64, Path, description = "Message id"), ("preview" = Option<bool>, Query, description = "Include the message preview (default true)")), responses((status = 200, description = "Where the message is", body = LocationResult), (status = 400, description = "Non-numeric id (plain-text framework error)", content_type = "text/plain", body = String), (status = 401, description = "No valid token and guest access is disabled (`Guest access is disabled`)", body = ApiErrorBody), (status = 404, description = "`Not found`: no such message, its author's account is being deleted, or you cannot read it (hidden channel, before your join without read history, a server you have no access to, or a DM you are not in); identical responses", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security((), ("bearer" = [])))]
pub(crate) async fn message_lookup(
    State(state): State<AppState>,
    MaybeAuthed(user): MaybeAuthed,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Query(query): Query<LocationQuery>,
) -> Result<Json<LocationResult>, ApiError> {
    if query.preview != Some(false) {
        let Json(preview) =
            message_location(State(state), MaybeAuthed(user), headers, Path(id)).await?;
        return Ok(Json(LocationResult::Preview(Box::new(preview))));
    }
    let db = &state.read();
    require_guest_ok(db, user.as_ref()).await?;
    let found = resolve_message(
        db,
        id,
        user.as_ref(),
        &Proof::headers(&headers, &state.limits),
    )
    .await?;
    if let Some(viewer) = &user {
        viewer.principal.at_message("message_lookup", &found)?;
    }
    let shown = match found.channel() {
        Some(channel) => shown_source(db, channel).await?,
        None => None,
    };
    let scope = found.scope();
    Ok(Json(LocationResult::Place(MessagePlace {
        server: scope.server().map(str::to_string),
        channel_id: scope.channel_id(),
        dm_id: scope.dm_id(),
        thread_root_id: scope.thread_root_id(),
        shown,
    })))
}

pub(crate) async fn message_location(
    State(state): State<AppState>,
    MaybeAuthed(user): MaybeAuthed,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Result<Json<MessageLocation>, ApiError> {
    let db = &state.read();
    require_guest_ok(db, user.as_ref()).await?;
    let found = locate_message(
        db,
        id,
        user.as_ref(),
        &Proof::headers(&headers, &state.limits),
        None,
        None,
    )
    .await?;
    Ok(Json(found))
}

pub(crate) const LOCATE_BATCH_MAX: usize = 50;
pub(crate) const LOCATE_BATCHES_PER_MINUTE: u32 = 60;

static LOCATE_BATCHES: std::sync::LazyLock<Keyed> = std::sync::LazyLock::new(|| {
    Keyed::new(
        Policy::Window {
            limit: LOCATE_BATCHES_PER_MINUTE,
            window: std::time::Duration::from_secs(60),
        },
        100_000,
    )
});

pub(super) fn charge_location_batch(state: &AppState, user: Option<&User>) -> Result<(), ApiError> {
    let caller = match (user, crate::api::budget::client()) {
        (Some(user), _) => format!("u:{}", user.username),
        (None, Some(ip)) => format!("g:{}", crate::api::budget::group(ip)),
        (None, None) => "g:".to_string(),
    };
    if !LOCATE_BATCHES.take(
        &format!("{}\n{caller}", pool_key(&state.db)),
        1.0,
        Instant::now(),
    ) {
        return Err(slow_down());
    }
    Ok(())
}

/// Messages to locate.
#[derive(Deserialize, ToSchema)]
pub struct LocateBatchReq {
    /// Up to 50 message ids. Repeated ids count once.
    #[schema(example = json!([918, 920]))]
    ids: Vec<i64>,
    /// Optional destination from each link, keyed by message ID. A mismatched destination is omitted.
    #[serde(default)]
    expected: HashMap<i64, String>,
}

/// Locate several messages
///
/// `GET /api/v1/messages/{id}/location` for up to 50 messages at once, for showing message link
/// cards. Each id is checked exactly like the single lookup. Ids the caller cannot read, and
/// ids that do not exist, are left out without any sign, so the response is the same for
/// every id that is not returned. Guests are allowed when guest access is on (with
/// `X-Guest-Grant` for password-protected servers). General rate-limit bucket, and at most 60
/// batches per minute per account (per client address for guests).
#[utoipa::path(post, path = "/api/v1/messages/locations", tag = "Messages", request_body = LocateBatchReq, responses((status = 200, description = "The readable messages among the ids, in request order, each once; others are left out", body = Vec<MessageLocation>), (status = 400, description = "More than 50 ids (`Too many messages`). Malformed JSON or a missing `Content-Type` give plain-text 400/415 framework errors", body = ApiErrorBody), (status = 401, description = "No valid token and guest access is disabled (`Guest access is disabled`)", body = ApiErrorBody), (status = 422, description = "The body is not valid for this schema (plain-text framework error)", content_type = "text/plain", body = String), (status = 429, description = "Too many requests in the general bucket, or more than 60 batches in a minute (`Too many attempts. Try again later`)", body = ApiErrorBody)), security((), ("bearer" = [])))]
pub(crate) async fn message_locations(
    State(state): State<AppState>,
    MaybeAuthed(user): MaybeAuthed,
    headers: HeaderMap,
    Json(req): Json<LocateBatchReq>,
) -> Result<Json<Vec<MessageLocation>>, ApiError> {
    let db = state.read();
    locations(
        &state,
        &db,
        user.as_ref(),
        &Proof::headers(&headers, &state.limits),
        req,
        None,
    )
    .await
}

pub(crate) async fn locations(
    state: &AppState,
    db: &Db,
    user: Option<&User>,
    proof: &Proof<'_>,
    req: LocateBatchReq,
    channel: Option<&super::access::ResolvedChannel>,
) -> Result<Json<Vec<MessageLocation>>, ApiError> {
    let LocateBatchReq { ids, expected } = req;
    if ids.len() > LOCATE_BATCH_MAX || expected.len() > LOCATE_BATCH_MAX {
        return Err(ApiError::invalid("Too many messages", "ids"));
    }
    require_guest_ok(db, user).await?;
    charge_location_batch(state, user)?;
    let mut seen = std::collections::HashSet::with_capacity(ids.len());
    let mut found = Vec::with_capacity(ids.len());
    for id in ids {
        if !seen.insert(id) {
            continue;
        }
        match locate_message(
            db,
            id,
            user,
            proof,
            channel,
            expected.get(&id).map(String::as_str),
        )
        .await
        {
            Ok(location) => found.push(location),
            Err(e) if e.status().is_client_error() => {}
            Err(e) => return Err(e),
        }
    }
    Ok(Json(found))
}

/// List channel messages
///
/// Returns the top-level messages of a text channel, oldest first, with link previews. Thread
/// replies are not included (see `reply_count`). Page by message id with `before`, `after` or
/// `around`. Works with a bearer token, or for guests when guest access is on.
/// Password-protected servers need membership, or for guests a valid `X-Guest-Grant`. Banned
/// users are refused. All refusals are the same `404 Not found` as for an unknown channel.
/// Channels with permission overrides need the view permission (guests never see them). Without
/// read-history access, you get only messages posted after you joined (none if you are not a
/// member). In a server that keeps its members to itself (`members_visible` off), `join` and
/// `leave` messages are left out for callers who are not members. General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/channels/{id}/messages", tag = "Messages", params(("id" = i64, Path, description = "Channel id"), PageQuery), responses((status = 200, description = "Up to `limit` (default 50, max 100) top-level messages, oldest first: the newest ones before `before` (or the latest), or with `after` the oldest ones after that id, or with `around` a window of `limit / 2` messages before that id followed by the message itself and newer ones (`around` wins over `after`, which wins over `before`); without read-history access only messages since joining and your own are returned", body = Vec<Message>), (status = 400, description = "Non-numeric id or paging parameter (plain-text framework error)", content_type = "text/plain", body = String), (status = 401, description = "No valid token and guest access is disabled (`Guest access is disabled`)", body = ApiErrorBody), (status = 404, description = "`Not found`: no such channel, a channel you cannot see, or one in a server you have no access to (password-protected without access, or banned); identical responses", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security((), ("bearer" = [])))]
pub(crate) async fn channel_messages(
    State(state): State<AppState>,
    MaybeAuthed(user): MaybeAuthed,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Query(q): Query<PageQuery>,
) -> Result<Json<Vec<Message>>, ApiError> {
    let db = &state.read();
    require_guest_ok(db, user.as_ref()).await?;
    let channel = resolve_channel(
        db,
        id,
        user.as_ref(),
        &Proof::headers(&headers, &state.limits),
    )
    .await?;
    if q.before.is_some() && q.after.is_none() && q.around.is_none() {
        let min_ts = channel.history_floor(db).await?;
        return Ok(Json(
            state
                .replica(async |reader| {
                    read_channel_page(reader, db, &channel, user.as_ref(), &q, &min_ts).await
                })
                .await?,
        ));
    }
    Ok(Json(read_channel(db, &channel, user.as_ref(), &q).await?))
}

pub(crate) async fn read_channel(
    db: &Db,
    channel: &super::access::ResolvedChannel,
    user: Option<&User>,
    q: &PageQuery,
) -> Result<Vec<Message>, ApiError> {
    let min_ts = channel.history_floor(db).await?;
    read_channel_page(db, db, channel, user, q, &min_ts).await
}

async fn read_channel_page(
    db: &Db,
    current: &Db,
    channel: &super::access::ResolvedChannel,
    user: Option<&User>,
    q: &PageQuery,
    min_ts: &HistoryFloor,
) -> Result<Vec<Message>, ApiError> {
    let stream = Run::Channel {
        key: channel.key(),
        notices: channel.shows_membership_notices(),
    };
    let mut msgs = page(user, db, current, stream, q, min_ts).await?;
    attach_reactions(current, &mut msgs, user).await?;
    crate::api::polls::personalize(current, &mut msgs, user).await?;
    Ok(msgs)
}

/// Post a channel message
///
/// Posts a top-level message with an optional attachment (an uploaded file with `media_id` or a
/// P2P file with `p2p`). Requires a bearer token. The profanity filter checks the text when it is
/// on. In server channels, needs membership and the channel's Send messages permission; a file
/// also needs Attach files and a poll Create polls, and without Embed links the message gets no
/// link previews. With slow mode, members without Bypass slow mode in the channel wait
/// `slowmode_seconds` between messages in the channel (thread replies count). Closing member
/// posts refuses a new message or reply with 403, reason `off_channel`, control `member_posts`.
/// Voice channels take no messages. Emits `message` to clients in
/// the server that can see the channel. If the text has links, `embeds_resolved` follows when the
/// previews are fetched. Each `@username` outside code pings that user if they are a member who
/// can see the channel (at most 20 users, not yourself). The ping is stored for
/// `GET /api/v1/unreads` and sent as a `ping` event. `reply_to` quotes a top-level message of the
/// channel. With `mention_reply` (default), its author gets one `reply` ping instead. With
/// `forward_of`, the message is a copy of a message you can read (see `SendReq`). Forwards never
/// ping. Quotes require Replies at the destination. Copies require Forwarding at both the
/// source and the destination. General rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/channels/{id}/messages", tag = "Messages", params(("id" = i64, Path, description = "Channel id")), request_body = SendReq, responses((status = 200, description = "The posted message; link previews arrive later as an `embeds_resolved` WebSocket event", body = Message), (status = 400, description = "Blocked by the profanity filter (text or the file name of a server upload; P2P file names are never checked), voice channel, text over `limits.message_chars` characters (by default 4000, `MESSAGE_MAX_CHARS`), empty message without attachment, both `media_id` and `p2p`, unknown or already attached `media_id`, an invalid `p2p` attachment, a `reply_to` you cannot reply to (`Cannot reply to that message`), or a `forward_of` you cannot forward (`Cannot forward that message`); both are the same for ids that do not exist. A non-numeric id, malformed JSON or a missing `Content-Type` give plain-text 400/415 framework errors", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 403, description = "Not a member of the channel's server, no permission to send in the channel (or to attach files, create polls or start a thread there, for a message that does), or `media_id` was uploaded by someone else, or that kind of attachment is turned off (`File uploads are turned off on this server`, `P2P attachments are turned off on this server`, or `Attachments are turned off on this server` when both are off), or files are turned off in the channel's server (`Files are turned off in this server`, reason `off_server`, control `attachments`)", body = ApiErrorBody), (status = 404, description = "`Not found`: no such channel, a channel you cannot see, or one in a server you have no access to (password-protected without access, or banned); identical responses", body = ApiErrorBody), (status = 422, description = "The body is not valid for this schema (plain-text framework error)", content_type = "text/plain", body = String), (status = 429, description = "Slow mode: the channel has `slowmode_seconds` and you posted in it (including thread replies) less than that long ago; JSON `Slow mode: wait Ns`. Or too many requests in the general bucket (`Too Many Requests! Wait for Ns`). Or `Sending too fast, try again in a moment` (JSON, reason `rate`, with `Retry-After`): more messages from your account than `MESSAGE_RATE_BURST` at once (by default 100) or `MESSAGE_RATE_PER_MINUTE` a minute after that (by default 2400), counted across copies when `REDIS_URL` is set", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn send_channel_message(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Authed(user): Authed,
    Json(req): Json<SendReq>,
) -> Result<Json<Message>, ApiError> {
    let usage = if req.e2ee.is_some() {
        crate::api::oauth::scope_map::Use::EncryptedChannel
    } else {
        crate::api::oauth::scope_map::Use::Default
    };
    user.principal.require("send_channel_message", usage)?;
    send_to(&state, &user, SendTo::Channel(id), req, None)
        .await
        .map(Json)
}

/// List thread replies
///
/// Returns the replies to a top-level channel or DM message, oldest first, with link previews.
/// For a channel root, access is checked on its channel exactly as for
/// `GET /api/v1/channels/{id}/messages` (guests allowed when guest access is on,
/// password-protected servers, bans, channel view and read-history permissions); for a DM root,
/// as for `GET /api/v1/dms/{id}/messages`. General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/messages/{id}/thread", tag = "Threads", params(("id" = i64, Path, description = "Id of the thread's root message"), PageQuery), responses((status = 200, description = "Up to `limit` (default 50, max 100) thread replies, oldest first, paged with `before`, `after` or `around` like channel messages; without read-history access only replies since joining and your own are returned", body = Vec<Message>), (status = 400, description = "The message is itself a thread reply, a call log or a notice (`Threads only start on top-level messages`). A non-numeric id or paging parameter gives a plain-text 400", body = ApiErrorBody), (status = 401, description = "No valid token and guest access is disabled (`Guest access is disabled`)", body = ApiErrorBody), (status = 404, description = "`Not found`: no such message, its author's account is being deleted, or you cannot read it (hidden channel, before your join without read history, a server you have no access to, or a DM you are not in); identical responses", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security((), ("bearer" = [])))]
pub(crate) async fn thread_messages(
    State(state): State<AppState>,
    MaybeAuthed(user): MaybeAuthed,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Query(q): Query<PageQuery>,
) -> Result<Json<Vec<Message>>, ApiError> {
    let db = &state.read();
    require_guest_ok(db, user.as_ref()).await?;
    let root = resolve_message(
        db,
        id,
        user.as_ref(),
        &Proof::headers(&headers, &state.limits),
    )
    .await?;
    if let Some(viewer) = user.as_ref() {
        viewer.principal.at_message("thread_messages", &root)?;
    }
    let min_ts = match root.thread_home()? {
        ThreadHome::Channel(channel) => channel.history_floor(db).await?,
        ThreadHome::Dm { id: dm, users: _ } => {
            let viewer = user.as_ref().ok_or_else(crate::api::access::not_found)?;
            resolve_dm(db, dm, viewer).await?;
            HistoryFloor::NONE
        }
    };
    let mut msgs = page(user.as_ref(), db, db, Run::Thread(root.key()), &q, &min_ts).await?;
    attach_reactions(db, &mut msgs, user.as_ref()).await?;
    crate::api::polls::personalize(db, &mut msgs, user.as_ref()).await?;
    Ok(Json(msgs))
}

/// Reply in a thread
///
/// Posts a reply to a top-level channel or DM message and starts the thread if needed. The reply
/// is in the channel or DM of the root and has `thread_root_id` set. Requires a bearer token. In
/// a channel, the profanity filter checks the text when it is on, and it needs membership and
/// the channel's Send messages permission, and the first reply of a thread also its Start threads
/// permission; a file also needs Attach files and a poll Create polls, and without Embed links the
/// reply gets no link previews. In a DM, it needs being a participant while neither blocked the
/// other. Threads must be on in this channel or DM. Existing threads stay readable when off.
/// DM text is not checked by the profanity filter. With slow mode, members without
/// Bypass slow mode in the channel wait `slowmode_seconds` between messages in the channel
/// (thread replies count). Emits `message` to clients in the server that can see the channel, or
/// to both DM participants. If the text has links, `embeds_resolved` follows when the previews are
/// fetched. Each `@username` outside code pings that user if they are a member who can see the
/// channel, or the other DM participant (at most 20 users, not yourself). The ping is stored for
/// `GET /api/v1/unreads` and sent as a `ping` event. `reply_to` can quote the root or another
/// reply of the thread. With `mention_reply` (default), its author gets a `reply` ping instead of
/// a mention ping. With `forward_of`, the reply is a copy of a message you can read (see
/// `SendReq`) and pings nobody. Quotes require Replies at the destination. Forwarded copies
/// require Forwarding at both their source and their destination. General rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/messages/{id}/thread", tag = "Threads", params(("id" = i64, Path, description = "Id of the thread's root message")), request_body = SendReq, responses((status = 200, description = "The posted thread reply; link previews arrive later as an `embeds_resolved` WebSocket event", body = Message), (status = 400, description = "The root is itself a reply, a call log or a notice (`Threads only start on top-level messages`), blocked by the profanity filter (text or the file name of a server upload; P2P file names are never checked), text over `limits.message_chars` characters (by default 4000, `MESSAGE_MAX_CHARS`), empty message without attachment, both `media_id` and `p2p`, unknown or already attached `media_id`, an invalid `p2p` attachment, a `reply_to` you cannot reply to (`Cannot reply to that message`), or a `forward_of` you cannot forward (`Cannot forward that message`); both are the same for ids that do not exist. A non-numeric id, malformed JSON or a missing `Content-Type` give plain-text 400/415 framework errors", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 403, description = "Threads are turned off in the server or channel, or Not a member of the server, no permission to send in the channel, or `media_id` was uploaded by someone else, or that kind of attachment is turned off (`File uploads are turned off on this server`, `P2P attachments are turned off on this server`, or `Attachments are turned off on this server` when both are off), or files are turned off in the server (`Files are turned off in this server`, reason `off_server`, control `attachments`), or a block between the DM participants (`This user is not accepting messages from you.` for the blocked side, `You blocked this user. Unblock them to send messages.` for the blocker)", body = ApiErrorBody), (status = 404, description = "Threads are turned off on this site or in DMs (reason `off_site`), or `Not found`: no such message, its author's account is being deleted, or you cannot read it (hidden channel, before your join without read history, a server you have no access to, or a DM you are not in); identical responses", body = ApiErrorBody), (status = 422, description = "The body is not valid for this schema (plain-text framework error)", content_type = "text/plain", body = String), (status = 429, description = "Slow mode: the channel has `slowmode_seconds` and you posted in it (including thread replies) less than that long ago; JSON `Slow mode: wait Ns`. Or too many requests in the general bucket (`Too Many Requests! Wait for Ns`). Or `Sending too fast, try again in a moment` (JSON, reason `rate`, with `Retry-After`): more messages from your account than `MESSAGE_RATE_BURST` at once (by default 100) or `MESSAGE_RATE_PER_MINUTE` a minute after that (by default 2400), counted across copies when `REDIS_URL` is set", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn send_thread_message(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Authed(user): Authed,
    Json(req): Json<SendReq>,
) -> Result<Json<Message>, ApiError> {
    send_to(&state, &user, SendTo::Thread(id), req, None)
        .await
        .map(Json)
}

/// List DM messages
///
/// Returns the top-level messages of a direct-message conversation, oldest first, with link
/// previews. Thread replies are not included (see `reply_count`). Requires a bearer token and
/// being one of the two participants. General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/dms/{id}/messages", tag = "Direct messages", params(("id" = i64, Path, description = "DM conversation id"), PageQuery), responses((status = 200, description = "Up to `limit` (default 50, max 100) top-level DM messages, oldest first, paged with `before`, `after` or `around` like channel messages", body = Vec<Message>), (status = 400, description = "Non-numeric id or paging parameter (plain-text framework error)", content_type = "text/plain", body = String), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: no such DM, you are not a participant, or a participant's account is being deleted; identical responses", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn dm_messages(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Authed(user): Authed,
    Query(q): Query<PageQuery>,
) -> Result<Json<Vec<Message>>, ApiError> {
    let db = &state.read();
    let dm = resolve_dm(db, id, &user).await?;
    let read = async |reader: &Db| {
        let mut msgs = page(
            Some(&user),
            reader,
            db,
            Run::Dm(dm.key()),
            &q,
            &HistoryFloor::NONE,
        )
        .await?;
        attach_reactions(db, &mut msgs, Some(&user)).await?;
        crate::api::polls::personalize(db, &mut msgs, Some(&user)).await?;
        Ok(Json(msgs))
    };
    if q.before.is_some() && q.after.is_none() && q.around.is_none() {
        state.replica(read).await
    } else {
        read(db).await
    }
}

/// Send a DM message
///
/// Posts a message, optionally with one attachment, in a direct-message conversation.
/// Requires a bearer token and being one of the two participants. Unlike server channels,
/// DM text and attachment names are not checked by the profanity filter and there is no slow
/// mode. Emits `message` to both participants; when the text has links, `embeds_resolved`
/// follows once previews are fetched. `@username` of the other participant pings them (`ping`
/// event). `reply_to` may quote a message of the same conversation; with `mention_reply`
/// (default) its author gets a `reply` ping instead. With `forward_of` the message is a copy
/// of a message you can read (see `SendReq`) and pings nobody. Quotes require Replies at the
/// destination. Copies require Forwarding at both the source and the destination. General
/// rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/dms/{id}/messages", tag = "Direct messages", operation_id = "send_dm_message", params(("id" = i64, Path, description = "DM conversation id")), request_body = SendReq, responses((status = 200, description = "The posted DM message; link previews arrive later as an `embeds_resolved` WebSocket event", body = Message), (status = 400, description = "With `e2ee`: `Invalid envelope`, `Timer mismatch`, `Register this device first`, or a body with text, a poll, a forward, embeds or an attachment. With `expires_in`: `Pick a timer from the list`, `Timer mismatch` (not the timer of `e2ee`) or `A forward can't set its own timer`. Text over `limits.message_chars` characters (by default 4000, `MESSAGE_MAX_CHARS`), empty message without attachment, both `media_id` and `p2p`, unknown or already attached `media_id`, an invalid `p2p` attachment, a `reply_to` you cannot reply to (`Cannot reply to that message`), or a `forward_of` you cannot forward (`Cannot forward that message`); both are the same for ids that do not exist. A non-numeric id, malformed JSON or a missing `Content-Type` give plain-text 400/415 framework errors", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 403, description = "`media_id` was uploaded by someone else, or that kind of attachment is turned off (`File uploads are turned off on this server`, `P2P attachments are turned off on this server`, or `Attachments are turned off on this server` when both are off), or a block between the DM participants (`This user is not accepting messages from you.` for the blocked side, `You blocked this user. Unblock them to send messages.` for the blocker)", body = ApiErrorBody), (status = 404, description = "`Not found`: no such DM, you are not a participant, or a participant's account is being deleted; identical responses. With `e2ee`, also while the site's `e2ee` switch is off", body = ApiErrorBody), (status = 409, description = "With `e2ee` (reason `encryption`): `Stale epoch` (control `stale_epoch`, the group's `epoch`), `Removal pending` (control `removal_pending`, the committing `device`), `Waiting for the other side` (control `peer_pending` or `peer_no_keypackage`), or `Set up encryption first` (control `no_group`)", body = ApiErrorBody), (status = 422, description = "The body is not valid for this schema (plain-text framework error)", content_type = "text/plain", body = String), (status = 429, description = "Too many requests in the general bucket. Or `Sending too fast, try again in a moment` (JSON, reason `rate`, with `Retry-After`): more messages from your account than `MESSAGE_RATE_BURST` at once (by default 100) or `MESSAGE_RATE_PER_MINUTE` a minute after that (by default 2400), counted across copies when `REDIS_URL` is set", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn send_dm(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Authed(user): Authed,
    headers: HeaderMap,
    Json(req): Json<SendReq>,
) -> Result<Json<Message>, ApiError> {
    let usage = if req.e2ee.is_some() {
        crate::api::oauth::scope_map::Use::EncryptedDm
    } else {
        crate::api::oauth::scope_map::Use::Default
    };
    user.principal.require("send_dm_message", usage)?;
    match req.e2ee.is_some() {
        true => send_sealed_dm(&state, &user, &headers, id, req).await,
        false => send_to(&state, &user, SendTo::Dm(id), req, None).await,
    }
    .map(Json)
}

/// Where a plain forward goes: one channel or one DM.
#[derive(Deserialize, ToSchema)]
pub struct PlainTarget {
    /// A channel to post in.
    #[serde(default)]
    pub(crate) channel_id: Option<i64>,
    /// A DM to post in.
    #[serde(default)]
    pub(crate) dm_id: Option<i64>,
}

/// A plain copy of an end-to-end encrypted message, with its text revealed.
#[derive(Deserialize, ToSchema)]
pub struct ForwardPlain {
    /// Where the copy goes: exactly one of `channel_id` and `dm_id`.
    pub(crate) target: PlainTarget,
    /// The opened plaintext `u32(len) || inner || signature`, base64url without padding.
    pub(crate) inner: String,
    /// The franking key inside it, base64url without padding.
    pub(crate) fk: String,
    /// The message's file, decrypted and uploaded again by the caller as a plain upload
    /// (`POST /api/v1/media`); left out for none.
    #[serde(default)]
    pub(crate) media_id: Option<String>,
}

/// Forward an encrypted message as plain text
///
/// Posts a plain copy of an end-to-end encrypted message the caller can read into a DM or a
/// channel of a server without end-to-end encryption. The caller reveals the message's signed
/// plaintext and franking key; the server checks them against the commitment stored with the
/// message and the author device's signature, then posts the revealed text as a forward naming
/// the verified author and time. The file isn't copied: the caller decrypts it, uploads it
/// again and names that upload in `media_id`. Otherwise as a forward with
/// `forward_of`: Forwarding at both ends, the destination's send rules, no pings, the message
/// rate.
#[utoipa::path(post, path = "/api/v1/messages/{id}/forward_plain", tag = "End-to-end encryption", operation_id = "e2ee_forward_plain", params(("id" = i64, Path, description = "Id of the encrypted message")), request_body = ForwardPlain, responses((status = 200, description = "The posted copy", body = Message), (status = 400, description = "`Can't verify that message` (the plaintext, key, commitment or signature don't match, or it names another sender), `That message isn't end-to-end encrypted`, `Forward it encrypted here` (a server with end-to-end encryption), `Pick one channel or DM`, or `Cannot forward that message`", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 403, description = "The destination's send rules refuse it", body = ApiErrorBody), (status = 404, description = "`Not found`: no such message or destination, or you cannot read or write there; identical responses. Also while the site's `e2ee` switch is off", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket, or `Sending too fast, try again in a moment`", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn forward_plain(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Authed(user): Authed,
    Json(req): Json<ForwardPlain>,
) -> Result<Json<Message>, ApiError> {
    let db = &state.db;
    let ForwardPlain {
        target: PlainTarget { channel_id, dm_id },
        inner,
        fk,
        media_id,
    } = req;
    let to = match (channel_id, dm_id) {
        (Some(channel), None) => SendTo::Channel(channel),
        (None, Some(dm)) => SendTo::Dm(dm),
        (_, _) => return Err(ApiError::invalid("Pick one channel or DM", "target")),
    };
    let source = resolve_message(db, id, Some(&user), &Proof::none()).await?;
    crate::e2ee::require_on(db).await?;
    let revealed = crate::e2ee::frank::reveal(db, &source, &inner, &fk).await?;
    let mut send = SendReq::text(String::new(), None);
    send.forward_of = Some(id);
    send.media_id = media_id;
    Box::pin(send_carrying(
        &state,
        &user,
        to,
        send,
        None,
        Carried::Revealed(revealed),
        None,
    ))
    .await
    .map(Json)
}

/// `send_dm` for a plain message.
#[cfg(test)]
pub(crate) async fn send_dm_message(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Authed(user): Authed,
    Json(req): Json<SendReq>,
) -> Result<Json<Message>, ApiError> {
    send_to(&state, &user, SendTo::Dm(id), req, None)
        .await
        .map(Json)
}

/// Sends the end-to-end encrypted message `req` to DM `id`: the access gate, then the
/// envelope's checks, then the usual send with the placeholder as its text.
async fn send_sealed_dm(
    state: &AppState,
    user: &User,
    headers: &HeaderMap,
    id: i64,
    mut req: SendReq,
) -> Result<Message, ApiError> {
    let db = &state.db;
    let write = resolve_dm(db, id, user).await?.writable(db).await?;
    let token = crate::api::bearer_token(headers).unwrap_or_default();
    let device = crate::api::e2ee::E2eeDevice::sender(db, user, token).await?;
    let peer = write
        .users()
        .iter()
        .find(|u| **u != user.username)
        .cloned()
        .unwrap_or_else(|| user.username.clone());
    let Some(send) = req.e2ee.take() else {
        return Err(ApiError::invalid("Missing e2ee", "e2ee"));
    };
    let sealed =
        crate::api::e2ee::send::check(state, id, &peer, &device, &send, state.clock.unix()).await?;
    let clear = req.content.is_empty()
        && req.poll.is_none()
        && req.forward_of.is_none()
        && req.embeds.is_empty()
        && req.media_alt.is_none()
        && req.media_spoiler != Some(true);
    if !clear {
        return Err(ApiError::invalid(
            "An encrypted message carries everything in its envelope",
            "e2ee",
        ));
    }
    req.content = crate::e2ee::content::PLACEHOLDER.to_string();
    let settings = author_settings(db, &user.username, req.media_id.is_some()).await?;
    let switches = write.switches(&settings);
    Box::pin(deliver(
        state,
        user,
        req,
        Dest::Dm(write),
        &settings,
        &switches,
        None,
        Carried::Sealed(&sealed),
        None,
    ))
    .await
}

/// Delete a message
///
/// Permanently deletes a channel, thread or DM message; deleting a thread root also deletes
/// its replies. Pings on the deleted messages are removed; each affected user gets
/// `ping_count` with the scope's new unseen count. Requires a bearer token. The author may
/// always delete their own message; in servers, members with the Manage messages permission in
/// the channel may delete the messages of anyone they rank above (see `Role.position`). Emits
/// `message_deleted` (with `thread_root_id` for replies) to clients in the server that can see
/// the channel, or to both DM participants. General rate-limit bucket.
#[utoipa::path(delete, path = "/api/v1/messages/{id}", tag = "Messages", params(("id" = i64, Path, description = "Message id")), responses((status = 200, description = "Deleted; body `{\"ok\": true}`", body = OkResp), (status = 400, description = "Non-numeric id (plain-text framework error)", content_type = "text/plain", body = String), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 403, description = "Not the author, and no Manage messages permission in the channel or no rank above the author (in DMs only the author may delete)", body = ApiErrorBody), (status = 404, description = "`Not found`: no such message, its author's account is being deleted, or you cannot read it (hidden channel, before your join without read history, a server you have no access to, or a DM you are not in); identical responses", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn delete_message(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Authed(user): Authed,
) -> Result<Json<OkResp>, ApiError> {
    let message = resolve_message(&state.db, id, Some(&user), &Proof::none()).await?;
    let right = user
        .removal("delete_message", &message)?
        .message()
        .delete_right(&state.db)
        .await?;
    let audit = moderated(&state.db, id, &message, &user, true).await?;
    let scope = message.scope();
    let pinged = pinged_by(&state.db, id).await?;
    let mut tx = state.db.begin().await?;
    if let Some(channel) = scope.channel_id() {
        let by = match scope.author() == user.username {
            true => crate::automations::produce::DeletedBy::Author,
            false => crate::automations::produce::DeletedBy::Member(&user.username),
        };
        Box::pin(crate::automations::produce::message_deleted(
            &mut tx,
            &state,
            channel,
            id,
            scope.author(),
            by,
        ))
        .await?;
    }
    if let Some(channel) = scope.channel_id() {
        Box::pin(crate::fed::rooms::redact(
            &state,
            &mut tx,
            channel,
            id,
            &user.username,
        ))
        .await?;
    }
    #[cfg(feature = "server-plugins")]
    let plugin = crate::server_plugins::actions::deletion(
        &state,
        &mut tx,
        &user,
        &right,
        audit.as_ref().map(|(_, actor, _)| actor),
    )
    .await?;
    crate::db::messages::delete(&mut tx, right).await?;
    if let Some((server, actor, channel)) = audit {
        audit::record(
            &mut tx,
            audit::message_entry(
                &server,
                &actor,
                audit::Action::MessageDelete,
                id,
                scope.author(),
                &channel,
            ),
        )
        .await?;
    }
    tx.commit().await?;
    #[cfg(feature = "server-plugins")]
    if let Some(deletion) = plugin {
        deletion.committed();
    }
    announce_counts(&state, pinged).await;
    let msg = scope;
    let (channel_id, dm_id, thread_root_id, kind, server, dm_users) = (
        msg.channel_id(),
        msg.dm_id(),
        msg.thread_root_id(),
        msg.kind().to_string(),
        msg.server().map(str::to_string),
        msg.dm_users().map(<[String]>::to_vec),
    );
    state.hub.broadcast(WsEvent::MessageDeleted {
        at: crate::ws::At {
            server,
            channel_id,
            dm_id,
            dm_users,
        },
        id,
        thread_root_id,
        notice: Some(crate::api::access::is_membership_notice(&kind)),
    });
    Ok(ok())
}

/// Deletes message `id` of `delete`'s member in a channel of its server, as `delete_message`
/// deletes another member's message: the `message_deleted` trigger, the row, its audit entry,
/// the ping counts and the event. False when no such message is there any more.
pub(crate) async fn delete_moderated(
    state: &AppState,
    delete: &crate::api::access::grants::Acting<crate::api::access::grants::DeleteMessages>,
    id: i64,
) -> Result<bool, ApiError> {
    let Some(row) = sqlx::query("SELECT channel_id, thread_root_id, kind FROM messages WHERE id = $1 AND author = $2 AND channel_id IN (SELECT id FROM channels WHERE server = $3)")
        .bind(id)
        .bind(delete.target())
        .bind(delete.server())
        .fetch_optional(&state.db)
        .await?
    else {
        return Ok(false);
    };
    let (channel, thread_root_id, kind): (i64, Option<i64>, String) =
        (row.try_get(0)?, row.try_get(1)?, row.try_get(2)?);
    let Some(place) = audit::channel_ref(&state.db, channel).await? else {
        return Ok(false);
    };
    let pinged = pinged_by(&state.db, id).await?;
    let by = delete.actor().by();
    let mut tx = state.db.begin().await?;
    // An automated deletion carries no member signature or device seal.
    crate::db::lock_server(&mut tx, delete.server()).await?;
    if crate::fed::rooms::frozen(&mut tx, delete.server()).await? {
        return Err(ApiError::conflict(
            StatusCode::CONFLICT,
            "Automated message deletion is unavailable in shared servers.",
        ));
    }
    Box::pin(crate::automations::produce::message_deleted(
        &mut tx,
        state,
        channel,
        id,
        delete.target(),
        match &by {
            Some(by) => crate::automations::produce::DeletedBy::Member(by),
            None => crate::automations::produce::DeletedBy::Staff,
        },
    ))
    .await?;
    if !crate::db::messages::delete_of(&mut tx, delete, id).await? {
        return Ok(false);
    }
    audit::record(
        &mut tx,
        audit::message_entry(
            delete.server(),
            delete.actor(),
            audit::Action::MessageDelete,
            id,
            delete.target(),
            &place,
        ),
    )
    .await?;
    tx.commit().await?;
    announce_counts(state, pinged).await;
    state.hub.broadcast(WsEvent::MessageDeleted {
        at: crate::ws::At {
            server: Some(delete.server().to_string()),
            channel_id: Some(channel),
            dm_id: None,
            dm_users: None,
        },
        id,
        thread_root_id,
        notice: Some(crate::api::access::is_membership_notice(&kind)),
    });
    Ok(true)
}

/// The audit log context of a moderator acting on a channel message: the server, the actor and
/// the channel. `None` for DMs, and for your own messages when `others_only`.
/// `others_only` is set for deletes (checked like `require_can_delete`), unset for pins (checked
/// like `pin_gate`); a site admin who passes only through instance powers is the unnamed staff.
pub(crate) async fn moderated(
    db: &Db,
    id: i64,
    message: &ResolvedMessage,
    user: &User,
    others_only: bool,
) -> Result<Option<(String, audit::Actor, audit::ChannelRef)>, ApiError> {
    let Some(channel) = message.channel() else {
        return Ok(None);
    };
    if others_only && message.scope().author() == user.username {
        return Ok(None);
    }
    let Some(found) = audit::channel_ref(db, channel.id()).await? else {
        return Ok(None);
    };
    let server = channel.server();
    let bypassed = match server.as_member().as_ref().and_then(|m| m.viewer()) {
        Some(member) => match resolve_message(db, id, Some(member), &Proof::none()).await {
            Ok(m) => match others_only {
                true => m.delete_right(db).await.is_err(),
                false => m.unpin_right(db).await.is_err(),
            },
            Err(_) => true,
        },
        None => false,
    };
    let actor = server.channel_actor(bypassed);
    Ok(Some((server.name().to_string(), actor, found)))
}

/// Changes to message content or generated preview visibility.
#[derive(Deserialize, ToSchema)]
pub struct EditReq {
    /// The new text, at most `limits.message_chars` characters (Unicode code points; by default
    /// 4000, `MESSAGE_MAX_CHARS`). It may only be blank when
    /// the message has an attachment.
    #[schema(example = "Hello again")]
    content: Option<String>,
    /// New description of the attached image (see `media_alt` of `POST /api/v1/channels/{id}/messages`);
    /// `null` or blank removes it, omit to keep it. Needs an attachment.
    #[serde(default, deserialize_with = "crate::api::auth::present")]
    #[schema(value_type = Option<String>, example = "A cat asleep on a red mat")]
    media_alt: Option<Option<String>>,
    /// New rich embeds, replacing the message's own (checked like `embeds` of
    /// `POST /api/v1/channels/{id}/messages`); `[]` removes them, omit to keep them.
    #[serde(default)]
    embeds: Option<Vec<RichEmbed>>,
    /// Hide or restore only the link previews. Send this field by itself. Restoring them is
    /// restricted to the author. Changing their visibility keeps the text and edit time.
    #[serde(default)]
    embeds_hidden: Option<bool>,
    /// The new text of an end-to-end encrypted message, sealed like the message with its
    /// timer. Send this field by itself; an encrypted message takes no other edit, and a plain
    /// one takes none of these.
    #[serde(default)]
    e2ee: Option<crate::api::e2ee::annotations::SealedEdit>,
}

/// Edit a message
///
/// Replaces the text of your own message, with `media_alt` the description of its image and
/// with `embeds` its rich embeds, and sets `edited_at`. Changing text needs message edits
/// enabled at the site and in the destination. Image descriptions can be changed independently.
/// Send `embeds_hidden` by itself to hide or show generated link previews. Hiding requires the
/// right to delete the message. Showing them requires the author's edit rights. Requires a bearer
/// token. Only the author may change the text, only on `user` messages (not call logs), and only
/// while the author can still send there: in server channels, membership and the send permission (slow mode does not
/// apply); in DMs, being a participant. The text is checked like a new message (length, blank
/// text without attachment or embeds, profanity filter in server channels); new embeds need
/// Embed links in server channels and are refused in text-only channels. The same text again
/// changes nothing. Edits never ping and keep the reply quote, reactions and attachment. If the links
/// change, old link previews are removed and new ones are fetched. In server channels, clients
/// that can see the channel get a `message_updated` stub without content (`id`,
/// `thread_root_id`, `edited_at`, `stub: true`; sent again when new previews are stored). They
/// read the message again through the message list (`around=id`), which applies the
/// read-history rules. In DMs, both participants get `message_updated` with the full message, and
/// new previews as `embeds_resolved`. General rate-limit bucket.
#[utoipa::path(patch, path = "/api/v1/messages/{id}", tag = "Messages", operation_id = "edit_message", params(("id" = i64, Path, description = "Message id")), request_body = EditReq, responses((status = 200, description = "The edited message", body = Message), (status = 400, description = "With `e2ee`: `Plain messages can't be edited into encrypted ones`, `Invalid envelope`, `Timer mismatch` or `Register this device first`; without it on an encrypted message, `This space is end-to-end encrypted. Update the app to post here.`. Blocked by the profanity filter, text over `limits.message_chars` characters (by default 4000, `MESSAGE_MAX_CHARS`), blank text on a message without attachment or embeds (`Message is empty`), invalid embeds (`reason.field` `embeds`), embeds in a text-only channel (`This channel only accepts text`), or not a user message (`Cannot edit this message`). A non-numeric id, malformed JSON or a missing `Content-Type` give plain-text 400/415 framework errors", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 403, description = "Not your message (`You can only edit your own messages`), no longer a member of the server, or no permission to send in the channel, new embeds without Embed links (`No permission to embed links in this channel`), or a block between the DM participants (`This user is not accepting messages from you.` for the blocked side, `You blocked this user. Unblock them to send messages.` for the blocker). A changed message body also returns this status when the server or channel disables message edits (reason `off_server` or `off_channel`, control `edits`).", body = ApiErrorBody), (status = 404, description = "`Not found`: no such message, its author's account is being deleted, or you cannot read it (hidden channel, before your join without read history, a server you have no access to, or a DM you are not in); identical responses. A changed body when the site disables edits returns reason `off_site` and control `edits`.", body = ApiErrorBody), (status = 409, description = "The rich embeds changed during the edit. Retry with the current message", body = ApiErrorBody), (status = 422, description = "The body is not valid for this schema (plain-text framework error)", content_type = "text/plain", body = String), (status = 429, description = "Too many requests in the general bucket, or `Too many attempts. Try again later` (JSON) after more than 30 reactions, pins and edits in 10 seconds", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn edit(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Authed(user): Authed,
    headers: HeaderMap,
    Json(mut req): Json<EditReq>,
) -> Result<Json<Message>, ApiError> {
    match req.e2ee.take() {
        Some(sealed) => {
            let others = req.content.is_some()
                || req.media_alt.is_some()
                || req.embeds.is_some()
                || req.embeds_hidden.is_some();
            if others {
                return Err(ApiError::invalid(
                    "An encrypted edit carries everything in its envelope",
                    "e2ee",
                ));
            }
            Box::pin(crate::api::e2ee::annotations::edit(
                &state, &user, &headers, id, sealed,
            ))
            .await
            .map(Json)
        }
        None => {
            Box::pin(edit_message(
                State(state),
                Path(id),
                Authed(user),
                Json(req),
            ))
            .await
        }
    }
}

/// `edit` of a plain message.
pub(crate) async fn edit_message(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Authed(user): Authed,
    Json(req): Json<EditReq>,
) -> Result<Json<Message>, ApiError> {
    let message = resolve_message(&state.db, id, Some(&user), &Proof::none()).await?;
    let message = user.edit_target(&message, false)?.message();
    edit_plain(state, user, message, req, None).await
}

/// A forum contribution grants access to the opening text alone. All text
/// checks and publication still go through the ordinary message editor.
pub(super) async fn edit_wiki(
    state: &AppState,
    write: &super::forum::wiki::Write<'_>,
    content: String,
) -> Result<Json<Message>, ApiError> {
    let req = EditReq {
        content: Some(content),
        media_alt: None,
        embeds: None,
        embeds_hidden: None,
        e2ee: None,
    };
    edit_plain(
        state.clone(),
        write.user.clone(),
        write.root,
        req,
        Some(write),
    )
    .await
}

async fn edit_plain(
    state: AppState,
    user: User,
    message: &ResolvedMessage,
    req: EditReq,
    wiki: Option<&super::forum::wiki::Write<'_>>,
) -> Result<Json<Message>, ApiError> {
    let id = message.scope().id();
    let EditReq {
        content,
        media_alt,
        embeds: new_cards,
        embeds_hidden,
        e2ee: _,
    } = req;
    if let Some(hidden) = embeds_hidden {
        if content.is_some() || media_alt.is_some() || new_cards.is_some() {
            return Err(ApiError::invalid(
                "Change preview visibility separately",
                "embeds_hidden",
            ));
        }
        set_preview_visibility(&state, message, hidden).await?;
        return edited_for(&state, &user, message).await;
    }
    let media_removed = if let Some(write) = wiki {
        write.media_removed
    } else {
        let right = message.edit_right(&state.db).await?;
        let row = crate::db::messages::edit_facts(&state.db, &right)
            .await?
            .ok_or_else(crate::api::access::not_found)?;
        if row.try_get::<String, _>(0)? != "user" || row.try_get::<Option<i64>, _>(2)?.is_some() {
            return Err(ApiError::invalid("Cannot edit this message", "id"));
        }
        row.try_get(1)?
    };
    let content =
        content.ok_or_else(|| ApiError::invalid("Message text is required", "content"))?;
    let stored = {
        let mut conn = state.db.acquire().await?;
        crate::api::seal::stored_parts(crate::db::ring(&state.db), &mut conn, id).await?
    };
    let (old, old_alt, old_cards) = match stored {
        Some((_, _, Opened { parts, unreadable })) if !unreadable => (
            parts.content,
            parts.alt,
            Cards::stored(parts.embeds.as_deref()),
        ),
        Some(_) => return Err(ApiError::invalid("Cannot edit this message", "id")),
        None => return Err(crate::api::access::not_found()),
    };
    let rights = match message.channel() {
        Some(channel) => Some(channel.member_rights(&state.db).await?),
        None => None,
    };
    let settings = author_settings(&state.db, &user.username, false).await?;
    let switches = message.channel().map_or_else(
        || Switches::site(&settings),
        |channel| channel.switches(&settings),
    );
    let body = switches.with::<fs::Edits, _>((content != old).then_some(content.as_str()))?;
    let max = super::access_profiles::account_limit(
        &mut *state.db.acquire().await?,
        &user.username,
        rchat_access_policy::Limit::Message,
        state.limits.message_max_chars as i64,
    )
    .await?;
    let attached = message.scope().media_id().is_some() && media_removed == 0;
    #[cfg(feature = "server-plugins")]
    let (content, plugin) = if crate::server_plugins::messages::active(&state)
        && body.is_some()
        && let Some(channel) = message.channel()
        && channel.server().is_member()
        && !channel.staff_view()
    {
        message_length(&content, max)?;
        settings.check_profanity(ProfanityTarget::Messages, &content)?;
        let write = crate::server_plugins::messages::begin(
            &state,
            &user,
            channel,
            &content,
            Some((id, &old)),
        )
        .await?;
        (write.text()?.to_owned(), Some(write))
    } else {
        (content, None)
    };
    #[cfg(feature = "server-plugins")]
    let body = switches.with::<fs::Edits, _>((content != old).then_some(content.as_str()))?;
    let passed = match (&body, message.channel()) {
        (Some((_, text)), Some(channel)) => {
            message_length(text, max)?;
            let sent = guard::Sent {
                server: channel.server().name(),
                channel: channel.id(),
                writer: guard::Writer::Member(&user.username),
                shape: guard::Shape {
                    thread: message.scope().thread_root_id().is_some(),
                    attachments: u32::from(attached),
                    ..guard::Shape::default()
                },
                edit: Some(id),
            };
            let screened = Text::screened(&settings, text.to_string())?;
            Some(Box::pin(guard::message(&state, sent, screened)).await?)
        }
        (Some((_, text)), None) => {
            message_length(text, max)?;
            None
        }
        (None, _) => None,
    };
    let body = body.map(|(on, text)| match &passed {
        Some(passed) => (on, EditText::Guarded(passed)),
        None => (on, EditText::Dm(text)),
    });
    let cards = match new_cards {
        Some(list) if list == old_cards.list() => old_cards.clone(),
        Some(list) => Cards::member(list, rights.as_ref(), &settings, &switches)?,
        None => old_cards.clone(),
    };
    if content.trim().is_empty()
        && !attached
        && cards.is_empty()
        && message.scope().kind() != "poll"
    {
        return Err(ApiError::invalid("Message is empty", "content"));
    }

    let alt = match media_alt {
        Some(_) if !attached => {
            return Err(ApiError::invalid(
                crate::api::alt_text::NOTHING_TO_DESCRIBE,
                "media_alt",
            ));
        }
        Some(text) => crate::api::alt_text::clean_alt(
            &settings,
            text.as_deref(),
            message.channel().is_some(),
        )?,
        None => old_alt.clone(),
    };
    if content != old || alt != old_alt || cards != old_cards || wiki.is_some_and(|w| w.restoring())
    {
        let relink = embeds::extract_urls(&content) != embeds::extract_urls(&old);
        let rich = !cards.is_empty() && cards != old_cards;
        let follow_edit = if message.channel().is_some() {
            super::follows::prepare_edit(&state, id).await?
        } else {
            None
        };
        let edit = Edit {
            follow_edit,
            #[cfg(feature = "server-plugins")]
            plugin: plugin.map(|hook| (hook, old.as_str())),
            id,
            content: body,
            alt: (alt != old_alt).then_some(alt.as_deref()),
            cards,
            expected_cards: old_cards,
            may_embed: rights.as_ref().is_none_or(|held| held.holds(held::EMBED))
                && (!relink || switches.part::<fs::AssetPreviews>().is_some()),
            relink,
            at: state.clock.unix(),
        };
        let ring = crate::db::ring(&state.db);
        let mut write = begin_message_write(
            &state.db,
            message.scope().channel_id(),
            message.scope().dm_id(),
            rchat_content::follows::Writer::Edit,
            rich,
        )
        .await?;
        crate::db::messages::lock(&state.db, &mut write.0, message.key()).await?;
        if (content != old || wiki.is_some())
            && message.scope().thread_root_id().is_none()
            && message
                .channel()
                .is_some_and(|c| c.kind() == ChannelKind::Forum)
        {
            use super::forum::wiki::{Change, record};
            let change = Change::Body {
                old: &old,
                new: &content,
                wiki,
            };
            Box::pin(record(
                &state.db,
                &mut write.0,
                message,
                &user,
                change,
                edit.at,
            ))
            .await?;
        }
        if content != old
            && let Some(channel) = message.scope().channel_id()
        {
            Box::pin(crate::automations::produce::message_edited(
                &mut write.0,
                &state,
                channel,
                id,
                &user.username,
                &old,
            ))
            .await?;
        }
        if let Some(channel) = message.scope().channel_id() {
            Box::pin(crate::fed::rooms::edit(
                &state,
                &mut write.0,
                channel,
                id,
                &user.username,
                &content,
                edit.cards.is_empty(),
            ))
            .await?;
        }
        let text_only = store_edit(write, ring, edit).await?;
        let msg = message.scope();
        let (channel_id, dm_id, server, dm_users) = (
            msg.channel_id(),
            msg.dm_id(),
            msg.server().map(str::to_string),
            msg.dm_users().map(<[String]>::to_vec),
        );
        if relink && !text_only && switches.part::<fs::AssetPreviews>().is_some() {
            embeds::spawn_unfurl(
                &state,
                server.clone(),
                channel_id,
                dm_id,
                dm_users.clone(),
                (id, &content),
                switches.part::<fs::Gifs>(),
            );
        }
        if let Some(updated) = load_broadcast(&state.db, id).await? {
            let update = match server {
                Some(_) => Updated::stub(id, updated.thread_root_id, updated.edited_at),
                None => Updated::full(updated),
            };
            state.hub.broadcast(WsEvent::MessageUpdated {
                server,
                channel_id,
                update,
                dm_users: dm_users.unwrap_or_default(),
            });
        }
    }
    edited_for(&state, &user, message).await
}

async fn set_preview_visibility(
    state: &AppState,
    message: &ResolvedMessage,
    hidden: bool,
) -> Result<(), ApiError> {
    use crate::db::messages::PreviewChange;
    let db = &state.db;
    let change = if hidden {
        PreviewChange::Hide(message.delete_right(db).await?)
    } else {
        PreviewChange::Show(message.edit_right(db).await?)
    };
    let scope = message.scope();
    if scope.kind() != "user" {
        return Err(ApiError::invalid("Cannot edit this message", "id"));
    }
    if !crate::db::messages::change_previews(db, change).await? {
        return Ok(());
    }
    let Some(updated) = load_broadcast(db, scope.id()).await? else {
        return Ok(());
    };
    let server = scope.server().map(str::to_string);
    let users = scope.dm_users().map(<[String]>::to_vec);
    if !hidden && !updated.no_previews && updated.embeds.is_empty() {
        let settings = author_settings(db, scope.author(), false).await?;
        let switches = message
            .channel()
            .map_or_else(|| Switches::site(&settings), |c| c.switches(&settings));
        if switches.part::<fs::AssetPreviews>().is_some() {
            embeds::spawn_unfurl(
                state,
                server.clone(),
                scope.channel_id(),
                scope.dm_id(),
                users.clone(),
                (updated.id, &updated.content),
                switches.part::<fs::Gifs>(),
            );
        }
    }
    let update = if server.is_some() {
        Updated::stub(updated.id, updated.thread_root_id, updated.edited_at)
    } else {
        Updated::full(updated)
    };
    state.hub.broadcast(WsEvent::MessageUpdated {
        server,
        channel_id: scope.channel_id(),
        update,
        dm_users: users.unwrap_or_default(),
    });
    Ok(())
}

async fn edited_for(
    state: &AppState,
    user: &User,
    message: &ResolvedMessage,
) -> Result<Json<Message>, ApiError> {
    let id = message.scope().id();
    let floor = match message.channel() {
        Some(channel) => channel.history_floor(&state.db).await?,
        None => HistoryFloor::NONE,
    };
    let Some(edited) = load_message(&state.db, id, Quotes::Since(&floor)).await? else {
        return Err(crate::api::access::not_found());
    };
    let mut msgs = [edited];
    attach_embeds(&state.db, &mut msgs).await?;
    attach_reactions(&state.db, &mut msgs, Some(user)).await?;
    crate::api::polls::personalize(&state.db, &mut msgs, Some(user)).await?;
    let [edited] = msgs;
    Ok(Json(edited))
}

mod narrow;
mod sealed;
pub(crate) use sealed::forget as forget_sealed;

/// An edit of the message `id`, decided before its transaction begins.
/// An edit's new text: let through by its channel's guards, or written in a DM.
enum EditText<'a> {
    Guarded(&'a guard::Passed),
    Dm(&'a str),
}

impl EditText<'_> {
    fn as_str(&self) -> &str {
        match self {
            EditText::Guarded(passed) => passed.as_str(),
            EditText::Dm(text) => text,
        }
    }
}

struct Edit<'a> {
    follow_edit: Option<(i64, super::follows::Recipients)>,
    #[cfg(feature = "server-plugins")]
    plugin: Option<(crate::server_plugins::messages::Write, &'a str)>,
    id: i64,
    content: Option<(On<'a, fs::Edits>, EditText<'a>)>,
    alt: Option<Option<&'a str>>,
    cards: Cards,
    expected_cards: Cards,
    may_embed: bool,
    relink: bool,
    at: i64,
}

/// Stores `edit` in the transaction of `write` and commits it. The transaction is its only way
/// to the database. Answers whether the message carries no link previews: its channel is text
/// only, or its author may not embed.
async fn store_edit(
    write: (sqlx::Transaction<'static, sqlx::Any>, bool, Option<Writer>),
    ring: std::sync::Arc<crate::crypt::ring::Ring>,
    edit: Edit<'_>,
) -> Result<bool, ApiError> {
    let Edit {
        follow_edit,
        #[cfg(feature = "server-plugins")]
        plugin,
        id,
        content,
        alt,
        cards,
        expected_cards,
        may_embed,
        relink,
        at,
    } = edit;
    let (mut tx, text_only, writer) = write;
    let text_only = text_only || !may_embed;
    let (author, parts) = match crate::api::seal::stored_parts(ring, &mut tx, id).await? {
        Some((_, author, Opened { parts, unreadable })) if !unreadable => (author, parts),
        Some(_) => return Err(ApiError::invalid("Cannot edit this message", "id")),
        None => return Err(crate::api::access::not_found()),
    };
    if Cards::stored(parts.embeds.as_deref()) != expected_cards {
        return Err(crate::api::rich_embeds::cards_changed());
    }
    #[cfg(feature = "server-plugins")]
    if let Some((_, expected)) = &plugin
        && parts.content != *expected
    {
        return Err(ApiError::conflict(
            StatusCode::CONFLICT,
            "The message changed during the edit. Try again.",
        ));
    }
    let mut parts = parts;
    if let Some((_, body)) = content {
        parts.content = body.as_str().to_owned();
    }
    if let Some(alt) = alt {
        parts.alt = alt.map(str::to_owned);
    }
    parts.embeds = cards.stored_form();
    let no_previews = super::seal::edit_parts(
        &mut tx,
        writer.as_ref(),
        id,
        &author,
        &parts,
        super::seal::EditStamp {
            at,
            no_previews: text_only,
            links_changed: relink,
        },
    )
    .await?;
    if let Some((channel, targets)) = follow_edit {
        targets.queue(&mut tx, channel, id, at, true).await?;
    }
    #[cfg(feature = "server-plugins")]
    if let Some((hook, _)) = &plugin {
        hook.current()?;
    }
    tx.commit().await?;
    #[cfg(feature = "server-plugins")]
    if let Some((hook, _)) = plugin {
        hook.committed(id).await;
    }
    Ok(no_previews)
}

enum Bind {
    S(String),
    I(i64),
}

enum Scan {
    All,
    ChannelText,
    Window(i64, i64),
    Rows(Vec<i64>),
    /// The encrypted messages of some channels with ids from `lo` up to `hi`, newest first:
    /// `channels` is their JSON id list and `needles` the JSON object of the grams a candidate
    /// of each channel must hold on Postgres, by channel id, when the text has any.
    Sealed {
        lo: i64,
        hi: i64,
        channels: String,
        needles: Option<String>,
    },
}

const SEARCH_PAGE: i64 = 25;
const FTS_MIN_CHARS: usize = 3;

fn fts_phrase(text: &str) -> String {
    format!("\"{}\"", text.replace('"', "\"\""))
}

const SEARCH_OFFSET_MAX: i64 = 500;
const SEARCH_WINDOW: i64 = 4096;
const LIKE_BUDGET: i64 = 250_000;
const FTS_BATCH: i64 = 500;
const FTS_ROUNDS: usize = 8;

/// Search messages
///
/// Searches channel messages (including thread replies; DMs are never searched), newest
/// first, with link previews. Signed-in callers search the servers they are members of,
/// skipping channels they cannot view and, without read-history access, messages from before
/// they joined. Guests (allowed when guest access is on) search only the servers listed in
/// `servers`, only channels without permission overrides, and only servers without a password
/// or with a valid grant in `X-Guest-Grant` (invalid grants are ignored). Messages by accounts
/// being deleted are left out. Each search that runs counts as one message search of the
/// caller, an account or the client address of a guest: 30 a minute with 10 at once
/// (`MESSAGE_SEARCH_PER_MINUTE`), one running at a time (`MESSAGE_SEARCH_AT_ONCE`; the next one
/// waits up to 5 s for it, and a newer one takes the place of one that waits), and for all
/// callers together as many at a time as `MESSAGE_SEARCH_CONCURRENT_LIMIT` allows (by default
/// half the connections reads use; a search waits up to 2 s for a place shared with former-member lists). A search refused
/// after its wait or replaced by a newer one does not count. General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/search", operation_id = "search_messages", tag = "Search", params(SearchQuery, narrow::Narrow), responses((status = 200, description = "Up to 25 messages from channels the caller can view whose content contains `q` (case-insensitive), newest first; `before`/`after` bound the message id and `before_ts`/`after_ts` bound `created_at` (exclusive, unix seconds). When more results may follow, the `X-Next-Cursor` response header holds a `cursor` for the next page (it is absent once the search reached the oldest message); a page can hold fewer than 25 results and still have a next cursor. Passing the oldest returned id as `before` also works when the page is full. The legacy `offset` is capped at 500. Guests pass the servers to search as repeated `servers` params (`servers=a&servers=b`, max 100)", body = Vec<SearchResult>, headers(("x-next-cursor" = String, description = "Cursor for the next page; absent on the last page"))), (status = 400, description = "Invalid number or cursor, or text containing a NUL character", body = ApiErrorBody), (status = 401, description = "No valid token and guest access is disabled", body = ApiErrorBody), (status = 403, description = "Message search is turned off in the named server or channel (reason `off_server` or `off_channel`, control `message_search`). A wider search omits those channels", body = ApiErrorBody), (status = 404, description = "Message search is turned off on the site (reason `off_site`, control `message_search`)", body = ApiErrorBody), (status = 429, description = "`Too many searches. Try again in a moment.`: the caller used up its message searches. Or `Another search of yours is still running. Try again when it is done.`: the caller's earlier search did not end within 5 s. Or `A newer search of yours took the place of this one.`: a newer search of the caller started while this one waited. All three are JSON with the reason `rate` and a `Retry-After` header. Or too many requests in the general bucket", body = ApiErrorBody), (status = 503, description = "`This site is at capacity for searches right now. Try again in a few seconds.`: the process has no free search place within 2 s. The reason is `capacity` with the control `message_search_concurrent_limit`, with a `Retry-After` header", body = ApiErrorBody)), security((), ("bearer" = [])))]
pub(crate) async fn search(
    State(state): State<AppState>,
    MaybeAuthed(user): MaybeAuthed,
    headers: HeaderMap,
    RawQuery(raw): RawQuery,
) -> Result<Paged<SearchResult>, ApiError> {
    let sq = SearchQuery::parse(raw.as_deref().unwrap_or(""))?;
    let (sq, resume) = screen_search(&state.db, user.as_ref(), sq).await?;
    let admitted = crate::api::search_limits::admit(&state, user.as_ref()).await?;
    let (results, next) = admitted
        .run(async move { search_screened(&state, user.as_ref(), &headers, sq, resume).await })
        .await??;
    Ok(Paged(results, next.map(SearchCursor::encode)))
}

#[cfg(test)]
async fn search_with(
    state: &AppState,
    user: Option<&User>,
    headers: &HeaderMap,
    sq: SearchQuery,
) -> Result<Vec<SearchResult>, ApiError> {
    Ok(search_paged(state, user, headers, sq).await?.0)
}

#[cfg(test)]
async fn search_paged(
    state: &AppState,
    user: Option<&User>,
    headers: &HeaderMap,
    sq: SearchQuery,
) -> Result<(Vec<SearchResult>, Option<i64>), ApiError> {
    let (sq, resume) = screen_search(&state.db, user, sq).await?;
    let (rows, next) = search_screened(state, user, headers, sq, resume).await?;
    Ok((rows, next.and_then(|c| c.before)))
}

/// Where a search that takes several requests for one page stands: the newest id of the last
/// stream it read, the lowest id it has settled, and the matches it holds for the page, newest
/// first. Whatever a caller writes here only narrows what the search reads.
#[derive(Clone, Debug, PartialEq)]
struct Pass {
    below: i64,
    floor: i64,
    held: Vec<i64>,
}

struct SearchCursor {
    before: Option<i64>,
    skip: i64,
    pass: Option<Pass>,
}

impl SearchCursor {
    fn before(before: i64) -> Self {
        Self {
            before: Some(before),
            skip: 0,
            pass: None,
        }
    }

    fn encode(self) -> String {
        let Self { before, skip, pass } = self;
        let mut parts = vec![before.map(|id| id.to_string()).unwrap_or_default()];
        if skip != 0 || pass.is_some() {
            parts.push(skip.to_string());
        }
        if let Some(Pass { below, floor, held }) = pass {
            parts.extend([below, floor].map(|n| n.to_string()));
            parts.extend(held.iter().map(i64::to_string));
        }
        encode_cursor(&parts.iter().map(String::as_str).collect::<Vec<_>>())
    }

    fn decode(raw: &str) -> Result<Self, ApiError> {
        if let Ok(parts) = decode_cursor(raw, 1) {
            return Ok(Self::before(cursor_int(&parts[0])?));
        }
        if let Ok(parts) = decode_cursor(raw, 2) {
            let skip = cursor_int(&parts[1])?;
            if !(1..=SEARCH_OFFSET_MAX).contains(&skip) {
                return Err(ApiError::invalid("Invalid cursor", "cursor"));
            }
            return Ok(Self {
                before: Some(cursor_int(&parts[0])?),
                skip,
                pass: None,
            });
        }
        let invalid = || ApiError::invalid("Invalid cursor", "cursor");
        let text = hex::decode(raw.trim())
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .ok_or_else(invalid)?;
        let parts: Vec<&str> = text.split('\u{1f}').collect();
        if !(4..=4 + SEARCH_PAGE as usize).contains(&parts.len()) {
            return Err(invalid());
        }
        let before = match parts[0] {
            "" => None,
            id => Some(cursor_int(id)?),
        };
        let numbers = parts[1..]
            .iter()
            .map(|part| cursor_int(part))
            .collect::<Result<Vec<_>, _>>()?;
        let (skip, below, floor, held) =
            (numbers[0], numbers[1], numbers[2], numbers[3..].to_vec());
        let ordered = held.windows(2).all(|pair| pair[0] > pair[1]);
        let within = held
            .iter()
            .all(|id| *id >= floor && before.is_none_or(|before| *id < before));
        if !(0..=SEARCH_OFFSET_MAX).contains(&skip) || !ordered || !within {
            return Err(invalid());
        }
        Ok(Self {
            before,
            skip,
            pass: Some(Pass { below, floor, held }),
        })
    }
}

/// Check site and guest settings on the primary before admission. An exhausted search read
/// pool must still let the limiter count, replace or cancel a waiting search. Malformed
/// requests also leave the caller's budget untouched.
async fn screen_search(
    db: &Db,
    user: Option<&User>,
    mut sq: SearchQuery,
) -> Result<(SearchQuery, Option<Pass>), ApiError> {
    require_guest_ok(db, user).await?;
    Switches::site(&Settings::cached(db).await).on::<fs::MessageSearch>()?;
    check_nul([&sq.q, &sq.server, &sq.from], &sq.servers)?;
    if sq.narrow.has_nul() {
        return Err(ApiError::invalid(
            "Search text cannot contain NUL characters",
            "q",
        ));
    }
    let mut resume = None;
    if let Some(raw) = sq.cursor.take() {
        let SearchCursor { before, skip, pass } = SearchCursor::decode(&raw)?;
        sq.before = before;
        sq.offset = (skip > 0).then_some(skip);
        resume = pass;
    }
    Ok((sq, resume))
}

async fn search_screened(
    state: &AppState,
    user: Option<&User>,
    headers: &HeaderMap,
    mut sq: SearchQuery,
    resume: Option<Pass>,
) -> Result<(Vec<SearchResult>, Option<SearchCursor>), ApiError> {
    let db = &state.read();
    let proof = &Proof::headers(headers, &state.limits);
    sq.offset = sq.offset.map(|n| n.min(SEARCH_OFFSET_MAX));
    let settings = Settings::cached(&state.db).await;
    let choices = Switches::site(&settings);
    let on = choices.on::<fs::MessageSearch>()?;
    let Some(mut scope) = search_scope(db, user, proof, sq.servers.take()).await? else {
        return Ok((Vec::new(), None));
    };
    if !scope.allows_named(db, user, proof, &sq, &settings).await? {
        return Ok((Vec::new(), None));
    }
    scope.only_searchable(&on);
    let scope = match (sq.server.as_deref(), sq.channel_id) {
        (Some(server), None) => match on_server(db, scope, server).await? {
            Some(scope) => scope,
            None => return Ok((Vec::new(), None)),
        },
        (_, _) => scope,
    };
    let fts = has_fts(db);
    let found = state
        .replica(async |reader| {
            let (mut hits, next) =
                search_page(reader, db, &scope, sq.clone(), resume.clone(), fts).await?;
            hits.retain(|hit| sq.narrow.keeps(&hit.message.content));
            if reader.connect_options().database_url != db.connect_options().database_url {
                scope.keep_current(db, &mut hits).await?;
            }
            Ok((hits, next))
        })
        .await?;
    if let Some(admin) = user.and_then(User::staff) {
        let mut channels: Vec<i64> = Vec::new();
        let mut hits = 0;
        for id in found.0.iter().filter_map(|r| r.message.channel_id) {
            if scope.staff.contains(&id) {
                hits += 1;
                if !channels.contains(&id) {
                    channels.push(id);
                }
            }
        }
        if hits > 0 {
            crate::api::staff_audit::search(&state.db, admin, hits, &channels).await?;
        }
    }
    Ok(found)
}

async fn search_page(
    db: &Db,
    current: &Db,
    scope: &Scope,
    sq: SearchQuery,
    resume: Option<Pass>,
    fts: bool,
) -> Result<(Vec<SearchResult>, Option<SearchCursor>), ApiError> {
    let text = sq.q.clone().unwrap_or_default();
    let text = text.trim();
    let short = text.chars().count() < FTS_MIN_CHARS || !fts;
    if !text.is_empty() && !short && is_sqlite(db) && has_channel_index(db).await? {
        let (results, next, _) = channel_paged(db, scope, sq.clone(), text, resume).await?;
        return Ok((results, next));
    }
    if !text.is_empty() {
        let channels = sealed::channels(db, current, scope, &sq).await?;
        if !channels.is_empty() {
            return sealed::merged(db, current, scope, sq, text, &channels, fts).await;
        }
    }
    plain_page(db, current, scope, sq, fts, SEARCH_PAGE).await
}

/// Up to `page` messages whose plain text matches, the way `search_page` reads them where no
/// channel index walk applies.
async fn plain_page(
    db: &Db,
    current: &Db,
    scope: &Scope,
    sq: SearchQuery,
    fts: bool,
    page: i64,
) -> Result<(Vec<SearchResult>, Option<SearchCursor>), ApiError> {
    let text = sq.q.as_deref().map(str::trim).unwrap_or("");
    let short = text.chars().count() < FTS_MIN_CHARS || !fts;
    let unscoped = sq.server.is_none() && sq.channel_id.is_none();
    let first_page = sq.offset.is_none_or(|n| n <= 0);
    if !text.is_empty() && !short && is_sqlite(db) && first_page {
        let phrase = fts_phrase(text);
        let (rows, next) = fts_paged(db, scope, sq, &phrase, page).await?;
        return Ok((rows, next.map(SearchCursor::before)));
    }
    let windowed = !text.is_empty() && (short || unscoped) && is_sqlite(db) && first_page;
    let budget = match short {
        true => LIKE_BUDGET,
        false => i64::MAX,
    };
    if !windowed {
        let scan = if !is_sqlite(db)
            && text.chars().count() >= FTS_MIN_CHARS
            && has_channel_index(db).await?
        {
            Scan::ChannelText
        } else {
            Scan::All
        };
        let results = match scan {
            Scan::All if !is_sqlite(db) && !text.is_empty() && unscoped && first_page => {
                newest_first(db, current, scope, sq, page).await?
            }
            scan => search_once(db, current, scope, sq, scan, page).await?,
        };
        let next = match results.len() as i64 == page {
            true => results.last().map(|r| r.message.id),
            false => None,
        };
        return Ok((results, next.map(SearchCursor::before)));
    }
    let floor = sq.after.unwrap_or(0).max(0);
    let mut hi = match sq.before {
        Some(b) => b,
        None => search_top(db, scope).await?.saturating_add(1),
    };
    let mut size = SEARCH_WINDOW;
    let mut scanned = 0i64;
    let mut results: Vec<SearchResult> = Vec::new();
    while (results.len() as i64) < page && hi > floor.saturating_add(1) && scanned < budget {
        let lo = hi.saturating_sub(size).max(floor.saturating_add(1));
        let want = page - results.len() as i64;
        let page = search_once(db, current, scope, sq.clone(), Scan::Window(lo, hi), want).await?;
        results.extend(page);
        scanned = scanned.saturating_add(hi - lo);
        hi = lo;
        size = size.saturating_mul(8);
    }
    let next = match (results.len() as i64 == page, hi > floor.saturating_add(1)) {
        (true, _) => results.last().map(|r| r.message.id),
        (false, true) => Some(hi),
        (false, false) => None,
    };
    Ok((results, next.map(SearchCursor::before)))
}

/// A page of a text search on Postgres, the same as one query over every id: first the newest
/// `SEARCH_WINDOW` ids below `before` (a common text fills the page there), then, when that
/// gave less than a page, one query below the window.
async fn newest_first(
    db: &Db,
    current: &Db,
    scope: &Scope,
    sq: SearchQuery,
    page: i64,
) -> Result<Vec<SearchResult>, ApiError> {
    let floor = sq.after.unwrap_or(0).max(0);
    let hi = match sq.before {
        Some(before) => before,
        None => newest_id(db).await?.saturating_add(1),
    };
    let lo = hi
        .saturating_sub(SEARCH_WINDOW)
        .max(floor.saturating_add(1));
    let mut results =
        search_once(db, current, scope, sq.clone(), Scan::Window(lo, hi), page).await?;
    let left = page - results.len() as i64;
    if left > 0 && lo > floor.saturating_add(1) {
        let below = SearchQuery {
            before: Some(lo),
            ..sq
        };
        results.extend(search_once(db, current, scope, below, Scan::All, left).await?);
    }
    Ok(results)
}

/// The id of the newest message, 0 without one.
async fn newest_id(db: &Db) -> Result<i64, ApiError> {
    Ok(sqlx::query("SELECT MAX(id) FROM messages")
        .fetch_one(db)
        .await?
        .try_get::<Option<i64>, _>(0)?
        .unwrap_or(0))
}

/// An id at or above every message the caller may find, 0 when none of their channels has a
/// message they may read: the newest row of each channel they may view, counted unless it was
/// sent before a join that gives them no read history.
async fn search_top(db: &Db, scope: &Scope) -> Result<i64, ApiError> {
    Ok(bind_all(
        sqlx::query(sqlx::AssertSqlSafe(top_sql(scope))),
        &scope.binds,
    )
    .fetch_one(db)
    .await?
    .try_get::<Option<i64>, _>(0)?
    .unwrap_or(0))
}

fn top_sql(scope: &Scope) -> String {
    format!(
        "SELECT MAX(m.id) FROM channels c CROSS JOIN messages m WHERE {} AND m.id = (SELECT n.id FROM messages n WHERE n.channel_id = c.id ORDER BY n.id DESC LIMIT 1){}",
        scope.place(),
        scope.floor()
    )
}

/// One round of `fts_paged`. The three binds after the scope's are the phrase and the ids to
/// stay under and over.
fn batch_sql(scope: &Scope) -> String {
    let n = scope.binds.len();
    format!(
        "SELECT messages_fts.rowid FROM messages_fts CROSS JOIN messages m CROSS JOIN channels c WHERE messages_fts MATCH ${} AND messages_fts.rowid < ${} AND messages_fts.rowid > ${} AND m.id = messages_fts.rowid AND m.channel_id IN (SELECT c.id FROM channels c WHERE {}) AND c.id = m.channel_id AND {} ORDER BY messages_fts.rowid DESC LIMIT {FTS_BATCH}",
        n + 1,
        n + 2,
        n + 3,
        scope.place(),
        scope.row()
    )
}

/// The full-text matches the caller may find, newest first, `FTS_BATCH` per round. The page,
/// its cursor and whether more follow come from these rows only.
async fn fts_paged(
    db: &Db,
    scope: &Scope,
    sq: SearchQuery,
    phrase: &str,
    page: i64,
) -> Result<(Vec<SearchResult>, Option<i64>), ApiError> {
    let batch = batch_sql(scope);
    let floor = sq.after.unwrap_or(0).max(0);
    let mut hi = sq.before.unwrap_or(i64::MAX);
    let mut results: Vec<SearchResult> = Vec::new();
    let mut more = true;
    for _ in 0..FTS_ROUNDS {
        if results.len() as i64 >= page {
            break;
        }
        let ids: Vec<i64> = bind_all(
            sqlx::query(sqlx::AssertSqlSafe(batch.clone())),
            &scope.binds,
        )
        .bind(phrase)
        .bind(hi)
        .bind(floor)
        .fetch_all(db)
        .await?
        .iter()
        .map(|r| r.try_get(0))
        .collect::<sqlx::Result<_>>()?;
        let Some(lo) = ids.last().copied() else {
            more = false;
            break;
        };
        let full = ids.len() as i64 == FTS_BATCH;
        let want = page - results.len() as i64;
        results.extend(search_once(db, db, scope, sq.clone(), Scan::Rows(ids), want).await?);
        hi = lo;
        if !full {
            more = false;
            break;
        }
    }
    let next = match (results.len() as i64 == page, more) {
        (true, _) => results.last().map(|r| r.message.id),
        (false, true) => Some(hi),
        (false, false) => None,
    };
    Ok((results, next))
}

/// A stream is one channel's run of messages whose ids grow with the earlier date of the message
/// and its thread root, so one seek gives its exact read-history boundary.
const STREAM_FLOOR: &str = "SELECT d.id FROM search_documents d WHERE d.stream = s.id AND d.readable_at >= s.since ORDER BY d.readable_at, d.id LIMIT 1";

const POSTING_HEAD: &str = "SELECT p.id FROM search_postings p WHERE p.stream=s.stream AND p.term=t.term AND p.id>=s.floor AND p.id<=s.ceiling ORDER BY p.id DESC LIMIT 1";
const POSTING_NEXT: &str = "SELECT p.id FROM search_postings p WHERE p.stream=h.stream AND p.term=h.term AND p.id>=h.floor AND p.id<h.id ORDER BY p.id DESC LIMIT 1";
const SEARCH_GRAMS: usize = 12;
/// The posting lists one request may open: one per term in each stream it reads.
const HEAD_SEEKS: usize = 4096;

/// The terms a search requires of its candidates: every trigram of a short text, and of a
/// longer one `SEARCH_GRAMS` spread evenly from its first to its last.
fn spread(grams: Vec<String>) -> Vec<String> {
    let last = grams.len().saturating_sub(1);
    let mut terms: Vec<String> = match grams.len() > SEARCH_GRAMS {
        true => (0..SEARCH_GRAMS)
            .map(|i| grams[i * last / (SEARCH_GRAMS - 1)].clone())
            .collect(),
        false => grams,
    };
    terms.sort_unstable();
    terms.dedup();
    terms
}

/// The channels a search may read, as the JSON list of `[id, since]`: the join time before
/// which the caller may not read the channel, null when they may read all of it. A server or
/// channel the query names leaves only the channels in it.
async fn search_places(
    tx: &mut sqlx::AnyConnection,
    scope: &Scope,
    sq: &SearchQuery,
) -> Result<String, ApiError> {
    let mut binds = Vec::new();
    let mut bind = |value| {
        binds.push(value);
        format!("${}", scope.binds.len() + binds.len())
    };
    let mut place = scope.place();
    if let Some(server) = &sq.server {
        place.push_str(&format!(
            " AND c.server={}",
            bind(Bind::S(server.to_lowercase()))
        ));
    }
    if let Some(cid) = sq.channel_id {
        place.push_str(&format!(" AND c.id={}", bind(Bind::I(cid))));
    }
    let since = scope.since.as_deref().unwrap_or("NULL");
    let sql = format!("SELECT c.id, {since} FROM channels c WHERE {place}");
    let places = bind_all(
        bind_all(sqlx::query(sqlx::AssertSqlSafe(sql)), &scope.binds),
        &binds,
    )
    .fetch_all(&mut *tx)
    .await?
    .iter()
    .map(|row| {
        let id: i64 = row.try_get(0)?;
        let since = row
            .try_get::<Option<i64>, _>(1)?
            .map_or("null".to_string(), |at| at.to_string());
        Ok(format!("[{id},{since}]"))
    })
    .collect::<sqlx::Result<Vec<_>>>()?;
    Ok(format!("[{}]", places.join(",")))
}

/// One stream a search reads: the newest id of it the search may read, the JSON
/// `[stream, floor, ceiling, channel]` with the ids of it the search may read, and its channel.
struct Stream {
    head: i64,
    entry: String,
    channel: i64,
}

/// The `limit` streams of the JSON channel list `places` whose newest readable id from `low`
/// to `upper` is highest, in that order. `below` leaves only the streams whose newest such id
/// is under it.
fn streams_sql(
    sq: &SearchQuery,
    places: String,
    (low, upper): (i64, i64),
    below: Option<i64>,
    limit: usize,
) -> (String, Vec<Bind>) {
    let mut binds = Vec::new();
    let mut bind = |value| {
        binds.push(value);
        format!("${}", binds.len())
    };
    let places = bind(Bind::S(places));
    let low = bind(Bind::I(low));
    let upper = bind(Bind::I(upper));
    let unread = match below {
        Some(below) => format!(" AND head < {}", bind(Bind::I(below))),
        None => String::new(),
    };
    let mut floor = format!(
        "max({low},CASE WHEN s.since IS NULL OR s.first_at >= s.since THEN s.first_id ELSE ({STREAM_FLOOR}) END)"
    );
    let mut ceiling = upper.clone();
    if sq.offset.is_some_and(|offset| offset > 0) {
        if let Some(t) = sq.after_ts {
            let t = bind(Bind::I(t));
            floor = format!(
                "max({floor},CASE WHEN s.first_sent>{t} THEN s.first_id ELSE (SELECT id FROM search_documents WHERE stream=s.id AND sent_at>{t} ORDER BY sent_at,id LIMIT 1) END)"
            );
        }
        if let Some(t) = sq.before_ts {
            let t = bind(Bind::I(t));
            ceiling = format!(
                "min({ceiling},CASE WHEN s.last_sent<{t} THEN s.last_id ELSE (SELECT id FROM search_documents WHERE stream=s.id AND sent_at<{t} ORDER BY sent_at DESC,id DESC LIMIT 1) END)"
            );
        }
    }
    // Each channel's index range holds exactly the streams with a message the caller may read,
    // one row each. A stream that goes on above `upper` takes one seek for its newest message
    // under it, which counts only when the caller may read it. The floors of the streams the
    // statement returns are sought after the limit.
    let sql = format!(
        "WITH readable AS MATERIALIZED (
            SELECT s.id,s.channel_id AS channel,s.first_id,s.first_at,s.first_sent,s.last_id,s.last_sent,j.value->>1 AS since,
                CASE WHEN s.last_id <= {upper} THEN s.last_id WHEN s.first_id <= {upper} THEN (
                    SELECT CASE WHEN j.value->>1 IS NULL OR d.readable_at >= j.value->>1 THEN d.id END
                    FROM search_documents d INDEXED BY search_documents_stream
                    WHERE d.stream = s.id AND d.id <= {upper} ORDER BY d.id DESC LIMIT 1) END AS head
            FROM json_each({places}) j CROSS JOIN search_streams s INDEXED BY search_streams_since
            WHERE s.channel_id=j.value->>0 AND s.last_at >= COALESCE(j.value->>1,-9223372036854775808)),
        newest AS MATERIALIZED (
            SELECT * FROM readable WHERE head >= {low}{unread} ORDER BY head DESC LIMIT {limit})
        SELECT s.head,json_array(s.id,{floor},{ceiling},s.channel),s.channel FROM newest s ORDER BY s.head DESC"
    );
    (sql, binds)
}

/// Up to `limit` streams with something to read from `low` to `upper`, the one with the
/// newest such message first.
async fn read_streams(
    tx: &mut sqlx::AnyConnection,
    sq: &SearchQuery,
    places: String,
    bounds: (i64, i64),
    below: Option<i64>,
    limit: usize,
) -> Result<Vec<Stream>, ApiError> {
    let (sql, binds) = streams_sql(sq, places, bounds, below, limit);
    bind_all(sqlx::query(sqlx::AssertSqlSafe(sql)), &binds)
        .fetch_all(&mut *tx)
        .await?
        .iter()
        .map(|row| {
            Ok(Stream {
                head: row.try_get(0)?,
                entry: row.try_get(1)?,
                channel: row.try_get(2)?,
            })
        })
        .collect()
}

/// The candidates of the JSON stream list `$1` for the JSON term pairs `$2`, newest first, and
/// with `keyed` for the keyed terms `$3` of encrypted messages, `[channel, term, bucket, set]`:
/// each search key's terms (`set`) are walked on their own.
/// A true phrase occurs in every required posting list of its representation, so each stream
/// walks the list whose newest entry is oldest and none where a term is missing.
const CANDIDATE_COLS: &str =
    "m.id,m.content,m.author,m.created_at,CAST(m.media_id IS NOT NULL AS INTEGER)";

fn walk_sql(short_spans: bool, keyed: bool) -> String {
    // Deduplicate the small set of terms once. With UNION, SQLite can sort each
    // json_each branch separately to merge them before opening the posting lists.
    let short_spans = match short_spans {
        true => {
            " UNION ALL SELECT 3,'~' || (value->>0) FROM json_each($2)
              UNION ALL SELECT 4,'~' || (value->>1) FROM json_each($2)"
        }
        false => "",
    };
    let keyed = match keyed {
        true => format!(" UNION ALL SELECT ({POSTING_HEAD}) AS id,s.stream,s.floor,t.form,t.term FROM streams s JOIN
            (SELECT DISTINCT * FROM (
             SELECT 5+2*COALESCE(value->>3,0) AS form,value->>0 AS channel,value->>1 AS term FROM json_each($3) UNION ALL
             SELECT 6+2*COALESCE(value->>3,0),value->>0,value->>2 FROM json_each($3))) t ON t.channel=s.channel"),
        false => String::new(),
    };
    format!("WITH RECURSIVE terms(form,term) AS MATERIALIZED (SELECT DISTINCT * FROM (
            SELECT 0,value->>0 FROM json_each($2) UNION ALL
            SELECT 1,value->>1 FROM json_each($2) UNION ALL SELECT 2,''{short_spans})),
        streams(stream,floor,ceiling,channel) AS MATERIALIZED (
            SELECT value->>0,value->>1,value->>2,value->>3 FROM json_each($1)),
        heads AS MATERIALIZED (SELECT ({POSTING_HEAD}) AS id,s.stream,s.floor,t.form,t.term FROM streams s CROSS JOIN terms t{keyed}),
        ranked AS (SELECT *,dense_rank() OVER (PARTITION BY stream,form ORDER BY id,term) AS choice FROM heads),
        hits(id,stream,term,floor) AS (
            SELECT id,stream,term,floor FROM ranked WHERE choice=1 AND id IS NOT NULL UNION ALL
            SELECT ({POSTING_NEXT}),h.stream,h.term,h.floor FROM hits h WHERE h.id IS NOT NULL
            ORDER BY 1 DESC LIMIT {})
        SELECT {CANDIDATE_COLS},
            CAST({LIVE_MESSAGE} AS INTEGER),m.channel_id,m.body
        FROM hits h CROSS JOIN messages m WHERE m.id=h.id",FTS_BATCH*FTS_ROUNDS as i64)
}

async fn tokenizer(slot: &mut Option<Tokenizer>) -> sqlx::Result<&mut Tokenizer> {
    if slot.is_none() {
        *slot = Some(Tokenizer::open().await?);
    }
    Ok(slot.as_mut().expect("initialized tokenizer"))
}

/// What a search looks for in a candidate: the text itself where both are plain ASCII, the
/// tokenizer's phrase match otherwise, and in an encrypted message the folded text.
struct Needle {
    text: String,
    ascii: Option<String>,
    phrase: String,
    scratch: Option<Tokenizer>,
}

impl Needle {
    /// Whether the message `id` holds the text: its plain `content`, or its `record` opened.
    async fn found_in(
        &mut self,
        opener: &Opener,
        id: i64,
        channel: Option<i64>,
        author: &str,
        content: &str,
        record: Option<&[u8]>,
    ) -> sqlx::Result<bool> {
        let Some(record) = record else {
            return self.found(content).await;
        };
        let scope = SealScope::of(channel, None);
        let opened = opener.message(id, scope, author, Some(record), Parts::default());
        Ok(!opened.unreadable && crate::crypt::grams::found(&opened.parts.content, &self.text))
    }

    async fn found(&mut self, body: &str) -> sqlx::Result<bool> {
        match &self.ascii {
            Some(needle) if body.is_ascii() && !body.as_bytes().contains(&0) => {
                Ok(body.to_ascii_lowercase().contains(needle))
            }
            _ => {
                tokenizer(&mut self.scratch)
                    .await?
                    .matches(body, &self.phrase)
                    .await
            }
        }
    }
}

/// The index work of one request: candidate messages checked and posting lists opened.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Work {
    candidates: i64,
    heads: i64,
}

/// The rows of `ids` the caller may find with the query, newest first: in their scope, through
/// the query's filters and containing its text.
async fn findable(
    tx: &mut sqlx::AnyConnection,
    ring: &std::sync::Arc<crate::crypt::ring::Ring>,
    scope: &Scope,
    sq: &SearchQuery,
    needle: &mut Needle,
    ids: Vec<i64>,
) -> Result<Vec<AnyRow>, ApiError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let (sql, binds) = scan_sql(
        SearchBackend::SqliteFts,
        scope,
        sq.clone(),
        Scan::Rows(ids),
        SEARCH_PAGE,
    );
    let rows = bind_all(
        bind_all(sqlx::query(sqlx::AssertSqlSafe(sql)), &scope.binds),
        &binds,
    )
    .fetch_all(&mut *tx)
    .await?;
    let opener = Opener::on_rows(ring.clone(), tx, &rows, BODY_COL).await?;
    let mut found = Vec::with_capacity(rows.len());
    for row in rows {
        let record = row.try_get::<Option<Vec<u8>>, _>(BODY_COL)?;
        let (id, channel, author) = (
            row.try_get(0)?,
            row.try_get(1)?,
            row.try_get::<String, _>(4)?,
        );
        if needle
            .found_in(
                &opener,
                id,
                channel,
                &author,
                row.try_get(5)?,
                record.as_deref(),
            )
            .await?
        {
            found.push(row);
        }
    }
    Ok(found)
}

/// One request of a search through the channel index. With no more streams than one request
/// may open, it merges them all, newest candidate first. With more, it reads them a group at
/// a time, the streams with the newest messages first, and holds the newest matches of the
/// page. The page is returned once no unread stream has a message as new as its last match:
/// by the first request when the matches are among the newest messages, by a later one
/// otherwise, with empty pages and a continuation until then.
async fn channel_paged(
    db: &Db,
    scope: &Scope,
    sq: SearchQuery,
    text: &str,
    resume: Option<Pass>,
) -> Result<(Vec<SearchResult>, Option<SearchCursor>, Work), ApiError> {
    let Some(bottom) = sq.after.unwrap_or(0).max(0).checked_add(1) else {
        return Ok((Vec::new(), None, Work::default()));
    };
    let sealed = sealed::channels(db, db, scope, &sq).await?;
    let ring = crate::db::ring(db);
    let mut tx = db.begin().await?;
    let (rows, next, work) =
        channel_rows(&mut tx, &ring, scope, sq, text, (bottom, resume), &sealed).await?;
    tx.commit().await?;
    Ok((search_results(db, &rows).await?, next, work))
}

async fn channel_rows(
    tx: &mut sqlx::AnyConnection,
    ring: &std::sync::Arc<crate::crypt::ring::Ring>,
    scope: &Scope,
    mut sq: SearchQuery,
    text: &str,
    (bottom, resume): (i64, Option<Pass>),
    sealed: &[i64],
) -> Result<(Vec<AnyRow>, Option<SearchCursor>, Work), ApiError> {
    use futures_util::TryStreamExt;
    let upper = sq
        .before
        .map_or(i64::MAX, |before| before.saturating_sub(1));
    let mut needle = Needle {
        text: text.to_owned(),
        ascii: text.is_ascii().then(|| text.to_ascii_lowercase()),
        phrase: fts_phrase(text),
        scratch: None,
    };
    let grams = spread(if text.is_ascii() {
        text.as_bytes()
            .windows(3)
            .map(|w| {
                std::str::from_utf8(w)
                    .expect("ASCII gram")
                    .to_ascii_lowercase()
            })
            .collect()
    } else {
        tokenizer(&mut needle.scratch).await?.terms(text).await?
    });
    let keys: Vec<_> = grams
        .iter()
        .map(|g| (g, crate::db::term_bucket(g)))
        .collect();
    let short_spans = !(text.is_ascii() && crate::db::has_long_span(text));
    let buckets: std::collections::BTreeSet<_> = keys.iter().map(|(_, bucket)| bucket).collect();
    let runs = match sealed.is_empty() {
        true => Vec::new(),
        false => spread(crate::crypt::grams::windows(&crate::crypt::grams::fold(
            text,
        ))),
    };
    let terms = (grams.len() + buckets.len()) * (1 + usize::from(short_spans)) + 1 + 2 * runs.len();
    let room = (HEAD_SEEKS / terms).max(1);
    let keys = serde_json::to_string(&keys).expect("string pairs");
    let mut skip = sq.offset.take().unwrap_or(0).clamp(0, SEARCH_OFFSET_MAX);
    let from = sq.from.as_ref().map(|s| s.to_lowercase());
    let budget = FTS_BATCH * FTS_ROUNDS as i64;
    let places = search_places(tx, scope, &sq).await?;
    let mut pass = match resume {
        Some(Pass { below, floor, held }) => {
            let floor = floor.max(bottom);
            let held = held
                .into_iter()
                .filter(|id| *id >= floor && *id <= upper)
                .collect();
            let held = findable(tx, ring, scope, &sq, &mut needle, held)
                .await?
                .iter()
                .map(|row| row.try_get(0))
                .collect::<sqlx::Result<_>>()?;
            Some(Pass { below, floor, held })
        }
        None => None,
    };
    let page = SEARCH_PAGE as usize;
    // The lowest id that can still enter the page.
    let reach = |pass: &Pass| match pass.held.len() == page {
        true => pass.floor.max(pass.held[page - 1].saturating_add(1)),
        false => pass.floor,
    };
    let low = pass.as_ref().map_or(bottom, reach);
    let below = pass.as_ref().map(|pass| pass.below);
    let mut streams = read_streams(tx, &sq, places, (low, upper), below, room + 1).await?;
    // The newest id a stream this request leaves unread may hold.
    let ahead = streams.get(room).map(|stream| stream.head);
    streams.truncate(room);
    if ahead.is_some() && pass.is_none() {
        // The later requests of the page read nothing newer than this one could.
        sq.before = sq.before.or(streams[0].head.checked_add(1));
        pass = Some(Pass {
            below: i64::MAX,
            floor: bottom,
            held: Vec::new(),
        });
    }
    let work = |candidates| Work {
        candidates,
        heads: (streams.len() * terms) as i64,
    };
    let entries = format!(
        "[{}]",
        streams
            .iter()
            .map(|stream| stream.entry.as_str())
            .collect::<Vec<_>>()
            .join(",")
    );
    let keyed = sealed::keyed_terms(ring, tx, &streams, sealed, &runs).await?;
    let mut read = 0;
    let mut ids = Vec::new();
    let mut last = 0;
    let mut settled = streams.is_empty();
    if !streams.is_empty() {
        let walk = sqlx::query(sqlx::AssertSqlSafe(walk_sql(short_spans, keyed.is_some())))
            .bind(entries)
            .bind(keys);
        let walk = match keyed {
            Some(keyed) => walk.bind(keyed),
            None => walk,
        };
        let mut consider = async |row: &AnyRow, opener: &Opener| -> Result<bool, ApiError> {
            let id: i64 = row.try_get(0)?;
            if let Some(Pass { held, .. }) = &pass
                && held.len() == page
                && id < held[page - 1]
            {
                return Ok(true);
            }
            last = id;
            read += 1;
            let sent = row.try_get::<i64, _>(3)?;
            if row.try_get::<i64, _>(5)? == 0
                || (from.is_some() && from.as_deref() != Some(row.try_get::<&str, _>(2)?))
                || sq.before_ts.is_some_and(|t| sent >= t)
                || sq.after_ts.is_some_and(|t| sent <= t)
                || (sq.narrow.has.contains(&narrow::HasKind::File)
                    && row.try_get::<i64, _>(4)? == 0)
            {
                return Ok(false);
            }
            let record = row.try_get::<Option<&[u8]>, _>(7)?;
            if !needle
                .found_in(
                    opener,
                    id,
                    row.try_get(6)?,
                    row.try_get(2)?,
                    row.try_get(1)?,
                    record,
                )
                .await?
            {
                return Ok(false);
            }
            match &mut pass {
                None if skip > 0 => skip -= 1,
                None => {
                    ids.push(last);
                    if ids.len() == page {
                        return Ok(true);
                    }
                }
                Some(Pass { held, .. }) => {
                    if let Err(at) = held.binary_search_by(|id| last.cmp(id)) {
                        held.insert(at, last);
                    }
                    held.truncate(page);
                    // The candidates come newest first: below a full page nothing can enter it.
                    if held.len() == page && last <= held[page - 1] {
                        return Ok(true);
                    }
                }
            }
            Ok(false)
        };
        // A streaming statement borrows the connection. On a cold key, retain only
        // the remaining ids, then open their records a page at a time on that connection.
        let mut pending = Vec::new();
        {
            let mut candidates = walk.fetch(&mut *tx);
            while let Some(row) = candidates.try_next().await? {
                if pending.is_empty()
                    && let Some(opener) = Opener::cached(ring, row.try_get(7)?)
                {
                    if consider(&row, &opener).await? {
                        settled = true;
                        break;
                    }
                } else {
                    pending.push(row.try_get::<i64, _>(0)?);
                }
            }
        }
        let sql = format!(
            "SELECT {CANDIDATE_COLS},CAST({LIVE_MESSAGE} AS INTEGER),m.channel_id,m.body FROM json_each($1) j CROSS JOIN messages m WHERE m.id = j.value ORDER BY j.key"
        );
        'pending: for ids in pending.chunks(page) {
            let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(serde_json::to_string(ids).expect("message ids"))
                .fetch_all(&mut *tx)
                .await?;
            let opener = Opener::on_rows(ring.clone(), tx, &rows, 7).await?;
            for row in rows {
                if consider(&row, &opener).await? {
                    settled = true;
                    break 'pending;
                }
            }
        }
        settled |= read < budget;
    }
    let (before, ids, held) = match pass {
        None => ((ids.len() == page || !settled).then_some(last), ids, false),
        Some(mut pass) => {
            if !settled {
                pass.floor = pass.floor.max(last);
                pass.held.retain(|id| *id >= last);
            }
            if let (Some(ahead), Some(stream)) = (ahead, streams.last())
                && ahead >= reach(&pass)
            {
                pass.below = stream.head;
                let next = SearchCursor {
                    before: sq.before,
                    skip,
                    pass: Some(pass),
                };
                return Ok((Vec::new(), Some(next), work(read)));
            }
            let Pass { floor, held, .. } = pass;
            let before = match held.len() == page {
                true => held.last().copied(),
                false => (floor > bottom).then_some(floor),
            };
            (before, held, true)
        }
    };
    let heads = work(read);
    let rows = match (held, ids.is_empty()) {
        (_, true) => Vec::new(),
        (true, false) => {
            let found = findable(tx, ring, scope, &sq, &mut needle, ids).await?;
            let skipped = found.len().min(usize::try_from(skip).unwrap_or(0));
            skip -= skipped as i64;
            found.into_iter().skip(skipped).collect()
        }
        (false, false) => {
            let (sql, binds) = scan_sql(
                SearchBackend::SqliteFts,
                scope,
                sq,
                Scan::Rows(ids),
                SEARCH_PAGE,
            );
            bind_all(
                bind_all(sqlx::query(sqlx::AssertSqlSafe(sql)), &scope.binds),
                &binds,
            )
            .fetch_all(&mut *tx)
            .await?
        }
    };
    let next = before.map(|before| SearchCursor {
        before: Some(before),
        skip,
        pass: None,
    });
    Ok((rows, next, heads))
}

/// Searches run against `messages`, per database, for tests that count them.
#[cfg(test)]
static SEARCHES: std::sync::LazyLock<std::sync::Mutex<HashMap<String, usize>>> =
    std::sync::LazyLock::new(Default::default);

#[cfg(test)]
fn searches_run(db: &Db) -> usize {
    SEARCHES
        .lock()
        .map(|counts| counts.get(&crate::db::pool_key(db)).copied().unwrap_or(0))
        .unwrap_or(0)
}

async fn search_once(
    db: &Db,
    current: &Db,
    scope: &Scope,
    sq: SearchQuery,
    scan: Scan,
    limit: i64,
) -> Result<Vec<SearchResult>, ApiError> {
    #[cfg(test)]
    if let Ok(mut counts) = SEARCHES.lock() {
        *counts.entry(crate::db::pool_key(db)).or_default() += 1;
    }
    let scoped = matches!(scan, Scan::ChannelText);
    let (sql, binds) = search_sql(db, scope, sq, scan, limit);
    let query = bind_all(
        bind_all(sqlx::query(sqlx::AssertSqlSafe(sql)), &scope.binds),
        &binds,
    );
    let rows = if scoped {
        let mut tx = db.begin().await?;
        sqlx::query("SET LOCAL jit = off").execute(&mut *tx).await?;
        let rows = query.fetch_all(&mut *tx).await?;
        tx.commit().await?;
        rows
    } else {
        query.fetch_all(db).await?
    };
    search_results(current, &rows).await
}

async fn search_results(db: &Db, rows: &[AnyRow]) -> Result<Vec<SearchResult>, ApiError> {
    let mut msgs = rows_messages(
        crate::e2ee::content::Reader::Viewer(None),
        db,
        rows,
        Quotes::Skip,
    )
    .await?;
    let mut ctx: Vec<(String, String)> = Vec::with_capacity(rows.len());
    for r in rows {
        ctx.push((r.try_get("server")?, r.try_get("name")?));
    }
    attach_embeds(db, &mut msgs).await?;
    Ok(msgs
        .into_iter()
        .zip(ctx)
        .map(|(message, (server, channel_name))| SearchResult {
            message,
            server,
            channel_name,
        })
        .collect())
}

fn bind_all<'q>(
    mut query: sqlx::query::Query<'q, sqlx::Any, sqlx::any::AnyArguments>,
    binds: &'q [Bind],
) -> sqlx::query::Query<'q, sqlx::Any, sqlx::any::AnyArguments> {
    for b in binds {
        query = match b {
            Bind::S(s) => query.bind(s),
            Bind::I(i) => query.bind(*i),
        };
    }
    query
}

fn check_nul(texts: [&Option<String>; 3], servers: &Option<Vec<String>>) -> Result<(), ApiError> {
    let nul = texts
        .iter()
        .any(|t| t.as_deref().is_some_and(|v| v.contains('\0')))
        || servers.iter().flatten().any(|v| v.contains('\0'));
    match nul {
        true => Err(ApiError::invalid(
            "Search text cannot contain NUL characters",
            "q",
        )),
        false => Ok(()),
    }
}

/// What the caller may find, as conditions every search query carries, with their binds (`$1`
/// on): `place` on the channel `c` alone, `row` on the message `m` in it. `floor` is the part
/// of `row` that asks when `m` itself was sent: a message it leaves out can't be read, and no
/// older message of its channel can. `since` is SQL on the channel `c` alone: the join time
/// before which the caller may not read it, NULL when they may read all of it.
struct Scope {
    place: Vec<String>,
    row: Vec<String>,
    floor: Option<String>,
    since: Option<String>,
    binds: Vec<Bind>,
    /// The placeholders of the channel ids a search of one server reads, when it names one.
    channels: Option<String>,
    /// The channels a site admin reads only because they opened them with instance powers.
    staff: Vec<i64>,
}

impl Scope {
    /// Which places are eligible for every scan, including old cursors and encrypted history.
    /// The indexed explicit choices are sparse. No row is the registry's open default.
    fn only_searchable(&mut self, _on: &On<'_, fs::MessageSearch>) {
        self.place.push("NOT EXISTS (SELECT 1 FROM server_features sf WHERE sf.server = c.server AND sf.feature = 'message_search' AND sf.enabled = 0)".into());
        self.place.push("NOT EXISTS (SELECT 1 FROM channel_features cf WHERE cf.channel_id = c.id AND cf.feature = 'message_search' AND cf.enabled = 0)".into());
    }

    /// A replica can still have a channel's old switch, permissions or messages.
    /// Check the candidate rows together against the primary before returning them.
    async fn keep_current(&self, db: &Db, hits: &mut Vec<SearchResult>) -> Result<(), ApiError> {
        if hits.is_empty() {
            return Ok(());
        }
        let ids = placeholders(self.binds.len() + 1, hits.len());
        let sql = format!(
            "SELECT m.id FROM messages m JOIN channels c ON c.id = m.channel_id WHERE m.id IN ({ids}) AND {} AND {}",
            self.place(),
            self.row()
        );
        let mut query = bind_all(sqlx::query(sqlx::AssertSqlSafe(sql)), &self.binds);
        for hit in hits.iter() {
            query = query.bind(hit.message.id);
        }
        let current = query
            .fetch_all(db)
            .await?
            .iter()
            .map(|r| r.try_get::<i64, _>(0))
            .collect::<sqlx::Result<std::collections::HashSet<_>>>()?;
        hits.retain(|hit| current.contains(&hit.message.id));
        Ok(())
    }

    /// A named place gives its own refusal only to someone whose search could reach it.
    async fn allows_named(
        &self,
        db: &Db,
        user: Option<&User>,
        proof: &Proof<'_>,
        sq: &SearchQuery,
        settings: &Settings,
    ) -> Result<bool, ApiError> {
        let (column, target) = match (sq.channel_id, &sq.server) {
            (Some(id), _) => ("c.id", Bind::I(id)),
            (None, Some(server)) => ("c.server", Bind::S(server.to_lowercase())),
            (None, None) => return Ok(true),
        };
        let sql = format!(
            "SELECT c.server FROM channels c WHERE {column} = ${} AND {} LIMIT 1",
            self.binds.len() + 1,
            self.place()
        );
        let query = bind_all(sqlx::query(sqlx::AssertSqlSafe(sql)), &self.binds);
        let query = match target {
            Bind::I(id) => query.bind(id),
            Bind::S(name) => query.bind(name),
        };
        let Some(row) = query.fetch_optional(db).await? else {
            return Ok(false);
        };
        let server: String = row.try_get(0)?;
        if sq
            .server
            .as_ref()
            .is_some_and(|name| !name.eq_ignore_ascii_case(&server))
        {
            return Ok(false);
        }
        let switches = match sq.channel_id {
            Some(id) => resolve_channel(db, id, user, proof)
                .await?
                .switches(settings),
            None => resolve_server(db, &server, user, proof)
                .await?
                .switches(settings),
        };
        switches.on::<fs::MessageSearch>()?;
        Ok(true)
    }

    fn place(&self) -> String {
        self.place.join(" AND ")
    }

    fn row(&self) -> String {
        self.row.join(" AND ")
    }

    fn floor(&self) -> String {
        match &self.floor {
            Some(floor) => format!(" AND {floor}"),
            None => String::new(),
        }
    }
}

/// `None` for a guest that names no server.
async fn search_scope(
    db: &Db,
    user: Option<&User>,
    proof: &Proof<'_>,
    servers: Option<Vec<String>>,
) -> Result<Option<Scope>, ApiError> {
    scope_for(db, user, proof, servers, SearchUse::History).await
}

enum SearchUse<'a> {
    History,
    ChannelNames(Option<&'a str>),
}

async fn scope_for(
    db: &Db,
    user: Option<&User>,
    proof: &Proof<'_>,
    servers: Option<Vec<String>>,
    purpose: SearchUse<'_>,
) -> Result<Option<Scope>, ApiError> {
    let mut place: Vec<String> = Vec::new();
    let mut row: Vec<String> = vec![
        LIVE_MESSAGE.to_string(),
        "m.kind IN ('user', 'poll')".to_string(),
    ];
    let mut floor = None;
    let mut since = None;
    let mut binds: Vec<Bind> = Vec::new();
    let mut staff: Vec<i64> = Vec::new();
    match user {
        Some(u) => {
            binds.push(Bind::S(u.username.clone()));
            let mut joined =
                "c.server IN (SELECT server FROM members WHERE username = $1)".to_string();
            if let SearchUse::ChannelNames(Some(current)) = purpose {
                match resolve_server(db, current, Some(u), proof).await {
                    Ok(server) if !server.is_member() => {
                        binds.push(Bind::S(server.name().to_string()));
                        joined = format!("({joined} OR c.server = ${})", binds.len());
                    }
                    Err(err) if !err.status().is_client_error() => return Err(err),
                    _ => {}
                }
            }
            place.push(joined);
            let member = u.plain();
            let mut managed = Vec::new();
            for server in channel_manager_servers(db, &member).await? {
                binds.push(Bind::S(server));
                managed.push(format!("${}", binds.len()));
            }
            let mut bypass = match managed.is_empty() {
                true => String::new(),
                false => format!("c.server IN ({}) OR ", managed.join(", ")),
            };
            if u.staff().is_some() {
                staff = crate::api::staff_audit::open_channels(db, &u.username).await?;
            }
            if !staff.is_empty() {
                let mut opened = Vec::with_capacity(staff.len());
                for id in &staff {
                    binds.push(Bind::I(*id));
                    opened.push(format!("${}", binds.len()));
                }
                bypass.push_str(&format!("c.id IN ({}) OR ", opened.join(", ")));
            }
            let viewer = crate::api::access::overwrite_sql::SqlViewer::of(
                "$1",
                &crate::api::Settings::cached(db).await,
            )
            .with_provider(u.sso_two_factor.is_some());
            place.push(format!(
                "({bypass}{})",
                overwrite_sql(masks::VIEW, Some(&viewer))
            ));
            let history = format!("{bypass}{}", overwrite_sql(masks::HISTORY, Some(&viewer)));
            let joined = "(SELECT joined_at FROM members mm WHERE mm.server = c.server AND mm.username = $1)";
            row.push(format!(
                "({history} OR (m.created_at >= {joined} AND COALESCE((SELECT rt.created_at FROM messages rt WHERE rt.id = m.thread_root_id), m.created_at) >= {joined}))"
            ));
            floor = Some(format!("({history} OR m.created_at >= {joined})"));
            since = Some(format!("CASE WHEN {history} THEN NULL ELSE {joined} END"));
        }
        None => {
            place.push(crate::api::access::joining::visiting_sql(
                &crate::api::Settings::cached(db).await,
            ));
            place.push(overwrite_sql(masks::VIEW, None));
            if matches!(purpose, SearchUse::History) {
                place.push(overwrite_sql(masks::HISTORY, None));
            }
            let granted = granted_servers(db, proof).await?;
            let public = crate::api::access::Reading::now(db).await.servers_sql();
            match granted.is_empty() {
                true => place.push(format!("c.server IN ({public})")),
                false => {
                    let mut ph = Vec::with_capacity(granted.len());
                    for server in granted {
                        binds.push(Bind::S(server));
                        ph.push(format!("${}", binds.len()));
                    }
                    place.push(format!(
                        "(c.server IN ({public}) OR c.server IN ({}))",
                        ph.join(", "),
                    ));
                }
            }
            let names = unique_capped(
                servers
                    .unwrap_or_default()
                    .iter()
                    .map(|s| s.trim().to_lowercase()),
            );
            if names.is_empty() {
                return Ok(None);
            }
            let mut ph = Vec::with_capacity(names.len());
            for name in names {
                binds.push(Bind::S(name));
                ph.push(format!("${}", binds.len()));
            }
            place.push(format!("c.server IN ({})", ph.join(", ")));
        }
    }
    let picks = crate::api::oauth::narrow::Picks::for_user(user);
    if let Some(condition) = picks.condition("c.server", binds.len() + 1) {
        place.push(condition);
        binds.extend(picks.names().map(|server| Bind::S(server.to_owned())));
    }
    Ok(Some(Scope {
        place,
        row,
        floor,
        since,
        binds,
        channels: None,
        staff,
    }))
}

/// Suggest link destinations under ordinary channel permissions, including from an unopened
/// joined server. The database bounds the result before any channel names are sent.
pub(super) async fn channel_links(
    db: &Db,
    user: Option<&User>,
    proof: &Proof<'_>,
    request: super::place_locations::ChannelLinkQuery,
) -> Result<Vec<super::place_locations::ChannelLink>, ApiError> {
    let super::place_locations::ChannelLinkQuery {
        query,
        current,
        servers,
    } = request;
    check_len(&query, 100, "Query")?;
    if query.contains('\0') || current.iter().chain(&servers).any(|s| s.contains('\0')) {
        return Err(ApiError::invalid(
            "A channel query or server name contains a NUL character",
            "query",
        ));
    }
    let current = current.map(|s| s.to_lowercase());
    let plain = user.map(User::plain);
    let Some(scope) = scope_for(
        db,
        plain.as_ref(),
        proof,
        Some(servers),
        SearchUse::ChannelNames(current.as_deref()),
    )
    .await?
    else {
        return Ok(Vec::new());
    };
    let pattern = scope.binds.len() + 1;
    let current_arg = pattern + 1;
    let sql = format!(
        "SELECT c.server, s.display_name, c.id, c.name, c.kind, c.sensitive, s.creator \
         FROM channels c JOIN servers s ON s.name = c.server WHERE {} \
         AND (LOWER(c.name) LIKE LOWER(${pattern}) ESCAPE '\\' OR LOWER(s.display_name) LIKE LOWER(${pattern}) ESCAPE '\\' OR LOWER(c.server) LIKE LOWER(${pattern}) ESCAPE '\\') \
         ORDER BY CASE WHEN c.server = ${current_arg} THEN 0 ELSE 1 END, s.display_name, c.server, c.position, c.id LIMIT 10",
        scope.place()
    );
    let rows = bind_all(sqlx::query(sqlx::AssertSqlSafe(sql)), &scope.binds)
        .bind(like_pattern(query.trim(), false))
        .bind(current.unwrap_or_default())
        .fetch_all(db)
        .await?;
    rows.iter()
        .map(|r| {
            let creator: Option<String> = r.try_get(6)?;
            Ok(super::place_locations::ChannelLink {
                server: r.try_get(0)?,
                server_name: r.try_get(1)?,
                channel_id: r.try_get(2)?,
                name: r.try_get(3)?,
                kind: r.try_get(4)?,
                sensitive: r.try_get::<i64, _>(5)? != 0,
                own: user.is_some_and(|who| creator.as_deref() == Some(&who.username)),
            })
        })
        .collect()
}

/// The channels of `server` a search by `user` reads, and whether it reads each one's whole
/// history.
#[cfg(test)]
pub(crate) async fn search_reach(
    db: &Db,
    user: Option<&User>,
    server: &str,
) -> Result<Vec<(i64, bool)>, ApiError> {
    let servers = user.is_none().then(|| vec![server.to_string()]);
    let Some(scope) = search_scope(db, user, &Proof::none(), servers).await? else {
        return Ok(Vec::new());
    };
    let whole = match &scope.since {
        Some(since) => format!("CASE WHEN ({since}) IS NULL THEN 1 ELSE 0 END"),
        None => "1".to_string(),
    };
    let sql = format!(
        "SELECT c.id, {whole} FROM channels c WHERE {} AND c.server = ${} ORDER BY c.id",
        scope.place(),
        scope.binds.len() + 1
    );
    bind_all(sqlx::query(sqlx::AssertSqlSafe(sql)), &scope.binds)
        .bind(server)
        .fetch_all(db)
        .await?
        .iter()
        .map(|r| Ok((r.try_get(0)?, r.try_get::<i64, _>(1)? != 0)))
        .collect()
}

/// `scope` narrowed to the channels of `server` it may read, one bind per channel id, so a
/// search of one server reads those channels' messages through their index. `None` when it may
/// read none of them: the search then reads no message.
async fn on_server(db: &Db, mut scope: Scope, server: &str) -> Result<Option<Scope>, ApiError> {
    let sql = format!(
        "SELECT c.id FROM channels c WHERE {} AND c.server = ${} ORDER BY c.id",
        scope.place(),
        scope.binds.len() + 1
    );
    let ids: Vec<i64> = bind_all(sqlx::query(sqlx::AssertSqlSafe(sql)), &scope.binds)
        .bind(server.to_lowercase())
        .fetch_all(db)
        .await?
        .iter()
        .map(|r| r.try_get(0))
        .collect::<sqlx::Result<_>>()?;
    if ids.is_empty() {
        return Ok(None);
    }
    let mut list = Vec::with_capacity(ids.len());
    for id in ids {
        scope.binds.push(Bind::I(id));
        list.push(format!("${}", scope.binds.len()));
    }
    let list = list.join(", ");
    scope.place.push(format!("c.id IN ({list})"));
    scope.channels = Some(list);
    Ok(Some(scope))
}

/// One search query under `scope`, with the binds that follow the scope's.
#[derive(Clone, Copy)]
enum SearchBackend {
    SqliteFts,
    SqliteLike,
    Postgres,
}

fn search_sql(
    db: &Db,
    scope: &Scope,
    sq: SearchQuery,
    scan: Scan,
    limit: i64,
) -> (String, Vec<Bind>) {
    let backend = if is_sqlite(db) {
        if has_fts(db) {
            SearchBackend::SqliteFts
        } else {
            SearchBackend::SqliteLike
        }
    } else {
        SearchBackend::Postgres
    };
    scan_sql(backend, scope, sq, scan, limit)
}

fn scan_sql(
    backend: SearchBackend,
    scope: &Scope,
    sq: SearchQuery,
    scan: Scan,
    limit: i64,
) -> (String, Vec<Bind>) {
    let SearchQuery {
        q,
        server,
        channel_id,
        from,
        narrow,
        before,
        after,
        before_ts,
        after_ts,
        offset,
        cursor: _,
        servers: _,
    } = sq;
    let (lo, hi) = match scan {
        Scan::Window(lo, hi) | Scan::Sealed { lo, hi, .. } => (lo, hi),
        Scan::All | Scan::ChannelText | Scan::Rows(_) => (i64::MIN, before.unwrap_or(i64::MAX)),
    };
    let pg_sealed =
        matches!(scan, Scan::Sealed { .. }) && matches!(backend, SearchBackend::Postgres);
    let pg_channels = matches!(scan, Scan::ChannelText) || pg_sealed;
    let mut place = scope.place();
    let mut conds = match pg_channels {
        true => {
            let mut conds = vec![
                "m.channel_id = c.id".to_string(),
                "m.kind IN ('user', 'poll')".to_string(),
                "m.e2ee = 0".to_string(),
                LIVE_MESSAGE.to_string(),
                "(m.thread_root_id IS NULL OR m.search_root_at IS NOT NULL)".to_string(),
                "LEAST(m.created_at,m.search_root_at) >= c.since".to_string(),
            ];
            if !pg_sealed {
                conds.push("rchat_search_grams(lower(m.content)) @> c.grams".to_string());
            }
            conds
        }
        false => {
            let mut conds = vec![place.clone(), scope.row(), "m.e2ee = 0".to_string()];
            if let Some(list) = &scope.channels {
                conds.push(format!("m.channel_id IN ({list})"));
            }
            conds
        }
    };
    let mut binds: Vec<Bind> = Vec::new();
    let at = scope.binds.len();
    let text = q.as_deref().map(str::trim).filter(|s| !s.is_empty());
    match (&scan, text) {
        (Scan::Rows(ids), _) => {
            let list: Vec<String> = ids.iter().map(i64::to_string).collect();
            binds.push(Bind::S(format!("[{}]", list.join(","))));
            conds.push(format!(
                "m.id IN (SELECT value FROM json_each(${}))",
                at + binds.len()
            ));
        }
        (Scan::ChannelText, Some(text)) => {
            binds.push(Bind::S(text.to_string()));
            conds.push("strpos(lower(m.content), c.needle) > 0".to_string());
        }
        (Scan::Sealed { channels, .. }, _) => {
            binds.push(Bind::S(channels.clone()));
            let list = at + binds.len();
            match pg_sealed {
                true => place.push_str(&format!(
                    " AND c.id IN (SELECT CAST(value AS BIGINT) FROM jsonb_array_elements_text(CAST(${list} AS jsonb)))"
                )),
                false => conds.push(format!(
                    "m.body IS NOT NULL AND m.grams IS NULL AND m.channel_id IN (SELECT value FROM json_each(${list}))"
                )),
            }
        }
        (_, None) => {}
        (Scan::All | Scan::Window(_, _), Some(text)) => {
            match text.chars().count() >= FTS_MIN_CHARS
                && matches!(backend, SearchBackend::SqliteFts)
            {
                true => {
                    binds.push(Bind::S(fts_phrase(text)));
                    binds.push(Bind::I(lo));
                    binds.push(Bind::I(hi));
                    conds.push(format!(
                    "m.id IN (SELECT rowid FROM messages_fts WHERE messages_fts MATCH ${} AND rowid >= ${} AND rowid < ${})",
                    at + binds.len() - 2,
                    at + binds.len() - 1,
                    at + binds.len()
                ));
                }
                false => {
                    binds.push(Bind::S(like_pattern(text, false)));
                    conds.push(format!(
                        "lower(m.content) LIKE lower(${}) ESCAPE '\\'",
                        at + binds.len()
                    ));
                }
            }
        }
    }
    if let Some(s) = server {
        binds.push(Bind::S(s.to_lowercase()));
        if pg_channels {
            place.push_str(&format!(" AND c.server = ${}", at + binds.len()));
        } else {
            conds.push(format!("c.server = ${}", at + binds.len()));
        }
    }
    if let Some(cid) = channel_id {
        binds.push(Bind::I(cid));
        if pg_channels {
            place.push_str(&format!(" AND c.id = ${}", at + binds.len()));
        } else {
            conds.push(format!("m.channel_id = ${}", at + binds.len()));
        }
    }
    if let Some(author) = from {
        binds.push(Bind::S(author.to_lowercase()));
        conds.push(format!("m.author = ${}", at + binds.len()));
    }
    narrow.conds(&mut conds, &mut binds, at);
    if let Some(b) = before {
        binds.push(Bind::I(b));
        conds.push(format!("m.id < ${}", at + binds.len()));
    }
    if let Scan::Window(lo, hi) | Scan::Sealed { lo, hi, .. } = scan {
        binds.push(Bind::I(lo));
        conds.push(format!("m.id >= ${}", at + binds.len()));
        binds.push(Bind::I(hi));
        conds.push(format!("m.id < ${}", at + binds.len()));
    }
    if let Some(a) = after {
        binds.push(Bind::I(a));
        conds.push(format!("m.id > ${}", at + binds.len()));
    }
    if let Some(t) = before_ts {
        binds.push(Bind::I(t));
        conds.push(format!("m.created_at < ${}", at + binds.len()));
    }
    if let Some(t) = after_ts {
        binds.push(Bind::I(t));
        conds.push(format!("m.created_at > ${}", at + binds.len()));
    }
    let skip = match offset {
        Some(n) if n > 0 => {
            binds.push(Bind::I(n));
            format!(" OFFSET ${}", at + binds.len())
        }
        _ => String::new(),
    };
    let conditions = conds.join(" AND ");
    let sql = if let Scan::Sealed {
        needles: Some(needles),
        ..
    } = &scan
        && pg_sealed
    {
        binds.push(Bind::S(needles.clone()));
        sealed_sql(scope, &place, &conditions, Some(at + binds.len()), limit)
    } else if pg_sealed {
        sealed_sql(scope, &place, &conditions, None, limit)
    } else if pg_channels {
        let since = scope.since.as_deref().unwrap_or("NULL");
        let take = limit + offset.unwrap_or(0).clamp(0, SEARCH_OFFSET_MAX);
        // GiST distances are floating point. Each half of the message id is exactly
        // representable, including adjacent ids at the top of the signed bigint range.
        let literal = at + 1;
        format!("WITH places AS MATERIALIZED (
            SELECT c.id, lower(${literal}::text) AS needle, rchat_search_grams(left(lower(${literal}::text),32)) AS grams,
                   COALESCE({since}, '-9223372036854775808'::bigint) AS since FROM channels c WHERE {place}
        ), page AS MATERIALIZED (
            SELECT h.id FROM places c CROSS JOIN LATERAL (
                SELECT m.id FROM messages m WHERE {conditions}
                ORDER BY ((m.id >> 32) <-> 2147483647::bigint), ((m.id & 4294967295) <-> 4294967295::bigint) LIMIT {take}
            ) h ORDER BY h.id DESC LIMIT {limit}{skip}
        ) SELECT {COLS}, c.server, c.name FROM page JOIN messages m ON m.id=page.id JOIN channels c ON c.id=m.channel_id ORDER BY page.id DESC")
    } else {
        format!(
            "SELECT {COLS}, c.server, c.name FROM messages m CROSS JOIN channels c WHERE c.id = m.channel_id AND {conditions} ORDER BY m.id DESC LIMIT {limit}{skip}"
        )
    };
    (sql, binds)
}

/// The Postgres form of `Scan::Sealed`: each channel's newest encrypted candidates, those with
/// grams through the keyed gram index (holding the needle `$needles` of their channel when the
/// text has one) and those without through the index of encrypted rows.
fn sealed_sql(
    scope: &Scope,
    place: &str,
    conditions: &str,
    needles: Option<usize>,
    limit: i64,
) -> String {
    let since = scope.since.as_deref().unwrap_or("NULL");
    let (grams, holds) = match needles {
        Some(n) => (
            format!("CAST(CAST(${n} AS jsonb)->>CAST(c.id AS TEXT) AS integer[])"),
            " AND m.grams @> c.grams",
        ),
        None => ("NULL::integer[]".to_string(), ""),
    };
    format!("WITH places AS MATERIALIZED (
        SELECT c.id, {grams} AS grams, COALESCE({since}, '-9223372036854775808'::bigint) AS since FROM channels c WHERE {place}
    ), page AS MATERIALIZED (
        SELECT h.id FROM places c CROSS JOIN LATERAL (
            (SELECT m.id FROM messages m WHERE {conditions} AND m.grams IS NOT NULL{holds}
             ORDER BY ((m.id >> 32) <-> 2147483647::bigint), ((m.id & 4294967295) <-> 4294967295::bigint) LIMIT {limit})
            UNION ALL
            (SELECT m.id FROM messages m WHERE {conditions} AND m.body IS NOT NULL AND m.grams IS NULL
             ORDER BY m.id DESC LIMIT {limit})
        ) h ORDER BY h.id DESC LIMIT {limit}
    ) SELECT {COLS}, c.server, c.name FROM page JOIN messages m ON m.id=page.id JOIN channels c ON c.id=m.channel_id ORDER BY page.id DESC")
}

const UNREADS_MAX: usize = 500;

/// Options for the unread list.
#[derive(Deserialize, IntoParams)]
pub struct UnreadsQuery {
    /// `true` lists every viewable channel and DM with messages from others, read or not, with
    /// no cap. Default `false`: only unread scopes, capped at 500.
    all: Option<bool>,
}

/// List unread channels and DMs
///
/// Returns the caller's read positions for text channels in servers they are a member of
/// (skipping channels they cannot view, or whose latest message they could not read without
/// read-history access) and for their DMs (skipping DMs with an account being deleted). Only
/// messages by other users count as unread. Each item carries the caller's unseen ping count
/// for the scope; scopes with unseen pings are listed even when read. Channel items also list
/// the unread messages that ping the caller through `@everyone`, `@here` or one of their roles
/// (`group_pings`); reading the channel up to them clears them. Requires a bearer token.
/// General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/unreads", tag = "Messages", params(UnreadsQuery), responses((status = 200, description = "Unread scopes: the latest top-level message id from someone else and the last-read id for each text channel the caller can view (with its server) and each DM whose latest message is newer than its read position, plus every such scope with unseen pings (`pings`), scopes with pings first, then newest first, capped at 500 (`more` is true when the cap cut the list). Scopes that are not listed are read. With `all=true` every viewable channel and DM with messages from others is listed, read or not (no cap)", body = Unreads), (status = 400, description = "`all` is not `true` or `false` (plain-text framework error)", content_type = "text/plain", body = String), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn unreads(
    State(state): State<AppState>,
    Authed(user): Authed,
    Query(q): Query<UnreadsQuery>,
) -> Result<Json<Unreads>, ApiError> {
    let all = q.all.unwrap_or(false);
    let db = &state.read();
    let restricted = member_channel_rights(db, &user).await?;
    let channel_sql = format!(
        "SELECT x.id, x.server, x.latest, (SELECT lm.created_at FROM messages lm WHERE lm.id = x.latest), x.last_read, x.joined_at FROM (SELECT c.id, c.server, (SELECT m.id FROM messages m WHERE m.channel_id = c.id AND (c.kind = 'text' OR (c.kind = 'voice' AND m.kind = 'stage_start')) AND m.thread_root_id IS NULL AND m.author <> $1 AND {LIVE_MESSAGE} ORDER BY m.id DESC LIMIT 1) AS latest, COALESCE((SELECT rs.last_read FROM read_state rs WHERE rs.username = $1 AND rs.scope = 'c' || c.id), 0) AS last_read, mem.joined_at FROM channels c JOIN members mem ON mem.server = c.server AND mem.username = $1 WHERE c.kind = 'text' OR (c.kind = 'voice' AND EXISTS(SELECT 1 FROM group_pings g WHERE g.channel_id = c.id))) x"
    );
    let channel_rows = sqlx::query(sqlx::AssertSqlSafe(channel_sql))
        .bind(&user.username)
        .fetch_all(db)
        .await?;
    let dm_sql = match all {
        true => {
            "SELECT d.id, (SELECT MAX(m.id) FROM messages m WHERE m.dm_id = d.id AND m.thread_root_id IS NULL AND m.author <> $1 AND (m.expires_at IS NULL OR m.expires_at > (SELECT instant FROM message_clock))), COALESCE((SELECT rs.last_read FROM read_state rs WHERE rs.username = $1 AND rs.scope = 'd' || d.id), 0) FROM dms d WHERE ((d.user_a = $1 AND d.closed_a = 0) OR (d.user_b = $1 AND d.closed_b = 0)) AND NOT EXISTS(SELECT 1 FROM users pu WHERE pu.username IN (d.user_a, d.user_b) AND pu.password_hash = '!purging')"
        }
        false => {
            "SELECT x.id, (SELECT MAX(m.id) FROM messages m WHERE m.dm_id = x.id AND m.thread_root_id IS NULL AND m.author <> $1 AND (m.expires_at IS NULL OR m.expires_at > (SELECT instant FROM message_clock))), x.last_read FROM (SELECT d.id, d.last_message_id, COALESCE((SELECT rs.last_read FROM read_state rs WHERE rs.username = $1 AND rs.scope = 'd' || d.id), 0) AS last_read FROM dms d WHERE ((d.user_a = $1 AND d.closed_a = 0) OR (d.user_b = $1 AND d.closed_b = 0)) AND NOT EXISTS(SELECT 1 FROM users pu WHERE pu.username IN (d.user_a, d.user_b) AND pu.password_hash = '!purging')) x WHERE x.last_message_id > x.last_read OR EXISTS(SELECT 1 FROM pings p WHERE p.username = $1 AND p.seen = 0 AND p.scope = 'd' || x.id)"
        }
    };
    let dm_rows = sqlx::query(dm_sql)
        .bind(&user.username)
        .fetch_all(db)
        .await?;
    let mut pings = unseen_counts(db, &user.username).await?;
    let mut pings_of = |scope: &str| pings.remove(scope).unwrap_or_default();
    let hidden: Vec<i64> = restricted
        .iter()
        .filter_map(|(id, access)| (!access.view()).then_some(*id))
        .collect();
    let mut groups = group_unseen(db, &user.username, &hidden).await?;
    let mut items = Vec::with_capacity(channel_rows.len() + dm_rows.len());
    for r in &channel_rows {
        let id: i64 = r.try_get(0)?;
        let (latest, latest_at): (Option<i64>, Option<i64>) = (r.try_get(2)?, r.try_get(3)?);
        let joined_at: i64 = r.try_get(5)?;
        let readable = match restricted.get(&id) {
            None => true,
            Some(access) => {
                access.view() && (access.history() || latest_at.is_some_and(|t| t >= joined_at))
            }
        };
        let last_read: i64 = r.try_get(4)?;
        let scope = format!("c{id}");
        let pinged = pings_of(&scope);
        let latest = latest.filter(|_| readable);
        let grouped = groups.remove(&id).unwrap_or_default();
        let (
            ScopePings {
                pings: pinged,
                pings_until,
                mention_until,
                threads,
            },
            grouped,
        ) = match restricted.get(&id) {
            Some(access) if !access.view() => (ScopePings::default(), Vec::new()),
            _ => (pinged, grouped),
        };
        let grouped = match latest {
            Some(_) => grouped,
            None => Vec::new(),
        };
        if latest.is_some_and(|latest| all || latest > last_read) || pinged > 0 {
            items.push(Unread {
                scope,
                server: Some(r.try_get(1)?),
                last_read,
                latest: latest.unwrap_or(last_read),
                pings: pinged,
                pings_until,
                mention_until,
                thread_pings: threads,
                group_pings: grouped,
            });
        }
    }
    for r in &dm_rows {
        let id: i64 = r.try_get(0)?;
        let last_read: i64 = r.try_get(2)?;
        let scope = format!("d{id}");
        let ScopePings {
            pings: pinged,
            pings_until,
            mention_until,
            threads,
        } = pings_of(&scope);
        let latest: Option<i64> = r.try_get(1)?;
        if latest.is_some_and(|latest| all || latest > last_read) || pinged > 0 {
            items.push(Unread {
                scope,
                server: None,
                last_read,
                latest: latest.unwrap_or(last_read),
                pings: pinged,
                pings_until,
                mention_until,
                thread_pings: threads,
                group_pings: Vec::new(),
            });
        }
    }
    let more = !all && items.len() > UNREADS_MAX;
    if !all {
        items.sort_by_key(|u| {
            std::cmp::Reverse((u.pings > 0 || !u.group_pings.is_empty(), u.latest))
        });
        items.truncate(UNREADS_MAX);
    }
    Ok(Json(Unreads { items, more }))
}

/// Where to count unread messages from.
#[derive(Deserialize, IntoParams)]
pub struct UnreadCountQuery {
    /// Count the messages after this id. Default: the caller's stored read position for the
    /// scope (0 if never read).
    #[param(example = 340)]
    after: Option<i64>,
}

/// The messages from others after a position in a channel or DM.
#[derive(Serialize, ToSchema)]
pub struct UnreadCount {
    /// How many, at most 100.
    #[schema(example = 15)]
    pub count: i64,
    /// More than `count` follow.
    pub more: bool,
    /// Unix seconds of the first one; `null` when there are none.
    #[schema(example = 1764102000)]
    pub since: Option<i64>,
    /// Id of the newest one counted; `null` when there are none.
    #[schema(example = 352)]
    pub latest: Option<i64>,
}

const UNREAD_COUNT_MAX: i64 = 100;

/// Count unread messages in a channel or DM
///
/// Counts the top-level messages by other users after `after` (or the caller's read position)
/// in a text channel or a DM, oldest first, at most 100, with the time of the first one. The
/// caller must be able to read the scope: the same checks as listing its messages, and without
/// read-history access only messages since joining count. Requires a bearer token. General
/// rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/unreads/{scope}", tag = "Messages", params(("scope" = String, Path, description = "`c<channel id>` or `d<dm id>`"), UnreadCountQuery), responses((status = 200, description = "The count (at most 100, with `more` when more follow), the time of the first unread message and the id of the newest one counted", body = UnreadCount), (status = 400, description = "`scope` is not `c` or `d` followed by digits (`Invalid scope`), or a non-numeric `after` (plain-text framework error)", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: the channel or DM does not exist or you cannot read it (hidden channel, a server you have no access to or are banned from, a DM you are not in, or a participant's account is being deleted); identical responses", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn unread_count(
    State(state): State<AppState>,
    Authed(user): Authed,
    headers: HeaderMap,
    Path(scope): Path<String>,
    Query(q): Query<UnreadCountQuery>,
) -> Result<Json<UnreadCount>, ApiError> {
    let db = &state.read();
    let (id, cond, min_ts, scope) = match ReadTarget::parse(&scope) {
        Some(ReadTarget::Channel(id)) => {
            let channel = resolve_channel(
                db,
                id,
                Some(&user),
                &Proof::headers(&headers, &state.limits),
            )
            .await?;
            let cond = match channel.shows_membership_notices() {
                true => "m.channel_id = $1 AND m.thread_root_id IS NULL",
                false => {
                    "m.channel_id = $1 AND m.thread_root_id IS NULL AND m.kind NOT IN ('join', 'leave')"
                }
            };
            (
                id,
                cond,
                channel.history_floor(db).await?.since(),
                format!("c{id}"),
            )
        }
        Some(ReadTarget::Dm(id)) => {
            resolve_dm(db, id, &user).await?;
            (id, DM_TOP, None, format!("d{id}"))
        }
        Some(ReadTarget::Thread(_)) | None => {
            return Err(ApiError::invalid("Invalid scope", "scope"));
        }
    };
    let after = match q.after {
        Some(after) => after,
        None => sqlx::query_scalar::<_, i64>(
            "SELECT last_read FROM read_state WHERE username = $1 AND scope = $2",
        )
        .bind(&user.username)
        .bind(&scope)
        .fetch_optional(db)
        .await?
        .unwrap_or(0),
    };
    let sql = format!(
        "SELECT m.id, m.created_at FROM messages m WHERE {cond} AND m.id > $2 AND m.created_at >= $3 AND m.author <> $4 AND {LIVE_MESSAGE} ORDER BY m.id ASC LIMIT $5"
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .bind(after)
        .bind(min_ts.unwrap_or(i64::MIN))
        .bind(&user.username)
        .bind(UNREAD_COUNT_MAX + 1)
        .fetch_all(db)
        .await?;
    let more = rows.len() as i64 > UNREAD_COUNT_MAX;
    let counted = &rows[..rows.len().min(UNREAD_COUNT_MAX as usize)];
    let since = match counted.first() {
        Some(r) => Some(r.try_get::<i64, _>(1)?),
        None => None,
    };
    let latest = match counted.last() {
        Some(r) => Some(r.try_get::<i64, _>(0)?),
        None => None,
    };
    Ok(Json(UnreadCount {
        count: counted.len() as i64,
        more,
        since,
        latest,
    }))
}

/// Mark a channel, DM or thread read
///
/// Stores the last-read message id of the caller for a scope (`c<channel id>` or `d<dm id>`). The
/// position only moves forward: a lower `last_read` changes nothing. The caller must be able to
/// read the scope. For a channel, the checks are the same as for listing its messages (not
/// banned, member of a password-protected server, view permission). For a DM, the caller must be
/// a participant. Otherwise nothing is stored. Also marks the unseen pings of the caller in the
/// scope as seen (all kinds, outside threads, ids up to `pings_until` if given). A thread scope
/// (`t<root id>`) records the last reply read in a channel. It marks thread pings seen and has
/// the same checks as listing the thread. Requires a bearer token. If the position is stored or
/// pings were marked seen, emits `read_updated` to the connections of the caller with
/// `pings_until` (the highest ping id marked seen, 0 for none). Other devices then clear those
/// badges and keep newer ones. General rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/read", tag = "Messages", request_body = ReadReq, responses((status = 200, description = "The stored read position, which never moves backwards (for a DM thread, `last_read` as sent)", body = ReadState), (status = 400, description = "`scope` is not `c`, `d` or `t` followed by digits (`Invalid scope`), or a `t` scope names a thread reply, a call log or a notice (`Threads only start on top-level messages`). Malformed JSON or a missing `Content-Type` give plain-text 400/415 framework errors", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: the channel, DM or thread root does not exist or you cannot read it (hidden channel, before your join without read history, a server you have no access to or are banned from, a DM you are not in, or a participant's account is being deleted); identical responses", body = ApiErrorBody), (status = 422, description = "The body is not valid for this schema (plain-text framework error)", content_type = "text/plain", body = String), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn mark_read(
    State(state): State<AppState>,
    Authed(user): Authed,
    Json(req): Json<ReadReq>,
) -> Result<Json<ReadState>, ApiError> {
    let ReadReq {
        scope,
        last_read,
        pings_until,
    } = req;
    let target =
        ReadTarget::parse(&scope).ok_or_else(|| ApiError::invalid("Invalid scope", "scope"))?;
    let last_read = read_scope(
        &state,
        &user,
        &scope,
        target,
        ReadUpTo::Given {
            last_read,
            pings_until,
        },
    )
    .await?;
    Ok(Json(ReadState { scope, last_read }))
}

/// Mark unread from a message.
#[derive(Deserialize, ToSchema)]
pub struct UnreadReq {
    /// The first message to show as unread: a top-level message of a channel or DM.
    #[schema(example = 352)]
    from: i64,
}

/// Mark a channel or DM unread from a message
///
/// Moves the caller's read position of the message's channel or DM back to just before it, so
/// it and everything after it count as unread. A position already before it stays. The caller
/// must be able to read the message. Thread replies have no read position. Requires a bearer
/// token. Emits `read_marked_unread` to the connections of the caller when the position moved.
/// General rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/read/unread", tag = "Messages", request_body = UnreadReq, responses((status = 200, description = "The stored read position, never later than before", body = ReadState), (status = 400, description = "`from` is a thread reply (`Thread replies have no read position`)", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: the message does not exist or you cannot read it; identical responses", body = ApiErrorBody), (status = 422, description = "The body is not valid for this schema (plain-text framework error)", content_type = "text/plain", body = String), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn mark_unread(
    State(state): State<AppState>,
    Authed(user): Authed,
    Json(req): Json<UnreadReq>,
) -> Result<Json<ReadState>, ApiError> {
    let UnreadReq { from } = req;
    let msg = resolve_message(&state.db, from, Some(&user), &Proof::none()).await?;
    let at = msg.scope();
    let scope = match (at.thread_root_id(), at.channel_id(), at.dm_id()) {
        (Some(_), _, _) => {
            return Err(ApiError::invalid(
                "Thread replies have no read position",
                "from",
            ));
        }
        (None, Some(channel), _) => format!("c{channel}"),
        (None, None, Some(dm)) => {
            resolve_dm(&state.db, dm, &user).await?;
            format!("d{dm}")
        }
        (None, None, None) => return Err(crate::api::access::not_found()),
    };
    let (stored, moved) =
        crate::db::touch::store_unread(&state.db, &user.username, &scope, from - 1).await?;
    if moved {
        state.hub.broadcast(WsEvent::ReadMarkedUnread {
            username: user.username.clone(),
            scope: scope.clone(),
            last_read: stored,
        });
    }
    Ok(Json(ReadState {
        scope,
        last_read: stored,
    }))
}

#[derive(Clone, Copy)]
enum ReadTarget {
    Channel(i64),
    Dm(i64),
    Thread(i64),
}

impl ReadTarget {
    fn parse(scope: &str) -> Option<ReadTarget> {
        if !valid_scope(scope) {
            return None;
        }
        let id = scope[1..].parse::<i64>().ok()?;
        match scope.as_bytes()[0] {
            b'c' => Some(ReadTarget::Channel(id)),
            b'd' => Some(ReadTarget::Dm(id)),
            _ => Some(ReadTarget::Thread(id)),
        }
    }
}

#[derive(Clone, Copy)]
enum ReadUpTo {
    Given {
        last_read: i64,
        pings_until: Option<i64>,
    },
    Latest,
}

/// Newest top-level message of a channel the reader may read (respecting the read-history
/// floor `since`, and without `join` and `leave` messages unless `notices`), or of a DM.
async fn latest_readable(
    db: &Db,
    target: ReadTarget,
    since: Option<i64>,
    notices: bool,
) -> Result<Option<i64>, ApiError> {
    let row = match target {
        ReadTarget::Channel(id) => {
            let sql = match notices {
                true => {
                    "SELECT MAX(id) FROM messages WHERE channel_id = $1 AND thread_root_id IS NULL AND created_at >= $2"
                }
                false => {
                    "SELECT MAX(id) FROM messages WHERE channel_id = $1 AND thread_root_id IS NULL AND created_at >= $2 AND kind NOT IN ('join', 'leave')"
                }
            };
            sqlx::query(sql)
                .bind(id)
                .bind(since.unwrap_or(i64::MIN))
                .fetch_one(db)
                .await?
        }
        ReadTarget::Dm(id) => {
            sqlx::query("SELECT MAX(id) FROM messages WHERE dm_id = $1 AND thread_root_id IS NULL")
                .bind(id)
                .fetch_one(db)
                .await?
        }
        ReadTarget::Thread(_) => return Ok(None),
    };
    Ok(row.try_get::<Option<i64>, _>(0)?)
}

/// Checks access like the message lists, stores the read position and marks pings seen, then
/// echoes `read_updated` to the reader's connections when something changed. Returns the stored
/// position (for a DM thread, the given `last_read`, or 0).
async fn read_scope(
    state: &AppState,
    user: &User,
    scope: &str,
    target: ReadTarget,
    up_to: ReadUpTo,
) -> Result<i64, ApiError> {
    let (given, pings_until) = match up_to {
        ReadUpTo::Given {
            last_read,
            pings_until,
        } => (Some(last_read), pings_until),
        ReadUpTo::Latest => (None, None),
    };
    let (since, notices) = match target {
        ReadTarget::Thread(id) => {
            let root = resolve_message(&state.db, id, Some(user), &Proof::none()).await?;
            let mut position_changed = false;
            let (home, position) = match root.thread_home()? {
                ThreadHome::Channel(channel) => {
                    let latest = match given {
                        Some(id) => id,
                        None => {
                            let floor = channel.history_floor(&state.db).await?;
                            let readable = HistoryFloor::sql("m.created_at", "m.author", 3);
                            let sql = format!(
                                "SELECT COALESCE(MAX(m.id),0) FROM messages m WHERE m.thread_root_id=$1
                                 AND m.channel_id=$2 AND {readable} AND {LIVE_MESSAGE}"
                            );
                            floor
                                .bind(
                                    sqlx::query(sqlx::AssertSqlSafe(sql))
                                        .bind(root.key())
                                        .bind(channel.key()),
                                )
                                .fetch_one(&state.db)
                                .await?
                                .try_get(0)?
                        }
                    };
                    let previous = sqlx::query_scalar::<_, i64>(
                        "SELECT last_read FROM read_state WHERE username = $1 AND scope = $2",
                    )
                    .bind(&user.username)
                    .bind(scope)
                    .fetch_optional(&state.db)
                    .await?
                    .unwrap_or(0);
                    let stored = if latest > 0 {
                        let stored =
                            crate::db::touch::store_read(&state.db, &user.username, scope, latest)
                                .await?;
                        position_changed = stored > previous;
                        Some(stored)
                    } else {
                        None
                    };
                    (format!("c{}", channel.id()), stored)
                }
                ThreadHome::Dm { id: dm, users: _ } => {
                    resolve_dm(&state.db, dm, user).await?;
                    (format!("d{dm}"), None)
                }
            };
            let seen = mark_seen(
                &state.db,
                &user.username,
                SeenScope::Thread {
                    scope: &home,
                    root: id,
                },
                pings_until,
            )
            .await?;
            let last_read = position.or(given).unwrap_or(0);
            if position_changed || seen.is_some() {
                state.hub.broadcast(WsEvent::ReadUpdated {
                    username: user.username.clone(),
                    scope: scope.to_string(),
                    last_read,
                    pings_until: seen.unwrap_or(0),
                });
            }
            return Ok(last_read);
        }
        ReadTarget::Channel(id) => {
            let channel = resolve_channel(&state.db, id, Some(user), &Proof::none()).await?;
            let since = match given {
                Some(_) => None,
                None => channel.history_floor(&state.db).await?.since(),
            };
            (since, channel.shows_membership_notices())
        }
        ReadTarget::Dm(id) => {
            resolve_dm(&state.db, id, user).await?;
            (None, true)
        }
    };
    let current = || async {
        Ok::<i64, ApiError>(
            sqlx::query("SELECT last_read FROM read_state WHERE username = $1 AND scope = $2")
                .bind(&user.username)
                .bind(scope)
                .fetch_optional(&state.db)
                .await?
                .map(|r| r.try_get(0))
                .transpose()?
                .unwrap_or(0),
        )
    };
    let wanted = match given {
        Some(last_read) => Some(last_read),
        None => {
            let latest = latest_readable(&state.db, target, since, notices).await?;
            let stored = current().await?;
            latest.filter(|latest| *latest > stored)
        }
    };
    let stored = match wanted {
        Some(last_read) => {
            crate::db::touch::store_read(&state.db, &user.username, scope, last_read).await?
        }
        None => current().await?,
    };
    let seen = mark_seen(
        &state.db,
        &user.username,
        SeenScope::Scope(scope),
        pings_until,
    )
    .await?;
    if wanted == Some(stored) || seen.is_some() {
        state.hub.broadcast(WsEvent::ReadUpdated {
            username: user.username.clone(),
            scope: scope.to_string(),
            last_read: stored,
            pings_until: seen.unwrap_or(0),
        });
    }
    if given.is_none() && matches!(target, ReadTarget::Channel(_) | ReadTarget::Dm(_)) {
        let threads = sqlx::query(
            "SELECT thread_root_id, MAX(id) FROM pings WHERE username = $1 AND scope = $2 AND seen = 0 AND thread_root_id IS NOT NULL GROUP BY thread_root_id",
        )
        .bind(&user.username)
        .bind(scope)
        .fetch_all(&state.db)
        .await?;
        for row in threads {
            let root: i64 = row.try_get(0)?;
            let until: i64 = row.try_get(1)?;
            let changed = sqlx::query(
                "UPDATE pings SET seen = 1 WHERE username = $1 AND scope = $2 AND seen = 0 AND thread_root_id = $3 AND id <= $4",
            )
            .bind(&user.username)
            .bind(scope)
            .bind(root)
            .bind(until)
            .execute(&state.db)
            .await?
            .rows_affected();
            if changed > 0 {
                state.hub.broadcast(WsEvent::ReadUpdated {
                    username: user.username.clone(),
                    scope: format!("t{root}"),
                    last_read: 0,
                    pings_until: until,
                });
            }
        }
    }
    Ok(stored)
}

/// Marks a DM read up to its newest message and its pings seen, like `POST /api/v1/read/batch`.
pub(crate) async fn read_dm_latest(state: &AppState, user: &User, id: i64) -> Result<(), ApiError> {
    read_scope(
        state,
        user,
        &format!("d{id}"),
        ReadTarget::Dm(id),
        ReadUpTo::Latest,
    )
    .await?;
    Ok(())
}

pub(crate) const READ_BATCH_MAX: usize = 200;
pub(crate) const READ_BATCHES_PER_MINUTE: u32 = 30;

static READ_BATCHES: std::sync::LazyLock<Keyed> = std::sync::LazyLock::new(|| {
    Keyed::new(
        Policy::Window {
            limit: READ_BATCHES_PER_MINUTE,
            window: std::time::Duration::from_secs(60),
        },
        100_000,
    )
});

/// Mark several channels, DMs and threads read.
#[derive(Deserialize, ToSchema)]
pub struct ReadBatchReq {
    /// Up to 200 scopes: `c<channel id>`, `d<dm id>` or `t<thread root id>`. Repeated scopes
    /// count once.
    #[schema(example = json!(["c12", "d4", "t918"]))]
    scopes: Vec<String>,
}

/// Mark channels, DMs and threads read
///
/// For each scope the caller can read, with the same checks as `POST /api/v1/read`: stores the
/// newest top-level message the caller may read (respecting read-history limits, and leaving
/// out `join` and `leave` messages that are hidden from the caller) as the read position and marks every unseen ping of the caller in the scope as seen (for a thread scope,
/// the pings on its replies). Scopes the caller cannot read are skipped without any sign, so the
/// response is the same for every list of valid scope names. Emits one `read_updated` per scope
/// that changed to the caller's connections. Requires a bearer token. General rate-limit bucket,
/// and at most 30 batches per minute per account.
#[utoipa::path(post, path = "/api/v1/read/batch", tag = "Messages", request_body = ReadBatchReq, responses((status = 200, description = "Readable scopes were marked read; others were skipped", body = OkResp), (status = 400, description = "A scope is not `c`, `d` or `t` followed by digits (`Invalid scope`), or more than 200 scopes were sent (`Too many scopes`). Malformed JSON or a missing `Content-Type` give plain-text 400/415 framework errors", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 422, description = "The body is not valid for this schema (plain-text framework error)", content_type = "text/plain", body = String), (status = 429, description = "Too many requests in the general bucket, or more than 30 batches in a minute (`Too many attempts. Try again later`)", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn mark_read_batch(
    State(state): State<AppState>,
    Authed(user): Authed,
    Json(req): Json<ReadBatchReq>,
) -> Result<Json<OkResp>, ApiError> {
    let ReadBatchReq { scopes } = req;
    if scopes.len() > READ_BATCH_MAX {
        return Err(ApiError::invalid("Too many scopes", "scopes"));
    }
    let mut targets = Vec::with_capacity(scopes.len());
    let mut seen = std::collections::HashSet::with_capacity(scopes.len());
    for scope in scopes {
        let target =
            ReadTarget::parse(&scope).ok_or_else(|| ApiError::invalid("Invalid scope", "scope"))?;
        if seen.insert(scope.clone()) {
            targets.push((scope, target));
        }
    }
    // Resolve explicit thread scopes before channel and DM scopes. A channel read also clears
    // thread pings and emits a thread update. Processing the explicit scope first keeps one
    // `read_updated` event per changed scope when a batch names both forms.
    targets.sort_by_key(|(_, target)| match target {
        ReadTarget::Thread(_) => 0,
        ReadTarget::Channel(_) | ReadTarget::Dm(_) => 1,
    });
    if !READ_BATCHES.take(
        &format!("{}\n{}", pool_key(&state.db), user.username),
        1.0,
        Instant::now(),
    ) {
        return Err(slow_down());
    }
    for (scope, target) in targets {
        match read_scope(&state, &user, &scope, target, ReadUpTo::Latest).await {
            Ok(_) => {}
            Err(e) if e.status().is_client_error() => {}
            Err(e) => return Err(e),
        }
    }
    Ok(ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::access::perms::Perm;
    use crate::api::access::reference_channel_access as channel_access;
    use crate::api::access::resolve_server;
    use crate::api::pings::{GroupKind, GroupMention};
    use crate::api::test_util::{add_member, done, mem_user, temp_state};

    async fn general_id(db: &Db) -> i64 {
        sqlx::query("SELECT id FROM channels WHERE server = 'rchat'")
            .fetch_one(db)
            .await
            .expect("general channel")
            .try_get(0)
            .expect("channel id")
    }

    #[tokio::test]
    async fn read_markers_need_access_to_the_scope() {
        let (state, path) = temp_state("read_access").await;
        let db = &state.db;
        let cid = general_id(db).await;
        let hidden: i64 = sqlx::query("INSERT INTO channels(server, name, kind, created_at) VALUES('rchat', 'hidden', 'text', 1) RETURNING id")
            .fetch_one(db)
            .await
            .expect("channel")
            .try_get(0)
            .expect("id");
        sqlx::query("INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history) VALUES($1, 'u:hist', 1, 1, 1)")
            .bind(hidden)
            .execute(db)
            .await
            .expect("restrict");
        crate::api::test_util::restrict_ruled(db).await;
        let dm: i64 =
            sqlx::query("INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob') RETURNING id")
                .fetch_one(db)
                .await
                .expect("dm")
                .try_get(0)
                .expect("dm id");
        sqlx::query(
            "INSERT INTO server_bans(server, username, created_at) VALUES('rchat', 'eve', 1)",
        )
        .execute(db)
        .await
        .expect("ban");
        let mark = |who: &'static str, scope: String| {
            let state = state.clone();
            async move {
                mark_read(
                    State(state),
                    Authed(mem_user(who, false)),
                    Json(ReadReq {
                        scope,
                        last_read: 7,
                        pings_until: None,
                    }),
                )
                .await
                .map(|Json(r)| r.last_read)
                .map_err(|ApiError(code, _, _)| code)
            }
        };
        assert_eq!(
            mark("carol", format!("c{hidden}")).await,
            Err(StatusCode::NOT_FOUND)
        );
        assert_eq!(
            mark("eve", format!("c{cid}")).await,
            Err(StatusCode::NOT_FOUND)
        );
        assert_eq!(
            mark("carol", format!("d{dm}")).await,
            Err(StatusCode::NOT_FOUND)
        );
        assert_eq!(
            mark("carol", "c999999".to_string()).await,
            Err(StatusCode::NOT_FOUND)
        );
        assert_eq!(
            mark("carol", "d999999".to_string()).await,
            Err(StatusCode::NOT_FOUND)
        );
        assert_eq!(
            mark("carol", "c99999999999999999999".to_string()).await,
            Err(StatusCode::BAD_REQUEST)
        );
        let rows: i64 = sqlx::query("SELECT COUNT(*) FROM read_state")
            .fetch_one(db)
            .await
            .expect("count")
            .try_get(0)
            .expect("n");
        assert_eq!(rows, 0);
        assert_eq!(mark("carol", format!("c{cid}")).await, Ok(7));
        assert_eq!(mark("hist", format!("c{hidden}")).await, Ok(7));
        assert_eq!(mark("bob", format!("d{dm}")).await, Ok(7));
        done(state, path).await;
    }

    #[tokio::test]
    async fn mark_unread_moves_the_reader_back_only() {
        let (state, path) = temp_state("mark_unread").await;
        let db = &state.db;
        let cid = general_id(db).await;
        let hidden = add_channel(db, "hidden", "text").await;
        perm(db, hidden, "u:bob", 1).await;
        for who in ["alice", "bob"] {
            add_member(db, "rchat", who, 0, 0, 0).await;
        }
        let dm: i64 =
            sqlx::query("INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob') RETURNING id")
                .fetch_one(db)
                .await
                .expect("dm")
                .try_get(0)
                .expect("dm id");
        let t = now();
        let first = post(db, cid, "bob", "one", t).await;
        let second = post(db, cid, "bob", "two", t).await;
        let reply = insert(db, Some(cid), None, Some(first), "bob").await;
        let secret = post(db, hidden, "bob", "secret", t).await;
        let in_dm = insert(db, None, Some(dm), None, "bob").await;
        let mut rx = state.hub.subscribe();
        let unread = |who: &'static str, from: i64| {
            let state = state.clone();
            async move {
                mark_unread(
                    State(state),
                    Authed(mem_user(who, false)),
                    Json(UnreadReq { from }),
                )
                .await
                .map(|Json(r)| (r.scope, r.last_read))
                .map_err(|ApiError(code, _, _)| code)
            }
        };
        let scope = format!("c{cid}");
        crate::db::touch::store_read(db, "alice", &scope, second)
            .await
            .expect("read");
        assert_eq!(
            unread("alice", second).await,
            Ok((scope.clone(), second - 1))
        );
        assert_eq!(
            unread("alice", second).await,
            Ok((scope.clone(), second - 1))
        );
        assert_eq!(unread("alice", 999_999).await, Err(StatusCode::NOT_FOUND));
        assert_eq!(
            crate::db::touch::store_read(db, "alice", &scope, second)
                .await
                .expect("forward"),
            second
        );
        assert_eq!(unread("alice", first).await, Ok((scope.clone(), first - 1)));
        assert_eq!(unread("alice", reply).await, Err(StatusCode::BAD_REQUEST));
        assert_eq!(unread("alice", secret).await, Err(StatusCode::NOT_FOUND));
        assert_eq!(unread("carol", in_dm).await, Err(StatusCode::NOT_FOUND));
        assert_eq!(unread("alice", in_dm).await, Ok((format!("d{dm}"), 0)));
        let mut moved = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            if let WsEvent::ReadMarkedUnread {
                username,
                scope,
                last_read,
            } = ev
            {
                moved.push((username, scope, last_read));
            }
        }
        assert_eq!(
            moved,
            vec![
                ("alice".to_string(), scope.clone(), second - 1),
                ("alice".to_string(), scope, first - 1)
            ]
        );
        done(state, path).await;
    }

    async fn send(state: &AppState, cid: i64, name: &str) -> Result<Json<Message>, ApiError> {
        send_channel_message(
            State(state.clone()),
            Path(cid),
            Authed(mem_user(name, false)),
            Json(SendReq {
                content: "hello".to_string(),
                media_id: None,
                media_spoiler: None,
                media_alt: None,
                p2p: None,
                reply_to: None,
                mention_reply: true,
                forward_of: None,
                show_source: None,
                include_attachments: None,
                poll: None,
                embeds: Vec::new(),
                no_previews: false,
                e2ee: None,
                expires_in: None,
            }),
        )
        .await
    }

    async fn list(
        state: &AppState,
        cid: i64,
        user: Option<&str>,
    ) -> Result<Vec<Message>, ApiError> {
        channel_messages(
            State(state.clone()),
            MaybeAuthed(user.map(|name| mem_user(name, false))),
            HeaderMap::new(),
            Path(cid),
            Query(PageQuery {
                before: None,
                after: None,
                around: None,
                limit: None,
            }),
        )
        .await
        .map(|r| r.0)
    }

    async fn send_with(
        state: &AppState,
        cid: i64,
        name: &str,
        content: String,
        media_id: Option<&str>,
    ) -> Result<Json<Message>, ApiError> {
        send_channel_message(
            State(state.clone()),
            Path(cid),
            Authed(mem_user(name, false)),
            Json(SendReq {
                content,
                media_id: media_id.map(str::to_string),
                media_spoiler: None,
                media_alt: None,
                p2p: None,
                reply_to: None,
                mention_reply: true,
                forward_of: None,
                show_source: None,
                include_attachments: None,
                poll: None,
                embeds: Vec::new(),
                no_previews: false,
                e2ee: None,
                expires_in: None,
            }),
        )
        .await
    }

    async fn add_media(db: &Db, id: &str, uploader: Option<&str>) {
        sqlx::query("INSERT INTO media(id, filename, mime, size, data, uploader, uploaded_at) VALUES($1, 'a.txt', 'text/plain', 1, $2, $3, $4)")
            .bind(id)
            .bind(vec![0u8])
            .bind(uploader)
            .bind(now())
            .execute(db)
            .await
            .expect("insert media");
    }

    #[tokio::test]
    async fn message_length_limit() {
        let (state, path) = temp_state("msg_len").await;
        let cid = general_id(&state.db).await;
        add_member(&state.db, "rchat", "alice", 0, 0, now()).await;
        let ok = send_with(
            &state,
            cid,
            "alice",
            "😀".repeat(state.limits.message_max_chars),
            None,
        )
        .await;
        assert_eq!(
            ok.expect("4000 emoji ok").0.content.chars().count(),
            state.limits.message_max_chars
        );
        let long = send_with(
            &state,
            cid,
            "alice",
            "a".repeat(state.limits.message_max_chars + 1),
            None,
        )
        .await;
        assert!(matches!(long, Err(ApiError(StatusCode::BAD_REQUEST, _, _))));
        let dm: i64 =
            sqlx::query("INSERT INTO dms(user_a, user_b) VALUES('alice', 'alice') RETURNING id")
                .fetch_one(&state.db)
                .await
                .expect("insert dm")
                .try_get(0)
                .expect("dm id");
        let dm_long = send_dm_message(
            State(state.clone()),
            Path(dm),
            Authed(mem_user("alice", false)),
            Json(SendReq {
                content: "a".repeat(state.limits.message_max_chars + 1),
                media_id: None,
                media_spoiler: None,
                media_alt: None,
                p2p: None,
                reply_to: None,
                mention_reply: true,
                forward_of: None,
                show_source: None,
                include_attachments: None,
                poll: None,
                embeds: Vec::new(),
                no_previews: false,
                e2ee: None,
                expires_in: None,
            }),
        )
        .await;
        assert!(matches!(
            dm_long,
            Err(ApiError(StatusCode::BAD_REQUEST, _, _))
        ));
        done(state, path).await;
    }

    #[tokio::test]
    async fn sending_and_editing_apply_the_current_authors_controls() {
        let (state, path) = temp_state("message_author_controls").await;
        let db = &state.db;
        let cid = general_id(db).await;
        crate::db::NewUser::plain("alice").add(db).await;
        add_member(db, "rchat", "alice", 0, 0, now()).await;
        let file = "f1".repeat(16);
        add_media(db, &file, Some("alice")).await;
        for (key, value) in [
            ("message_chars", "12"),
            ("asset_uploads", "false"),
            ("asset_previews", "false"),
        ] {
            let assigned = sqlx::query("INSERT INTO user_policy(uid,key,value,set_at) SELECT uid,$1,$2,1 FROM users WHERE username='alice'")
                .bind(key).bind(value).execute(db).await.unwrap();
            assert_eq!(assigned.rows_affected(), 1);
        }
        let posted = send_with(&state, cid, "alice", "short".into(), None)
            .await
            .unwrap()
            .0;
        assert!(posted.no_previews);
        let too_long = "x".repeat(13);
        for error in [
            send_with(&state, cid, "alice", too_long.clone(), None)
                .await
                .err()
                .unwrap(),
            edit(&state, posted.id, "alice", &too_long)
                .await
                .err()
                .unwrap(),
        ] {
            let reason = error.reason().unwrap();
            assert_eq!(reason.kind, rchat_wire::ReasonKind::Limit);
            assert_eq!(reason.control.as_deref(), Some("message_chars"));
            assert_eq!(reason.value, Some(12));
        }
        let error = send_with(&state, cid, "alice", String::new(), Some(&file))
            .await
            .err()
            .unwrap();
        assert_eq!(error.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            error.reason().unwrap().kind,
            rchat_wire::ReasonKind::OffAccount
        );
        sqlx::query("DELETE FROM user_policy WHERE key='asset_uploads'")
            .execute(db)
            .await
            .unwrap();
        let Json(accepted) = send_with(&state, cid, "alice", String::new(), Some(&file))
            .await
            .unwrap();
        assert_eq!(accepted.media.unwrap().id, file);
        done(state, path).await;
    }

    #[tokio::test]
    async fn messages_over_the_configured_length_are_refused() {
        let (state, path) = temp_state("msg_len_configured").await;
        let wide = state.clone();
        let state = state.with_limits(std::sync::Arc::new(crate::limits::Limits {
            message_max_chars: 10,
            ..Default::default()
        }));
        let cid = general_id(&state.db).await;
        add_member(&state.db, "rchat", "alice", 0, 0, now()).await;
        let long = send_with(&state, cid, "alice", "a".repeat(11), None).await;
        assert!(
            matches!(&long, Err(ApiError(StatusCode::BAD_REQUEST, m, _)) if m == "Message must be at most 10 characters"),
            "{:?}",
            long.err()
        );
        let note = send_with(&state, cid, "alice", "😀".repeat(10), None)
            .await
            .expect("10 fit")
            .0;
        assert!(matches!(
            edit(&state, note.id, "alice", &"b".repeat(11)).await,
            Err(ApiError(StatusCode::BAD_REQUEST, _, _))
        ));
        edit(&state, note.id, "alice", &"b".repeat(10))
            .await
            .expect("10 fit");
        let wider = send_with(&wide, cid, "alice", "a".repeat(11), None)
            .await
            .expect("the default allows 11");
        assert_eq!(wider.0.content.chars().count(), 11);
        done(state, path).await;
    }

    #[tokio::test]
    async fn media_single_use() {
        let (state, path) = temp_state("media_once").await;
        let cid = general_id(&state.db).await;
        add_member(&state.db, "rchat", "alice", 0, 0, now()).await;
        add_member(&state.db, "rchat", "bob", 0, 0, now()).await;
        let owned = "aa".repeat(16);
        add_media(&state.db, &owned, Some("alice")).await;
        let stolen = send_with(&state, cid, "bob", String::new(), Some(&owned)).await;
        assert!(matches!(stolen, Err(ApiError(StatusCode::FORBIDDEN, _, _))));
        let first = send_with(&state, cid, "alice", String::new(), Some(&owned))
            .await
            .expect("owner attaches")
            .0;
        assert_eq!(first.media.map(|m| m.id), Some(owned.clone()));
        let reuse = send_with(&state, cid, "alice", String::new(), Some(&owned)).await;
        assert!(matches!(
            reuse,
            Err(ApiError(StatusCode::BAD_REQUEST, _, _))
        ));
        let legacy = "bb".repeat(16);
        add_media(&state.db, &legacy, None).await;
        for who in ["bob", "alice"] {
            let claimed = send_with(&state, cid, who, String::new(), Some(&legacy)).await;
            assert!(
                matches!(claimed, Err(ApiError(StatusCode::FORBIDDEN, _, _))),
                "uploads without an uploader belong to nobody"
            );
        }
        let unknown = send_with(&state, cid, "bob", String::new(), Some(&"cc".repeat(16))).await;
        assert!(matches!(
            unknown,
            Err(ApiError(StatusCode::BAD_REQUEST, _, _))
        ));
        let count: i64 = sqlx::query("SELECT COUNT(*) FROM messages WHERE media_id IS NOT NULL")
            .fetch_one(&state.db)
            .await
            .expect("count")
            .try_get(0)
            .expect("count value");
        assert_eq!(count, 1);
        done(state, path).await;
    }

    async fn set_switch(db: &Db, key: &str, on: bool) {
        sqlx::query("INSERT INTO settings(key, value) VALUES($1, $2) ON CONFLICT(key) DO UPDATE SET value = excluded.value")
            .bind(key)
            .bind(if on { "1" } else { "0" })
            .execute(db)
            .await
            .expect("setting");
        Settings::forget(db);
    }

    fn p2p_req(id: &str, size: i64, sha256: Option<&str>) -> SendReq {
        SendReq {
            content: String::new(),
            media_id: None,
            media_spoiler: None,
            media_alt: None,
            p2p: Some(P2pAttachment {
                filename: "big.bin".to_string(),
                size,
                mime: "application/octet-stream".to_string(),
                sha256: sha256.map(str::to_string),
                p2p_id: id.to_string(),
                expires_in_seconds: None,
            }),
            reply_to: None,
            mention_reply: true,
            forward_of: None,
            show_source: None,
            include_attachments: None,
            poll: None,
            embeds: Vec::new(),
            no_previews: false,

            e2ee: None,
            expires_in: None,
        }
    }

    async fn send_req(state: &AppState, cid: i64, req: SendReq) -> Result<Message, ApiError> {
        send_channel_message(
            State(state.clone()),
            Path(cid),
            Authed(mem_user("alice", false)),
            Json(req),
        )
        .await
        .map(|j| j.0)
    }

    #[tokio::test]
    async fn text_only_channels_allow_text_and_block_rich_posts_in_threads_and_forwards() {
        let (state, path) = temp_state("channel_text_only_posts").await;
        let db = &state.db;
        let cid = general_id(db).await;
        add_user(db, "alice", "Alice").await;
        add_member(db, "rchat", "alice", 0, 0, 1).await;
        let target = (Some(cid), None, None);
        let old = say(&state, target, "alice", "A link").await;
        assert!(!old.no_previews);
        sqlx::query("UPDATE channels SET text_only = 1 WHERE id = $1")
            .bind(cid)
            .execute(db)
            .await
            .expect("enable");
        let link = say(&state, target, "alice", "See https://example.org").await;
        assert!(link.no_previews);
        let reply = say(&state, (None, None, Some(old.id)), "alice", "**Reply**").await;
        assert!(reply.no_previews);
        let copy = forward(&state, target, "alice", old.id)
            .await
            .expect("forward text");
        assert!(copy.no_previews);
        for request in [
            serde_json::json!({"content":"file","media_id":"unclaimed"}),
            serde_json::json!({"content":"poll","poll":{"kind":"single","question":"Choose","options":[{"text":"A"},{"text":"B"}]}}),
        ] {
            let req = serde_json::from_value(request).expect("request");
            assert!(
                matches!(send_req(&state, cid, req).await, Err(ApiError(StatusCode::BAD_REQUEST, message, _)) if message == "This channel only accepts text")
            );
        }
        assert!(
            matches!(send_req(&state, cid, p2p_req(&"12".repeat(16), 1, None)).await, Err(ApiError(StatusCode::BAD_REQUEST, message, _)) if message == "This channel only accepts text")
        );
        let edited = edit(&state, old.id, "alice", "See https://example.org")
            .await
            .expect("edit");
        assert!(edited.no_previews);
        done(state, path).await;
    }

    fn refused(res: Result<Message, ApiError>, text: &str) -> bool {
        matches!(res, Err(ApiError(StatusCode::FORBIDDEN, ref m, _)) if m == text)
    }

    // The two messages the site filter refused: "p2p" was read as "pp" and "kept.txt" as "tit".
    // A file name is read as its stem when its extension is known ("test.js", "cun.ts"); the
    // text of a message is not.
    #[tokio::test]
    async fn ordinary_text_and_file_names_pass_the_site_filter() {
        let (state, path) = temp_state("ordinary_names").await;
        let db = &state.db;
        let cid = general_id(db).await;
        add_member(db, "rchat", "alice", 0, 0, now()).await;
        crate::api::test_util::profanity_on(db).await;
        let text = "a p2p attachment for the channel";
        let mut offer = p2p_req(&"d4".repeat(16), 10, None);
        offer.content = text.to_string();
        if let Some(p2p) = offer.p2p.as_mut() {
            p2p.filename = "attachment-from-alice.txt".to_string();
        }
        let sent = send_req(&state, cid, offer).await.expect("P2P offer posts");
        assert_eq!(sent.content, text);
        for (id, name) in [
            ("m1", "attachment-from-alice.txt"),
            ("m2", "kept.txt"),
            ("m3", "note.txt"),
            ("m4", "test.js"),
            ("m5", "main.cpp"),
            ("m7", "cun.ts"),
        ] {
            add_media(db, id, Some("alice")).await;
            sqlx::query("UPDATE media SET filename = $1 WHERE id = $2")
                .bind(name)
                .bind(id)
                .execute(db)
                .await
                .expect("rename");
            let sent = send_with(&state, cid, "alice", text.to_string(), Some(id))
                .await
                .unwrap_or_else(|ApiError(_, e, _)| panic!("{name}: {e}"))
                .0;
            assert_eq!(sent.media.expect("media").filename, name);
        }
        add_media(db, "m6", Some("alice")).await;
        sqlx::query("UPDATE media SET filename = 'kept.fuck' WHERE id = 'm6'")
            .execute(db)
            .await
            .expect("rename");
        for (content, media) in [
            ("hello", Some("m6")),
            ("well sh1t", None),
            ("you are a cun.ts", None),
        ] {
            assert!(matches!(
                send_with(&state, cid, "alice", content.to_string(), media).await,
                Err(ApiError(StatusCode::BAD_REQUEST, ref m, _)) if m == "Content blocked by profanity filter"
            ));
        }
        done(state, path).await;
    }

    // P2P files are never checked by the instance filter; uploads to the instance are.
    #[tokio::test]
    async fn p2p_file_names_skip_the_site_filter() {
        let (state, path) = temp_state("p2p_file_names").await;
        let db = &state.db;
        let cid = general_id(db).await;
        add_member(db, "rchat", "alice", 0, 0, now()).await;
        set_switch(db, "profanity_filter", true).await;
        for switch in crate::api::ProfanitySwitch::ALL {
            set_switch(db, switch.key(), true).await;
        }
        let mut req = p2p_req(&"d4".repeat(16), 10, None);
        if let Some(p2p) = req.p2p.as_mut() {
            p2p.filename = "fuck.txt".to_string();
        }
        let sent = send_req(&state, cid, req).await.expect("P2P file posts");
        assert_eq!(sent.media.expect("media").filename, "fuck.txt");
        add_media(db, "m1", Some("alice")).await;
        sqlx::query("UPDATE media SET filename = 'fuck.txt' WHERE id = 'm1'")
            .execute(db)
            .await
            .expect("rename");
        let upload = SendReq {
            media_id: Some("m1".to_string()),
            p2p: None,
            ..p2p_req(&"e5".repeat(16), 10, None)
        };
        assert!(matches!(
            send_req(&state, cid, upload).await,
            Err(ApiError(StatusCode::BAD_REQUEST, ref m, _)) if m == "Content blocked by profanity filter"
        ));
        done(state, path).await;
    }

    #[tokio::test]
    async fn p2p_ids_of_another_hoster_cannot_be_reused() {
        let (state, path) = temp_state("p2p_reuse").await;
        let db = &state.db;
        let cid = general_id(db).await;
        add_member(db, "rchat", "alice", 0, 0, now()).await;
        add_member(db, "rchat", "mallory", 0, 0, now()).await;
        let id = "c3".repeat(16);
        let first = send_req(&state, cid, p2p_req(&id, 10, Some(&"aa".repeat(32))))
            .await
            .expect("alice hosts the file")
            .media
            .expect("media");
        assert_eq!(first.hoster.as_deref(), Some("alice"));
        let as_mallory = |id: String| {
            send_channel_message(
                State(state.clone()),
                Path(cid),
                Authed(mem_user("mallory", false)),
                Json(p2p_req(&id, 10, Some(&"bb".repeat(32)))),
            )
        };
        let mixed = "aBcD".repeat(8);
        let stored = send_req(&state, cid, p2p_req(&mixed, 10, None))
            .await
            .expect("ids in any letter case are accepted")
            .media
            .expect("media");
        assert_eq!(stored.id, mixed.to_ascii_lowercase(), "and kept lowercase");
        let kept: String =
            sqlx::query("SELECT media_id FROM messages WHERE id = (SELECT MAX(id) FROM messages)")
                .fetch_one(db)
                .await
                .expect("row")
                .try_get(0)
                .expect("id");
        assert_eq!(kept, mixed.to_ascii_lowercase());
        for reuse in [
            id.clone(),
            id.to_ascii_uppercase(),
            mixed.clone(),
            mixed.to_ascii_lowercase(),
        ] {
            assert!(
                matches!(
                    as_mallory(reuse).await,
                    Err(ApiError(StatusCode::BAD_REQUEST, ref m, _)) if m == "Invalid p2p_id"
                ),
                "another hoster's id is refused"
            );
        }
        assert!(
            as_mallory("d4".repeat(16)).await.is_ok(),
            "fresh ids still work"
        );
        send_req(&state, cid, p2p_req(&id, 10, Some(&"aa".repeat(32))))
            .await
            .expect("the hoster may post its own id again");
        let rows: i64 = sqlx::query("SELECT COUNT(*) FROM messages WHERE media_id = $1")
            .bind(&id)
            .fetch_one(db)
            .await
            .expect("count")
            .try_get(0)
            .expect("count value");
        assert_eq!(rows, 2);
        done(state, path).await;
    }

    #[tokio::test]
    async fn p2p_attachments_follow_their_own_switch_and_carry_a_hash() {
        let (state, path) = temp_state("p2p_switch").await;
        let db = &state.db;
        let cid = general_id(db).await;
        add_user(db, "alice", "Alice").await;
        add_member(db, "rchat", "alice", 0, 0, now()).await;
        let hash = "AB".repeat(32);
        set_switch(db, "asset_uploads", false).await;
        let big = send_req(&state, cid, p2p_req(&"1a".repeat(16), 5 << 30, Some(&hash)))
            .await
            .expect("P2P works with uploads off and has no size cap")
            .media
            .expect("media");
        assert_eq!(big.size, Some(5 << 30));
        assert_eq!(big.sha256, Some("ab".repeat(32)), "stored lowercase");
        let listed = list(&state, cid, Some("alice")).await.expect("list");
        let row = listed.iter().find_map(|m| m.media.clone()).expect("row");
        assert_eq!(row.sha256, Some("ab".repeat(32)));
        let old = send_req(&state, cid, p2p_req(&"2b".repeat(16), 10, None))
            .await
            .expect("older clients send no hash")
            .media
            .expect("media");
        assert_eq!(old.sha256, None);
        for key in ["p2p", "p2p_attachments"] {
            sqlx::query("INSERT INTO user_policy(uid,key,value,set_at) SELECT uid,$1,'false',1 FROM users WHERE username='alice'")
                .bind(key)
                .execute(db)
                .await
                .unwrap();
            let answer = send_req(&state, cid, p2p_req(&"2c".repeat(16), 1, None)).await;
            assert!(matches!(answer, Err(ApiError(StatusCode::FORBIDDEN, _, _))));
            sqlx::query("DELETE FROM user_policy WHERE key=$1")
                .bind(key)
                .execute(db)
                .await
                .unwrap();
        }
        for (id, size, sha) in [
            ("3c".repeat(16), 1i64 << 53, Some(hash.clone())),
            ("3d".repeat(16), -1, Some(hash.clone())),
            ("3e".repeat(16), 10, Some("ab".repeat(31))),
            ("3f".repeat(16), 10, Some("zz".repeat(32))),
        ] {
            assert!(
                matches!(
                    send_req(&state, cid, p2p_req(&id, size, sha.as_deref())).await,
                    Err(ApiError(StatusCode::BAD_REQUEST, _, _))
                ),
                "{size} {sha:?}"
            );
        }
        let mut bad_mime = p2p_req(&"40".repeat(16), 1, None);
        if let Some(p2p) = &mut bad_mime.p2p {
            p2p.mime = "text/html\r\nx".to_string();
        }
        assert!(send_req(&state, cid, bad_mime).await.is_err());
        add_media(db, &"5a".repeat(16), Some("bob")).await;
        assert!(
            matches!(
                send_req(&state, cid, p2p_req(&"5A".repeat(16), 1, None)).await,
                Err(ApiError(StatusCode::BAD_REQUEST, _, _))
            ),
            "a P2P id can't name a stored server file"
        );
        add_media(db, &"6b".repeat(16), Some("alice")).await;
        assert!(refused(
            send_with(&state, cid, "alice", String::new(), Some(&"6b".repeat(16)))
                .await
                .map(|j| j.0),
            "File uploads are turned off on this server"
        ));
        set_switch(db, "asset_uploads", true).await;
        set_switch(db, "p2p_attachments", false).await;
        assert!(refused(
            send_req(&state, cid, p2p_req(&"7c".repeat(16), 1, None)).await,
            "P2P attachments are turned off on this server"
        ));
        assert!(
            send_with(&state, cid, "alice", String::new(), Some(&"6b".repeat(16)))
                .await
                .is_ok()
        );
        set_switch(db, "asset_uploads", false).await;
        assert!(Settings::cached(db).await.text_only());
        add_media(db, &"8d".repeat(16), Some("alice")).await;
        assert!(refused(
            send_with(&state, cid, "alice", String::new(), Some(&"8d".repeat(16)))
                .await
                .map(|j| j.0),
            "Attachments are turned off on this server"
        ));
        assert!(refused(
            send_req(&state, cid, p2p_req(&"9e".repeat(16), 1, None)).await,
            "Attachments are turned off on this server"
        ));
        let dm: i64 =
            sqlx::query("INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob') RETURNING id")
                .fetch_one(db)
                .await
                .expect("dm")
                .try_get(0)
                .expect("dm id");
        let in_dm = send_dm_message(
            State(state.clone()),
            Path(dm),
            Authed(mem_user("alice", false)),
            Json(p2p_req(&"af".repeat(16), 1, None)),
        )
        .await;
        assert!(
            matches!(in_dm, Err(ApiError(StatusCode::FORBIDDEN, _, _))),
            "DMs too"
        );
        let text = send_with(&state, cid, "alice", "just text 😀".to_string(), None).await;
        assert!(text.is_ok(), "text and emoji still work");
        done(state, path).await;
    }

    #[tokio::test]
    async fn forwarded_copies_can_omit_an_attachment_and_its_metadata() {
        let (state, path) = temp_state("forward_omit_file").await;
        let db = &state.db;
        let channel = general_id(db).await;
        add_member(db, "rchat", "alice", 0, 0, now()).await;
        let file = "cd".repeat(16);
        add_media(db, &file, Some("alice")).await;
        let source = send_with(&state, channel, "alice", String::new(), Some(&file))
            .await
            .expect("file-only message")
            .0;
        let mut req = SendReq::text(String::new(), None);
        req.forward_of = Some(source.id);
        req.show_source = Some(false);
        req.include_attachments = Some(false);
        let copy = send_req(&state, channel, req)
            .await
            .expect("forward without file");
        assert!(copy.media.is_none() && copy.embeds.is_empty());
        let receipt = copy.forward.as_ref().expect("source receipt");
        assert_eq!(receipt.source_id, source.id);
        assert!(receipt.dropped.is_none());
        let stored = serde_json::to_string(&copy).expect("wire response");
        assert!(!stored.contains("a.txt") && !stored.contains(&file));
        let again = forward(&state, (Some(channel), None, None), "alice", copy.id)
            .await
            .expect("forward a file-free receipt");
        assert!(again.media.is_none());
        assert!(again.forward.expect("copy receipt").dropped.is_none());
        assert_eq!(
            crate::api::media::references(db, &file)
                .await
                .expect("file refs"),
            1
        );
        set_switch(db, "asset_uploads", false).await;
        let named = forward(&state, (Some(channel), None, None), "alice", source.id)
            .await
            .expect("existing file-unavailable receipt");
        assert!(named.forward.as_ref().expect("receipt").dropped.is_some());
        let mut req = SendReq::text(String::new(), None);
        req.forward_of = Some(named.id);
        req.include_attachments = Some(false);
        let unnamed = send_req(&state, channel, req)
            .await
            .expect("omit unavailable file name");
        assert!(unnamed.forward.expect("receipt").dropped.is_none());
        done(state, path).await;
    }

    #[tokio::test]
    async fn forwards_drop_server_files_while_uploads_are_off() {
        let (state, path) = temp_state("fwd_uploads_off").await;
        let db = &state.db;
        let cid = general_id(db).await;
        add_member(db, "rchat", "alice", 0, 0, now()).await;
        let id = "c0".repeat(16);
        add_media(db, &id, Some("alice")).await;
        let src = send_with(&state, cid, "alice", "look".to_string(), Some(&id))
            .await
            .expect("source")
            .0;
        set_switch(db, "asset_uploads", false).await;
        let mut req = p2p_req(&"c1".repeat(16), 1, None);
        req.p2p = None;
        req.forward_of = Some(src.id);
        let copy = send_req(&state, cid, req).await.expect("forward");
        assert!(copy.media.is_none());
        assert_eq!(
            copy.forward.and_then(|f| f.dropped),
            Some("a.txt".to_string())
        );
        done(state, path).await;
    }

    fn message_rate(burst: u32, per_minute: u32) -> std::sync::Arc<crate::limits::Limits> {
        std::sync::Arc::new(crate::limits::Limits {
            message_rate_burst: burst,
            message_rate_per_minute: per_minute,
            ..crate::limits::Limits::default()
        })
    }

    fn too_fast(answer: Result<Json<Message>, ApiError>) -> u64 {
        match answer {
            Err(ApiError(StatusCode::TOO_MANY_REQUESTS, text, Some(reason))) => {
                assert_eq!(text, SENDING_TOO_FAST);
                assert_eq!(reason.kind, crate::api::ReasonKind::Rate);
                reason.retry_after.expect("a wait")
            }
            Err(e) => panic!("{e:?}"),
            Ok(_) => panic!("sent past the rate"),
        }
    }

    #[tokio::test]
    async fn account_message_rate_refuses_past_burst() {
        let (state, path) = temp_state("message_rate").await;
        let state = state.with_limits(message_rate(3, 1));
        let db = &state.db;
        let cid = general_id(db).await;
        add_member(db, "rchat", "alice", 0, 0, now()).await;
        add_member(db, "rchat", "bob", 0, 0, now()).await;
        let first_started = tokio::time::Instant::now();
        let root = send(&state, cid, "alice").await.expect("first").0.id;
        let first_finished = tokio::time::Instant::now();
        let _ = send(&state, cid, "alice").await.expect("second");
        let reply = |who: &'static str| {
            send_thread_message(
                State(state.clone()),
                Path(root),
                Authed(mem_user(who, false)),
                Json(SendReq {
                    content: "in the thread".to_string(),
                    media_id: None,
                    media_spoiler: None,
                    media_alt: None,
                    p2p: None,
                    reply_to: None,
                    mention_reply: true,
                    forward_of: None,
                    show_source: None,
                    include_attachments: None,
                    poll: None,
                    embeds: Vec::new(),
                    no_previews: false,
                    e2ee: None,
                    expires_in: None,
                }),
            )
        };
        let _ = reply("alice").await.expect("third, in a thread");
        // The minute begins when the first send is charged. Time spent
        // completing the three writes counts toward the rounded-up retry time.
        let longest = 60_u64.saturating_sub(first_finished.elapsed().as_secs());
        let retry = too_fast(send(&state, cid, "alice").await);
        let shortest = 60_u64
            .saturating_sub(first_started.elapsed().as_secs())
            .max(1);
        assert!(
            (shortest..=longest).contains(&retry),
            "{retry} outside {shortest}..={longest}"
        );
        too_fast(reply("alice").await);
        let dm: i64 =
            sqlx::query("INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob') RETURNING id")
                .fetch_one(db)
                .await
                .expect("dm")
                .try_get(0)
                .expect("dm id");
        let in_dm = |who: &'static str| {
            send_dm_message(
                State(state.clone()),
                Path(dm),
                Authed(mem_user(who, false)),
                Json(SendReq {
                    content: "direct".to_string(),
                    media_id: None,
                    media_spoiler: None,
                    media_alt: None,
                    p2p: None,
                    reply_to: None,
                    mention_reply: true,
                    forward_of: None,
                    show_source: None,
                    include_attachments: None,
                    poll: None,
                    embeds: Vec::new(),
                    no_previews: false,
                    e2ee: None,
                    expires_in: None,
                }),
            )
        };
        too_fast(in_dm("alice").await);
        let _ = in_dm("bob")
            .await
            .expect("another account has its own count");
        let state = state.with_limits(message_rate(3, 60_000));
        crate::api::test_util::skip(std::time::Duration::from_millis(20)).await;
        let _ = send(&state, cid, "alice")
            .await
            .expect("passes again after the refill");
        done(state, path).await;
    }

    #[tokio::test]
    async fn rate_is_per_account_not_per_address() {
        let (state, path) = temp_state("message_rate_who").await;
        let state = state.with_limits(message_rate(2, 1));
        let db = &state.db;
        let cid = general_id(db).await;
        add_member(db, "rchat", "alice", 0, 0, now()).await;
        add_member(db, "rchat", "bob", 0, 0, now()).await;
        let from = |who: &'static str, ip: [u8; 4]| {
            let state = state.clone();
            crate::api::budget::as_client(std::net::IpAddr::from(ip), async move {
                send(&state, cid, who).await
            })
        };
        let _ = from("alice", [192, 0, 2, 1]).await.expect("one");
        let _ = from("alice", [192, 0, 2, 1]).await.expect("two");
        too_fast(from("alice", [198, 51, 100, 7]).await);
        let _ = from("bob", [192, 0, 2, 1])
            .await
            .expect("the same address, another account");
        done(state, path).await;
    }

    #[tokio::test]
    async fn zero_means_no_rate() {
        for (burst, per_minute) in [(0, 600), (3, 0)] {
            let (state, path) = temp_state("message_rate_off").await;
            let state = state.with_limits(message_rate(burst, per_minute));
            let cid = general_id(&state.db).await;
            add_member(&state.db, "rchat", "alice", 0, 0, now()).await;
            for n in 0..10 {
                let _ = send(&state, cid, "alice")
                    .await
                    .unwrap_or_else(|e| panic!("{burst}/{per_minute} send {n}: {e:?}"));
            }
            done(state, path).await;
        }
    }

    #[tokio::test]
    async fn slowmode_gap() {
        let (state, path) = temp_state("slowmode").await;
        let cid = general_id(&state.db).await;
        sqlx::query("UPDATE channels SET slowmode_seconds = 60 WHERE id = $1")
            .bind(cid)
            .execute(&state.db)
            .await
            .expect("set slowmode");
        add_member(&state.db, "rchat", "alice", 0, 0, now()).await;
        add_member(&state.db, "rchat", "boss", 1, 0, now()).await;
        let _ = send(&state, cid, "alice").await.expect("first send");
        let second = send(&state, cid, "alice").await;
        match second {
            Err(ApiError(StatusCode::TOO_MANY_REQUESTS, msg, reason)) => {
                assert!(
                    msg == "Slow mode: wait 60s" || msg == "Slow mode: wait 59s",
                    "{msg}"
                );
                let reason = reason.expect("a reason");
                assert_eq!(reason.kind, crate::api::ReasonKind::Rate);
                assert_eq!(reason.control.as_deref(), Some("slowmode"));
                assert_eq!(
                    reason
                        .retry_after
                        .map(|wait| format!("Slow mode: wait {wait}s")),
                    Some(msg),
                    "the wait as a number"
                );
            }
            _ => panic!("expected slow mode rejection"),
        }
        let _ = send(&state, cid, "boss").await.expect("admin send 1");
        let _ = send(&state, cid, "boss").await.expect("admin send 2");
        let db = &state.db;
        for (holder, perms) in [
            ("chanmod", Perm::ManageChannels as i64),
            ("msgmod", Perm::BypassSlowmode as i64),
            ("kicker", Perm::Kick as i64 | Perm::DeleteMessages as i64),
            ("writer", 0),
        ] {
            add_member(db, "rchat", holder, 0, 0, now()).await;
            let role: i64 = sqlx::query("INSERT INTO roles(server, name, color, perms) VALUES('rchat', $1, '#ffffff', $2) RETURNING id")
                .bind(holder)
                .bind(perms)
                .fetch_one(db)
                .await
                .expect("role")
                .try_get(0)
                .expect("role id");
            sqlx::query(
                "INSERT INTO user_roles(server, username, role_id) VALUES('rchat', $1, $2)",
            )
            .bind(holder)
            .bind(role)
            .execute(db)
            .await
            .expect("assign");
            if holder == "writer" {
                sqlx::query("INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history) VALUES($1, $2, 1, 1, 1)")
                    .bind(cid)
                    .bind(format!("r:{role}"))
                    .execute(db)
                    .await
                    .expect("send rule");
            }
        }
        for who in ["chanmod", "msgmod"] {
            let _ = send(&state, cid, who).await.expect("exempt 1");
            let _ = send(&state, cid, who).await.expect("exempt 2");
        }
        let _ = send(&state, cid, "kicker").await.expect("kicker 1");
        assert!(matches!(
            send(&state, cid, "kicker").await,
            Err(ApiError(StatusCode::TOO_MANY_REQUESTS, _, _))
        ));
        sqlx::query("UPDATE channels SET restrict_send = 1 WHERE id = $1")
            .bind(cid)
            .execute(db)
            .await
            .expect("restrict send");
        let _ = send(&state, cid, "chanmod").await.expect("managers bypass");
        for who in ["msgmod", "kicker", "alice"] {
            assert!(matches!(
                send(&state, cid, who).await,
                Err(ApiError(StatusCode::FORBIDDEN, _, _))
            ));
        }
        let _ = send(&state, cid, "writer").await.expect("allowed sender");
        assert!(matches!(
            send(&state, cid, "writer").await,
            Err(ApiError(StatusCode::TOO_MANY_REQUESTS, _, _))
        ));
        done(state, path).await;
    }

    #[tokio::test]
    async fn private_channel_history() {
        let (state, path) = temp_state("history").await;
        let cid = general_id(&state.db).await;
        let joined = now() - 1000;
        add_member(&state.db, "rchat", "alice", 0, 0, joined).await;
        for (content, author, at) in [
            ("before", "carol", joined - 500),
            ("after", "alice", joined + 500),
        ] {
            sqlx::query(
                "INSERT INTO messages(channel_id, author, content, created_at) VALUES($1, $2, $3, $4)",
            )
            .bind(cid)
            .bind(author)
            .bind(content)
            .bind(at)
            .execute(&state.db)
            .await
            .expect("insert message");
        }
        sqlx::query(
            "INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history) VALUES($1, 'u:alice', 1, 1, 0)",
        )
        .bind(cid)
        .execute(&state.db)
        .await
        .expect("insert perm");
        crate::api::test_util::restrict_ruled(&state.db).await;
        let visible = list(&state, cid, Some("alice")).await.expect("alice list");
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].content, "after");
        let bob = list(&state, cid, Some("bob")).await;
        assert!(matches!(bob, Err(ApiError(StatusCode::NOT_FOUND, _, _))));
        let guest = list(&state, cid, None).await;
        assert!(matches!(guest, Err(ApiError(StatusCode::NOT_FOUND, _, _))));
        let found = search_with(
            &state,
            Some(&mem_user("alice", false)),
            &HeaderMap::new(),
            query(None),
        )
        .await
        .expect("search");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].message.content, "after");
        done(state, path).await;
    }

    #[tokio::test]
    async fn thread_replies_under_a_root_before_the_floor_stay_hidden() {
        let (state, path) = temp_state("history_thread_root").await;
        let db = &state.db;
        let cid = general_id(db).await;
        let joined = now() - 1000;
        add_member(db, "rchat", "alice", 0, 0, joined).await;
        let insert = |content: &'static str, at: i64, root: Option<i64>| async move {
            sqlx::query("INSERT INTO messages(channel_id, thread_root_id, author, content, created_at) VALUES($1, $2, 'bob', $3, $4) RETURNING id")
                .bind(cid)
                .bind(root)
                .bind(content)
                .bind(at)
                .fetch_one(db)
                .await
                .expect("insert message")
                .try_get::<i64, _>(0)
                .expect("id")
        };
        let old_root = insert("old root", joined - 500, None).await;
        let hidden_reply = insert("reply", joined + 100, Some(old_root)).await;
        let new_root = insert("new root", joined + 200, None).await;
        let shown_reply = insert("reply", joined + 300, Some(new_root)).await;
        sqlx::query(
            "INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history) VALUES($1, 'u:alice', 1, 1, 0)",
        )
        .bind(cid)
        .execute(db)
        .await
        .expect("insert perm");
        crate::api::test_util::restrict_ruled(db).await;
        let alice = mem_user("alice", false);
        let read = |id: i64| {
            let alice = alice.clone();
            async move {
                crate::api::access::resolve_message(db, id, Some(&alice), &Proof::none())
                    .await
                    .map(|_| ())
                    .map_err(|ApiError(code, _, _)| code)
            }
        };
        assert_eq!(read(hidden_reply).await, Err(StatusCode::NOT_FOUND));
        assert_eq!(read(old_root).await, Err(StatusCode::NOT_FOUND));
        assert_eq!(read(shown_reply).await, Ok(()));
        let located = message_location(
            State(state.clone()),
            MaybeAuthed(Some(alice.clone())),
            HeaderMap::new(),
            Path(hidden_reply),
        )
        .await;
        assert!(matches!(
            located,
            Err(ApiError(StatusCode::NOT_FOUND, _, _))
        ));
        done(state, path).await;
    }

    fn query(q: Option<&str>) -> SearchQuery {
        SearchQuery {
            q: q.map(str::to_string),
            server: None,
            channel_id: None,
            from: None,
            narrow: Default::default(),
            before: None,
            after: None,
            before_ts: None,
            after_ts: None,
            offset: None,
            cursor: None,
            servers: None,
        }
    }

    async fn add_user(db: &Db, name: &str, display: &str) {
        crate::db::NewUser::plain(name)
            .shown(display)
            .at(now())
            .add(db)
            .await;
    }

    async fn insert(
        db: &Db,
        cid: Option<i64>,
        dm: Option<i64>,
        root: Option<i64>,
        author: &str,
    ) -> i64 {
        sqlx::query("INSERT INTO messages(channel_id, dm_id, thread_root_id, author, content, created_at) VALUES($1, $2, $3, $4, 'x', $5) RETURNING id")
            .bind(cid)
            .bind(dm)
            .bind(root)
            .bind(author)
            .bind(now())
            .fetch_one(db)
            .await
            .expect("insert message")
            .try_get(0)
            .expect("message id")
    }

    async fn add_channel(db: &Db, name: &str, kind: &str) -> i64 {
        sqlx::query("INSERT INTO channels(server, name, kind, created_at) VALUES('rchat', $1, $2, 0) RETURNING id")
            .bind(name)
            .bind(kind)
            .fetch_one(db)
            .await
            .expect("insert channel")
            .try_get(0)
            .expect("channel id")
    }

    async fn perm(db: &Db, cid: i64, subject: &str, view: i64) {
        sqlx::query("INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history) VALUES($1, $2, $3, 1, 1)")
            .bind(cid)
            .bind(subject)
            .bind(view)
            .execute(db)
            .await
            .expect("insert perm");
        crate::api::test_util::restrict_ruled(db).await;
    }

    #[tokio::test]
    async fn channel_permission_paths_agree() {
        let (state, path) = temp_state("perm_paths").await;
        let db = &state.db;
        let private = add_channel(db, "private", "text").await;
        let t = now();
        for (name, admin, perms) in [
            ("alice", 0, 0),
            ("bob", 0, 0),
            ("mod", 1, Perm::ManageChannels as i64),
            ("kicker", 1, Perm::Kick as i64),
            ("roler", 0, 0),
            ("plainrole", 0, 0),
        ] {
            add_member(db, "rchat", name, admin, perms, t - 100).await;
        }
        for (holder, perms) in [
            ("roler", Perm::ManageChannels as i64),
            ("plainrole", Perm::Kick as i64),
        ] {
            let role: i64 = sqlx::query("INSERT INTO roles(server, name, color, perms) VALUES('rchat', $1, '#ffffff', $2) RETURNING id")
                .bind(holder)
                .bind(perms)
                .fetch_one(db)
                .await
                .expect("role")
                .try_get(0)
                .expect("role id");
            sqlx::query(
                "INSERT INTO user_roles(server, username, role_id) VALUES('rchat', $1, $2)",
            )
            .bind(holder)
            .bind(role)
            .execute(db)
            .await
            .expect("assign role");
        }
        perm(db, private, "u:alice", 0).await;
        perm(db, private, "u:bob", 1).await;
        let needle = post(db, private, "eve", "secret needle", t - 200).await;
        let bare = add_channel(db, "bare", "text").await;
        let hay = post(db, bare, "eve", "secret hay", t - 200).await;
        let cases = [
            (
                private,
                needle,
                "needle",
                1,
                [false, true, true, false, true, false],
            ),
            (
                private,
                needle,
                "needle",
                0,
                [false, true, true, true, true, true],
            ),
            (
                bare,
                hay,
                "hay",
                1,
                [false, false, true, false, true, false],
            ),
            (bare, hay, "hay", 0, [true; 6]),
        ];
        for (cid, msg, word, restrict, wants) in cases {
            sqlx::query("UPDATE channels SET restrict_view = $1 WHERE id = $2")
                .bind(restrict)
                .bind(cid)
                .execute(db)
                .await
                .expect("restrict");
            let names = ["alice", "bob", "mod", "kicker", "roler", "plainrole"];
            for (name, want) in names.into_iter().zip(wants) {
                let user = mem_user(name, false);
                let direct = channel_access(db, "rchat", cid, Some(&user))
                    .await
                    .expect("access")
                    .view();
                let unread = member_channel_rights(db, &user)
                    .await
                    .expect("restricted")
                    .get(&cid)
                    .is_none_or(|a| a.view());
                let rchat = resolve_server(db, "rchat", Some(&user), &Proof::none())
                    .await
                    .expect("rchat");
                let listed = rchat.channel_rights(db).await.expect("visible").shows(cid);
                let searched = found(&state, Some(user), HeaderMap::new(), query(Some(word)))
                    .await
                    .contains(&msg);
                assert_eq!(
                    [direct, unread, listed, searched],
                    [want; 4],
                    "{name} in {cid} restrict {restrict}"
                );
            }
        }
        done(state, path).await;
    }

    #[tokio::test]
    async fn common_terms_page_through_bounded_fts_batches() {
        let (state, path) = temp_state("fts_batches").await;
        let db = &state.db;
        let general = general_id(db).await;
        add_member(db, "rchat", "alice", 0, 0, 0).await;
        let mut wanted = Vec::new();
        for n in 0..3 {
            wanted.push(post(db, general, "eve", &format!("common word {n}"), 1).await);
        }
        sqlx::query("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 6000) INSERT INTO messages(channel_id, author, content, created_at) SELECT $1, 'bob', 'common word other ' || i, 2 FROM n")
            .bind(general)
            .execute(db)
            .await
            .expect("seed others");
        let alice = mem_user("alice", false);
        let mut sq = query(Some("common"));
        sq.from = Some("eve".to_string());
        let stop: i64 = sqlx::query(
            "SELECT id FROM messages WHERE author = 'bob' ORDER BY id DESC LIMIT 1 OFFSET $1",
        )
        .bind(FTS_BATCH * FTS_ROUNDS as i64 - 1)
        .fetch_one(db)
        .await
        .expect("the last match one call reads")
        .try_get(0)
        .expect("id");
        let mut calls = Vec::new();
        loop {
            let (page, next) = search_paged(&state, Some(&alice), &HeaderMap::new(), sq.clone())
                .await
                .expect("search");
            calls.push((page.iter().map(|r| r.message.id).collect::<Vec<_>>(), next));
            match next {
                Some(before) => sq.before = Some(before),
                None => break,
            }
            assert!(calls.len() < 10, "search never finished");
        }
        wanted.reverse();
        assert_eq!(
            calls,
            [(Vec::new(), Some(stop)), (wanted, None)],
            "a filter that drops visible matches stops a call after the batch rounds"
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn replica_history_uses_current_author_and_preview_data() {
        let (current, path) = temp_state("history_primary").await;
        let (replica, other) = temp_state("history_replica").await;
        add_user(&current.db, "alice", "Current").await;
        add_user(&replica.db, "alice", "Previous").await;
        let cid = general_id(&replica.db).await;
        let id = post(&replica.db, cid, "alice", "older message", 1).await;
        sqlx::query("INSERT INTO embeds(url, fetched_at) VALUES('https://example.com', 1)")
            .execute(&replica.db)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO message_embeds(message_id, ord, url) VALUES($1, 0, 'https://example.com')",
        )
        .bind(id)
        .execute(&replica.db)
        .await
        .unwrap();
        let messages = page(
            None,
            &replica.db,
            &current.db,
            Run::Channel {
                key: ChannelKey::fixture(cid),
                notices: true,
            },
            &PageQuery {
                before: Some(id + 1),
                after: None,
                around: None,
                limit: Some(1),
            },
            &HistoryFloor::NONE,
        )
        .await
        .unwrap();
        assert_eq!(messages[0].id, id);
        assert_eq!(messages[0].author.display_name, "Current");
        assert!(messages[0].embeds.is_empty());
        done(replica, other).await;
        done(current, path).await;
    }

    #[tokio::test]
    async fn pages_batch_authors_and_clamp() {
        let (state, path) = temp_state("page_batch").await;
        let db = &state.db;
        let cid = general_id(db).await;
        add_user(db, "alice", "Alice A").await;
        add_user(db, "bob", "Bob B").await;
        let mut ids = Vec::new();
        for n in 0..150 {
            let author = ["alice", "bob", "ghost"][n % 3];
            ids.push(insert(db, Some(cid), None, None, author).await);
        }
        let root = ids[0];
        for author in ["bob", "ghost"] {
            insert(db, Some(cid), None, Some(root), author).await;
        }
        let get = |before: Option<i64>, limit: Option<i64>| {
            let state = state.clone();
            async move {
                channel_messages(
                    State(state),
                    MaybeAuthed(None),
                    HeaderMap::new(),
                    Path(cid),
                    Query(PageQuery {
                        before,
                        after: None,
                        around: None,
                        limit,
                    }),
                )
                .await
                .expect("page")
                .0
            }
        };
        let latest = get(None, None).await;
        assert_eq!(latest.len(), 50);
        assert_eq!(latest.last().map(|m| m.id), ids.last().copied());
        assert!(latest.windows(2).all(|w| w[0].id < w[1].id));
        assert_eq!(get(None, Some(500)).await.len(), 100);
        assert_eq!(get(None, Some(0)).await.len(), 1);
        let tail = get(Some(ids[40]), None).await;
        assert_eq!(tail.len(), 40);
        assert_eq!(tail[0].id, root);
        assert_eq!(tail[0].reply_count, 2);
        let names: HashMap<String, String> = latest
            .iter()
            .map(|m| (m.author.username.clone(), m.author.display_name.clone()))
            .collect();
        assert_eq!(names["alice"], "Alice A");
        assert_eq!(names["bob"], "Bob B");
        assert_eq!(names["ghost"], "ghost");
        let thread = thread_messages(
            State(state.clone()),
            MaybeAuthed(None),
            HeaderMap::new(),
            Path(root),
            Query(PageQuery {
                before: None,
                after: None,
                around: None,
                limit: None,
            }),
        )
        .await
        .expect("thread")
        .0;
        let authors: Vec<&str> = thread
            .iter()
            .map(|m| m.author.display_name.as_str())
            .collect();
        assert_eq!(authors, ["Bob B", "ghost"]);
        let loaded = load_message(db, ids[1], Quotes::Since(&HistoryFloor::NONE))
            .await
            .expect("load")
            .expect("exists");
        assert_eq!(loaded.author.display_name, "Bob B");
        assert!(
            load_message(db, i64::MAX, Quotes::Skip)
                .await
                .expect("load")
                .is_none()
        );
        done(state, path).await;
    }

    async fn unread_map(
        state: &AppState,
        name: &str,
    ) -> HashMap<String, (Option<String>, i64, i64)> {
        unreads(
            State(state.clone()),
            Authed(mem_user(name, false)),
            Query(UnreadsQuery { all: Some(true) }),
        )
        .await
        .expect("unreads")
        .0
        .items
        .into_iter()
        .map(|u| (u.scope, (u.server, u.latest, u.last_read)))
        .collect()
    }

    #[tokio::test]
    async fn unreads_respect_visibility() {
        let (state, path) = temp_state("unread_vis").await;
        let db = &state.db;
        let general = general_id(db).await;
        let private = add_channel(db, "private", "text").await;
        let roled = add_channel(db, "roled", "text").await;
        let empty = add_channel(db, "empty", "text").await;
        let voice = add_channel(db, "voice", "voice").await;
        let t = now();
        for (name, admin, perms) in [
            ("alice", 0, 0),
            ("bob", 0, 0),
            ("mod", 1, Perm::ManageChannels as i64),
            ("kicker", 1, Perm::Kick as i64),
        ] {
            add_member(db, "rchat", name, admin, perms, t).await;
        }
        let role: i64 = sqlx::query("INSERT INTO roles(server, name, color, perms) VALUES('rchat', 'r', '#ffffff', 0) RETURNING id")
            .fetch_one(db)
            .await
            .expect("role")
            .try_get(0)
            .expect("role id");
        sqlx::query("INSERT INTO user_roles(server, username, role_id) VALUES('rchat', 'bob', $1)")
            .bind(role)
            .execute(db)
            .await
            .expect("assign role");
        perm(db, private, "u:alice", 0).await;
        perm(db, private, "u:bob", 1).await;
        perm(db, roled, &format!("r:{role}"), 1).await;
        perm(db, empty, "u:alice", 0).await;
        let nohist = add_channel(db, "nohist", "text").await;
        sqlx::query("INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history) VALUES($1, 'u:alice', 1, 1, 0)")
            .bind(nohist)
            .execute(db)
            .await
            .expect("no history perm");
        crate::api::test_util::restrict_ruled(db).await;
        let at = |when: i64| {
            sqlx::query("INSERT INTO messages(channel_id, author, content, created_at) VALUES($1, 'eve', 'x', $2) RETURNING id")
                .bind(nohist)
                .bind(when)
        };
        let before_join: i64 = at(t - 10)
            .fetch_one(db)
            .await
            .expect("old message")
            .try_get(0)
            .expect("old id");
        let g = insert(db, Some(general), None, None, "eve").await;
        let reply = insert(db, Some(general), None, Some(g), "eve").await;
        let p = insert(db, Some(private), None, None, "eve").await;
        let r = insert(db, Some(roled), None, None, "eve").await;
        insert(db, Some(voice), None, None, "eve").await;
        let dm: i64 =
            sqlx::query("INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob') RETURNING id")
                .fetch_one(db)
                .await
                .expect("dm")
                .try_get(0)
                .expect("dm id");
        let call: i64 = sqlx::query("INSERT INTO messages(dm_id, author, content, kind, created_at) VALUES($1, 'bob', '', 'call', $2) RETURNING id")
            .bind(dm)
            .bind(t)
            .fetch_one(db)
            .await
            .expect("call log")
            .try_get(0)
            .expect("call id");
        sqlx::query("INSERT INTO read_state(username, scope, last_read) VALUES('alice', $1, $2)")
            .bind(format!("c{general}"))
            .bind(g)
            .execute(db)
            .await
            .expect("read state");
        assert!(reply > g);
        let alice = unread_map(&state, "alice").await;
        let rchat = Some("rchat".to_string());
        assert_eq!(alice.len(), 2);
        assert_eq!(alice[&format!("c{general}")], (rchat.clone(), g, g));
        assert_eq!(alice[&format!("d{dm}")], (None, call, 0));
        let bob = unread_map(&state, "bob").await;
        assert_eq!(bob[&format!("c{private}")], (rchat.clone(), p, 0));
        assert_eq!(bob[&format!("c{roled}")], (rchat.clone(), r, 0));
        assert!(!bob.contains_key(&format!("d{dm}")));
        assert_eq!(bob.len(), 3);
        let moderator = unread_map(&state, "mod").await;
        assert!(moderator.contains_key(&format!("c{private}")));
        assert!(moderator.contains_key(&format!("c{roled}")));
        assert!(!moderator.contains_key(&format!("c{empty}")));
        assert!(!moderator.contains_key(&format!("c{voice}")));
        assert_eq!(
            moderator[&format!("c{nohist}")],
            (rchat.clone(), before_join, 0)
        );
        let outsider = unread_map(&state, "zed").await;
        assert!(outsider.is_empty());
        let after_join: i64 = at(t + 10)
            .fetch_one(db)
            .await
            .expect("new message")
            .try_get(0)
            .expect("new id");
        let alice = unread_map(&state, "alice").await;
        assert_eq!(alice[&format!("c{nohist}")], (rchat.clone(), after_join, 0));
        assert!(
            !unread_map(&state, "bob")
                .await
                .contains_key(&format!("c{nohist}"))
        );
        for name in ["alice", "bob", "mod", "kicker"] {
            let user = mem_user(name, false);
            let restricted = member_channel_rights(db, &user).await.expect("restricted");
            let open =
                crate::api::access::perms::ChannelAccess::fixture(masks::BASE & masks::CHANNEL);
            for cid in [general, private, roled, empty, nohist] {
                let want = channel_access(db, "rchat", cid, Some(&user))
                    .await
                    .expect("access");
                let got = restricted.get(&cid).unwrap_or(&open);
                assert_eq!(
                    (got.view(), got.send(), got.history()),
                    (want.view(), want.send(), want.history()),
                    "{name} channel {cid}"
                );
            }
        }
        done(state, path).await;
    }

    async fn post(db: &Db, cid: i64, author: &str, content: &str, at: i64) -> i64 {
        sqlx::query("INSERT INTO messages(channel_id, author, content, created_at) VALUES($1, $2, $3, $4) RETURNING id")
            .bind(cid)
            .bind(author)
            .bind(content)
            .bind(at)
            .fetch_one(db)
            .await
            .expect("insert message")
            .try_get(0)
            .expect("message id")
    }

    async fn found(
        state: &AppState,
        user: Option<User>,
        headers: HeaderMap,
        sq: SearchQuery,
    ) -> Vec<i64> {
        search_with(state, user.as_ref(), &headers, sq)
            .await
            .expect("search")
            .iter()
            .map(|r| r.message.id)
            .collect()
    }

    async fn drop_fts(db: &Db) {
        for stmt in [
            "DROP TRIGGER messages_fts_insert",
            "DROP TRIGGER messages_fts_delete",
            "DROP TRIGGER messages_fts_update",
            "DROP TABLE messages_fts",
        ] {
            sqlx::query(stmt).execute(db).await.expect("drop fts");
        }
        crate::db::set_fts(db, false);
    }

    async fn fts_ok(db: &Db) {
        sqlx::query("INSERT INTO messages_fts(messages_fts, rank) VALUES('integrity-check', 1)")
            .execute(db)
            .await
            .expect("fts index matches messages");
    }

    async fn fts_hits(db: &Db, phrase: &str) -> i64 {
        sqlx::query("SELECT COUNT(*) FROM messages_fts WHERE messages_fts MATCH $1")
            .bind(fts_phrase(phrase))
            .fetch_one(db)
            .await
            .expect("fts count")
            .try_get(0)
            .expect("count value")
    }

    async fn seed(db: &Db, cid: i64, count: i64) {
        sqlx::query("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < $2) INSERT INTO messages(channel_id, author, content, created_at) SELECT $1, 'alice', CASE WHEN i % 50 = 0 THEN 'find the needle ' || i ELSE 'plain hay ' || i END, i FROM n")
            .bind(cid)
            .bind(count)
            .execute(db)
            .await
            .expect("seed messages");
    }

    #[tokio::test]
    async fn search_skips_pin_notices_and_call_logs() {
        let (state, path) = temp_state("search_kinds").await;
        let db = &state.db;
        let cid = general_id(db).await;
        add_member(db, "rchat", "alice", 0, 0, 0).await;
        let t = now();
        let real = post(db, cid, "alice", "needle", t).await;
        for kind in ["pin", "call"] {
            sqlx::query("INSERT INTO messages(channel_id, author, content, kind, created_at) VALUES($1, 'alice', '', $2, $3)")
                .bind(cid)
                .bind(kind)
                .bind(t)
                .execute(db)
                .await
                .expect("system row");
        }
        for q in [Some("needle"), None] {
            let got = found(
                &state,
                Some(mem_user("alice", false)),
                HeaderMap::new(),
                query(q),
            )
            .await;
            assert_eq!(got, vec![real], "q={q:?}");
        }
        done(state, path).await;
    }

    #[tokio::test]
    async fn search_operators_match_the_shared_cases() {
        let cases: serde_json::Value =
            serde_json::from_str(include_str!("../../../../assets/search_cases.json"))
                .expect("search cases");
        for (state, temp) in crate::api::test_util::each_db("search_ops").await {
            let db = &state.db;
            let general = general_id(db).await;
            let random = add_channel(db, "random", "text").await;
            let staff = add_channel(db, "staff", "text").await;
            for name in ["ana", "bob", "pat"] {
                add_member(db, "rchat", name, 0, 0, 0).await;
            }
            perm(db, staff, "u:ana", 0).await;
            perm(db, staff, "u:bob", 1).await;
            let mut ids: HashMap<i64, String> = HashMap::new();
            for m in cases["messages"].as_array().expect("messages") {
                let cid = match m["channel"].as_str() {
                    Some("random") => random,
                    _ => general,
                };
                let at = m["at"].as_i64().expect("at");
                let author = m["author"].as_str().expect("author");
                let id = post(db, cid, author, m["text"].as_str().expect("text"), at).await;
                if m["pinned"].as_bool() == Some(true) {
                    sqlx::query("UPDATE messages SET pinned_at = created_at, pinned_by = author WHERE id = $1")
                    .bind(id)
                    .execute(db)
                    .await
                    .expect("pin");
                }
                if m["poll"].as_bool() == Some(true) {
                    sqlx::query("UPDATE messages SET kind = 'poll' WHERE id = $1")
                        .bind(id)
                        .execute(db)
                        .await
                        .expect("poll");
                }
                if let Some(mime) = m["mime"].as_str() {
                    let media = format!("ops{id}");
                    sqlx::query("INSERT INTO media(id, filename, mime, size, uploaded_at) VALUES($1, 'f', $2, 1, $3)")
                    .bind(&media)
                    .bind(mime)
                    .bind(at)
                    .execute(db)
                    .await
                    .expect("media");
                    sqlx::query("UPDATE messages SET media_id = $1, media_filename = 'f', media_mime = $2, media_size = 1 WHERE id = $3")
                    .bind(&media)
                    .bind(mime)
                    .bind(id)
                    .execute(db)
                    .await
                    .expect("attach");
                }
                ids.insert(id, m["id"].as_str().expect("id").to_string());
            }
            let hidden = post(
                db,
                staff,
                "bob",
                "staff notes https://example.com @ana",
                1794312000,
            )
            .await;
            sqlx::query("UPDATE messages SET pinned_at = created_at WHERE id = $1")
                .bind(hidden)
                .execute(db)
                .await
                .expect("pin hidden");
            let run = |who: &'static str, raw: String| {
                let state = state.clone();
                async move {
                    found(
                        &state,
                        Some(mem_user(who, false)),
                        HeaderMap::new(),
                        SearchQuery::parse(&raw).expect("parse"),
                    )
                    .await
                }
            };
            for c in cases["cases"].as_array().expect("cases") {
                let mut raw = url::form_urlencoded::Serializer::new(String::new());
                for (key, value) in c["params"].as_object().expect("params") {
                    match (key.as_str(), value) {
                        ("channel", v) => {
                            let cid = match v.as_str() {
                                Some("random") => random,
                                _ => general,
                            };
                            raw.append_pair("channel_id", &cid.to_string());
                        }
                        (k, serde_json::Value::Array(list)) => {
                            for v in list {
                                raw.append_pair(k, v.as_str().expect("text"));
                            }
                        }
                        (k, serde_json::Value::String(v)) => {
                            raw.append_pair(k, v);
                        }
                        (k, v) => {
                            raw.append_pair(k, &v.to_string());
                        }
                    }
                }
                let got = run("ana", raw.finish()).await;
                let mut got: Vec<String> = got
                    .iter()
                    .map(|id| {
                        ids.get(id)
                            .cloned()
                            .unwrap_or_else(|| format!("other {id}"))
                    })
                    .collect();
                got.sort();
                let mut want: Vec<String> = c["ids"]
                    .as_array()
                    .expect("ids")
                    .iter()
                    .map(|v| v.as_str().expect("id").to_string())
                    .collect();
                want.sort();
                assert_eq!(got, want, "q={}", c["q"]);
            }
            let pinned = run("ana", "pinned=true".to_string()).await;
            assert!(!pinned.contains(&hidden));
            for raw in ["has=link", "mentions=ana", "not=release"] {
                assert!(
                    !run("ana", raw.to_string()).await.contains(&hidden),
                    "{raw}"
                );
                assert!(run("bob", raw.to_string()).await.contains(&hidden), "{raw}");
            }
            temp.done(state).await;
        }
    }

    #[tokio::test]
    async fn search_substring_and_wildcards() {
        let (state, path) = temp_state("search_substr").await;
        let db = &state.db;
        let cid = general_id(db).await;
        add_member(db, "rchat", "alice", 0, 0, 0).await;
        let t = now();
        let hello = post(db, cid, "alice", "Hello World", t).await;
        let shout = post(db, cid, "alice", "say HELLO again", t).await;
        let pct = post(db, cid, "alice", "100% sure", t).await;
        let snake = post(db, cid, "alice", "snake_case name", t).await;
        let slash = post(db, cid, "alice", r"back\slash", t).await;
        let quoted = post(db, cid, "alice", r#"she said "hi there" twice"#, t).await;
        post(db, cid, "alice", "unrelated", t).await;
        let cases: Vec<(&str, Vec<i64>)> = vec![
            ("hello", vec![shout, hello]),
            ("HeLLo", vec![shout, hello]),
            ("  lo wo ", vec![hello]),
            ("lo", vec![shout, hello]),
            ("O", vec![shout, hello]),
            ("%", vec![pct]),
            ("_", vec![snake]),
            ("0%", vec![pct]),
            ("e_c", vec![snake]),
            ("%%%", vec![]),
            (r"\", vec![slash]),
            (r"k\s", vec![slash]),
            (r#""hi"#, vec![quoted]),
            (r#""hi there""#, vec![quoted]),
            ("hi there", vec![quoted]),
            ("zzz", vec![]),
        ];
        for fts in [true, false] {
            assert_eq!(has_fts(db), fts);
            for (q, want) in &cases {
                let got = found(
                    &state,
                    Some(mem_user("alice", false)),
                    HeaderMap::new(),
                    query(Some(q)),
                )
                .await;
                assert_eq!(&got, want, "q={q:?} fts={fts}");
            }
            let nul = search_with(
                &state,
                Some(&mem_user("alice", false)),
                &HeaderMap::new(),
                query(Some("hel\0lo")),
            )
            .await;
            assert!(matches!(nul, Err(ApiError(StatusCode::BAD_REQUEST, _, _))));
            if fts {
                drop_fts(db).await;
            }
        }
        done(state, path).await;
    }

    /// Two servers alice is in, `rchat` and `club`, with messages of `text` mixed in the order
    /// they were sent, a channel of `rchat` she can't view and one of `club`.
    async fn two_servers(db: &Db) -> (i64, i64) {
        sqlx::query(
            "INSERT INTO servers(name, display_name, created_at) VALUES('club', 'Club', 0)",
        )
        .execute(db)
        .await
        .expect("club");
        let club: i64 = sqlx::query(
            "INSERT INTO channels(server, name, created_at) VALUES('club', 'lounge', 0) RETURNING id",
        )
        .fetch_one(db)
        .await
        .expect("club channel")
        .try_get(0)
        .expect("id");
        let hidden = add_channel(db, "hidden", "text").await;
        perm(db, hidden, "u:bob", 1).await;
        for server in ["rchat", "club"] {
            add_member(db, server, "alice", 0, 0, 0).await;
        }
        let general = general_id(db).await;
        for n in 0..90 {
            let (cid, text) = match n % 3 {
                0 => (general, format!("ab needle {n}")),
                1 => (club, format!("ab needle {n}")),
                _ => (hidden, format!("ab needle {n}")),
            };
            post(db, cid, "bob", &text, n).await;
        }
        (hidden, club)
    }

    /// Every result of `sq` for `user`, page by page, as (id, server).
    async fn all_hits(state: &AppState, user: &User, sq: SearchQuery) -> Vec<(i64, String)> {
        let mut out = Vec::new();
        let mut before = None;
        for _ in 0..50 {
            let mut page = sq.clone();
            page.before = before;
            let (rows, next) = search_paged(state, Some(user), &HeaderMap::new(), page)
                .await
                .expect("search");
            out.extend(rows.into_iter().map(|r| (r.message.id, r.server)));
            match next {
                Some(id) => before = Some(id),
                None => return out,
            }
        }
        panic!("the search never ended");
    }

    #[tokio::test]
    async fn scoped_search_equals_unscoped_filtered() {
        for (state, temp) in crate::api::test_util::each_db("search_scoped").await {
            scoped_equals_filtered(&state).await;
            temp.done(state).await;
        }
    }

    async fn scoped_equals_filtered(state: &AppState) {
        two_servers(&state.db).await;
        let alice = mem_user("alice", false);
        for text in [Some("ab"), Some("needle"), None] {
            let mut sq = query(text);
            if text.is_none() {
                sq.from = Some("bob".to_string());
            }
            let everywhere = all_hits(state, &alice, sq.clone()).await;
            assert!(everywhere.len() >= 60, "{text:?}: {}", everywhere.len());
            for server in ["rchat", "club"] {
                let mut scoped = sq.clone();
                scoped.server = Some(server.to_string());
                let found = all_hits(state, &alice, scoped).await;
                let filtered: Vec<(i64, String)> = everywhere
                    .iter()
                    .filter(|(_, s)| s == server)
                    .cloned()
                    .collect();
                assert_eq!(found, filtered, "{text:?} in {server}");
                assert_eq!(found.len(), 30, "{text:?} in {server}");
            }
        }
    }

    #[tokio::test]
    async fn scoped_search_hides_unviewable_channels() {
        let (state, path) = temp_state("search_scoped_hidden").await;
        let (hidden, _) = two_servers(&state.db).await;
        let alice = mem_user("alice", false);
        let mut sq = query(Some("needle"));
        sq.server = Some("RChat".to_string());
        let found = all_hits(&state, &alice, sq.clone()).await;
        let in_hidden: Vec<i64> = sqlx::query("SELECT id FROM messages WHERE channel_id = $1")
            .bind(hidden)
            .fetch_all(&state.db)
            .await
            .expect("hidden")
            .iter()
            .map(|r| r.try_get(0).expect("id"))
            .collect();
        assert_eq!(found.len(), 30);
        assert!(found.iter().all(|(id, _)| !in_hidden.contains(id)));
        let bob = mem_user("bob", false);
        add_member(&state.db, "rchat", "bob", 0, 0, 0).await;
        assert_eq!(
            all_hits(&state, &bob, sq.clone()).await.len(),
            60,
            "bob may view the hidden channel"
        );
        sq.server = Some("club".to_string());
        assert!(
            all_hits(&state, &bob, sq.clone()).await.is_empty(),
            "a server bob is not in reads nothing"
        );
        sq.server = Some("nowhere".to_string());
        assert!(all_hits(&state, &alice, sq).await.is_empty());
        done(state, path).await;
    }

    #[tokio::test]
    async fn channel_link_suggestions_follow_ordinary_access_and_keep_the_current_server_first() {
        use crate::api::place_locations::ChannelLinkQuery;
        for (state, temp) in crate::api::test_util::each_db("suggest_channel_links").await {
            let db = &state.db;
            let (hidden, club) = two_servers(db).await;
            let general = general_id(db).await;
            let alice = mem_user("alice", true);
            let guest = None;
            let suggest = async |user: Option<&User>, q: &str, current: &str, servers: &[&str]| {
                channel_links(
                    db,
                    user,
                    &Proof::none(),
                    ChannelLinkQuery {
                        query: q.to_string(),
                        current: Some(current.to_string()),
                        servers: servers.iter().map(|s| s.to_string()).collect(),
                    },
                )
                .await
                .expect("channels")
            };
            let choices = suggest(Some(&alice), "", "club", &[]).await;
            assert_eq!(choices.first().map(|c| c.channel_id), Some(club));
            assert!(choices.iter().any(|c| c.channel_id == general));
            assert!(!choices.iter().any(|c| c.channel_id == hidden));
            assert!(
                suggest(Some(&alice), "hidden", "rchat", &[])
                    .await
                    .is_empty()
            );
            assert_eq!(
                suggest(Some(&alice), "LOUNG", "rchat", &[]).await[0].channel_id,
                club
            );
            assert!(suggest(Some(&alice), "%", "club", &[]).await.is_empty());
            assert!(suggest(guest, "", "rchat", &[]).await.is_empty());
            let visits = suggest(guest, "", "rchat", &["rchat"]).await;
            assert!(visits.iter().any(|c| c.channel_id == general));
            assert!(
                visits
                    .iter()
                    .all(|c| c.server == "rchat" && c.channel_id != hidden)
            );
            sqlx::query("UPDATE servers SET password_hash='locked' WHERE name='club'")
                .execute(db)
                .await
                .expect("private club");
            sqlx::query("DELETE FROM members WHERE username='alice' AND server='club'")
                .execute(db)
                .await
                .expect("left club");
            assert!(
                suggest(Some(&alice), "lounge", "club", &[])
                    .await
                    .is_empty()
            );
            for n in 0..12 {
                add_channel(db, &format!("topic{n}"), "text").await;
            }
            assert_eq!(suggest(Some(&alice), "topic", "rchat", &[]).await.len(), 10);
            temp.done(state).await;
        }
    }

    #[tokio::test]
    async fn searches_skip_closed_places_and_explain_a_visible_named_choice() {
        for (state, temp) in crate::api::test_util::each_db("message_search_choices").await {
            let db = &state.db;
            let (hidden, club) = two_servers(db).await;
            let alice = mem_user("alice", false);
            let headers = HeaderMap::new();
            let general = general_id(db).await;
            let search = async |server: Option<&str>, id| {
                let mut sq = query(Some("needle"));
                sq.server = server.map(str::to_string);
                sq.channel_id = id;
                search_with(&state, Some(&alice), &headers, sq).await
            };
            let mut cached = search(None, None).await.expect("default search");
            assert!(cached.iter().any(|r| r.message.channel_id == Some(general)));
            let site = Switches::site(&Settings::cached(db).await);
            let mut scope = member_scope(db, &alice).await;
            scope.only_searchable(&site.on::<fs::MessageSearch>().expect("on"));
            for id in [general, hidden] {
                sqlx::query("INSERT INTO channel_features(channel_id,server,feature,enabled) VALUES($1,'rchat','message_search',0)")
                    .bind(id).execute(db).await.expect("turn off search");
            }
            scope
                .keep_current(db, &mut cached)
                .await
                .expect("refresh replica hits");
            assert!(!cached.is_empty());
            assert!(cached.iter().all(|r| r.message.channel_id == Some(club)));
            let found = search(None, None).await.expect("open channels");
            assert!(!found.is_empty());
            assert!(found.iter().all(|r| r.message.channel_id == Some(club)));
            assert!(
                search(Some("rchat"), None)
                    .await
                    .expect("server without matching channels")
                    .is_empty()
            );
            let refusal = search(None, Some(general))
                .await
                .err()
                .expect("closed channel");
            assert_eq!(
                refusal.reason().map(|r| &r.kind),
                Some(&crate::api::ReasonKind::OffChannel)
            );
            assert!(
                search(None, Some(hidden))
                    .await
                    .expect("hidden channel")
                    .is_empty()
            );
            assert!(
                search(Some("club"), Some(general))
                    .await
                    .expect("another server")
                    .is_empty()
            );
            sqlx::query("INSERT INTO server_features(server,feature,enabled) VALUES('club','message_search',0)")
                .execute(db).await.expect("turn off server search");
            let refusal = search(Some("club"), None)
                .await
                .err()
                .expect("closed server");
            assert_eq!(
                refusal.reason().map(|r| &r.kind),
                Some(&crate::api::ReasonKind::OffServer)
            );
            assert!(
                search(None, None)
                    .await
                    .expect("no open channels")
                    .is_empty()
            );
            sqlx::query("UPDATE settings SET value='0' WHERE key='message_search'")
                .execute(db)
                .await
                .expect("site");
            Settings::forget(db);
            let refusal = search(None, None).await.err().expect("closed site");
            assert_eq!(
                refusal.reason().map(|r| &r.kind),
                Some(&crate::api::ReasonKind::OffSite)
            );
            sqlx::query("UPDATE settings SET value='1' WHERE key='message_search'")
                .execute(db)
                .await
                .expect("enable site");
            Settings::forget(db);
            sqlx::query(
                "DELETE FROM channel_features WHERE feature='message_search' AND channel_id=$1",
            )
            .bind(general)
            .execute(db)
            .await
            .expect("restore default");
            let restored = search(None, Some(general))
                .await
                .expect("old history searchable again");
            assert!(
                restored
                    .iter()
                    .any(|r| r.message.channel_id == Some(general))
            );
            temp.done(state).await;
        }
    }

    #[tokio::test]
    async fn scoped_search_uses_the_channel_index() {
        let (state, path) = temp_state("search_scoped_plan").await;
        let db = &state.db;
        two_servers(db).await;
        let alice = mem_user("alice", false);
        let scope = member_scope(db, &alice).await;
        let scope = on_server(db, scope, "club")
            .await
            .expect("channels")
            .expect("club channels");
        let mut sq = query(Some("ab"));
        sq.server = Some("club".to_string());
        let (sql, binds) = search_sql(db, &scope, sq.clone(), Scan::All, SEARCH_PAGE);
        let plan = explain(db, &sql, &scope.binds, &binds).await;
        assert!(
            plan.contains("USING INDEX idx_messages_channel_id (channel_id=?)")
                || plan.contains("USING COVERING INDEX idx_messages_channel_id (channel_id=?)"),
            "{plan}"
        );
        let (sql, binds) = search_sql(db, &scope, sq.clone(), Scan::Window(10, 80), SEARCH_PAGE);
        let plan = explain(db, &sql, &scope.binds, &binds).await;
        assert!(
            plan.contains("idx_messages_channel_id (channel_id=? AND id>? AND id<?)"),
            "{plan}"
        );
        done(state, path).await;
        let Some((state, temp)) = crate::api::test_util::pg_state("search_scoped_plan").await
        else {
            return;
        };
        let db = &state.db;
        two_servers(db).await;
        sqlx::query("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 20000) INSERT INTO messages(channel_id, author, content, created_at) SELECT (SELECT id FROM channels WHERE name = 'general'), 'bob', 'hay ' || i, i FROM n")
            .execute(db)
            .await
            .expect("hay");
        sqlx::query("ANALYZE").execute(db).await.expect("analyze");
        let scope = member_scope(db, &alice).await;
        let scope = on_server(db, scope, "club")
            .await
            .expect("channels")
            .expect("club channels");
        let (sql, binds) = search_sql(db, &scope, sq, Scan::All, SEARCH_PAGE);
        let plan = bind_all(
            bind_all(
                sqlx::query(sqlx::AssertSqlSafe(format!("EXPLAIN {sql}"))),
                &scope.binds,
            ),
            &binds,
        )
        .fetch_all(db)
        .await
        .expect("explain")
        .iter()
        .map(|r| r.try_get::<String, _>(0).expect("line"))
        .collect::<Vec<_>>()
        .join("\n");
        assert!(plan.contains("idx_messages_channel"), "{plan}");
        assert!(
            !plan.contains("Index Scan Backward using messages_pkey"),
            "{plan}"
        );
        crate::api::test_util::pg_done(state, temp).await;
    }

    /// A Postgres state with `rchat` holding 12,000 messages of a small vocabulary, `rare` in
    /// a few of the oldest, and without the channel text index, so text searches read the
    /// message table.
    async fn pg_haystack(tag: &str) -> Option<(AppState, crate::api::test_util::PgTemp)> {
        let (state, temp) = crate::api::test_util::pg_state(tag).await?;
        let db = &state.db;
        add_member(db, "rchat", "alice", 0, 0, 0).await;
        sqlx::query("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 12000) INSERT INTO messages(channel_id, author, content, created_at) SELECT (SELECT id FROM channels WHERE server = 'rchat' LIMIT 1), 'bob', CASE WHEN i % 997 = 3 AND i < 6000 THEN 'a rare word ' || i WHEN (i * 7919) % 13 < 4 THEN 'common words ' || i ELSE 'hay ' || i END, i FROM n")
            .execute(db)
            .await
            .expect("haystack");
        sqlx::query("DROP INDEX idx_messages_channel_text")
            .execute(db)
            .await
            .expect("no channel text index");
        Some((state, temp))
    }

    #[tokio::test]
    async fn postgres_windowed_search_equals_unwindowed() {
        let Some((state, temp)) = pg_haystack("search_window").await else {
            return;
        };
        let db = &state.db;
        assert!(!has_channel_index(db).await.expect("index"));
        let alice = mem_user("alice", false);
        let scope = member_scope(db, &alice).await;
        for (text, before) in [
            ("common", None),
            ("rare", None),
            ("rare", Some(4000)),
            ("absent", None),
            ("wo", None),
            ("common", Some(9000)),
        ] {
            let mut sq = query(Some(text));
            sq.before = before;
            let (windowed, next) =
                search_paged(&state, Some(&alice), &HeaderMap::new(), sq.clone())
                    .await
                    .expect("search");
            let whole = search_once(db, db, &scope, sq, Scan::All, SEARCH_PAGE)
                .await
                .expect("one query");
            let ids = |rows: &[SearchResult]| rows.iter().map(|r| r.message.id).collect::<Vec<_>>();
            assert_eq!(ids(&windowed), ids(&whole), "{text} before {before:?}");
            let full = whole.len() as i64 == SEARCH_PAGE;
            assert_eq!(
                next,
                full.then(|| whole.last().map(|r| r.message.id)).flatten(),
                "{text} before {before:?}"
            );
        }
        crate::api::test_util::pg_done(state, temp).await;
    }

    #[tokio::test]
    async fn postgres_search_runs_at_most_two_queries() {
        let Some((state, temp)) = pg_haystack("search_two").await else {
            return;
        };
        let db = &state.db;
        let alice = mem_user("alice", false);
        for (text, most) in [("common", 1), ("rare", 2), ("absent", 2)] {
            let before = searches_run(db);
            let (rows, _) =
                search_paged(&state, Some(&alice), &HeaderMap::new(), query(Some(text)))
                    .await
                    .expect("search");
            assert_eq!(
                searches_run(db) - before,
                most,
                "{text}: {} hits",
                rows.len()
            );
        }
        crate::api::test_util::pg_done(state, temp).await;
    }

    #[tokio::test]
    async fn search_respects_visibility() {
        let (state, path) = temp_state("search_vis").await;
        let db = &state.db;
        let t = now();
        for (name, password) in [("locked", Some("x")), ("other", None), ("comma, inc", None)] {
            sqlx::query("INSERT INTO servers(name, display_name, password_hash, created_at) VALUES($1, $1, $2, 0)")
                .bind(name)
                .bind(password)
                .execute(db)
                .await
                .expect("insert server");
        }
        let general = general_id(db).await;
        let private = add_channel(db, "private", "text").await;
        let roled = add_channel(db, "roled", "text").await;
        let history = add_channel(db, "history", "text").await;
        let mut ids = HashMap::new();
        for (server, name) in [
            ("locked", "vault"),
            ("other", "lobby"),
            ("comma, inc", "hall"),
        ] {
            let cid: i64 = sqlx::query(
                "INSERT INTO channels(server, name, created_at) VALUES($1, $2, 0) RETURNING id",
            )
            .bind(server)
            .bind(name)
            .fetch_one(db)
            .await
            .expect("insert channel")
            .try_get(0)
            .expect("channel id");
            ids.insert(name, post(db, cid, "bob", "a needle here", t).await);
        }
        for (server, name) in [
            ("rchat", "alice"),
            ("rchat", "bob"),
            ("rchat", "root"),
            ("rchat", "sage"),
            ("locked", "alice"),
        ] {
            add_member(db, server, name, 0, 0, t).await;
        }
        let role: i64 = sqlx::query("INSERT INTO roles(server, name, color, perms) VALUES('rchat', 'r', '#ffffff', 0) RETURNING id")
            .fetch_one(db)
            .await
            .expect("role")
            .try_get(0)
            .expect("role id");
        sqlx::query(
            "INSERT INTO user_roles(server, username, role_id) VALUES('rchat', 'alice', $1)",
        )
        .bind(role)
        .execute(db)
        .await
        .expect("assign role");
        perm(db, private, "u:bob", 1).await;
        perm(db, roled, &format!("r:{role}"), 1).await;
        sqlx::query("INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history) VALUES($1, 'u:alice', 1, 1, 0)")
            .bind(history)
            .execute(db)
            .await
            .expect("history perm");
        crate::api::test_util::restrict_ruled(db).await;
        for opened in [private, history] {
            crate::api::staff_audit::tests::confirmed(db, "sage", "rchat", opened).await;
        }
        sqlx::query(
            "INSERT INTO guest_grants(\"grant\", server, created_at, last_used_at) VALUES($1, 'locked', 0, 4000000000)",
        )
        .bind(crate::db::secret_key(&crate::api::test_util::test_grant("g1")))
        .execute(db)
        .await
        .expect("grant");
        ids.insert("general", post(db, general, "bob", "the needle", t).await);
        ids.insert("private", post(db, private, "bob", "needle!", t).await);
        ids.insert("roled", post(db, roled, "bob", "NEEDLE", t).await);
        ids.insert("old", post(db, history, "bob", "old needle", t - 100).await);
        ids.insert("new", post(db, history, "bob", "new needle", t + 100).await);
        let dm: i64 =
            sqlx::query("INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob') RETURNING id")
                .fetch_one(db)
                .await
                .expect("dm")
                .try_get(0)
                .expect("dm id");
        sqlx::query("INSERT INTO messages(dm_id, author, content, created_at) VALUES($1, 'bob', 'dm needle', $2)")
            .bind(dm)
            .bind(t)
            .execute(db)
            .await
            .expect("dm message");
        let grant = |value: &str| {
            let mut h = HeaderMap::new();
            h.insert(
                "x-guest-grant",
                crate::api::test_util::test_grant(value)
                    .parse()
                    .expect("header"),
            );
            h
        };
        let expect = |names: &[&str]| {
            let mut want: Vec<i64> = names.iter().map(|n| ids[n]).collect();
            want.sort_by(|a, b| b.cmp(a));
            want
        };
        for q in [Some("needle"), Some("ee"), None] {
            let guest = |servers: Option<&[&str]>| {
                let mut sq = query(q);
                sq.servers = servers.map(|list| list.iter().map(|n| n.to_string()).collect());
                sq
            };
            let cases: Vec<(Option<User>, HeaderMap, SearchQuery, Vec<i64>)> = vec![
                (
                    Some(mem_user("alice", false)),
                    HeaderMap::new(),
                    query(q),
                    expect(&["general", "roled", "new", "vault"]),
                ),
                (
                    Some(mem_user("bob", false)),
                    HeaderMap::new(),
                    query(q),
                    expect(&["general", "private"]),
                ),
                (
                    Some(mem_user("root", true)),
                    HeaderMap::new(),
                    query(q),
                    expect(&["general"]),
                ),
                (
                    Some(mem_user("sage", true)),
                    HeaderMap::new(),
                    query(q),
                    expect(&["general", "private", "old", "new"]),
                ),
                (
                    Some(mem_user("zed", false)),
                    HeaderMap::new(),
                    query(q),
                    Vec::new(),
                ),
                (
                    None,
                    HeaderMap::new(),
                    guest(Some(&["rchat", "locked", "other"])),
                    expect(&["general", "lobby"]),
                ),
                (
                    None,
                    grant("g1"),
                    guest(Some(&["rchat", " LOCKED"])),
                    expect(&["general", "vault"]),
                ),
                (None, grant("nope"), guest(Some(&["locked"])), Vec::new()),
                (None, grant("g1"), guest(None), Vec::new()),
                (
                    None,
                    HeaderMap::new(),
                    guest(Some(&["comma, inc"])),
                    expect(&["hall"]),
                ),
                (
                    None,
                    HeaderMap::new(),
                    guest(Some(&["comma", " inc"])),
                    Vec::new(),
                ),
            ];
            for (n, (user, headers, sq, want)) in cases.into_iter().enumerate() {
                let got = found(&state, user, headers, sq).await;
                assert_eq!(got, want, "case {n} q={q:?}");
            }
        }
        done(state, path).await;
    }

    #[tokio::test]
    async fn search_keyset_pages_and_dates() {
        let (state, path) = temp_state("search_pages").await;
        let db = &state.db;
        let cid = general_id(db).await;
        add_member(db, "rchat", "alice", 0, 0, 0).await;
        seed(db, cid, 6000).await;
        let alice = || Some(mem_user("alice", false));
        for q in ["needle", "ne", "NeEdLe"] {
            let all: Vec<i64> = sqlx::query(
                "SELECT id FROM messages WHERE lower(content) LIKE $1 ORDER BY id DESC",
            )
            .bind(format!("%{}%", q.to_lowercase()))
            .fetch_all(db)
            .await
            .expect("expected ids")
            .iter()
            .map(|r| r.try_get(0).expect("id"))
            .collect();
            assert!(all.len() > 50, "q={q}");
            let mut seen: Vec<i64> = Vec::new();
            let mut before = None;
            loop {
                let mut sq = query(Some(q));
                sq.before = before;
                let page = found(&state, alice(), HeaderMap::new(), sq).await;
                assert!(page.len() <= 25);
                assert!(page.windows(2).all(|w| w[0] > w[1]), "q={q}");
                if let (Some(last), Some(first)) = (seen.last(), page.first()) {
                    assert!(last > first, "pages overlap for q={q}");
                }
                seen.extend(&page);
                match page.len() {
                    25 => before = page.last().copied(),
                    _ => break,
                }
            }
            assert_eq!(seen, all, "q={q}");
            let mut legacy = query(Some(q));
            legacy.offset = Some(25);
            assert_eq!(
                found(&state, alice(), HeaderMap::new(), legacy).await,
                all[25..50]
            );
        }
        let window = |before_ts: Option<i64>, after_ts: Option<i64>, q: Option<&str>| {
            let mut sq = query(q);
            sq.before_ts = before_ts;
            sq.after_ts = after_ts;
            sq
        };
        let cases: Vec<(SearchQuery, Vec<i64>)> = vec![
            (window(Some(150), Some(50), Some("needle")), vec![100]),
            (window(Some(150), Some(100), Some("needle")), vec![]),
            (window(Some(100), Some(0), Some("needle")), vec![50]),
            (window(Some(51), None, Some("ne")), vec![50]),
            (window(None, Some(5949), Some("needle")), vec![6000, 5950]),
            (window(Some(4), None, None), vec![3, 2, 1]),
            (window(Some(3), Some(1), None), vec![2]),
        ];
        for (n, (sq, want)) in cases.into_iter().enumerate() {
            assert_eq!(
                found(&state, alice(), HeaderMap::new(), sq).await,
                want,
                "case {n}"
            );
        }
        let mut sq = window(Some(5000), Some(1000), Some("needle"));
        sq.before = Some(2001);
        let page = found(&state, alice(), HeaderMap::new(), sq).await;
        assert_eq!(page.len(), 20);
        assert_eq!(page.first(), Some(&2000));
        assert_eq!(page.last(), Some(&1050));
        done(state, path).await;
    }

    async fn member_scope(db: &Db, user: &User) -> Scope {
        search_scope(db, Some(user), &Proof::none(), None)
            .await
            .expect("scope")
            .expect("member scope")
    }

    async fn plan(db: &Db, user: &User, sq: SearchQuery) -> String {
        let scope = member_scope(db, user).await;
        let (sql, binds) = search_sql(db, &scope, sq, Scan::All, SEARCH_PAGE);
        explain(db, &sql, &scope.binds, &binds).await
    }

    async fn explain(db: &Db, sql: &str, scope: &[Bind], binds: &[Bind]) -> String {
        let explain = format!("EXPLAIN QUERY PLAN {sql}");
        bind_all(
            bind_all(sqlx::query(sqlx::AssertSqlSafe(explain)), scope),
            binds,
        )
        .fetch_all(db)
        .await
        .expect("explain")
        .iter()
        .map(|r| r.try_get::<String, _>(3).expect("detail"))
        .collect::<Vec<_>>()
        .join("\n")
    }

    #[tokio::test]
    async fn diverse_text_at_the_message_limit_survives_post_and_edit() {
        let Some((state, temp)) = crate::api::test_util::pg_state("channel_search_diverse").await
        else {
            return;
        };
        let db = &state.db;
        let cid = general_id(db).await;
        let mut value = 17u32;
        let body: String = (0..3990)
            .map(|_| {
                value = value.wrapping_mul(1664525).wrapping_add(1013904223);
                char::from(b'a' + ((value >> 16) % 26) as u8)
            })
            .collect();
        let id = post(db, cid, "alice", &body, 1).await;
        sqlx::query("UPDATE messages SET content = $1 WHERE id = $2")
            .bind(format!("edited {body}"))
            .bind(id)
            .execute(db)
            .await
            .expect("edit");
        crate::api::test_util::pg_done(state, temp).await;
    }

    #[tokio::test]
    async fn concurrent_reply_writes_and_root_date_changes_agree() {
        let Some((state, temp)) = crate::api::test_util::pg_state("search_thread_dates").await
        else {
            return;
        };
        let db = &state.db;
        let cid = general_id(db).await;
        let root = post(db, cid, "alice", "thread", 1).await;
        for reply_first in [true, false] {
            let mut first = db.begin().await.unwrap();
            let send = "INSERT INTO messages(channel_id,author,content,created_at,thread_root_id) VALUES($1,'bob','reply',300,$2)";
            let date = "UPDATE messages SET created_at=$1 WHERE id=$2";
            let at = if reply_first { 100i64 } else { 200 };
            if reply_first {
                sqlx::query(send)
                    .bind(cid)
                    .bind(root)
                    .execute(&mut *first)
                    .await
                    .unwrap();
            } else {
                sqlx::query(date)
                    .bind(at)
                    .bind(root)
                    .execute(&mut *first)
                    .await
                    .unwrap();
            }
            let (statement, bind) = if reply_first { (date, at) } else { (send, cid) };
            let mut second = db.acquire().await.unwrap();
            let pending = sqlx::query(statement)
                .bind(bind)
                .bind(root)
                .execute(&mut *second);
            tokio::pin!(pending);
            assert!(
                tokio::time::timeout(std::time::Duration::from_millis(50), &mut pending)
                    .await
                    .is_err()
            );
            first.commit().await.unwrap();
            pending.await.unwrap();
            let stale: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM messages WHERE thread_root_id=$1 AND search_root_at IS DISTINCT FROM $2")
                .bind(root).bind(at).fetch_one(db).await.unwrap();
            assert_eq!(stale, 0);
        }
        crate::api::test_util::pg_done(state, temp).await;
    }

    #[tokio::test]
    async fn postgres_search_pages_adjacent_bigint_ids_in_exact_order() {
        let Some((state, temp)) = crate::api::test_util::pg_state("search_bigint_order").await
        else {
            return;
        };
        let db = &state.db;
        let cid = general_id(db).await;
        add_member(db, "rchat", "bob", 0, 0, 0).await;
        let mut ids: Vec<i64> = [1_i64 << 32, 1_i64 << 53, i64::MAX - 32]
            .into_iter()
            .flat_map(|start| (-2..=29).map(move |i| start + i))
            .collect();
        for id in ids.iter().step_by(2).chain(ids.iter().skip(1).step_by(2)) {
            sqlx::query("INSERT INTO messages(id,channel_id,author,content,created_at) OVERRIDING SYSTEM VALUE VALUES($1,$2,'bob','wide ledger',1)")
                .bind(id).bind(cid).execute(db).await.unwrap();
        }
        ids.reverse();
        let mut sq = query(Some("wide ledger"));
        let bob = mem_user("bob", false);
        for expected in ids.chunks(25) {
            let (rows, next) = search_paged(&state, Some(&bob), &HeaderMap::new(), sq.clone())
                .await
                .unwrap();
            assert_eq!(
                rows.iter().map(|r| r.message.id).collect::<Vec<_>>(),
                expected
            );
            assert_eq!(
                next,
                (expected.len() == 25).then(|| *expected.last().unwrap())
            );
            sq.before = next;
        }
        crate::api::test_util::pg_done(state, temp).await;
    }

    #[tokio::test]
    async fn postgres_can_seek_the_channel_text_and_join_date_together() {
        let Some((state, temp)) = crate::api::test_util::pg_state("channel_search_plan").await
        else {
            return;
        };
        let db = &state.db;
        let cid = general_id(db).await;
        add_member(db, "rchat", "bob", 0, 0, 0).await;
        fill(db, cid, "bob", "weekly notes", 5000).await;
        sqlx::query("ANALYZE messages")
            .execute(db)
            .await
            .expect("message statistics");
        no_history(db, cid, "u:bob").await;
        let scope = member_scope(db, &mem_user("bob", false)).await;
        let (sql, binds) = search_sql(
            db,
            &scope,
            query(Some("ordinary phrase")),
            Scan::ChannelText,
            SEARCH_PAGE,
        );
        let mut tx = db.begin().await.expect("snapshot");
        sqlx::query("SET LOCAL jit = off")
            .execute(&mut *tx)
            .await
            .expect("search settings");
        let explain = format!("EXPLAIN {sql}");
        let plan = bind_all(
            bind_all(sqlx::query(sqlx::AssertSqlSafe(explain)), &scope.binds),
            &binds,
        )
        .fetch_all(&mut *tx)
        .await
        .expect("plan")
        .iter()
        .map(|r| r.try_get::<String, _>(0).expect("plan line"))
        .collect::<Vec<_>>()
        .join("\n");
        assert!(plan.contains("idx_messages_channel_text"), "{plan}");
        assert!(
            plan.lines().any(|line| line.contains("Index Cond")
                && line.contains("channel_id")
                && line.contains("rchat_search_grams")
                && line.contains("search_root_at")
                && line.contains("created_at")),
            "{plan}"
        );
        tx.commit().await.expect("finish");
        let pooled = sqlx::any::AnyPoolOptions::new()
            .max_connections(1)
            .connect(&temp.url)
            .await
            .unwrap();
        for (setting, expected) in [("SET jit = on", "on"), ("SET jit = off", "off")] {
            sqlx::query(setting).execute(&pooled).await.unwrap();
            let empty = search_once(
                &pooled,
                &pooled,
                &scope,
                query(Some("ordinary phrase")),
                Scan::ChannelText,
                SEARCH_PAGE,
            )
            .await
            .unwrap();
            assert!(empty.is_empty());
            let restored: String = sqlx::query_scalar("SHOW jit")
                .fetch_one(&pooled)
                .await
                .unwrap();
            assert_eq!(restored, expected);
        }
        pooled.close().await;
        crate::api::test_util::pg_done(state, temp).await;
    }

    #[tokio::test]
    async fn search_plans_use_indexes() {
        let (state, path) = temp_state("search_plan").await;
        let db = &state.db;
        let cid = general_id(db).await;
        add_member(db, "rchat", "alice", 0, 0, 0).await;
        seed(db, cid, 5000).await;
        let alice = mem_user("alice", false);
        let fts = plan(db, &alice, query(Some("needle"))).await;
        assert!(fts.contains("SCAN messages_fts VIRTUAL TABLE"), "{fts}");
        assert!(
            fts.contains("SEARCH m USING INTEGER PRIMARY KEY (rowid=?)"),
            "{fts}"
        );
        let mut paged = query(Some("needle"));
        paged.before = Some(3000);
        paged.from = Some("alice".to_string());
        paged.channel_id = Some(cid);
        paged.before_ts = Some(4000);
        let filtered = plan(db, &alice, paged).await;
        assert!(
            filtered.contains("SCAN messages_fts VIRTUAL TABLE"),
            "{filtered}"
        );
        let mut short = query(Some("ne"));
        short.before = Some(3000);
        let like = plan(db, &alice, short).await;
        assert!(
            like.contains("SEARCH m USING INTEGER PRIMARY KEY (rowid<?)"),
            "{like}"
        );
        let mut dated = query(None);
        dated.after_ts = Some(10);
        let browse = plan(db, &alice, dated).await;
        assert!(browse.contains("SCAN m"), "{browse}");
        let scope = member_scope(db, &alice).await;
        let top = explain(db, &top_sql(&scope), &scope.binds, &[]).await;
        assert!(
            top.contains("SEARCH n USING COVERING INDEX idx_messages_channel_id (channel_id=?)"),
            "{top}"
        );
        assert!(
            top.contains("SEARCH m USING INTEGER PRIMARY KEY (rowid=?)"),
            "{top}"
        );
        assert!(!top.contains("TEMP B-TREE"), "{top}");
        let phrase = [Bind::S(fts_phrase("needle")), Bind::I(i64::MAX), Bind::I(0)];
        let batch = explain(db, &batch_sql(&scope), &scope.binds, &phrase).await;
        assert!(batch.contains("SCAN messages_fts VIRTUAL TABLE"), "{batch}");
        assert!(batch.contains("LIST SUBQUERY"), "{batch}");
        let by_id = |ids: Vec<i64>| {
            search_sql(
                db,
                &scope,
                query(Some("needle")),
                Scan::Rows(ids),
                SEARCH_PAGE,
            )
        };
        let (sql, binds) = by_id(vec![4950, 5000]);
        assert_eq!(
            by_id((1..=FTS_BATCH).collect()).0,
            sql,
            "one statement whatever ids it reads"
        );
        let rows = explain(db, &sql, &scope.binds, &binds).await;
        let lists = [Bind::S("[[1,1,9]]".into()), Bind::S("[]".into())];
        let by_channel = explain(db, &walk_sql(true, false), &[], &lists).await;
        assert_eq!(
            by_channel
                .lines()
                .filter(|line| line
                    .contains("SEARCH p USING PRIMARY KEY (stream=? AND term=? AND id>? AND id<?)"))
                .count(),
            2,
            "{by_channel}"
        );
        let mut dated = query(Some("needle"));
        dated.offset = Some(1);
        dated.after_ts = Some(1);
        dated.before_ts = Some(9);
        let (first, binds) = streams_sql(&dated, "[[1,100]]".into(), (1, i64::MAX), None, 9);
        let first = explain(db, &first, &[], &binds).await;
        let (later, binds) = streams_sql(&dated, "[[1,100]]".into(), (1, 9), Some(5), 9);
        let later = explain(db, &later, &[], &binds).await;
        for streams in [&first, &later] {
            assert!(streams.contains("SCAN j VIRTUAL TABLE"), "{streams}");
            for seek in [
                "SEARCH s USING INDEX search_streams_since (channel_id=? AND last_at>?)",
                "COVERING INDEX search_documents_stream (stream=? AND id<?)",
                "COVERING INDEX search_documents_date (stream=? AND readable_at>?)",
            ] {
                assert_eq!(streams.matches(seek).count(), 1, "{streams}");
            }
            assert_eq!(
                streams
                    .matches("COVERING INDEX search_documents_sent (stream=? AND sent_at")
                    .count(),
                2,
                "{streams}"
            );
            assert!(!streams.contains("SCAN d"), "{streams}");
        }
        for detail in [&batch, &rows] {
            assert!(
                detail.contains("SEARCH m USING INTEGER PRIMARY KEY (rowid=?)"),
                "{detail}"
            );
        }
        let (heads, successors) = by_channel
            .split_once("RECURSIVE STEP")
            .expect("posting walk");
        assert!(
            heads.matches("USE TEMP B-TREE FOR ORDER BY").count() <= 2,
            "{heads}"
        );
        assert!(!successors.contains("TEMP B-TREE"), "{successors}");
        for detail in [fts, filtered, like, browse, batch, rows] {
            assert!(!detail.contains("TEMP B-TREE"), "{detail}");
            assert!(!detail.contains("SCAN c"), "{detail}");
        }
        done(state, path).await;
    }

    #[tokio::test]
    async fn search_index_tracks_edits_and_deletes() {
        let (state, path) = temp_state("search_sync").await;
        let db = &state.db;
        let cid = general_id(db).await;
        add_member(db, "rchat", "alice", 0, 0, 0).await;
        let sent = send_with(&state, cid, "alice", "alpha beta".to_string(), None)
            .await
            .expect("send")
            .0
            .id;
        let alice = || Some(mem_user("alice", false));
        let hits = |q: &str| found(&state, alice(), HeaderMap::new(), query(Some(q)));
        assert_eq!(hits("beta").await, vec![sent]);
        sqlx::query("UPDATE messages SET content = 'gamma delta' WHERE id = $1")
            .bind(sent)
            .execute(db)
            .await
            .expect("edit");
        assert_eq!(hits("beta").await, Vec::<i64>::new());
        assert_eq!(hits("delta").await, vec![sent]);
        assert_eq!(fts_hits(db, "beta").await, 0);
        sqlx::query("UPDATE messages SET media_removed = 1 WHERE id = $1")
            .bind(sent)
            .execute(db)
            .await
            .expect("unrelated update");
        assert_eq!(hits("delta").await, vec![sent]);
        fts_ok(db).await;
        let root = post(db, cid, "alice", "root delta", 1).await;
        sqlx::query("INSERT INTO messages(channel_id, thread_root_id, author, content, created_at) VALUES($1, $2, 'alice', 'reply delta', 2)")
            .bind(cid)
            .bind(root)
            .execute(db)
            .await
            .expect("reply");
        assert_eq!(fts_hits(db, "delta").await, 3);
        let _ = delete_message(
            State(state.clone()),
            Path(sent),
            Authed(mem_user("alice", false)),
        )
        .await
        .expect("delete");
        sqlx::query("DELETE FROM messages WHERE id = $1")
            .bind(root)
            .execute(db)
            .await
            .expect("delete root");
        assert_eq!(fts_hits(db, "delta").await, 0);
        assert_eq!(hits("delta").await, Vec::<i64>::new());
        let doomed = add_channel(db, "doomed", "text").await;
        post(db, doomed, "alice", "epsilon", 3).await;
        assert_eq!(fts_hits(db, "epsilon").await, 1);
        sqlx::query("DELETE FROM channels WHERE id = $1")
            .bind(doomed)
            .execute(db)
            .await
            .expect("delete channel");
        assert_eq!(fts_hits(db, "epsilon").await, 0);
        fts_ok(db).await;
        done(state, path).await;
    }

    fn reopened(db: Db) -> AppState {
        AppState::new(
            db,
            crate::ws::Hub::new(),
            None,
            None,
            crate::instance::Instance::ephemeral(),
        )
    }

    #[tokio::test]
    async fn search_index_backfills_existing_db() {
        let (state, path) = temp_state("search_backfill").await;
        let cid = general_id(&state.db).await;
        add_member(&state.db, "rchat", "alice", 0, 0, 0).await;
        drop_fts(&state.db).await;
        seed(&state.db, cid, 500).await;
        let alice = || Some(mem_user("alice", false));
        let like = found(&state, alice(), HeaderMap::new(), query(Some("needle"))).await;
        assert_eq!(like.len(), 10);
        crate::db::close(&state.db).await;
        for _ in 0..2 {
            let state = reopened(
                crate::db::open_started(path.to_str())
                    .await
                    .expect("reopen"),
            );
            assert!(has_fts(&state.db));
            assert_eq!(fts_hits(&state.db, "needle").await, 10);
            fts_ok(&state.db).await;
            let got = found(&state, alice(), HeaderMap::new(), query(Some("needle"))).await;
            assert_eq!(got, like);
            crate::db::close(&state.db).await;
        }
        let state = reopened(
            crate::db::open_started(path.to_str())
                .await
                .expect("reopen"),
        );
        done(state, path).await;
    }

    fn around(before: Option<i64>, after: Option<i64>, at: Option<i64>, limit: i64) -> PageQuery {
        PageQuery {
            before,
            after,
            around: at,
            limit: Some(limit),
        }
    }

    #[tokio::test]
    async fn pages_around_and_after() {
        let (state, path) = temp_state("page_around").await;
        let db = &state.db;
        let cid = general_id(db).await;
        let mut ids = Vec::new();
        for _ in 0..120 {
            ids.push(insert(db, Some(cid), None, None, "alice").await);
        }
        let root = ids[10];
        let mut replies = Vec::new();
        for _ in 0..30 {
            replies.push(insert(db, Some(cid), None, Some(root), "bob").await);
        }
        let channel = |q: PageQuery| {
            let state = state.clone();
            async move {
                channel_messages(
                    State(state),
                    MaybeAuthed(None),
                    HeaderMap::new(),
                    Path(cid),
                    Query(q),
                )
                .await
                .expect("page")
                .0
                .iter()
                .map(|m| m.id)
                .collect::<Vec<i64>>()
            }
        };
        assert_eq!(
            channel(around(None, None, Some(ids[60]), 50)).await,
            ids[35..85]
        );
        assert_eq!(
            channel(around(None, None, Some(ids[3]), 50)).await,
            ids[0..28]
        );
        assert_eq!(
            channel(around(None, None, Some(ids[110]), 50)).await,
            ids[85..120]
        );
        assert_eq!(
            channel(around(None, None, Some(ids[60]), 1)).await,
            ids[60..61]
        );
        assert_eq!(
            channel(around(None, Some(ids[20]), None, 10)).await,
            ids[21..31]
        );
        assert_eq!(
            channel(around(None, Some(ids[115]), None, 50)).await,
            ids[116..120]
        );
        assert_eq!(
            channel(around(Some(ids[5]), Some(ids[20]), Some(ids[60]), 4)).await,
            ids[58..62]
        );
        assert_eq!(
            channel(around(Some(ids[50]), Some(ids[20]), None, 5)).await,
            ids[21..26]
        );
        let thread = thread_messages(
            State(state.clone()),
            MaybeAuthed(None),
            HeaderMap::new(),
            Path(root),
            Query(around(None, None, Some(replies[15]), 10)),
        )
        .await
        .expect("thread")
        .0
        .iter()
        .map(|m| m.id)
        .collect::<Vec<i64>>();
        assert_eq!(thread, replies[10..20]);
        let dm: i64 =
            sqlx::query("INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob') RETURNING id")
                .fetch_one(db)
                .await
                .expect("dm")
                .try_get(0)
                .expect("dm id");
        let mut dm_ids = Vec::new();
        for _ in 0..20 {
            dm_ids.push(insert(db, None, Some(dm), None, "bob").await);
        }
        let dm_page = dm_messages(
            State(state.clone()),
            Path(dm),
            Authed(mem_user("alice", false)),
            Query(around(None, None, Some(dm_ids[2]), 10)),
        )
        .await
        .expect("dm page")
        .0
        .iter()
        .map(|m| m.id)
        .collect::<Vec<i64>>();
        assert_eq!(dm_page, dm_ids[0..7]);
        let joined = now() - 100;
        add_member(db, "rchat", "late", 0, 0, joined).await;
        sqlx::query("UPDATE messages SET created_at = $1 WHERE channel_id = $2 AND id < $3")
            .bind(joined - 10)
            .bind(cid)
            .bind(ids[60])
            .execute(db)
            .await
            .expect("age messages");
        sqlx::query("INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history) VALUES($1, 'u:late', 1, 1, 0)")
            .bind(cid)
            .execute(db)
            .await
            .expect("no history perm");
        crate::api::test_util::restrict_ruled(db).await;
        let gated = channel_messages(
            State(state.clone()),
            MaybeAuthed(Some(mem_user("late", false))),
            HeaderMap::new(),
            Path(cid),
            Query(around(None, None, Some(ids[62]), 50)),
        )
        .await
        .expect("gated page")
        .0
        .iter()
        .map(|m| m.id)
        .collect::<Vec<i64>>();
        assert_eq!(gated, ids[60..87]);
        done(state, path).await;
    }

    #[tokio::test]
    async fn unreads_skip_own_messages() {
        let (state, path) = temp_state("unread_own").await;
        let db = &state.db;
        let general = general_id(db).await;
        let t = now();
        add_member(db, "rchat", "alice", 0, 0, t).await;
        add_member(db, "rchat", "bob", 0, 0, t).await;
        let theirs = insert(db, Some(general), None, None, "bob").await;
        let mine = insert(db, Some(general), None, None, "alice").await;
        assert!(mine > theirs);
        let only_mine = add_channel(db, "mine", "text").await;
        insert(db, Some(only_mine), None, None, "alice").await;
        let dm: i64 =
            sqlx::query("INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob') RETURNING id")
                .fetch_one(db)
                .await
                .expect("dm")
                .try_get(0)
                .expect("dm id");
        let sent = insert(db, None, Some(dm), None, "alice").await;
        let rchat = Some("rchat".to_string());
        let alice = unread_map(&state, "alice").await;
        assert_eq!(alice[&format!("c{general}")], (rchat.clone(), theirs, 0));
        assert!(!alice.contains_key(&format!("c{only_mine}")));
        assert!(!alice.contains_key(&format!("d{dm}")));
        let bob = unread_map(&state, "bob").await;
        assert_eq!(bob[&format!("c{general}")], (rchat.clone(), mine, 0));
        assert_eq!(bob[&format!("d{dm}")], (None, sent, 0));
        let reply = insert(db, None, Some(dm), None, "bob").await;
        let alice = unread_map(&state, "alice").await;
        assert_eq!(alice[&format!("d{dm}")], (None, reply, 0));
        done(state, path).await;
    }

    #[tokio::test]
    async fn search_query_parsing() {
        let sq = SearchQuery::parse("q=hi&servers=a%2Cb&servers=c&channel_id=4&unknown=1")
            .expect("parse");
        assert_eq!(sq.q.as_deref(), Some("hi"));
        assert_eq!(sq.channel_id, Some(4));
        assert_eq!(sq.servers, Some(vec!["a,b".to_string(), "c".to_string()]));
        assert!(SearchQuery::parse("").expect("empty").servers.is_none());
        assert!(matches!(
            SearchQuery::parse("before=x"),
            Err(ApiError(StatusCode::BAD_REQUEST, _, _))
        ));
        let (state, path) = temp_state("search_parse").await;
        add_member(&state.db, "rchat", "alice", 0, 0, 0).await;
        for raw in ["q=a%00b", "from=a%00", "servers=rch%00at", "server=x%00"] {
            let got = search(
                State(state.clone()),
                MaybeAuthed(Some(mem_user("alice", false))),
                HeaderMap::new(),
                RawQuery(Some(raw.to_string())),
            )
            .await;
            assert!(
                matches!(got, Err(ApiError(StatusCode::BAD_REQUEST, _, _))),
                "{raw}"
            );
        }
        let ok = search(
            State(state.clone()),
            MaybeAuthed(Some(mem_user("alice", false))),
            HeaderMap::new(),
            RawQuery(Some("q=hello".to_string())),
        )
        .await;
        assert!(ok.is_ok());
        done(state, path).await;
    }

    async fn count_of(
        state: &AppState,
        name: &str,
        scope: &str,
        after: Option<i64>,
    ) -> Result<(i64, bool, Option<i64>, Option<i64>), StatusCode> {
        unread_count(
            State(state.clone()),
            Authed(mem_user(name, false)),
            HeaderMap::new(),
            Path(scope.to_string()),
            Query(UnreadCountQuery { after }),
        )
        .await
        .map(|Json(c)| (c.count, c.more, c.since, c.latest))
        .map_err(|ApiError(status, _, _)| status)
    }

    #[tokio::test]
    async fn unread_count_counts_others_after_a_position_up_to_its_cap() {
        let (state, path) = temp_state("unread_count").await;
        let db = &state.db;
        let general = general_id(db).await;
        let t = now();
        add_member(db, "rchat", "alice", 0, 0, t).await;
        add_member(db, "rchat", "bob", 0, 0, t).await;
        let c = format!("c{general}");
        let first = insert(db, Some(general), None, None, "bob").await;
        let second = insert(db, Some(general), None, None, "bob").await;
        insert(db, Some(general), None, None, "alice").await;
        insert(db, Some(general), None, Some(first), "bob").await;
        let last = insert(db, Some(general), None, None, "bob").await;
        sqlx::query("UPDATE messages SET created_at = $1 WHERE id = $2")
            .bind(t - 50)
            .bind(first)
            .execute(db)
            .await
            .expect("time");
        assert_eq!(
            count_of(&state, "alice", &c, None).await,
            Ok((3, false, Some(t - 50), Some(last)))
        );
        assert_eq!(
            count_of(&state, "alice", &c, Some(first))
                .await
                .map(|c| c.0),
            Ok(2)
        );
        assert_eq!(
            count_of(&state, "alice", &c, Some(last)).await,
            Ok((0, false, None, None))
        );
        sqlx::query("INSERT INTO read_state(username, scope, last_read) VALUES('alice', $1, $2)")
            .bind(&c)
            .bind(second)
            .execute(db)
            .await
            .expect("read state");
        assert_eq!(
            count_of(&state, "alice", &c, None).await.map(|c| c.0),
            Ok(1)
        );
        assert_eq!(
            count_of(&state, "alice", &format!("c00{general}"), None)
                .await
                .map(|c| c.0),
            Ok(1)
        );
        assert_eq!(count_of(&state, "bob", &c, None).await.map(|c| c.0), Ok(1));
        let mut ids = Vec::new();
        for _ in 0..105 {
            ids.push(insert(db, Some(general), None, None, "bob").await);
        }
        let (count, more, _, latest) = count_of(&state, "alice", &c, Some(last))
            .await
            .expect("capped");
        assert_eq!((count, more, latest), (100, true, Some(ids[99])));
        for bad_scope in ["t1", "c", "cx", "x1", "c1x", "d-1"] {
            assert_eq!(
                count_of(&state, "alice", bad_scope, None).await,
                Err(StatusCode::BAD_REQUEST),
                "{bad_scope}"
            );
        }
        done(state, path).await;
    }

    #[tokio::test]
    async fn unread_count_needs_access_and_keeps_to_read_history() {
        let (state, path) = temp_state("unread_count_access").await;
        let db = &state.db;
        let t = now();
        add_member(db, "rchat", "alice", 0, 0, t).await;
        add_member(db, "rchat", "bob", 0, 0, t).await;
        let private = add_channel(db, "private", "text").await;
        perm(db, private, "u:alice", 0).await;
        insert(db, Some(private), None, None, "bob").await;
        assert_eq!(
            count_of(&state, "alice", &format!("c{private}"), None).await,
            Err(StatusCode::NOT_FOUND)
        );
        assert_eq!(
            count_of(&state, "alice", "c999999", None).await,
            Err(StatusCode::NOT_FOUND)
        );
        let nohist = add_channel(db, "nohist", "text").await;
        sqlx::query("INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history) VALUES($1, 'u:alice', 1, 1, 0)")
            .bind(nohist)
            .execute(db)
            .await
            .expect("no history perm");
        crate::api::test_util::restrict_ruled(db).await;
        let old = insert(db, Some(nohist), None, None, "bob").await;
        sqlx::query("UPDATE messages SET created_at = $1 WHERE id = $2")
            .bind(t - 100)
            .bind(old)
            .execute(db)
            .await
            .expect("old");
        let fresh = insert(db, Some(nohist), None, None, "bob").await;
        assert_eq!(
            count_of(&state, "alice", &format!("c{nohist}"), Some(0)).await,
            Ok((1, false, Some(now_of(db, fresh).await), Some(fresh)))
        );
        let dm: i64 =
            sqlx::query("INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob') RETURNING id")
                .fetch_one(db)
                .await
                .expect("dm")
                .try_get(0)
                .expect("dm id");
        let note = insert(db, None, Some(dm), None, "bob").await;
        insert(db, None, Some(dm), None, "alice").await;
        let d = format!("d{dm}");
        assert_eq!(
            count_of(&state, "alice", &d, None)
                .await
                .map(|c| (c.0, c.3)),
            Ok((1, Some(note)))
        );
        assert_eq!(count_of(&state, "bob", &d, None).await.map(|c| c.0), Ok(1));
        add_member(db, "rchat", "carol", 0, 0, t).await;
        assert_eq!(
            count_of(&state, "carol", &d, None).await,
            Err(StatusCode::NOT_FOUND)
        );
        done(state, path).await;
    }

    async fn now_of(db: &Db, id: i64) -> i64 {
        sqlx::query_scalar("SELECT created_at FROM messages WHERE id = $1")
            .bind(id)
            .fetch_one(db)
            .await
            .expect("created_at")
    }

    #[tokio::test]
    async fn unreads_default_lists_only_unread_scopes() {
        let (state, path) = temp_state("unreads_only").await;
        let db = &state.db;
        let general = general_id(db).await;
        let quiet = add_channel(db, "quiet", "text").await;
        add_member(db, "rchat", "alice", 0, 0, 0).await;
        add_member(db, "rchat", "bob", 0, 0, 0).await;
        let loud = insert(db, Some(general), None, None, "bob").await;
        let old = insert(db, Some(quiet), None, None, "bob").await;
        let dm: i64 =
            sqlx::query("INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob') RETURNING id")
                .fetch_one(db)
                .await
                .expect("dm")
                .try_get(0)
                .expect("id");
        let read_dm: i64 =
            sqlx::query("INSERT INTO dms(user_a, user_b) VALUES('alice', 'carol') RETURNING id")
                .fetch_one(db)
                .await
                .expect("dm")
                .try_get(0)
                .expect("id");
        let dm_msg = insert(db, None, Some(dm), None, "bob").await;
        let carol = insert(db, None, Some(read_dm), None, "carol").await;
        insert(db, None, Some(read_dm), None, "alice").await;
        for (scope, last) in [(format!("c{quiet}"), old), (format!("d{read_dm}"), carol)] {
            sqlx::query(
                "INSERT INTO read_state(username, scope, last_read) VALUES('alice', $1, $2)",
            )
            .bind(scope)
            .bind(last)
            .execute(db)
            .await
            .expect("read");
        }
        let got = unreads(
            State(state.clone()),
            Authed(mem_user("alice", false)),
            Query(UnreadsQuery { all: None }),
        )
        .await
        .expect("unreads")
        .0;
        assert!(!got.more);
        let scopes: Vec<(String, i64)> =
            got.items.into_iter().map(|u| (u.scope, u.latest)).collect();
        assert_eq!(
            scopes,
            vec![(format!("d{dm}"), dm_msg), (format!("c{general}"), loud)]
        );
        let all = unread_map(&state, "alice").await;
        assert_eq!(all.len(), 4);
        done(state, path).await;
    }

    #[tokio::test]
    async fn search_cursor_header_walks_windows() {
        let (state, path) = temp_state("search_windows").await;
        let db = &state.db;
        let cid = general_id(db).await;
        add_member(db, "rchat", "alice", 0, 0, 0).await;
        seed(db, cid, 20000).await;
        let alice = Some(mem_user("alice", false));
        for q in ["needle", "ne"] {
            let expected: Vec<i64> = sqlx::query(
                "SELECT id FROM messages WHERE lower(content) LIKE $1 ORDER BY id DESC",
            )
            .bind(format!("%{q}%"))
            .fetch_all(db)
            .await
            .expect("expected")
            .iter()
            .map(|r| r.try_get(0).expect("id"))
            .collect();
            let mut seen = Vec::new();
            let mut cursor: Option<String> = None;
            let mut pages = 0;
            loop {
                let mut sq = query(Some(q));
                sq.cursor = cursor.clone();
                let (page, next) = search_paged(&state, alice.as_ref(), &HeaderMap::new(), sq)
                    .await
                    .expect("search");
                assert!(page.len() as i64 <= SEARCH_PAGE);
                seen.extend(page.iter().map(|r| r.message.id));
                pages += 1;
                match next {
                    Some(id) => cursor = Some(encode_cursor(&[&id.to_string()])),
                    None => break,
                }
            }
            assert_eq!(seen, expected, "q={q}");
            assert!(pages >= expected.len() / SEARCH_PAGE as usize, "q={q}");
        }
        let mut deep = query(Some("needle"));
        deep.offset = Some(10_000);
        let capped = found(&state, alice.clone(), HeaderMap::new(), deep).await;
        assert!(capped.is_empty());
        let mut bad = query(Some("needle"));
        bad.cursor = Some("nothex".to_string());
        assert!(matches!(
            search_paged(&state, alice.as_ref(), &HeaderMap::new(), bad).await,
            Err(ApiError(StatusCode::BAD_REQUEST, _, _))
        ));
        done(state, path).await;
    }

    const OVER_ONE_READ: i64 = FTS_BATCH * FTS_ROUNDS as i64 + 100;

    async fn fill(db: &Db, cid: i64, author: &str, text: &str, count: i64) {
        sqlx::query("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < $4) INSERT INTO messages(channel_id, author, content, created_at) SELECT $1, $2, $3 || ' ' || i, 1000 + i FROM n")
            .bind(cid)
            .bind(author)
            .bind(text)
            .bind(count)
            .execute(db)
            .await
            .expect("fill channel");
    }

    async fn channel_in(db: &Db, server: &str, name: &str) -> i64 {
        sqlx::query("INSERT INTO channels(server, name, kind, created_at) VALUES($1, $2, 'text', 0) RETURNING id")
            .bind(server)
            .bind(name)
            .fetch_one(db)
            .await
            .expect("insert channel")
            .try_get(0)
            .expect("channel id")
    }

    async fn add_server(db: &Db, name: &str, password: Option<&str>) {
        sqlx::query("INSERT INTO servers(name, display_name, password_hash, created_at) VALUES($1, $1, $2, 0)")
            .bind(name)
            .bind(password)
            .execute(db)
            .await
            .expect("insert server");
    }

    /// Every page of a search with its cursor, following the cursors to the end.
    async fn pages(
        state: &AppState,
        user: Option<&User>,
        sq: &SearchQuery,
    ) -> Vec<serde_json::Value> {
        let mut out = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let mut sq = sq.clone();
            sq.cursor = cursor.take();
            let (results, next) = search_paged(state, user, &HeaderMap::new(), sq)
                .await
                .expect("search");
            out.push(serde_json::json!({ "results": results, "next": next }));
            assert!(out.len() < 100, "search never ends");
            match next {
                Some(id) => cursor = Some(encode_cursor(&[&id.to_string()])),
                None => return out,
            }
        }
    }

    fn first_ids(pages: &[serde_json::Value]) -> Vec<i64> {
        pages[0]["results"]
            .as_array()
            .expect("results")
            .iter()
            .map(|r| r["message"]["id"].as_i64().expect("id"))
            .collect()
    }

    async fn hidden_channel_search(state: &AppState) {
        let db = &state.db;
        let general = general_id(db).await;
        add_member(db, "rchat", "alice", 0, 0, 0).await;
        add_member(db, "rchat", "bob", 0, 0, 0).await;
        fill(db, general, "bob", "weekly notes", 30).await;
        let bob = mem_user("bob", false);
        let long = query(Some("notes"));
        let short = query(Some("no"));
        let mut without = Vec::new();
        for sq in [&long, &short] {
            let pages = pages(state, Some(&bob), sq).await;
            assert_eq!(first_ids(&pages).len(), SEARCH_PAGE as usize);
            assert_eq!(pages.len(), 2);
            without.push(pages);
        }
        let staff = add_channel(db, "staff", "text").await;
        perm(db, staff, "u:alice", 1).await;
        fill(db, staff, "alice", "weekly staff notes", OVER_ONE_READ).await;
        for (sq, without) in [&long, &short].into_iter().zip(without) {
            assert_eq!(pages(state, Some(&bob), sq).await, without);
        }
        let alice = mem_user("alice", false);
        let (hers, _) = search_paged(state, Some(&alice), &HeaderMap::new(), long)
            .await
            .expect("search");
        assert_eq!(hers[0].channel_name, "staff");
    }

    #[tokio::test]
    async fn search_page_is_the_same_with_a_hidden_channel() {
        let (state, path) = temp_state("search_hidden").await;
        hidden_channel_search(&state).await;
        done(state, path).await;
        if let Some((state, pg)) = crate::api::test_util::pg_state("search_hidden").await {
            hidden_channel_search(&state).await;
            crate::api::test_util::pg_done(state, pg).await;
        }
    }

    async fn lost_access_search(state: &AppState) {
        let db = &state.db;
        let general = general_id(db).await;
        add_server(db, "club", None).await;
        let lounge = channel_in(db, "club", "lounge").await;
        for server in ["rchat", "club"] {
            add_member(db, server, "alice", 0, 0, 0).await;
            add_member(db, server, "bob", 0, 0, 0).await;
        }
        fill(db, general, "bob", "weekly notes", 30).await;
        let bob = mem_user("bob", false);
        let sq = query(Some("notes"));
        let without = pages(state, Some(&bob), &sq).await;
        let staff = add_channel(db, "staff", "text").await;
        let archive = add_channel(db, "archive", "text").await;
        for cid in [staff, lounge, archive] {
            fill(db, cid, "alice", "weekly staff notes", OVER_ONE_READ).await;
        }
        let (open, _) = search_paged(state, Some(&bob), &HeaderMap::new(), sq.clone())
            .await
            .expect("search");
        assert_eq!(open[0].channel_name, "archive");
        perm(db, staff, "u:alice", 1).await;
        sqlx::query("DELETE FROM members WHERE server = 'club' AND username = 'bob'")
            .execute(db)
            .await
            .expect("leave club");
        sqlx::query("INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history) VALUES($1, 'u:bob', 1, 1, 0)")
            .bind(archive)
            .execute(db)
            .await
            .expect("no history");
        sqlx::query(
            "UPDATE members SET joined_at = 900000 WHERE server = 'rchat' AND username = 'bob'",
        )
        .execute(db)
        .await
        .expect("joined after the archive");
        assert_eq!(pages(state, Some(&bob), &sq).await, without);
    }

    #[tokio::test]
    async fn search_page_is_the_same_after_losing_access() {
        let (state, path) = temp_state("search_lost").await;
        lost_access_search(&state).await;
        done(state, path).await;
        if let Some((state, pg)) = crate::api::test_util::pg_state("search_lost").await {
            lost_access_search(&state).await;
            crate::api::test_util::pg_done(state, pg).await;
        }
    }

    async fn guest_search(state: &AppState) {
        let db = &state.db;
        let general = general_id(db).await;
        add_member(db, "rchat", "alice", 0, 0, 0).await;
        fill(db, general, "alice", "weekly notes", 30).await;
        let mut sq = query(Some("notes"));
        sq.servers = Some(vec!["rchat".to_string(), "locked".to_string()]);
        let without = pages(state, None, &sq).await;
        assert_eq!(first_ids(&without).len(), SEARCH_PAGE as usize);
        let staff = add_channel(db, "staff", "text").await;
        perm(db, staff, "u:alice", 1).await;
        fill(db, staff, "alice", "weekly staff notes", OVER_ONE_READ).await;
        assert_eq!(pages(state, None, &sq).await, without);
        add_server(db, "locked", Some("x")).await;
        let vault = channel_in(db, "locked", "vault").await;
        fill(db, vault, "alice", "weekly vault notes", OVER_ONE_READ).await;
        assert_eq!(pages(state, None, &sq).await, without);
        add_server(db, "unlisted", None).await;
        let hall = channel_in(db, "unlisted", "hall").await;
        fill(db, hall, "alice", "weekly hall notes", OVER_ONE_READ).await;
        assert_eq!(pages(state, None, &sq).await, without);
    }

    #[tokio::test]
    async fn guest_search_page_is_the_same_with_a_private_channel() {
        let (state, path) = temp_state("search_guest_hidden").await;
        guest_search(&state).await;
        done(state, path).await;
        if let Some((state, pg)) = crate::api::test_util::pg_state("search_guest_hidden").await {
            guest_search(&state).await;
            crate::api::test_util::pg_done(state, pg).await;
        }
    }

    async fn site_admin_search(state: &AppState) {
        let db = &state.db;
        let general = general_id(db).await;
        add_member(db, "rchat", "alice", 0, 0, 0).await;
        add_member(db, "rchat", "root", 0, 0, 0).await;
        fill(db, general, "alice", "weekly notes", 30).await;
        let staff = add_channel(db, "staff", "text").await;
        perm(db, staff, "u:alice", 1).await;
        fill(db, staff, "alice", "weekly staff notes", 10).await;
        let root = mem_user("root", true);
        let sq = query(Some("notes"));
        let noted = async || {
            let rows = sqlx::query(
                "SELECT detail FROM instance_audit WHERE action = 'staff.search' ORDER BY id",
            )
            .fetch_all(db)
            .await
            .expect("entries");
            rows.iter()
                .map(|r| {
                    let detail: String = r.try_get(0).expect("detail");
                    serde_json::from_str::<serde_json::Value>(&detail).expect("json")
                })
                .collect::<Vec<_>>()
        };
        let closed = pages(state, Some(&root), &sq).await;
        let names = |pages: &[serde_json::Value]| {
            pages
                .iter()
                .flat_map(|p| p["results"].as_array().expect("results").clone())
                .map(|r| r["channel_name"].as_str().expect("name").to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&closed).len(), 30);
        assert!(names(&closed).iter().all(|n| n == "general"));
        assert!(noted().await.is_empty());
        crate::api::staff_audit::tests::confirmed(db, "root", "rchat", staff).await;
        let without = pages(state, Some(&root), &sq).await;
        assert_eq!(without[0]["results"][0]["channel_name"], "staff");
        assert_eq!(first_ids(&without).len(), SEARCH_PAGE as usize);
        let found = names(&without).iter().filter(|n| *n == "staff").count();
        assert_eq!(found, 10);
        let entries = noted().await;
        assert!(!entries.is_empty());
        let hits: i64 = entries
            .iter()
            .map(|e| e["hits"].as_i64().expect("hits"))
            .sum();
        assert_eq!(hits, 10);
        for entry in &entries {
            assert_eq!(entry["channels"], serde_json::json!([staff]));
            assert_eq!(entry.as_object().map(|o| o.len()), Some(2), "{entry}");
        }
        add_server(db, "club", None).await;
        let lounge = channel_in(db, "club", "lounge").await;
        add_member(db, "club", "alice", 0, 0, 0).await;
        fill(db, lounge, "alice", "weekly club notes", OVER_ONE_READ).await;
        assert_eq!(pages(state, Some(&root), &sq).await, without);
    }

    #[tokio::test]
    async fn site_admin_search_page_is_the_same_with_a_server_it_is_not_in() {
        let (state, path) = temp_state("search_admin_hidden").await;
        site_admin_search(&state).await;
        done(state, path).await;
        if let Some((state, pg)) = crate::api::test_util::pg_state("search_admin_hidden").await {
            site_admin_search(&state).await;
            crate::api::test_util::pg_done(state, pg).await;
        }
    }

    async fn roled_admin_search(state: &AppState) {
        let db = &state.db;
        let general = general_id(db).await;
        add_member(db, "rchat", "alice", 0, 0, 0).await;
        add_member(db, "rchat", "root", 0, 0, 0).await;
        let role: i64 = sqlx::query("INSERT INTO roles(server, name, color, perms) VALUES('rchat', 'kick', '#ffffff', $1) RETURNING id")
            .bind(Perm::Kick as i64)
            .fetch_one(db)
            .await
            .expect("role")
            .try_get(0)
            .expect("role id");
        sqlx::query(
            "INSERT INTO user_roles(server, username, role_id) VALUES('rchat', 'root', $1)",
        )
        .bind(role)
        .execute(db)
        .await
        .expect("assign role");
        fill(db, general, "alice", "weekly notes", 3).await;
        let staff = add_channel(db, "staff", "text").await;
        perm(db, staff, "u:alice", 1).await;
        fill(db, staff, "alice", "weekly staff notes", 3).await;
        let root = mem_user("root", true);
        let sq = query(Some("notes"));
        let found = async || {
            let mut names: Vec<String> = pages(state, Some(&root), &sq)
                .await
                .iter()
                .flat_map(|p| p["results"].as_array().expect("results").clone())
                .map(|r| r["channel_name"].as_str().expect("name").to_string())
                .collect();
            names.sort();
            names.dedup();
            names
        };
        let noted = async || {
            sqlx::query(
                "SELECT detail FROM instance_audit WHERE action = 'staff.search' ORDER BY id",
            )
            .fetch_all(db)
            .await
            .expect("entries")
            .iter()
            .map(|r| {
                let detail: String = r.try_get(0).expect("detail");
                serde_json::from_str::<serde_json::Value>(&detail).expect("json")
            })
            .collect::<Vec<_>>()
        };
        assert_eq!(found().await, vec!["general"]);
        assert!(noted().await.is_empty());
        crate::api::staff_audit::tests::confirmed(db, "root", "rchat", staff).await;
        assert_eq!(found().await, vec!["general", "staff"]);
        assert_eq!(
            noted().await,
            vec![serde_json::json!({"hits": 3, "channels": [staff]})]
        );
    }

    #[tokio::test]
    async fn a_site_admin_s_role_opens_no_private_channel_to_search() {
        let (state, path) = temp_state("search_admin_roled").await;
        roled_admin_search(&state).await;
        done(state, path).await;
        if let Some((state, pg)) = crate::api::test_util::pg_state("search_admin_roled").await {
            roled_admin_search(&state).await;
            crate::api::test_util::pg_done(state, pg).await;
        }
    }

    #[tokio::test]
    async fn short_search_page_is_the_same_with_hidden_newer_messages() {
        for fts in [true, false] {
            let (state, path) = temp_state("search_short_hidden").await;
            let db = &state.db;
            let general = general_id(db).await;
            add_member(db, "rchat", "alice", 0, 0, 0).await;
            add_member(db, "rchat", "bob", 0, 0, 0).await;
            fill(db, general, "bob", "weekly notes", 30).await;
            let bob = mem_user("bob", false);
            let staff = add_channel(db, "staff", "text").await;
            perm(db, staff, "u:alice", 1).await;
            let dm: i64 = sqlx::query(
                "INSERT INTO dms(user_a, user_b) VALUES('alice', 'carol') RETURNING id",
            )
            .fetch_one(db)
            .await
            .expect("dm")
            .try_get(0)
            .expect("dm id");
            let q = match fts {
                true => "no",
                false => {
                    drop_fts(db).await;
                    "notes"
                }
            };
            let sq = query(Some(q));
            let without = pages(&state, Some(&bob), &sq).await;
            assert_eq!(first_ids(&without).len(), SEARCH_PAGE as usize, "fts={fts}");
            let places: [(Option<i64>, Option<i64>); 2] = [(Some(staff), None), (None, Some(dm))];
            for (n, (cid, dm_id)) in places.into_iter().enumerate() {
                let top: i64 = sqlx::query("SELECT MAX(id) FROM messages")
                    .fetch_one(db)
                    .await
                    .expect("max id")
                    .try_get(0)
                    .expect("id");
                sqlx::query("INSERT INTO messages(id, channel_id, dm_id, author, content, created_at) VALUES($1, $2, $3, 'alice', 'staff notes', 5000)")
                    .bind(top + LIKE_BUDGET * 2)
                    .bind(cid)
                    .bind(dm_id)
                    .execute(db)
                    .await
                    .expect("hidden message");
                assert_eq!(
                    pages(&state, Some(&bob), &sq).await,
                    without,
                    "fts={fts} place {n}"
                );
            }
            done(state, path).await;
        }
    }

    async fn newest_findable(db: &Db, user: &User) -> i64 {
        search_top(db, &member_scope(db, user).await)
            .await
            .expect("newest id")
    }

    async fn no_history(db: &Db, cid: i64, subject: &str) {
        sqlx::query("INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history) VALUES($1, $2, 1, 1, 0)")
            .bind(cid)
            .bind(subject)
            .execute(db)
            .await
            .expect("no read history");
    }

    async fn joined(db: &Db, name: &str, at: i64) {
        sqlx::query("UPDATE members SET joined_at = $1 WHERE server = 'rchat' AND username = $2")
            .bind(at)
            .bind(name)
            .execute(db)
            .await
            .expect("join time");
    }

    #[tokio::test]
    async fn short_search_starts_at_the_newest_row_of_each_channel() {
        let (state, path) = temp_state("search_start").await;
        let db = &state.db;
        let general = general_id(db).await;
        add_member(db, "rchat", "alice", 0, 0, 0).await;
        add_member(db, "rchat", "bob", 0, 0, 0).await;
        fill(db, general, "bob", "weekly notes", 30).await;
        let bob = mem_user("bob", false);
        let sq = query(Some("no"));
        let without = pages(&state, Some(&bob), &sq).await;
        let own = newest_findable(db, &bob).await;
        assert_eq!(own, first_ids(&without)[0]);
        let archive = add_channel(db, "archive", "text").await;
        no_history(db, archive, "u:bob").await;
        joined(db, "bob", 900_000).await;
        fill(db, archive, "alice", "archived notes", 20_000).await;
        assert_eq!(
            newest_findable(db, &bob).await,
            own,
            "a channel whose newest message is from before the join adds nothing"
        );
        assert_eq!(pages(&state, Some(&bob), &sq).await, without);
        let lobby = add_channel(db, "lobby", "text").await;
        sqlx::query("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 20000) INSERT INTO messages(channel_id, author, content, created_at, kind) SELECT $1, 'alice', 'joined, no notes ' || i, 2000 + i, 'system' FROM n")
            .bind(lobby)
            .execute(db)
            .await
            .expect("join messages");
        let last_join: i64 = sqlx::query("SELECT MAX(id) FROM messages")
            .fetch_one(db)
            .await
            .expect("max id")
            .try_get(0)
            .expect("id");
        assert_eq!(
            newest_findable(db, &bob).await,
            last_join,
            "a join message is the newest row of its channel"
        );
        assert_eq!(pages(&state, Some(&bob), &sq).await, without);
        let fresh = post(db, archive, "alice", "fresh notes", 950_000).await;
        assert_eq!(newest_findable(db, &bob).await, fresh);
        let with_fresh = pages(&state, Some(&bob), &sq).await;
        assert_eq!(first_ids(&with_fresh)[0], fresh);
        assert_eq!(first_ids(&with_fresh)[1..], first_ids(&without)[..24]);
        assert_eq!(
            newest_findable(db, &mem_user("alice", false)).await,
            fresh,
            "with read history the newest row counts whenever it was sent"
        );
        done(state, path).await;
    }

    async fn reply(db: &Db, cid: i64, root: i64, content: &str, at: i64) -> i64 {
        sqlx::query("INSERT INTO messages(channel_id, thread_root_id, author, content, created_at) VALUES($1, $2, 'alice', $3, $4) RETURNING id")
            .bind(cid)
            .bind(root)
            .bind(content)
            .bind(at)
            .fetch_one(db)
            .await
            .expect("insert reply")
            .try_get(0)
            .expect("reply id")
    }

    async fn reply_floor_search(state: &AppState) {
        let db = &state.db;
        add_member(db, "rchat", "alice", 0, 0, 0).await;
        add_member(db, "rchat", "bob", 0, 0, 0).await;
        let archive = add_channel(db, "archive", "text").await;
        no_history(db, archive, "u:bob").await;
        joined(db, "bob", 500).await;
        let before = post(db, archive, "alice", "zebra root from before", 100).await;
        let since = post(db, archive, "alice", "zebra root since", 550).await;
        let under_before =
            reply(db, archive, before, "zebra under the root from before", 600).await;
        let under_since = reply(db, archive, since, "zebra under the root since", 600).await;
        let alone = post(db, archive, "alice", "zebra on its own", 600).await;
        let bob = mem_user("bob", false);
        let mut readable = Vec::new();
        for id in [alone, under_since, under_before, since, before] {
            let gate =
                crate::api::access::resolve_message(db, id, Some(&bob), &Proof::none()).await;
            if gate.is_ok() {
                readable.push(id);
            }
        }
        assert_eq!(readable, [alone, under_since, since]);
        for q in ["zebra", "ze"] {
            assert_eq!(
                found(state, Some(bob.clone()), HeaderMap::new(), query(Some(q))).await,
                readable,
                "{q}"
            );
            assert_eq!(
                found(
                    state,
                    Some(mem_user("alice", false)),
                    HeaderMap::new(),
                    query(Some(q))
                )
                .await,
                [alone, under_since, under_before, since, before],
                "{q} with read history"
            );
        }
    }

    #[tokio::test]
    async fn search_leaves_out_replies_under_a_root_from_before_the_join() {
        let (state, path) = temp_state("search_reply_floor").await;
        reply_floor_search(&state).await;
        done(state, path).await;
        if let Some((state, pg)) = crate::api::test_util::pg_state("search_reply_floor").await {
            reply_floor_search(&state).await;
            crate::api::test_util::pg_done(state, pg).await;
        }
    }

    /// One request of a search through the channel index: its ids, its cursor and the index
    /// work it did.
    async fn channel_step(
        state: &AppState,
        user: &User,
        sq: &SearchQuery,
        resume: Option<Pass>,
    ) -> (Vec<i64>, Option<SearchCursor>, Work) {
        let db = &state.read();
        let scope = member_scope(db, user).await;
        let text = sq.q.clone().unwrap_or_default();
        let (results, next, work) = channel_paged(db, &scope, sq.clone(), text.trim(), resume)
            .await
            .expect("search");
        (results.iter().map(|r| r.message.id).collect(), next, work)
    }

    /// One page of a search through the channel index, with the id its cursor continues below
    /// and the candidates the request checked.
    async fn channel_page(
        state: &AppState,
        user: &User,
        sq: &SearchQuery,
    ) -> (Vec<i64>, Option<i64>, i64) {
        let (ids, next, work) = channel_step(state, user, sq, None).await;
        (ids, next.and_then(|c| c.before), work.candidates)
    }

    /// Every request of a search through the channel index, following the cursors to the end:
    /// the ids, the cursor as the client receives it, and the index work.
    async fn channel_trace(
        state: &AppState,
        user: &User,
        sq: &SearchQuery,
    ) -> Vec<(Vec<i64>, Option<String>, Work)> {
        let mut out = Vec::new();
        let mut sq = sq.clone();
        let mut resume = None;
        loop {
            let (ids, next, work) = channel_step(state, user, &sq, resume.take()).await;
            let cursor = next.map(SearchCursor::encode);
            out.push((ids, cursor.clone(), work));
            assert!(out.len() < 200, "search never ends");
            let Some(cursor) = cursor else { return out };
            let SearchCursor { before, skip, pass } =
                SearchCursor::decode(&cursor).expect("cursor");
            sq.before = before;
            sq.offset = (skip > 0).then_some(skip);
            resume = pass;
        }
    }

    /// Every page of a search through the channel index, following the cursors to the end.
    async fn channel_reads(
        state: &AppState,
        user: &User,
        sq: &SearchQuery,
    ) -> Vec<(Vec<i64>, Option<i64>, i64)> {
        channel_trace(state, user, sq)
            .await
            .into_iter()
            .map(|(ids, cursor, work)| {
                let before = cursor.and_then(|c| SearchCursor::decode(&c).expect("cursor").before);
                (ids, before, work.candidates)
            })
            .collect()
    }

    #[tokio::test]
    async fn a_later_id_with_an_earlier_date_keeps_post_join_matches_searchable() {
        let (state, path) = temp_state("channel_index_dates").await;
        let db = &state.db;
        let general = general_id(db).await;
        add_member(db, "rchat", "alice", 0, 0, 0).await;
        add_member(db, "rchat", "bob", 0, 0, 0).await;
        no_history(db, general, "u:bob").await;
        joined(db, "bob", 100_000).await;
        let older = post(db, general, "alice", "project notes", 10).await;
        let visible = post(db, general, "alice", "project notes", 100_000).await;
        sqlx::query("INSERT INTO messages(channel_id, thread_root_id, author, content, created_at) VALUES($1, $2, 'alice', 'project notes', 100002)")
            .bind(general).bind(older).execute(db).await.expect("reply");
        post(db, general, "alice", "project notes", 20).await;
        let bob = mem_user("bob", false);
        let sq = query(Some("notes"));
        assert_eq!(
            channel_page(&state, &bob, &sq).await,
            (vec![visible], None, 1)
        );
        sqlx::query("UPDATE messages SET created_at = 100001 WHERE id = $1")
            .bind(older)
            .execute(db)
            .await
            .expect("update thread date");
        let (rows, next, read) = channel_page(&state, &bob, &sq).await;
        assert_eq!((rows.len(), next, read), (3, None, 3));
        done(state, path).await;
    }

    #[tokio::test]
    async fn an_exclusive_upper_id_leaves_no_room_above_it() {
        let (state, path) = temp_state("channel_index_last_id").await;
        let db = &state.db;
        let general = general_id(db).await;
        add_member(db, "rchat", "bob", 0, 0, 0).await;
        post(db, general, "bob", "project notes", 10).await;
        let mut sq = query(Some("notes"));
        sq.after = Some(i64::MAX);
        assert_eq!(
            channel_page(&state, &mem_user("bob", false), &sq).await,
            (vec![], None, 0)
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn readable_near_matches_keep_the_exact_page_and_cursor() {
        let (state, path) = temp_state("search_readable_near_matches").await;
        let db = &state.db;
        let channel = general_id(db).await;
        add_member(db, "rchat", "bob", 0, 0, 0).await;
        let oldest = post(db, channel, "bob", "meeting notes", 1).await;
        fill(
            db,
            channel,
            "bob",
            "weekly notes / meeting without notes",
            4050,
        )
        .await;
        let user = mem_user("bob", false);
        let mut sq = query(Some("meeting notes"));
        sq.channel_id = Some(channel);
        let scope = member_scope(db, &user).await;
        let (expected, cursor) = fts_paged(
            db,
            &scope,
            sq.clone(),
            &fts_phrase("meeting notes"),
            SEARCH_PAGE,
        )
        .await
        .unwrap();
        let ids = expected.iter().map(|r| r.message.id).collect::<Vec<_>>();
        assert_eq!((ids.as_slice(), cursor), ([oldest].as_slice(), None));
        let (indexed, next, _) = channel_page(&state, &user, &sq).await;
        assert_eq!((indexed, next), (ids, cursor));
        done(state, path).await;
    }

    #[tokio::test]
    async fn a_long_word_skips_rows_containing_only_its_separate_fragments() {
        let (state, path) = temp_state("search_word_fragments").await;
        let db = &state.db;
        let channel = general_id(db).await;
        add_member(db, "rchat", "bob", 0, 0, 0).await;
        let hit = post(db, channel, "bob", "The harborlight is visible.", 1).await;
        fill(
            db,
            channel,
            "bob",
            "har arb rbo bor orl rli lig igh ght",
            4050,
        )
        .await;
        let bob = mem_user("bob", false);
        assert_eq!(
            channel_page(&state, &bob, &query(Some("harborlight"))).await,
            (vec![hit], None, 1)
        );
        let pieces = channel_page(&state, &bob, &query(Some("har arb"))).await;
        assert_eq!(pieces.0.len(), SEARCH_PAGE as usize);
        let text = (0..1024)
            .map(|n| format!("{n:04x}"))
            .collect::<Vec<_>>()
            .join(" ");
        let long = post(db, channel, "bob", &text, 6000).await;
        let query = query(Some("01ab 01ac"));
        assert_eq!(channel_page(&state, &bob, &query).await.0, [long]);
        crate::db::build_channel_index(db).await.unwrap();
        assert_eq!(channel_page(&state, &bob, &query).await.0, [long]);
        done(state, path).await;
    }

    #[tokio::test]
    async fn a_reply_inserted_before_its_root_uses_the_root_history_boundary() {
        let (state, path) = temp_state("search_forward_root").await;
        let db = &state.db;
        let channel = general_id(db).await;
        add_member(db, "rchat", "bob", 0, 0, 0).await;
        no_history(db, channel, "u:bob").await;
        joined(db, "bob", 10).await;
        sqlx::query(
            "INSERT INTO messages(id,channel_id,thread_root_id,author,content,created_at)
            VALUES(2,$1,1,'alice','evening April',20),(1,$1,NULL,'alice','archive',1)",
        )
        .bind(channel)
        .execute(db)
        .await
        .unwrap();
        assert_eq!(
            channel_page(
                &state,
                &mem_user("bob", false),
                &query(Some("evening April"))
            )
            .await,
            (vec![], None, 0)
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn an_unreadable_reply_between_readable_posts_preserves_the_candidate_sequence() {
        let (state, path) = temp_state("search_reply_between_posts").await;
        let db = &state.db;
        let channel = general_id(db).await;
        add_member(db, "rchat", "bob", 0, 0, 0).await;
        no_history(db, channel, "u:bob").await;
        joined(db, "bob", 10).await;
        let root = post(db, channel, "alice", "archive", 1).await;
        let mut pages = Vec::new();
        for middle in [false, true] {
            sqlx::query("WITH rows(n,body) AS (VALUES(1,'evening April'),(2,'evening '),(3,'middle'),(4,'ning April'))
                INSERT INTO messages(id,channel_id,thread_root_id,author,content,created_at)
                SELECT $1+n,$2,CASE WHEN n=3 THEN $1 END,'alice',body,20 FROM rows
                WHERE n<>3 OR $3=1 ORDER BY n DESC")
                .bind(root).bind(channel).bind(i64::from(middle)).execute(db).await.unwrap();
            pages.push(
                channel_reads(
                    &state,
                    &mem_user("bob", false),
                    &query(Some("evening April")),
                )
                .await,
            );
            sqlx::query("DELETE FROM messages WHERE id > $1")
                .bind(root)
                .execute(db)
                .await
                .unwrap();
        }
        assert_eq!(pages[0][0].0, [root + 1]);
        assert_eq!(pages[0], pages[1]);
        done(state, path).await;
    }

    #[tokio::test]
    async fn readable_fragments_can_continue_through_two_empty_pages_without_losing_a_hit() {
        let (state, path) = temp_state("search_readable_fragments").await;
        let db = &state.db;
        let channel = general_id(db).await;
        add_member(db, "rchat", "bob", 0, 0, 0).await;
        let mut want = Vec::new();
        for _ in 0..28 {
            want.push(post(db, channel, "bob", "meeting notes", 1).await);
        }
        want.reverse();
        let text = "mee.eet.eti.tin.ing.ng .g n. no.not.ote.tes";
        sqlx::query("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<8050)
            INSERT INTO messages(channel_id,author,content,created_at) SELECT $1,'bob',$2 || i,5 FROM n")
            .bind(channel).bind(text).execute(db).await.unwrap();
        let bob = mem_user("bob", false);
        let sq = query(Some("meeting notes"));
        let pages = channel_reads(&state, &bob, &sq).await;
        assert_eq!(
            pages.iter().map(|p| p.0.len()).collect::<Vec<_>>(),
            [0, 0, 25, 3]
        );
        assert_eq!(pages[0].2, 4000);
        assert_eq!(pages[1].2, 4000);
        assert!(pages[0].1 > pages[1].1 && pages[1].1 > pages[2].1);
        assert_eq!(pages.last().unwrap().1, None);
        assert_eq!(
            pages
                .iter()
                .flat_map(|p| p.0.iter().copied())
                .collect::<Vec<_>>(),
            want
        );
        let private = add_channel(db, "private", "text").await;
        perm(db, private, "u:alice", 1).await;
        fill(db, private, "alice", "meeting notes", 4051).await;
        assert_eq!(channel_reads(&state, &bob, &sq).await, pages);
        done(state, path).await;
    }

    #[tokio::test]
    async fn a_sparse_filtered_offset_reaches_the_requested_result() {
        let (state, path) = temp_state("channel_index_offset").await;
        let db = &state.db;
        let general = general_id(db).await;
        add_member(db, "rchat", "alice", 0, 0, 0).await;
        let oldest = post(db, general, "alice", "weekly notes", 1).await;
        fill(db, general, "alice", "weekly notes", 2).await;
        fill(db, general, "bob", "weekly notes", OVER_ONE_READ).await;
        let request = |extra: String| {
            search(
                State(state.clone()),
                MaybeAuthed(Some(mem_user("alice", false))),
                HeaderMap::new(),
                RawQuery(Some(format!("q=notes&from=alice&offset=2{extra}"))),
            )
        };
        let Paged(first, next) = request(String::new()).await.expect("first page");
        assert!(first.is_empty());
        let cursor = next.expect("the search goes on below the candidates it checked");
        let Paged(second, next) = request(format!("&cursor={cursor}"))
            .await
            .expect("second page");
        assert_eq!(
            second.iter().map(|r| r.message.id).collect::<Vec<_>>(),
            [oldest]
        );
        assert!(next.is_none());
        done(state, path).await;
    }

    #[tokio::test]
    async fn pre_join_messages_do_not_change_the_size_of_an_index_batch() {
        let (state, path) = temp_state("channel_index_floor_batch").await;
        let db = &state.db;
        let general = general_id(db).await;
        add_member(db, "rchat", "bob", 0, 0, 0).await;
        let archive = add_channel(db, "archive", "text").await;
        no_history(db, archive, "u:bob").await;
        joined(db, "bob", 100_000).await;
        let old = post(db, archive, "alice", "", 1).await;
        fill(db, general, "alice", "project notes", 700).await;
        post(db, archive, "alice", "project notes", 100_001).await;
        fill(db, general, "alice", "project notes", 30).await;
        let bob = mem_user("bob", false);
        let sq = query(Some("notes"));
        let before = channel_page(&state, &bob, &sq).await;
        sqlx::query("UPDATE messages SET content = 'project notes' WHERE id = $1")
            .bind(old)
            .execute(db)
            .await
            .expect("pre-join text");
        assert_eq!(channel_page(&state, &bob, &sq).await, before);
        done(state, path).await;
    }

    #[tokio::test]
    async fn distinct_history_floors_skip_old_fragments_before_matching_the_phrase() {
        let (state, path) = temp_state("search_fragments").await;
        let db = &state.db;
        let cid = general_id(db).await;
        add_member(db, "rchat", "bob", 0, 0, 0).await;
        no_history(db, cid, "u:bob").await;
        joined(db, "bob", 100).await;
        let bob = mem_user("bob", false);
        let sq = query(Some("weekly notes"));
        let mut expected = Vec::new();
        for n in 0..128 {
            let author = format!("writer{n}");
            post(db, cid, &author, "", 1).await;
            let content = if n % 4 == 0 {
                "weekly notes"
            } else {
                "station"
            };
            let id = post(db, cid, &author, content, 100).await;
            if n % 4 == 0 {
                expected.push(id);
            }
        }
        expected.reverse();
        let before = channel_reads(&state, &bob, &sq).await;
        assert_eq!(before[0], (expected[..25].to_vec(), Some(expected[24]), 25));
        assert_eq!(before[1], (expected[25..].to_vec(), None, 7));
        sqlx::query("UPDATE messages SET content='weekly meeting notes' WHERE channel_id=$1 AND created_at=1 AND content=''")
            .bind(cid).execute(db).await.expect("older fragments");
        let mut tx = db.begin().await.unwrap();
        sqlx::query("WITH RECURSIVE n(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM n WHERE i<20000)
            INSERT INTO messages(channel_id,author,content,created_at) SELECT $1,'writer' || (i%128),'week notes weekly no archive',2 FROM n")
            .bind(cid).execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        assert_eq!(channel_reads(&state, &bob, &sq).await, before);
        done(state, path).await;
    }

    #[tokio::test]
    async fn a_search_without_a_cursor_includes_the_largest_message_id() {
        let (state, path) = temp_state("channel_index_largest_id").await;
        let db = &state.db;
        let general = general_id(db).await;
        add_member(db, "rchat", "bob", 0, 0, 0).await;
        sqlx::query("INSERT INTO messages(id, channel_id, author, content, created_at) VALUES($1,$2,'bob','project notes',1)")
            .bind(i64::MAX).bind(general).execute(db).await.expect("message");
        assert_eq!(
            channel_page(&state, &mem_user("bob", false), &query(Some("notes"))).await,
            (vec![i64::MAX], None, 1)
        );
        done(state, path).await;
    }

    const HIDDEN: i64 = OVER_ONE_READ * 5;

    #[tokio::test]
    async fn a_search_reads_the_same_index_rows_with_and_without_hidden_matches() {
        let (state, path) = temp_state("search_channel_reads").await;
        let db = &state.db;
        let general = general_id(db).await;
        add_member(db, "rchat", "alice", 0, 0, 0).await;
        add_member(db, "rchat", "bob", 0, 0, 0).await;
        fill(db, general, "bob", "weekly notes", 30).await;
        let bob = mem_user("bob", false);
        let sq = query(Some("notes"));
        let without = channel_reads(&state, &bob, &sq).await;
        assert_eq!(without.len(), 2);
        assert_eq!(without[0].0.len(), SEARCH_PAGE as usize);
        let staff = add_channel(db, "staff", "text").await;
        perm(db, staff, "u:alice", 1).await;
        fill(db, staff, "alice", "weekly staff notes", HIDDEN).await;
        let archive = add_channel(db, "archive", "text").await;
        no_history(db, archive, "u:bob").await;
        joined(db, "bob", 900_000).await;
        fill(db, archive, "alice", "weekly archive notes", OVER_ONE_READ).await;
        for n in 0..10 {
            post(db, archive, "alice", &format!("late notes {n}"), 899_990).await;
        }
        let with = channel_reads(&state, &bob, &sq).await;
        assert_eq!(
            with, without,
            "pages, cursors and index rows read are the same"
        );
        let alice = mem_user("alice", false);
        let (hers, _, _) = channel_page(&state, &alice, &sq).await;
        assert_eq!(hers.len(), SEARCH_PAGE as usize);
        let mut none = query(Some("notes"));
        none.from = Some("nobody".to_string());
        let dropped = channel_reads(&state, &alice, &none).await;
        let bound = FTS_BATCH * FTS_ROUNDS as i64;
        assert!(
            dropped.len() > 1,
            "a filter that drops every match pages on"
        );
        assert!(dropped.iter().all(|(ids, _, _)| ids.is_empty()));
        assert!(
            dropped.iter().all(|(_, _, read)| *read <= bound),
            "each request reads at most {bound} index rows"
        );
        assert_eq!(dropped[0].2, bound);
        done(state, path).await;
    }

    #[tokio::test]
    async fn a_miss_opens_the_same_posting_lists_whatever_the_number_of_authors() {
        let (state, path) = temp_state("search_author_heads").await;
        let db = &state.db;
        let channel = general_id(db).await;
        add_member(db, "rchat", "bob", 0, 0, 0).await;
        let bob = mem_user("bob", false);
        let sq = query(Some("weekly ledger"));
        let mut seen = Vec::new();
        for authors in [1, 128, 1024] {
            sqlx::query("DELETE FROM messages WHERE channel_id=$1")
                .bind(channel)
                .execute(db)
                .await
                .unwrap();
            sqlx::query("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<1024)
                INSERT INTO messages(channel_id,author,content,created_at) SELECT $1,'writer' || (i%$2),'weekly paper ledger',1000+i FROM n")
                .bind(channel).bind(authors).execute(db).await.unwrap();
            let streams: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM search_streams WHERE channel_id=$1")
                    .bind(channel)
                    .fetch_one(db)
                    .await
                    .unwrap();
            assert_eq!(streams, 1, "{authors} authors");
            seen.push(channel_trace(&state, &bob, &sq).await);
        }
        let (ids, cursor, work) = &seen[0][0];
        assert!(ids.is_empty() && cursor.is_none());
        assert_eq!(work.candidates, 0);
        assert!((1..=23).contains(&work.heads), "{work:?}");
        assert_eq!(seen[1], seen[0], "128 authors");
        assert_eq!(seen[2], seen[0], "1024 authors");
        done(state, path).await;
    }

    /// `count` messages in `channel`, the first sent at `newest` and each one sent before the
    /// one ahead of it, so every message is a stream of its own. Every fourth holds `phrase`.
    /// The ids of those, newest first.
    async fn fill_streams(
        db: &Db,
        channel: i64,
        phrase: &str,
        count: i64,
        newest: i64,
    ) -> Vec<i64> {
        sqlx::query(
            "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<$3)
            INSERT INTO messages(channel_id,author,content,created_at)
            SELECT $1,'alice',CASE WHEN i%4=0 THEN $2 ELSE 'filler' END || ' ' || i,$4-i FROM n",
        )
        .bind(channel)
        .bind(phrase)
        .bind(count)
        .bind(newest)
        .execute(db)
        .await
        .expect("streams");
        sqlx::query("SELECT id FROM messages WHERE channel_id=$1 AND created_at<=$2 AND created_at>$2-$3-1 AND content LIKE $4 ORDER BY id DESC")
            .bind(channel)
            .bind(newest)
            .bind(count)
            .bind(format!("{phrase}%"))
            .fetch_all(db)
            .await
            .expect("hits")
            .iter()
            .map(|r| r.try_get(0).expect("id"))
            .collect()
    }

    fn traced(trace: &[(Vec<i64>, Option<String>, Work)]) -> Vec<i64> {
        trace.iter().flat_map(|(ids, _, _)| ids.clone()).collect()
    }

    #[tokio::test]
    async fn more_streams_than_one_request_opens_page_in_order_across_requests() {
        let (state, path) = temp_state("search_many_streams").await;
        let db = &state.db;
        let channel = general_id(db).await;
        add_member(db, "rchat", "alice", 0, 0, 0).await;
        add_member(db, "rchat", "bob", 0, 0, 0).await;
        no_history(db, channel, "u:bob").await;
        joined(db, "bob", 5000).await;
        let phrase = "quarterly harbor report";
        let hits = fill_streams(db, channel, phrase, 400, 10_000).await;
        assert_eq!(hits.len(), 100);
        fill_streams(db, channel, "evening tide table", 400, 9_500).await;
        let streams: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM search_streams WHERE channel_id=$1")
                .bind(channel)
                .fetch_one(db)
                .await
                .unwrap();
        assert_eq!(streams, 800);
        let bob = mem_user("bob", false);
        let sq = query(Some(phrase));
        let trace = channel_trace(&state, &bob, &sq).await;
        assert_eq!(traced(&trace), hits, "every match once, newest first");
        let full: Vec<usize> = trace
            .iter()
            .map(|(ids, _, _)| ids.len())
            .filter(|n| *n > 0)
            .collect();
        assert_eq!(full, [25, 25, 25, 25]);
        assert!(
            trace[0].0.is_empty() && trace[1].0.is_empty(),
            "the newest streams hold no match"
        );
        assert!(trace.last().expect("pages").1.is_none());
        for (_, _, work) in &trace {
            assert!(work.heads <= HEAD_SEEKS as i64, "{work:?}");
            assert!(work.candidates <= FTS_BATCH * FTS_ROUNDS as i64, "{work:?}");
        }
        let mut skipped = sq.clone();
        skipped.offset = Some(30);
        let later = channel_trace(&state, &bob, &skipped).await;
        assert_eq!(traced(&later), hits[30..]);

        let staff = add_channel(db, "staff", "text").await;
        perm(db, staff, "u:alice", 1).await;
        perm(db, channel, "u:alice", 1).await;
        fill_streams(db, staff, phrase, 300, 20_000).await;
        fill_streams(db, channel, phrase, 300, 4000).await;
        let root = post(db, channel, "alice", phrase, 100).await;
        sqlx::query("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<50)
            INSERT INTO messages(channel_id,thread_root_id,author,content,created_at) SELECT $1,$2,'alice',$3,12000+i FROM n")
            .bind(channel).bind(root).bind(phrase).execute(db).await.unwrap();
        assert_eq!(
            channel_trace(&state, &bob, &sq).await,
            trace,
            "pages, cursors and index work are the same with unreadable messages"
        );
        assert_eq!(channel_trace(&state, &bob, &skipped).await, later);
        let alice = mem_user("alice", false);
        let hers = traced(&channel_trace(&state, &alice, &sq).await);
        assert_eq!(hers.len(), 100 + 75 + 75 + 51);
        assert!(hers.windows(2).all(|pair| pair[0] > pair[1]));
        done(state, path).await;
    }

    #[tokio::test]
    async fn a_built_index_pages_the_same_with_and_without_unreadable_messages() {
        let phrase = "quarterly harbor report";
        let mut traces = Vec::new();
        for hidden in [false, true] {
            let (state, path) = temp_state(&format!("search_built_{hidden}")).await;
            let channel = general_id(&state.db).await;
            add_member(&state.db, "rchat", "bob", 0, 0, 0).await;
            no_history(&state.db, channel, "u:bob").await;
            joined(&state.db, "bob", 5000).await;
            crate::db::without_channel_index(&state.db).await;
            sqlx::query("INSERT INTO messages(id,channel_id,author,content,created_at) VALUES(5,$1,'alice','archive',100)")
                .bind(channel).execute(&state.db).await.unwrap();
            sqlx::query(
                "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<300)
                INSERT INTO messages(id,channel_id,author,content,created_at)
                SELECT 1000+10*i,$1,'alice',CASE WHEN i%3=0 THEN $2 ELSE 'filler' END || ' ' || i,
                    CASE WHEN i<=200 THEN 9000-i ELSE 6000+(i*7919)%400 END FROM n",
            )
            .bind(channel)
            .bind(phrase)
            .execute(&state.db)
            .await
            .unwrap();
            if hidden {
                sqlx::query("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<300)
                    INSERT INTO messages(id,channel_id,thread_root_id,author,content,created_at)
                    SELECT 1000+10*i+k,$1,CASE WHEN k=2 THEN 5 END,'alice',$2,CASE WHEN k=1 THEN 4000-i ELSE 7000+i END
                    FROM n, (SELECT 1 AS k UNION ALL SELECT 2)")
                    .bind(channel).bind(phrase).execute(&state.db).await.unwrap();
            }
            crate::db::close(&state.db).await;
            let state = reopened(
                crate::db::open_started(path.to_str())
                    .await
                    .expect("reopen"),
            );
            while !crate::db::build_step(&state.db, 37).await.expect("batch") {}
            assert!(crate::db::has_channel_index(&state.db).await.unwrap());
            let bob = mem_user("bob", false);
            let trace = channel_trace(&state, &bob, &query(Some(phrase))).await;
            assert_eq!(traced(&trace).len(), 100);
            assert!(trace.len() > 4, "{}", trace.len());
            traces.push(trace);
            crate::db::close(&state.db).await;
        }
        assert_eq!(traces[0], traces[1]);
    }

    #[test]
    fn a_cursor_carries_a_search_across_requests() {
        let pass = Pass {
            below: 44,
            floor: 3,
            held: vec![40, 12, 3],
        };
        for before in [Some(41), None] {
            let raw = SearchCursor {
                before,
                skip: 2,
                pass: Some(pass.clone()),
            }
            .encode();
            let SearchCursor {
                before: read,
                skip,
                pass: resumed,
            } = SearchCursor::decode(&raw).expect("cursor");
            assert_eq!((read, skip, resumed), (before, 2, Some(pass.clone())));
        }
        let plain = SearchCursor::before(9).encode();
        assert_eq!(plain, encode_cursor(&["9"]));
        let tail = |held: &[i64]| {
            let mut parts = ["41", "0", "44", "3"].map(String::from).to_vec();
            parts.extend(held.iter().map(i64::to_string));
            encode_cursor(&parts.iter().map(String::as_str).collect::<Vec<_>>())
        };
        assert!(SearchCursor::decode(&tail(&[40, 12])).is_ok());
        for held in [vec![12, 40], vec![40, 40], vec![41], vec![2]] {
            assert!(SearchCursor::decode(&tail(&held)).is_err(), "{held:?}");
        }
        let long: Vec<i64> = (4..=40).rev().collect();
        assert!(SearchCursor::decode(&tail(&long[..25])).is_ok());
        assert!(SearchCursor::decode(&tail(&long[..26])).is_err());
        assert!(SearchCursor::decode(&encode_cursor(&["41", "0", "7"])).is_err());
    }

    /// One request of a search as the handler runs it once admitted, with the cursor the
    /// caller sends and the one it receives.
    async fn cursor_step(
        state: &AppState,
        user: &User,
        q: &str,
        cursor: Option<String>,
    ) -> (Vec<i64>, Option<String>) {
        let mut sq = query(Some(q));
        sq.cursor = cursor;
        let (sq, resume) = screen_search(&state.read(), Some(user), sq)
            .await
            .expect("cursor");
        let (rows, next) = search_screened(state, Some(user), &HeaderMap::new(), sq, resume)
            .await
            .expect("search");
        (
            rows.iter().map(|r| r.message.id).collect(),
            next.map(SearchCursor::encode),
        )
    }

    /// A cursor that ends a page holding `target`, with one result left to skip.
    fn holding(target: i64) -> String {
        encode_cursor(&["", "1", &i64::MIN.to_string(), "2", &target.to_string()])
    }

    #[tokio::test]
    async fn a_cursor_naming_an_unreadable_message_answers_as_for_a_missing_one() {
        let (state, path) = temp_state("search_cursor_scope").await;
        let db = &state.db;
        let general = general_id(db).await;
        add_member(db, "rchat", "alice", 0, 0, 0).await;
        add_member(db, "rchat", "bob", 0, 0, 0).await;
        post(db, general, "bob", "hello world", 1).await;
        let staff = add_channel(db, "staff", "text").await;
        perm(db, staff, "u:alice", 1).await;
        let secret = post(db, staff, "alice", "the launch code is tango", 2).await;
        sqlx::query("INSERT INTO dms(user_a, user_b) VALUES('alice', 'carol')")
            .execute(db)
            .await
            .unwrap();
        let dm: i64 = sqlx::query_scalar("INSERT INTO messages(dm_id, author, content, created_at) SELECT id, 'alice', 'my password is hunter2', 3 FROM dms RETURNING id")
            .fetch_one(db)
            .await
            .unwrap();
        let own = post(db, general, "bob", "a tango at noon", 4).await;
        assert!(crate::db::has_channel_index(db).await.unwrap());
        let bob = mem_user("bob", false);
        for q in ["tango", "zulu", "hunter2"] {
            let missing = cursor_step(&state, &bob, q, Some(holding(own + 1000))).await;
            assert!(missing.0.is_empty());
            for target in [secret, dm] {
                assert_eq!(
                    cursor_step(&state, &bob, q, Some(holding(target))).await,
                    missing,
                    "{q} in message {target}"
                );
            }
        }
        let missing = cursor_step(&state, &bob, "tango", Some(holding(own + 1000))).await;
        let readable = cursor_step(&state, &bob, "tango", Some(holding(own))).await;
        assert!(readable.0.is_empty());
        assert_ne!(readable.1, missing.1, "a readable match is skipped");
        done(state, path).await;
    }

    #[tokio::test]
    async fn ids_a_cursor_holds_count_only_when_the_caller_may_find_them() {
        let (state, path) = temp_state("search_cursor_held").await;
        let db = &state.db;
        let general = general_id(db).await;
        add_member(db, "rchat", "alice", 0, 0, 0).await;
        add_member(db, "rchat", "bob", 0, 0, 0).await;
        let staff = add_channel(db, "staff", "text").await;
        perm(db, staff, "u:alice", 1).await;
        let mut readable = Vec::new();
        let mut hidden = Vec::new();
        for n in 0..30i64 {
            readable.push(post(db, general, "bob", &format!("tango {n}"), 10 + n).await);
            hidden.push(post(db, staff, "alice", &format!("tango secret {n}"), 10 + n).await);
        }
        let top = *hidden.last().expect("posts");
        let bob = mem_user("bob", false);
        let resume = |held: Vec<i64>| {
            Some(
                SearchCursor {
                    before: None,
                    skip: 0,
                    pass: Some(Pass {
                        below: i64::MAX,
                        floor: 1,
                        held,
                    }),
                }
                .encode(),
            )
        };
        let empty = cursor_step(&state, &bob, "tango", resume(Vec::new())).await;
        assert_eq!(empty.0.len(), 25);
        assert!(empty.0.iter().all(|id| readable.contains(id)));
        let mut forged: Vec<i64> = (1..=10).map(|n| top + n).collect();
        forged.extend(hidden.iter().rev().take(15));
        forged.sort_unstable_by(|a, b| b.cmp(a));
        assert_eq!(forged.len(), 25);
        assert_eq!(
            cursor_step(&state, &bob, "tango", resume(forged.clone())).await,
            empty,
            "ids the caller can't find change neither the page, the cursor nor what is read"
        );
        let mut mixed = forged[..20].to_vec();
        mixed.extend(readable.iter().rev().take(5));
        mixed.sort_unstable_by(|a, b| b.cmp(a));
        assert_eq!(
            cursor_step(&state, &bob, "tango", resume(mixed)).await,
            empty
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn a_member_of_many_channels_gets_each_page_in_one_request() {
        let (state, path) = temp_state("search_many_channels").await;
        let db = &state.db;
        add_member(db, "rchat", "bob", 0, 0, 0).await;
        let mut channels = Vec::new();
        for n in 0..300i64 {
            channels.push(add_channel(db, &format!("room{n}"), "text").await);
        }
        for round in 0..3i64 {
            for (n, channel) in channels.iter().enumerate() {
                let at = 1000 * (round + 1) + n as i64;
                post(db, *channel, "bob", &format!("the big red dog {n}"), at).await;
                post(db, *channel, "bob", &format!("weekly notes {n}"), at).await;
            }
        }
        let streams: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM search_streams")
            .fetch_one(db)
            .await
            .unwrap();
        assert_eq!(streams, 300);
        let bob = mem_user("bob", false);
        let mut traces = Vec::new();
        for q in ["the big red dog", "weekly notes", "notes"] {
            let sq = query(Some(q));
            let trace = channel_trace(&state, &bob, &sq).await;
            let mut sizes: Vec<usize> = trace.iter().map(|(ids, _, _)| ids.len()).collect();
            assert_eq!(sizes.pop(), Some(0), "{q}");
            assert_eq!(sizes, [25; 36], "{q}");
            let found = traced(&trace);
            assert!(found.windows(2).all(|pair| pair[0] > pair[1]), "{q}");
            for (_, _, work) in &trace {
                assert!(work.heads <= HEAD_SEEKS as i64, "{q}: {work:?}");
            }
            traces.push((sq, trace));
        }
        add_member(db, "rchat", "alice", 0, 0, 0).await;
        let staff = add_channel(db, "staff", "text").await;
        perm(db, staff, "u:alice", 1).await;
        fill_streams(db, staff, "weekly notes", 200, 50_000).await;
        for (sq, trace) in &traces {
            assert_eq!(
                &channel_trace(&state, &bob, sq).await,
                trace,
                "newer matches in a channel the member cannot view change nothing"
            );
        }
        let mut sq = query(Some("the big red dog"));
        sq.channel_id = Some(channels[0]);
        let trace = channel_trace(&state, &bob, &sq).await;
        assert_eq!(trace.len(), 1);
        assert_eq!(trace[0].0.len(), 3);
        done(state, path).await;
    }

    #[test]
    fn a_long_text_requires_terms_from_its_whole_length() {
        let grams = |text: &str| {
            text.as_bytes()
                .windows(3)
                .map(|w| String::from_utf8_lossy(w).into_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(spread(grams("ordinary note")).len(), 11);
        let long = spread(grams("ordinary note 4 of the harbor ledger"));
        assert_eq!(long.len(), SEARCH_GRAMS);
        for term in ["ord", " of", "ger"] {
            assert!(long.iter().any(|gram| gram == term), "{term}: {long:?}");
        }
    }

    #[tokio::test]
    async fn the_end_of_a_long_text_narrows_its_candidates() {
        let (state, path) = temp_state("search_long_needle").await;
        let db = &state.db;
        let channel = general_id(db).await;
        add_member(db, "rchat", "bob", 0, 0, 0).await;
        sqlx::query("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<600)
            INSERT INTO messages(channel_id,author,content,created_at) SELECT $1,'bob','ordinary note ' || i,1000+i FROM n")
            .bind(channel).execute(db).await.unwrap();
        let bob = mem_user("bob", false);
        let trace = channel_trace(&state, &bob, &query(Some("ordinary note 4"))).await;
        let sizes: Vec<usize> = trace.iter().map(|(ids, _, _)| ids.len()).collect();
        assert_eq!(sizes, [25, 25, 25, 25, 11]);
        let checked: i64 = trace.iter().map(|(_, _, work)| work.candidates).sum();
        assert_eq!(checked, 111, "only messages with the last term are checked");
        done(state, path).await;
    }

    /// Follows a search from `cursor` to its end.
    async fn rest_of(
        state: &AppState,
        user: &User,
        sq: &SearchQuery,
        mut cursor: SearchCursor,
    ) -> Vec<i64> {
        let mut found = Vec::new();
        loop {
            let mut sq = sq.clone();
            sq.before = cursor.before;
            sq.offset = (cursor.skip > 0).then_some(cursor.skip);
            let (ids, next, _) = channel_step(state, user, &sq, cursor.pass.take()).await;
            found.extend(ids);
            match next {
                Some(next) => cursor = next,
                None => return found,
            }
        }
    }

    #[tokio::test]
    async fn a_page_over_several_requests_keeps_its_matches_through_deletes_and_new_messages() {
        for delete in [true, false] {
            let (state, path) = temp_state(&format!("search_mid_page_{delete}")).await;
            let db = &state.db;
            let channel = general_id(db).await;
            add_member(db, "rchat", "bob", 0, 0, 0).await;
            let phrase = "quarterly harbor report";
            let hit = post(db, channel, "bob", phrase, 0).await;
            let newest = post(db, channel, "bob", "filler newest", 1000).await;
            for n in 0..400i64 {
                post(db, channel, "bob", &format!("filler {n}"), 999 - n).await;
            }
            let bob = mem_user("bob", false);
            let sq = query(Some(phrase));
            assert_eq!(traced(&channel_trace(&state, &bob, &sq).await), [hit]);
            let (ids, next, _) = channel_step(&state, &bob, &sq, None).await;
            assert!(ids.is_empty());
            let cursor = next.expect("the page takes more requests");
            assert!(cursor.pass.is_some());
            match delete {
                true => {
                    sqlx::query("DELETE FROM messages WHERE id=$1")
                        .bind(newest)
                        .execute(db)
                        .await
                        .unwrap();
                }
                false => {
                    post(db, channel, "bob", "filler later", 2000).await;
                }
            }
            assert_eq!(rest_of(&state, &bob, &sq, cursor).await, [hit], "{delete}");
            done(state, path).await;
        }
    }

    #[tokio::test]
    async fn search_reads_the_channel_index_once_it_holds_every_message() {
        let (state, path) = temp_state("search_channel_switch").await;
        let general = general_id(&state.db).await;
        add_member(&state.db, "rchat", "alice", 0, 0, 0).await;
        crate::db::without_channel_index(&state.db).await;
        fill(&state.db, general, "alice", "weekly notes", 1200).await;
        let mut want: Vec<i64> = sqlx::query("SELECT id FROM messages ORDER BY id DESC")
            .fetch_all(&state.db)
            .await
            .expect("ids")
            .iter()
            .map(|r| r.try_get(0).expect("id"))
            .collect();
        want.truncate(1200);
        crate::db::close(&state.db).await;
        let state = reopened(
            crate::db::open_started(path.to_str())
                .await
                .expect("reopen"),
        );
        let alice = mem_user("alice", false);
        let sq = query(Some("notes"));
        let all = |pages: Vec<serde_json::Value>| -> Vec<i64> {
            pages
                .iter()
                .flat_map(|p| {
                    p["results"]
                        .as_array()
                        .expect("results")
                        .iter()
                        .map(|r| r["message"]["id"].as_i64().expect("id"))
                        .collect::<Vec<_>>()
                })
                .collect()
        };
        assert!(
            !crate::db::has_channel_index(&state.db)
                .await
                .expect("readiness")
        );
        let before = pages(&state, Some(&alice), &sq).await;
        assert_eq!(all(before.clone()), want);
        assert!(
            !crate::db::build_step(&state.db, 500)
                .await
                .expect("one batch")
        );
        assert!(
            !crate::db::has_channel_index(&state.db)
                .await
                .expect("readiness")
        );
        assert_eq!(
            pages(&state, Some(&alice), &sq).await,
            before,
            "a partial index is not read"
        );
        while !crate::db::build_step(&state.db, 500).await.expect("batch") {}
        assert!(
            crate::db::has_channel_index(&state.db)
                .await
                .expect("readiness")
        );
        assert_eq!(pages(&state, Some(&alice), &sq).await, before);
        let through: Vec<i64> = channel_reads(&state, &alice, &sq)
            .await
            .into_iter()
            .flat_map(|(ids, _, _)| ids)
            .collect();
        assert_eq!(through, want, "the channel index holds every message");
        crate::db::close(&state.db).await;
    }

    #[tokio::test]
    async fn the_instance_filter_screens_channels_and_never_dms() {
        let (state, path) = temp_state("dest_screen").await;
        let db = &state.db;
        crate::db::NewUser::plain("bob").add(db).await;
        add_member(db, "rchat", "alice", 0, 0, 0).await;
        sqlx::query("INSERT INTO settings(key, value) VALUES('profanity_filter', '1') ON CONFLICT(key) DO UPDATE SET value = '1'")
            .execute(db)
            .await
            .expect("filter on");
        Settings::forget(db);
        let general: i64 =
            sqlx::query("SELECT id FROM channels WHERE server = 'rchat' AND name = 'general'")
                .fetch_one(db)
                .await
                .expect("general")
                .try_get(0)
                .expect("id");
        let dm: i64 =
            sqlx::query("INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob') RETURNING id")
                .fetch_one(db)
                .await
                .expect("dm")
                .try_get(0)
                .expect("id");
        let refused = send_with(&state, general, "alice", "what the fuck".to_string(), None).await;
        assert_eq!(
            refused.err().map(|e| e.1),
            Some("Content blocked by profanity filter".to_string())
        );
        let req: SendReq =
            serde_json::from_value(serde_json::json!({"content": "what the fuck"})).expect("req");
        let sent = send_dm_message(
            State(state.clone()),
            Path(dm),
            Authed(mem_user("alice", false)),
            Json(req),
        )
        .await
        .expect("a DM is never screened");
        assert_eq!(sent.0.content, "what the fuck");
        done(state, path).await;
    }

    #[tokio::test]
    async fn each_destination_files_and_pings_where_it_was_decided() {
        let (state, path) = temp_state("dest_place").await;
        let db = &state.db;
        crate::db::NewUser::plain("bob").add(db).await;
        add_member(db, "rchat", "alice", 0, 0, 0).await;
        let alice = mem_user("alice", false);
        let general: i64 =
            sqlx::query("SELECT id FROM channels WHERE server = 'rchat' AND name = 'general'")
                .fetch_one(db)
                .await
                .expect("general")
                .try_get(0)
                .expect("id");
        let root: i64 = sqlx::query(sqlx::AssertSqlSafe(format!("INSERT INTO messages(channel_id, author, content, created_at) VALUES({general}, 'alice', 'root', 1) RETURNING id")))
            .fetch_one(db)
            .await
            .expect("root")
            .try_get(0)
            .expect("id");
        let dm: i64 =
            sqlx::query("INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob') RETURNING id")
                .fetch_one(db)
                .await
                .expect("dm")
                .try_get(0)
                .expect("id");
        let channel = resolve_channel(db, general, Some(&alice), &Proof::none())
            .await
            .expect("channel");
        let message = resolve_message(db, root, Some(&alice), &Proof::none())
            .await
            .expect("message");
        let access = resolve_dm(db, dm, &alice).await.expect("dm");
        let settings = Settings::cached(db).await;
        let switches = channel.switches(&settings);
        let dm_switches = access.switches(&settings);
        let dests = [
            Dest::Channel(channel.send_right(db).await.expect("send")),
            Dest::Thread(
                message
                    .thread_right(db, root, &switches)
                    .await
                    .expect("thread"),
            ),
            Dest::Dm(access.writable(db).await.expect("write")),
            Dest::DmThread(
                access.writable(db).await.expect("write"),
                7,
                dm_switches.on().expect("DM threads"),
            ),
        ];
        type Filed = (Option<i64>, Option<i64>, Option<i64>, String);
        let got: Vec<Filed> = dests
            .iter()
            .map(|dest| {
                let (place, scope) = placed(dest);
                let (channel, thread, dm) = match place {
                    Place::Channel(id) => (Some(id), None, None),
                    Place::Thread(id) => (None, Some(id), None),
                    Place::Dm(id) => (None, None, Some(id)),
                };
                (channel, thread, dm, scope.key())
            })
            .collect();
        assert_eq!(
            got,
            [
                (Some(general), None, None, format!("c{general}")),
                (None, Some(root), None, format!("c{general}")),
                (None, None, Some(dm), format!("d{dm}")),
                (None, Some(7), None, format!("d{dm}")),
            ]
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn send_path_checks_membership_and_slowmode() {
        let (state, path) = temp_state("send_gate").await;
        let db = &state.db;
        let cid = general_id(db).await;
        add_member(db, "rchat", "alice", 0, 0, 0).await;
        let send = |who: &str, cid: i64| {
            let state = state.clone();
            let who = who.to_string();
            async move {
                send_channel_message(
                    State(state),
                    Path(cid),
                    Authed(mem_user(&who, false)),
                    Json(SendReq {
                        content: "hello".to_string(),
                        media_id: None,
                        media_spoiler: None,
                        media_alt: None,
                        p2p: None,
                        reply_to: None,
                        mention_reply: true,
                        forward_of: None,
                        show_source: None,
                        include_attachments: None,
                        poll: None,
                        embeds: Vec::new(),
                        no_previews: false,
                        e2ee: None,
                        expires_in: None,
                    }),
                )
                .await
                .map(|_| ())
            }
        };
        assert!(send("alice", cid).await.is_ok());
        assert!(matches!(
            send("mallory", cid).await,
            Err(ApiError(StatusCode::FORBIDDEN, _, _))
        ));
        assert!(matches!(
            send("alice", 9999).await,
            Err(ApiError(StatusCode::NOT_FOUND, _, _))
        ));
        sqlx::query("UPDATE channels SET slowmode_seconds = 60 WHERE id = $1")
            .bind(cid)
            .execute(db)
            .await
            .expect("slowmode");
        assert!(matches!(
            send("alice", cid).await,
            Err(ApiError(StatusCode::TOO_MANY_REQUESTS, _, _))
        ));
        let voice = add_channel(db, "talk", "voice").await;
        assert!(matches!(
            send("alice", voice).await,
            Err(ApiError(StatusCode::BAD_REQUEST, _, _))
        ));
        done(state, path).await;
    }

    async fn say(
        state: &AppState,
        to: (Option<i64>, Option<i64>, Option<i64>),
        author: &str,
        content: &str,
    ) -> Message {
        say_to(state, to, author, content, None, true)
            .await
            .expect("send")
    }

    async fn say_to(
        state: &AppState,
        to: (Option<i64>, Option<i64>, Option<i64>),
        author: &str,
        content: &str,
        reply_to: Option<i64>,
        mention_reply: bool,
    ) -> Result<Message, ApiError> {
        let req = SendReq {
            content: content.to_string(),
            media_id: None,
            media_spoiler: None,
            media_alt: None,
            p2p: None,
            reply_to,
            mention_reply,
            forward_of: None,
            show_source: None,
            include_attachments: None,
            poll: None,
            embeds: Vec::new(),
            no_previews: false,
            e2ee: None,
            expires_in: None,
        };
        let user = Authed(mem_user(author, false));
        let sent = match to {
            (Some(cid), _, _) => {
                send_channel_message(State(state.clone()), Path(cid), user, Json(req)).await
            }
            (_, Some(dm), _) => {
                send_dm_message(State(state.clone()), Path(dm), user, Json(req)).await
            }
            (_, _, Some(root)) => {
                send_thread_message(State(state.clone()), Path(root), user, Json(req)).await
            }
            (None, None, None) => panic!("no target"),
        };
        sent.map(|r| r.0)
    }

    fn reply_pings(
        rx: &mut tokio::sync::broadcast::Receiver<WsEvent>,
    ) -> Vec<(String, String, i64)> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|ev| match ev {
                WsEvent::Ping { username, ping } => {
                    Some((username, ping.kind.as_str().to_string(), ping.message_id))
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn reply_snippets_keep_a_crossed_spoiler_hidden() {
        for (content, want) in [
            ("**a ||secret** b|| c", "a ||secret b|| c"),
            ("a ||secret **b|| c** d", "a ||secret b|| c d"),
            ("_a ||secret_ b|| c", "a ||secret b|| c"),
            ("~~a ||secret~~ b|| c", "a ||secret b|| c"),
            ("[a ||secret](https://x.example/) b|| c", "a ||secret b|| c"),
            (
                "a ||secret [b|| c](https://x.example/) d",
                "a ||secret b|| c d",
            ),
            (
                "a ||secret [b](https://x.example/||c) d",
                "a ||secret b|| d",
            ),
            (
                "a [b](https://x.example/||c) secret|| d",
                "a b|| secret|| d",
            ),
            (
                "a ![b](https://x.example/||c) secret|| d",
                "a !b|| secret|| d",
            ),
            ("# a ||secret\nhidden|| c", "a ||secret||"),
            (
                "[a][r] b\n\n[r]: https://x.example/ \"||secret||\"",
                "[a][r] b",
            ),
            (
                "[r]: https://x.example/ \"||secret||\"\n\n[a][r] b",
                "[r]: https://x.example/ \"||secret||\"",
            ),
            (
                "[r]: https://x.example/||secret||\n[a][r] b",
                "[r]: https://x.example/||secret||",
            ),
            (
                "[a][||secret||] b\n\n[||secret||]: https://x.example/",
                "[a][||secret||] b",
            ),
            ("[a](https://x.example/ \"||secret||\") b", "a b"),
            (
                "a[^||secret||] b\n\n[^||secret||]: note",
                "a[^||secret||] b",
            ),
            (
                "a <https://x.example/||secret||> b",
                "a https://x.example/||secret|| b",
            ),
            ("* * *\n||secret||", "||secret||"),
            ("> ```\n> ||x||\n> ```\n||secret||", "\\|\\|x\\|\\|"),
        ] {
            assert_eq!(reply_snippet(content), want, "{content}");
        }
    }

    #[test]
    fn reply_snippets_are_one_plain_line() {
        assert_eq!(reply_snippet("hello\nworld"), "hello");
        assert_eq!(reply_snippet("\n\n```rust\nlet x = 1;\n```"), "let x = 1;");
        assert_eq!(
            reply_snippet("> **bold** _it_ ~~gone~~ `code` snake_case"),
            "bold it gone code snake_case"
        );
        assert_eq!(reply_snippet("## Title"), "Title");
        assert_eq!(reply_snippet("-# small print"), "small print");
        assert_eq!(
            reply_snippet("see [the docs](https://x.y/z) or <https://a.b>"),
            "see the docs or https://a.b"
        );
        assert_eq!(reply_snippet("a ||secret|| b"), "a ||secret|| b");
        assert_eq!(reply_snippet("||two\nlines|| x"), "||two||");
        assert_eq!(
            reply_snippet("a ||**bold** `x||y`|| b"),
            "a ||bold x\\|\\|y|| b"
        );
        assert_eq!(
            reply_snippet("a \\||b|| `||c||` d\\e"),
            "a \\|\\|b\\|\\| \\|\\|c\\|\\| d\\\\e"
        );
        assert_eq!(
            reply_snippet("unmatched || pipes"),
            "unmatched \\|\\| pipes"
        );
        assert_eq!(reply_snippet("||**||"), "");
        assert_eq!(reply_snippet("x ||  a  || y"), "x || a|| y");
        let long = format!("hi ||{}||", "s".repeat(300));
        let cut = reply_snippet(&long);
        assert_eq!(cut.chars().count(), 3 + 2 + 197 + 2);
        assert!(cut.starts_with("hi ||s") && cut.ends_with("s||"));
        assert_eq!(reply_snippet("2 \\* 3   =  6"), "2 * 3 = 6");
        assert_eq!(reply_snippet(""), "");
        assert_eq!(reply_snippet(&"é".repeat(300)).chars().count(), 200);
        assert_eq!(
            reply_snippet("a\u{202E}b\u{200F}c\u{2066}d\u{2069}\u{200E}e\u{0007}f\u{202A}g"),
            "abcdefg"
        );
        assert_eq!(reply_snippet("x\ty\u{000B}z\u{001B}[0m"), "x y z[0m");
    }

    #[tokio::test]
    async fn replies_quote_messages_from_the_same_place() {
        let (state, path) = temp_state("replies").await;
        let db = &state.db;
        let cid = general_id(db).await;
        for name in ["alice", "bob", "carol"] {
            add_user(db, name, &name.to_uppercase()).await;
            add_member(db, "rchat", name, 0, 0, 1).await;
        }
        let other = add_channel(db, "other", "text").await;
        let secret = add_channel(db, "secret", "text").await;
        perm(db, secret, "u:carol", 1).await;
        let dm: i64 =
            sqlx::query("INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob') RETURNING id")
                .fetch_one(db)
                .await
                .expect("dm")
                .try_get(0)
                .expect("id");
        let general = (Some(cid), None, None);
        let top = say(
            &state,
            general,
            "alice",
            "**Lunch** at _noon_?\nsecond line",
        )
        .await;
        let elsewhere = say(&state, (Some(other), None, None), "alice", "elsewhere").await;
        let hidden = say(&state, (Some(secret), None, None), "carol", "hidden").await;
        let in_thread = say(&state, (None, None, Some(top.id)), "carol", "thread talk").await;
        let side = say(&state, general, "carol", "side").await;
        let side_reply = say(&state, (None, None, Some(side.id)), "carol", "side talk").await;
        let direct = say(&state, (None, Some(dm), None), "alice", "dm hello").await;
        let mut rx = state.hub.subscribe();

        let reply = say_to(&state, general, "bob", "yes", Some(top.id), true)
            .await
            .expect("reply");
        let quote = reply.reply_to.clone().expect("quote");
        assert_eq!(quote.id, top.id);
        assert_eq!(
            quote.author.as_ref().map(|a| a.username.as_str()),
            Some("alice")
        );
        assert_eq!(quote.content, "Lunch at noon?");
        assert!(!quote.has_media && !quote.deleted && quote.mention);
        assert_eq!(
            reply_pings(&mut rx),
            vec![("alice".to_string(), "reply".to_string(), reply.id)]
        );
        let listed = list(&state, cid, Some("carol")).await.expect("list");
        let shown = listed.iter().find(|m| m.id == reply.id).expect("listed");
        assert_eq!(
            serde_json::to_value(&shown.reply_to).expect("json"),
            serde_json::to_value(&reply.reply_to).expect("json")
        );

        let quiet = say_to(&state, general, "bob", "quiet", Some(top.id), false)
            .await
            .expect("quiet reply");
        assert!(!quiet.reply_to.as_ref().expect("quote").mention);
        assert!(reply_pings(&mut rx).is_empty());

        let both = say_to(
            &state,
            general,
            "bob",
            "@alice and @carol",
            Some(top.id),
            true,
        )
        .await
        .expect("reply with mentions");
        assert_eq!(
            reply_pings(&mut rx),
            vec![
                ("alice".to_string(), "reply".to_string(), both.id),
                ("carol".to_string(), "mention".to_string(), both.id)
            ]
        );
        let named = say_to(&state, general, "bob", "@alice anyway", Some(top.id), false)
            .await
            .expect("quiet reply with a mention");
        assert_eq!(
            reply_pings(&mut rx),
            vec![("alice".to_string(), "mention".to_string(), named.id)]
        );
        let own = say_to(&state, general, "alice", "me again", Some(top.id), true)
            .await
            .expect("reply to yourself");
        assert!(!own.reply_to.as_ref().expect("quote").mention);
        assert!(reply_pings(&mut rx).is_empty());

        let in_reply = say_to(
            &state,
            (None, None, Some(top.id)),
            "bob",
            "a",
            Some(in_thread.id),
            true,
        )
        .await
        .expect("reply inside the thread");
        assert_eq!(in_reply.thread_root_id, Some(top.id));
        assert_eq!(
            reply_pings(&mut rx),
            vec![("carol".to_string(), "reply".to_string(), in_reply.id)]
        );
        say_to(
            &state,
            (None, None, Some(top.id)),
            "bob",
            "b",
            Some(top.id),
            false,
        )
        .await
        .expect("reply to the root inside its thread");
        say_to(
            &state,
            (None, Some(dm), None),
            "bob",
            "c",
            Some(direct.id),
            true,
        )
        .await
        .expect("reply in the DM");
        let _ = reply_pings(&mut rx);

        let refused = [
            (general, elsewhere.id),
            (general, hidden.id),
            (general, in_thread.id),
            (general, direct.id),
            (general, i64::MAX),
            ((None, None, Some(top.id)), side.id),
            ((None, None, Some(top.id)), side_reply.id),
            ((None, None, Some(top.id)), elsewhere.id),
            ((None, Some(dm), None), top.id),
            ((None, Some(dm), None), i64::MAX),
        ];
        for (to, target) in refused {
            match say_to(&state, to, "bob", "nope", Some(target), true).await {
                Err(ApiError(StatusCode::BAD_REQUEST, msg, _)) => {
                    assert_eq!(msg, "Cannot reply to that message", "{target}")
                }
                _ => panic!("reply to {target} was not refused"),
            }
        }
        assert!(reply_pings(&mut rx).is_empty());
        sqlx::query("UPDATE messages SET kind = 'call' WHERE id = $1")
            .bind(direct.id)
            .execute(db)
            .await
            .expect("call log");
        assert!(matches!(
            say_to(
                &state,
                (None, Some(dm), None),
                "bob",
                "d",
                Some(direct.id),
                true
            )
            .await,
            Err(ApiError(StatusCode::BAD_REQUEST, _, _))
        ));

        let gone = say(&state, general, "carol", "to be deleted").await;
        let late = say_to(&state, general, "bob", "too late", Some(gone.id), true)
            .await
            .expect("reply");
        let _ = reply_pings(&mut rx);
        let _ = delete_message(
            State(state.clone()),
            Path(gone.id),
            Authed(mem_user("carol", false)),
        )
        .await
        .expect("delete")
        .0;
        let listed = list(&state, cid, Some("bob")).await.expect("list");
        let quote = listed
            .iter()
            .find(|m| m.id == late.id)
            .and_then(|m| m.reply_to.clone())
            .expect("quote of a deleted message");
        assert_eq!(quote.id, gone.id);
        assert!(quote.deleted && quote.author.is_none() && quote.content.is_empty());
        assert!(quote.mention);
        assert!(matches!(
            say_to(&state, general, "bob", "x", Some(gone.id), true).await,
            Err(ApiError(StatusCode::BAD_REQUEST, _, _))
        ));
        done(state, path).await;
    }

    #[tokio::test]
    async fn reply_pings_need_the_author_to_see_the_reply() {
        let (state, path) = temp_state("reply_pings").await;
        let db = &state.db;
        let cid = general_id(db).await;
        for name in ["alice", "bob", "carol"] {
            add_user(db, name, name).await;
            add_member(db, "rchat", name, 0, 0, 1).await;
        }
        let secret = add_channel(db, "secret", "text").await;
        perm(db, secret, "u:bob", 1).await;
        perm(db, secret, "u:carol", 1).await;
        let top = say(&state, (Some(secret), None, None), "carol", "mine").await;
        sqlx::query("UPDATE channel_perms SET can_view = 0 WHERE subject = 'u:carol'")
            .execute(db)
            .await
            .expect("hide");
        let mut rx = state.hub.subscribe();
        say_to(
            &state,
            (Some(secret), None, None),
            "bob",
            "@carol hi",
            Some(top.id),
            true,
        )
        .await
        .expect("reply");
        assert!(reply_pings(&mut rx).is_empty());
        assert!(ping_rows(db, "carol").await.is_empty());

        let joined = now() - 1000;
        let early = say(&state, (Some(cid), None, None), "alice", "early").await;
        sqlx::query("UPDATE messages SET created_at = $1 WHERE id = $2")
            .bind(joined - 500)
            .bind(early.id)
            .execute(db)
            .await
            .expect("backdate");
        let reply = say_to(
            &state,
            (Some(cid), None, None),
            "bob",
            "late",
            Some(early.id),
            true,
        )
        .await
        .expect("reply");
        add_user(db, "dave", "dave").await;
        add_member(db, "rchat", "dave", 0, 0, joined).await;
        sqlx::query("INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history) VALUES($1, 'u:dave', 1, 1, 0)")
            .bind(cid)
            .execute(db)
            .await
            .expect("no history");
        crate::api::test_util::restrict_ruled(db).await;
        perm(db, cid, "u:bob", 1).await;
        let listed = list(&state, cid, Some("dave")).await.expect("list");
        let quote = listed
            .iter()
            .find(|m| m.id == reply.id)
            .and_then(|m| m.reply_to.clone())
            .expect("quote");
        assert!(quote.deleted && quote.content.is_empty() && quote.author.is_none());
        assert!(matches!(
            say_to(
                &state,
                (Some(cid), None, None),
                "dave",
                "x",
                Some(early.id),
                true
            )
            .await,
            Err(ApiError(StatusCode::BAD_REQUEST, _, _))
        ));
        let full = list(&state, cid, Some("bob")).await.expect("list");
        let quote = full
            .iter()
            .find(|m| m.id == reply.id)
            .and_then(|m| m.reply_to.clone())
            .expect("quote");
        assert_eq!(quote.content, "early");
        done(state, path).await;
    }

    #[tokio::test]
    async fn broadcast_replies_carry_only_the_quote_reference() {
        let (state, path) = temp_state("reply_broadcast").await;
        let db = &state.db;
        let cid = general_id(db).await;
        for name in ["alice", "bob"] {
            add_user(db, name, name).await;
            add_member(db, "rchat", name, 0, 0, 1).await;
        }
        let joined = now() - 1000;
        let early = say(&state, (Some(cid), None, None), "alice", "early secret").await;
        sqlx::query("UPDATE messages SET created_at = $1 WHERE id = $2")
            .bind(joined - 500)
            .bind(early.id)
            .execute(db)
            .await
            .expect("backdate");
        add_user(db, "dave", "dave").await;
        add_member(db, "rchat", "dave", 0, 0, joined).await;
        sqlx::query("INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history) VALUES($1, 'u:dave', 1, 1, 0)")
            .bind(cid)
            .execute(db)
            .await
            .expect("no history");
        crate::api::test_util::restrict_ruled(db).await;
        perm(db, cid, "u:bob", 1).await;
        let mut rx = state.hub.subscribe();
        let reply = say_to(
            &state,
            (Some(cid), None, None),
            "bob",
            "late",
            Some(early.id),
            true,
        )
        .await
        .expect("reply");
        let sent = reply.reply_to.clone().expect("sender quote");
        assert_eq!(sent.content, "early secret");
        assert!(!sent.partial);
        let event = std::iter::from_fn(|| rx.try_recv().ok())
            .find(|ev| matches!(ev, WsEvent::Message { message, .. } if message.id == reply.id))
            .expect("message event");
        let reposted = crate::ws::current(&state, event.clone())
            .await
            .expect("repost");
        for ev in [event, reposted] {
            let WsEvent::Message { message, .. } = &ev else {
                panic!("not a message event");
            };
            let quote = message.reply_to.clone().expect("quote ref");
            assert_eq!(quote.id, early.id);
            assert!(quote.partial && quote.mention && !quote.deleted && !quote.has_media);
            assert!(quote.author.is_none() && quote.content.is_empty());
            let json = serde_json::to_string(&ev).expect("json");
            assert!(!json.contains("early secret"), "{json}");
            assert!(!json.contains("\"alice\""), "{json}");
        }
        let around = |user: &'static str| {
            channel_messages(
                State(state.clone()),
                MaybeAuthed(Some(mem_user(user, false))),
                HeaderMap::new(),
                Path(cid),
                Query(PageQuery {
                    before: None,
                    after: None,
                    around: Some(reply.id),
                    limit: Some(1),
                }),
            )
        };
        let hidden = around("dave").await.expect("dave").0;
        assert_eq!(hidden.len(), 1);
        let quote = hidden[0].reply_to.clone().expect("quote");
        assert_eq!(hidden[0].id, reply.id);
        assert!(quote.deleted && !quote.partial && quote.author.is_none());
        assert!(quote.content.is_empty());
        let shown = around("bob").await.expect("bob").0;
        let quote = shown[0].reply_to.clone().expect("quote");
        assert_eq!(shown[0].id, reply.id);
        assert!(!quote.deleted && !quote.partial);
        assert_eq!(quote.content, "early secret");
        assert_eq!(quote.author.map(|a| a.username), Some("alice".to_string()));
        done(state, path).await;
    }

    async fn ping_rows(db: &Db, who: &str) -> Vec<(String, String, i64, String, i64)> {
        sqlx::query("SELECT kind, scope, message_id, actor, seen FROM pings WHERE username = $1 ORDER BY id")
            .bind(who)
            .fetch_all(db)
            .await
            .expect("pings")
            .iter()
            .map(|r| {
                (
                    r.try_get(0).expect("kind"),
                    r.try_get(1).expect("scope"),
                    r.try_get(2).expect("message"),
                    r.try_get(3).expect("actor"),
                    r.try_get(4).expect("seen"),
                )
            })
            .collect()
    }

    fn pings_sent(
        rx: &mut tokio::sync::broadcast::Receiver<WsEvent>,
    ) -> Vec<(String, String, i64)> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|ev| match ev {
                WsEvent::Ping { username, ping } => {
                    assert_eq!(ping.kind, crate::api::pings::PingKind::Mention);
                    Some((username, ping.scope, ping.message_id))
                }
                _ => None,
            })
            .collect()
    }

    async fn unread_pings(state: &AppState, name: &str, all: bool) -> HashMap<String, (i64, i64)> {
        unreads(
            State(state.clone()),
            Authed(mem_user(name, false)),
            Query(UnreadsQuery { all: Some(all) }),
        )
        .await
        .expect("unreads")
        .0
        .items
        .into_iter()
        .map(|u| (u.scope, (u.pings, u.latest)))
        .collect()
    }

    #[tokio::test]
    async fn channel_send_succeeds_and_notifies_when_interaction_tracking_fails() {
        let (state, path) = temp_state("message_interaction").await;
        let db = &state.db;
        let cid = general_id(db).await;
        for name in ["alice", "bob"] {
            add_user(db, name, name).await;
            add_member(db, "rchat", name, 0, 0, 1).await;
        }
        sqlx::query(
            "CREATE TRIGGER fail_interaction BEFORE INSERT ON interactions
             BEGIN SELECT RAISE(ABORT, 'interaction write failed'); END",
        )
        .execute(db)
        .await
        .expect("reject interaction writes");
        let mut rx = state.hub.subscribe();
        let sent = say(&state, (Some(cid), None, None), "alice", "hi @bob").await;
        let history = list(&state, cid, Some("bob")).await.expect("history");
        assert!(matches!(history.as_slice(), [message] if message.id == sent.id));
        let events: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
            .filter(|ev| matches!(ev, WsEvent::Message { .. } | WsEvent::Ping { .. }))
            .collect();
        assert!(matches!(
            events.as_slice(),
            [WsEvent::Message { message, .. }, WsEvent::Ping { username, ping }]
                if message.id == sent.id && username == "bob" && ping.message_id == sent.id
        ));
        done(state, path).await;
    }

    #[tokio::test]
    async fn mentions_ping_members_who_can_see_the_message() {
        let (state, path) = temp_state("mention_pings").await;
        let db = &state.db;
        let cid = general_id(db).await;
        for name in ["alice", "bob", "carol", "dave", "gone"] {
            add_user(db, name, &name.to_uppercase()).await;
        }
        for name in ["alice", "bob", "carol", "gone"] {
            add_member(db, "rchat", name, 0, 0, 1).await;
        }
        sqlx::query("UPDATE users SET password_hash = '!purging' WHERE username = 'gone'")
            .execute(db)
            .await
            .expect("purging");
        let secret = add_channel(db, "secret", "text").await;
        perm(db, secret, "u:alice", 1).await;
        perm(db, secret, "u:bob", 1).await;
        let dm: i64 =
            sqlx::query("INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob') RETURNING id")
                .fetch_one(db)
                .await
                .expect("dm")
                .try_get(0)
                .expect("id");
        let mut rx = state.hub.subscribe();

        let top = say(
            &state,
            (Some(cid), None, None),
            "alice",
            "hi @Bob, @carol and @dave and @alice @gone @nobody `@carol` mail@bob @bob",
        )
        .await;
        let c = format!("c{cid}");
        assert_eq!(
            pings_sent(&mut rx),
            vec![
                ("bob".to_string(), c.clone(), top.id),
                ("carol".to_string(), c.clone(), top.id)
            ]
        );
        let hidden = say(&state, (Some(secret), None, None), "alice", "@bob @carol").await;
        assert_eq!(
            pings_sent(&mut rx),
            vec![("bob".to_string(), format!("c{secret}"), hidden.id)]
        );
        let reply = say(
            &state,
            (None, None, Some(top.id)),
            "bob",
            "@carol @bob look",
        )
        .await;
        assert_eq!(reply.thread_root_id, Some(top.id));
        assert_eq!(
            pings_sent(&mut rx),
            vec![("carol".to_string(), c.clone(), reply.id)]
        );
        let direct = say(&state, (None, Some(dm), None), "alice", "@bob @carol dm").await;
        assert_eq!(
            pings_sent(&mut rx),
            vec![("bob".to_string(), format!("d{dm}"), direct.id)]
        );
        let plain = say(&state, (Some(cid), None, None), "alice", "no mentions").await;
        assert!(pings_sent(&mut rx).is_empty());

        assert_eq!(
            ping_rows(db, "bob").await,
            vec![
                (
                    "mention".to_string(),
                    c.clone(),
                    top.id,
                    "alice".to_string(),
                    0
                ),
                (
                    "mention".to_string(),
                    format!("c{secret}"),
                    hidden.id,
                    "alice".to_string(),
                    0
                ),
                (
                    "mention".to_string(),
                    format!("d{dm}"),
                    direct.id,
                    "alice".to_string(),
                    0
                ),
            ]
        );
        for nobody in ["alice", "dave", "gone"] {
            assert!(ping_rows(db, nobody).await.is_empty(), "{nobody}");
        }
        let bob = unread_pings(&state, "bob", false).await;
        assert_eq!(bob.get(&c), Some(&(1, plain.id)));
        assert_eq!(bob.get(&format!("c{secret}")), Some(&(1, hidden.id)));
        assert_eq!(bob.get(&format!("d{dm}")), Some(&(1, direct.id)));
        let carol = unread_pings(&state, "carol", false).await;
        assert_eq!(carol.get(&c), Some(&(2, plain.id)));
        assert_eq!(carol.get(&format!("c{secret}")), None);
        done(state, path).await;
    }

    #[tokio::test]
    async fn reading_a_scope_clears_its_pings_everywhere() {
        let (state, path) = temp_state("ping_read").await;
        let db = &state.db;
        let cid = general_id(db).await;
        for name in ["alice", "bob"] {
            add_user(db, name, name).await;
            add_member(db, "rchat", name, 0, 0, 1).await;
        }
        let c = format!("c{cid}");
        let first = say(&state, (Some(cid), None, None), "alice", "@bob one").await;
        let read = |last_read: i64| {
            let state = state.clone();
            let scope = c.clone();
            async move {
                mark_read(
                    State(state),
                    Authed(mem_user("bob", false)),
                    Json(ReadReq {
                        scope,
                        last_read,
                        pings_until: None,
                    }),
                )
                .await
                .expect("read")
                .0
                .last_read
            }
        };
        assert_eq!(read(first.id).await, first.id);
        assert_eq!(ping_rows(db, "bob").await[0].4, 1);
        assert_eq!(
            unread_pings(&state, "bob", true).await.get(&c),
            Some(&(0, first.id))
        );
        assert!(!unread_pings(&state, "bob", false).await.contains_key(&c));

        let second = say(&state, (Some(cid), None, None), "alice", "@bob two").await;
        assert_eq!(
            unread_pings(&state, "bob", false).await.get(&c),
            Some(&(1, second.id))
        );
        let mut rx = state.hub.subscribe();
        assert_eq!(read(0).await, first.id);
        let echoed = std::iter::from_fn(|| rx.try_recv().ok()).any(|ev| {
            matches!(ev, WsEvent::ReadUpdated { username, scope, last_read, pings_until }
                if username == "bob" && scope == c && last_read == first.id && pings_until > 0)
        });
        assert!(echoed, "clearing pings echoes read_updated to other tabs");
        assert!(
            unread_pings(&state, "bob", false)
                .await
                .get(&c)
                .is_some_and(|(p, _)| *p == 0)
        );
        assert!(read(0).await == first.id && rx.try_recv().is_err());

        let third = say(&state, (Some(cid), None, None), "alice", "@bob three").await;
        let mut rx = state.hub.subscribe();
        let _ = delete_message(
            State(state.clone()),
            Path(third.id),
            Authed(mem_user("alice", false)),
        )
        .await
        .expect("delete");
        let counted = std::iter::from_fn(|| rx.try_recv().ok()).any(|ev| {
            matches!(ev, WsEvent::PingCount { username, scope, pings: 0, pings_until: 0, mention_until: Some(0), thread_pings } if username == "bob" && scope == c && thread_pings.is_empty())
        });
        assert!(counted, "deleting a mention recounts the badge");
        assert_eq!(
            ping_rows(db, "bob")
                .await
                .iter()
                .filter(|p| p.4 == 0)
                .count(),
            0
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn reaction_pings_list_a_dm_without_messages_from_others() {
        let (state, path) = temp_state("reaction_dm_unreads").await;
        let db = &state.db;
        for name in ["alice", "bob"] {
            add_user(db, name, name).await;
        }
        let dm: i64 =
            sqlx::query("INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob') RETURNING id")
                .fetch_one(db)
                .await
                .expect("dm")
                .try_get(0)
                .expect("id");
        let own = say(&state, (None, Some(dm), None), "alice", "only me here").await;
        let scope = format!("d{dm}");
        assert!(
            !unread_pings(&state, "alice", false)
                .await
                .contains_key(&scope)
        );
        crate::api::reactions::add_reaction(
            State(state.clone()),
            Path((own.id, "👍".to_string())),
            Authed(mem_user("bob", false)),
        )
        .await
        .map(|_| ())
        .expect("react");
        assert_eq!(
            unread_pings(&state, "alice", false).await.get(&scope),
            Some(&(1, 0)),
            "listed with latest = last_read"
        );
        assert_eq!(
            unread_pings(&state, "alice", true).await.get(&scope),
            Some(&(1, 0))
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn pinged_scopes_are_listed_even_when_read() {
        let (state, path) = temp_state("ping_unreads").await;
        let db = &state.db;
        let cid = general_id(db).await;
        for name in ["alice", "bob"] {
            add_user(db, name, name).await;
            add_member(db, "rchat", name, 0, 0, 1).await;
        }
        let root = say(&state, (Some(cid), None, None), "bob", "root").await;
        say(
            &state,
            (None, None, Some(root.id)),
            "alice",
            "@bob in a thread",
        )
        .await;
        let c = format!("c{cid}");
        assert_eq!(
            unread_pings(&state, "bob", false).await.get(&c),
            Some(&(1, 0))
        );
        let hidden = add_channel(db, "hidden", "text").await;
        perm(db, hidden, "u:alice", 1).await;
        let mid = insert(db, Some(hidden), None, None, "alice").await;
        sqlx::query("INSERT INTO pings(username, kind, scope, server, message_id, actor, created_at) VALUES('bob', 'mention', $1, 'rchat', $2, 'alice', 1)")
            .bind(format!("c{hidden}"))
            .bind(mid)
            .execute(db)
            .await
            .expect("stale ping");
        assert!(
            !unread_pings(&state, "bob", true)
                .await
                .contains_key(&format!("c{hidden}")),
            "pings in a channel you can no longer see stay hidden"
        );
        done(state, path).await;
    }

    async fn read_as(
        state: &AppState,
        who: &str,
        scope: String,
        last_read: i64,
        pings_until: Option<i64>,
    ) -> Result<i64, ApiError> {
        mark_read(
            State(state.clone()),
            Authed(mem_user(who, false)),
            Json(ReadReq {
                scope,
                last_read,
                pings_until,
            }),
        )
        .await
        .map(|Json(r)| r.last_read)
    }

    async fn read_batch(
        state: &AppState,
        who: &str,
        scopes: &[String],
    ) -> Result<StatusCode, StatusCode> {
        mark_read_batch(
            State(state.clone()),
            Authed(mem_user(who, false)),
            Json(ReadBatchReq {
                scopes: scopes.to_vec(),
            }),
        )
        .await
        .map(|_| StatusCode::OK)
        .map_err(|ApiError(code, _, _)| code)
    }

    async fn stored_read(db: &Db, who: &str, scope: &str) -> Option<i64> {
        sqlx::query("SELECT last_read FROM read_state WHERE username = $1 AND scope = $2")
            .bind(who)
            .bind(scope)
            .fetch_optional(db)
            .await
            .expect("read state")
            .map(|r| r.try_get(0).expect("last_read"))
    }

    #[tokio::test]
    async fn batch_reads_mark_readable_scopes_and_skip_the_rest() {
        let (state, path) = temp_state("read_batch").await;
        let db = &state.db;
        let cid = general_id(db).await;
        for name in ["alice", "bob", "carol"] {
            add_user(db, name, name).await;
            add_member(db, "rchat", name, 0, 0, 1).await;
        }
        let c = format!("c{cid}");
        let root = say(&state, (Some(cid), None, None), "bob", "root").await;
        say(&state, (None, None, Some(root.id)), "alice", "@bob thread").await;
        say(&state, (Some(cid), None, None), "alice", "@bob one").await;
        let last = say(&state, (Some(cid), None, None), "carol", "two").await;
        let hidden = add_channel(db, "hidden", "text").await;
        perm(db, hidden, "u:alice", 1).await;
        crate::api::test_util::restrict_ruled(db).await;
        insert(db, Some(hidden), None, None, "alice").await;
        let dm: i64 =
            sqlx::query("INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob') RETURNING id")
                .fetch_one(db)
                .await
                .expect("dm")
                .try_get(0)
                .expect("dm id");
        let other: i64 =
            sqlx::query("INSERT INTO dms(user_a, user_b) VALUES('alice', 'carol') RETURNING id")
                .fetch_one(db)
                .await
                .expect("dm")
                .try_get(0)
                .expect("dm id");
        let direct = say(&state, (None, Some(dm), None), "alice", "@bob hi").await;
        insert(db, None, Some(other), None, "alice").await;
        assert!(
            unread_pings(&state, "bob", false)
                .await
                .get(&c)
                .is_some_and(|(p, _)| *p == 2)
        );

        let mut rx = state.hub.subscribe();
        let scopes = [
            c.clone(),
            format!("c{hidden}"),
            format!("d{dm}"),
            format!("d{other}"),
            "c999999".to_string(),
            "d999999".to_string(),
            format!("t{}", root.id),
            format!("t{}", direct.id),
            "t999999".to_string(),
            c.clone(),
        ];
        assert_eq!(read_batch(&state, "bob", &scopes).await, Ok(StatusCode::OK));
        assert_eq!(stored_read(db, "bob", &c).await, Some(last.id));
        assert_eq!(
            stored_read(db, "bob", &format!("d{dm}")).await,
            Some(direct.id)
        );
        assert_eq!(stored_read(db, "bob", &format!("c{hidden}")).await, None);
        assert_eq!(stored_read(db, "bob", &format!("d{other}")).await, None);
        assert!(ping_rows(db, "bob").await.iter().all(|row| row.4 == 1));
        assert!(unread_pings(&state, "bob", false).await.is_empty());
        let events: Vec<(String, i64, i64)> = std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|ev| match ev {
                WsEvent::ReadUpdated {
                    username,
                    scope,
                    last_read,
                    pings_until,
                } if username == "bob" => Some((scope, last_read, pings_until)),
                _ => None,
            })
            .collect();
        assert_eq!(events.len(), 3, "{events:?}");
        assert!(
            events
                .iter()
                .any(|(s, read, until)| *s == c && *read == last.id && *until > 0)
        );
        assert!(
            events
                .iter()
                .any(|(s, _, until)| *s == format!("t{}", root.id) && *until > 0)
        );
        assert!(
            events
                .iter()
                .any(|(s, read, until)| *s == format!("d{dm}") && *read == direct.id && *until > 0)
        );

        let mut rx = state.hub.subscribe();
        assert_eq!(read_batch(&state, "bob", &scopes).await, Ok(StatusCode::OK));
        assert!(
            std::iter::from_fn(|| rx.try_recv().ok())
                .all(|ev| !matches!(ev, WsEvent::ReadUpdated { .. })),
            "nothing changed, nothing echoed"
        );
        assert_eq!(
            read_batch(&state, "carol", &[format!("d{dm}"), format!("c{hidden}")]).await,
            Ok(StatusCode::OK),
            "a list of scopes you cannot read answers the same"
        );
        assert_eq!(stored_read(db, "carol", &format!("d{dm}")).await, None);
        done(state, path).await;
    }

    #[tokio::test]
    async fn batch_channel_read_clears_unknown_thread_pings() {
        let (state, path) = temp_state("read_batch_threads").await;
        let db = &state.db;
        let cid = general_id(db).await;
        for name in ["alice", "bob"] {
            add_user(db, name, name).await;
            add_member(db, "rchat", name, 0, 0, 1).await;
        }
        let root = say(&state, (Some(cid), None, None), "bob", "root").await;
        say(&state, (None, None, Some(root.id)), "alice", "@bob thread").await;
        let c = format!("c{cid}");
        assert!(ping_rows(db, "bob").await.iter().any(|row| row.4 == 0));
        let mut rx = state.hub.subscribe();
        assert_eq!(read_batch(&state, "bob", &[c]).await, Ok(StatusCode::OK));
        assert!(ping_rows(db, "bob").await.iter().all(|row| row.4 == 1));
        let thread = format!("t{}", root.id);
        assert!(std::iter::from_fn(|| rx.try_recv().ok()).any(|ev| matches!(
            ev,
            WsEvent::ReadUpdated { username, scope, pings_until, .. }
                if username == "bob" && scope == thread && pings_until > 0
        )));
        done(state, path).await;
    }

    #[tokio::test]
    async fn batch_reads_stop_at_the_read_history_floor() {
        let (state, path) = temp_state("read_batch_floor").await;
        let db = &state.db;
        let cid = general_id(db).await;
        add_user(db, "bob", "bob").await;
        let joined = now();
        add_member(db, "rchat", "bob", 0, 0, joined).await;
        sqlx::query("INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history) VALUES($1, 'u:bob', 1, 1, 0)")
            .bind(cid)
            .execute(db)
            .await
            .expect("no history");
        let c = format!("c{cid}");
        let at = |created: i64| async move {
            sqlx::query("INSERT INTO messages(channel_id, author, content, created_at) VALUES($1, 'alice', 'x', $2) RETURNING id")
                .bind(cid)
                .bind(created)
                .fetch_one(db)
                .await
                .expect("message")
                .try_get::<i64, _>(0)
                .expect("id")
        };
        at(joined - 100).await;
        assert_eq!(
            read_batch(&state, "bob", std::slice::from_ref(&c)).await,
            Ok(StatusCode::OK)
        );
        assert_eq!(stored_read(db, "bob", &c).await, None);
        let after = at(joined + 1).await;
        at(joined - 50).await;
        assert_eq!(
            read_batch(&state, "bob", std::slice::from_ref(&c)).await,
            Ok(StatusCode::OK)
        );
        assert_eq!(stored_read(db, "bob", &c).await, Some(after));
        done(state, path).await;
    }

    #[tokio::test]
    async fn read_positions_skip_join_messages_outsiders_may_not_see() {
        let (state, path) = temp_state("read_notices").await;
        read_positions_skip_hidden_notices(&state).await;
        done(state, path).await;
        if let Some((state, temp)) = crate::api::test_util::pg_state("read_notices").await {
            read_positions_skip_hidden_notices(&state).await;
            crate::api::test_util::pg_done(state, temp).await;
        }
    }

    async fn read_positions_skip_hidden_notices(state: &AppState) {
        let db = &state.db;
        for name in ["alice", "bob", "zed"] {
            add_user(db, name, name).await;
        }
        sqlx::query("INSERT INTO servers(name, display_name, creator, public_read, members_visible, created_at) VALUES('club', 'club', 'alice', 1, 0, 1)")
            .execute(db)
            .await
            .expect("server");
        let cid: i64 = sqlx::query("INSERT INTO channels(server, name, created_at) VALUES('club', 'general', 1) RETURNING id")
            .fetch_one(db)
            .await
            .expect("channel")
            .try_get(0)
            .expect("id");
        add_member(db, "club", "alice", 1, 0, 1).await;
        add_member(db, "club", "bob", 0, 0, 1).await;
        let post = |kind: &'static str, author: &'static str| async move {
            sqlx::query("INSERT INTO messages(channel_id, author, content, kind, created_at) VALUES($1, $2, '', $3, 2) RETURNING id")
                .bind(cid)
                .bind(author)
                .bind(kind)
                .fetch_one(db)
                .await
                .expect("message")
                .try_get::<i64, _>(0)
                .expect("id")
        };
        let said = post("user", "alice").await;
        post("join", "fay").await;
        let left = post("leave", "fay").await;
        let c = format!("c{cid}");
        let mut rx = state.hub.subscribe();
        let read = |who: User| {
            let state = state.clone();
            let c = c.clone();
            async move {
                let _ = mark_read_batch(
                    State(state),
                    Authed(who),
                    Json(ReadBatchReq { scopes: vec![c] }),
                )
                .await
                .expect("read");
            }
        };
        read(mem_user("zed", false)).await;
        assert_eq!(
            stored_read(db, "zed", &c).await,
            Some(said),
            "an outsider's position is the newest message they may read"
        );
        match rx.try_recv() {
            Ok(WsEvent::ReadUpdated {
                username,
                scope: _,
                last_read,
                pings_until: _,
            }) => assert_eq!((username.as_str(), last_read), ("zed", said)),
            _ => panic!("expected read_updated"),
        }
        for who in [mem_user("bob", false), mem_user("root", true)] {
            let name = who.username.clone();
            read(who).await;
            assert_eq!(stored_read(db, &name, &c).await, Some(left), "{name}");
        }
        sqlx::query("UPDATE servers SET members_visible = 1 WHERE name = 'club'")
            .execute(db)
            .await
            .expect("members visible");
        read(mem_user("zed", false)).await;
        assert_eq!(
            stored_read(db, "zed", &c).await,
            Some(left),
            "with its members shown, the notices count"
        );
    }

    #[tokio::test]
    async fn message_links_resolve_only_above_the_read_history_floor() {
        let (state, path) = temp_state("link_floor").await;
        let db = &state.db;
        let cid = general_id(db).await;
        add_user(db, "alice", "Alice").await;
        add_user(db, "bob", "bob").await;
        let joined = now();
        add_member(db, "rchat", "alice", 0, 0, 1).await;
        add_member(db, "rchat", "bob", 0, 0, joined).await;
        sqlx::query("INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history) VALUES($1, 'u:bob', 1, 1, 0)")
            .bind(cid)
            .execute(db)
            .await
            .expect("no history");
        let at = |created: i64, content: &'static str| async move {
            sqlx::query("INSERT INTO messages(channel_id, author, content, created_at) VALUES($1, 'alice', $2, $3) RETURNING id")
                .bind(cid)
                .bind(content)
                .bind(created)
                .fetch_one(db)
                .await
                .expect("message")
                .try_get::<i64, _>(0)
                .expect("id")
        };
        let old = at(joined - 100, "old news").await;
        let new = at(joined + 1, "## Fresh **news**\nsecond line").await;
        let hidden = locate(&state, Some("bob"), old)
            .await
            .err()
            .map(|ApiError(c, m, _)| (c, m));
        let missing = locate(&state, Some("bob"), 999_999)
            .await
            .err()
            .map(|ApiError(c, m, _)| (c, m));
        assert_eq!(
            hidden,
            Some((StatusCode::NOT_FOUND, "Not found".to_string()))
        );
        assert_eq!(hidden, missing);
        let card = locate(&state, Some("bob"), new).await.expect("readable");
        assert_eq!(
            (
                card.channel_id,
                card.author.display_name.as_str(),
                card.content.as_str(),
                card.created_at,
                card.has_media
            ),
            (Some(cid), "Alice", "Fresh news", joined + 1, false)
        );
        let full = locate(&state, Some("alice"), old).await.expect("history");
        assert_eq!(full.content, "old news");
        done(state, path).await;
    }

    async fn locate_batch(
        state: &AppState,
        user: Option<&str>,
        ids: &[i64],
    ) -> Result<Vec<MessageLocation>, ApiError> {
        message_locations(
            State(state.clone()),
            MaybeAuthed(user.map(|name| mem_user(name, false))),
            HeaderMap::new(),
            Json(LocateBatchReq {
                ids: ids.to_vec(),
                expected: HashMap::new(),
            }),
        )
        .await
        .map(|r| r.0)
    }

    fn located(found: &[MessageLocation]) -> Vec<i64> {
        found.iter().map(|l| l.id).collect()
    }

    #[tokio::test]
    async fn message_destinations_omit_previews_and_cards_match_the_linked_room() {
        let (state, path) = temp_state("message_places").await;
        let db = &state.db;
        let cid = general_id(db).await;
        add_user(db, "alice", "Alice").await;
        add_member(db, "rchat", "alice", 0, 0, 1).await;
        let id = post(db, cid, "alice", "Secret note", 3).await;
        let Json(found) = message_lookup(
            State(state.clone()),
            MaybeAuthed(Some(mem_user("alice", false))),
            HeaderMap::new(),
            Path(id),
            Query(LocationQuery {
                preview: Some(false),
            }),
        )
        .await
        .expect("place");
        assert_eq!(
            serde_json::to_value(found).expect("serialize"),
            serde_json::json!({
                "server": "rchat",
                "channel_id": cid,
                "dm_id": null,
                "thread_root_id": null,
                "shown": {"server": "RChat", "channel": "general"},
            })
        );
        for (scope, count) in [(format!("d{cid}"), 0), (format!("c{cid}"), 1)] {
            let Json(cards) = message_locations(
                State(state.clone()),
                MaybeAuthed(Some(mem_user("alice", false))),
                HeaderMap::new(),
                Json(LocateBatchReq {
                    ids: vec![id],
                    expected: HashMap::from([(id, scope)]),
                }),
            )
            .await
            .expect("cards");
            assert_eq!(cards.len(), count);
        }
        done(state, path).await;
    }

    #[tokio::test]
    async fn batch_locations_skip_every_refusal_alike() {
        let (state, path) = temp_state("locate_batch").await;
        let db = &state.db;
        let cid = general_id(db).await;
        add_user(db, "alice", "Alice").await;
        add_user(db, "bob", "bob").await;
        add_user(db, "carol", "carol").await;
        let joined = now();
        add_member(db, "rchat", "alice", 0, 0, 1).await;
        add_member(db, "rchat", "bob", 0, 0, joined).await;
        let secret = add_channel(db, "secret", "text").await;
        perm(db, secret, "u:alice", 1).await;
        sqlx::query("INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history) VALUES($1, 'u:bob', 1, 1, 0)")
            .bind(cid)
            .execute(db)
            .await
            .expect("no history");
        let dm: i64 =
            sqlx::query("INSERT INTO dms(user_a, user_b) VALUES('alice', 'carol') RETURNING id")
                .fetch_one(db)
                .await
                .expect("dm")
                .try_get(0)
                .expect("id");
        let insert = |sql: &'static str, place: i64, created: i64| async move {
            sqlx::query(sql)
                .bind(place)
                .bind(created)
                .fetch_one(db)
                .await
                .expect("message")
                .try_get::<i64, _>(0)
                .expect("id")
        };
        let channel_msg = "INSERT INTO messages(channel_id, author, content, created_at) VALUES($1, 'alice', 'hi there', $2) RETURNING id";
        let old = insert(channel_msg, cid, joined - 100).await;
        let new = insert(channel_msg, cid, joined + 1).await;
        let hidden = insert(channel_msg, secret, joined + 1).await;
        let private = insert(
            "INSERT INTO messages(dm_id, author, content, created_at) VALUES($1, 'alice', 'psst', $2) RETURNING id",
            dm,
            joined + 1,
        )
        .await;
        let missing = 999_999;

        let mine = locate_batch(&state, Some("alice"), &[old, new, hidden, private, missing])
            .await
            .expect("alice");
        assert_eq!(located(&mine), [old, new, hidden, private]);
        let dm_loc = &mine[3];
        assert_eq!((dm_loc.dm_id, dm_loc.channel_id), (Some(dm), None));

        let theirs = locate_batch(
            &state,
            Some("bob"),
            &[old, new, new, hidden, private, missing],
        )
        .await
        .expect("bob");
        assert_eq!(located(&theirs), [new]);
        assert_eq!(theirs[0].content, "hi there");
        for refused in [old, hidden, private, missing] {
            let alone = locate_batch(&state, Some("bob"), &[refused])
                .await
                .expect("bob");
            assert!(alone.is_empty(), "{refused}");
            assert_eq!(
                locate(&state, Some("bob"), refused)
                    .await
                    .err()
                    .map(|ApiError(c, m, _)| (c, m)),
                Some((StatusCode::NOT_FOUND, "Not found".to_string())),
                "{refused}"
            );
        }

        let too_many: Vec<i64> = (0..=LOCATE_BATCH_MAX as i64)
            .map(|i| 1_000_000 + i)
            .collect();
        assert_eq!(
            locate_batch(&state, Some("bob"), &too_many)
                .await
                .err()
                .map(|ApiError(c, _, _)| c),
            Some(StatusCode::BAD_REQUEST)
        );
        assert_eq!(
            locate_batch(&state, Some("bob"), &too_many[..LOCATE_BATCH_MAX])
                .await
                .map(|f| f.len())
                .ok(),
            Some(0)
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn batch_locations_are_capped_per_account() {
        let (state, path) = temp_state("locate_batch_cap").await;
        for _ in 0..LOCATE_BATCHES_PER_MINUTE {
            assert!(locate_batch(&state, Some("erin"), &[1]).await.is_ok());
        }
        assert_eq!(
            locate_batch(&state, Some("erin"), &[1])
                .await
                .err()
                .map(|ApiError(c, m, _)| (c, m)),
            Some((
                StatusCode::TOO_MANY_REQUESTS,
                crate::api::budget::SLOW_DOWN.to_string()
            ))
        );
        assert!(locate_batch(&state, Some("frank"), &[1]).await.is_ok());
        assert!(
            locate(&state, Some("erin"), 1)
                .await
                .is_err_and(|ApiError(c, _, _)| c == StatusCode::NOT_FOUND)
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn locations_describe_forwards_pins_calls_and_gone_authors() {
        let (state, path) = temp_state("locate_kinds").await;
        let db = &state.db;
        let cid = general_id(db).await;
        add_user(db, "alice", "Alice").await;
        add_user(db, "bob", "Bob").await;
        add_user(db, "gone", "Gone").await;
        for name in ["alice", "bob"] {
            add_member(db, "rchat", name, 0, 0, 1).await;
        }
        let id_of = |sql: String| async move {
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .fetch_one(db)
                .await
                .expect("message")
                .try_get::<i64, _>(0)
                .expect("id")
        };
        let source = id_of(format!("INSERT INTO messages(channel_id, author, content, created_at) VALUES({cid}, 'alice', 'original', 5) RETURNING id")).await;
        let forward = id_of(format!("INSERT INTO messages(channel_id, author, content, fwd_author, fwd_created_at, fwd_source_id, created_at) VALUES({cid}, 'bob', 'original', 'alice', 5, {source}, 6) RETURNING id")).await;
        let pin = id_of(format!("INSERT INTO messages(channel_id, author, content, kind, pin_message_id, created_at) VALUES({cid}, 'bob', '', 'pin', {source}, 7) RETURNING id")).await;
        let call = id_of(format!("INSERT INTO messages(channel_id, author, content, kind, created_at) VALUES({cid}, 'alice', '', 'call', 8) RETURNING id")).await;
        let orphan = id_of(format!("INSERT INTO messages(channel_id, author, content, created_at) VALUES({cid}, 'nobody', 'left behind', 9) RETURNING id")).await;
        let purging = id_of(format!("INSERT INTO messages(channel_id, author, content, created_at) VALUES({cid}, 'gone', 'bye', 10) RETURNING id")).await;
        sqlx::query("UPDATE users SET password_hash = '!purging' WHERE username = 'gone'")
            .execute(db)
            .await
            .expect("purging");

        let shape = |l: &MessageLocation| {
            (
                l.id,
                l.kind.clone(),
                l.forwarded,
                l.author.username.clone(),
                l.content.clone(),
            )
        };
        let expected = vec![
            (
                source,
                "user".to_string(),
                false,
                "alice".to_string(),
                "original".to_string(),
            ),
            (
                forward,
                "user".to_string(),
                true,
                "bob".to_string(),
                "original".to_string(),
            ),
            (
                pin,
                "pin".to_string(),
                false,
                "bob".to_string(),
                String::new(),
            ),
            (
                call,
                "call".to_string(),
                false,
                "alice".to_string(),
                String::new(),
            ),
            (
                orphan,
                "user".to_string(),
                false,
                "nobody".to_string(),
                "left behind".to_string(),
            ),
        ];
        let batch = locate_batch(
            &state,
            Some("bob"),
            &[source, forward, pin, call, orphan, purging],
        )
        .await
        .expect("batch");
        assert_eq!(batch.iter().map(shape).collect::<Vec<_>>(), expected);
        assert_eq!(batch[4].author.display_name, "nobody");
        let mut single = Vec::new();
        for id in [source, forward, pin, call, orphan] {
            single.push(shape(
                &locate(&state, Some("bob"), id).await.expect("single"),
            ));
        }
        assert_eq!(single, expected);
        assert_eq!(
            locate(&state, Some("bob"), purging)
                .await
                .err()
                .map(|ApiError(c, m, _)| (c, m)),
            Some((StatusCode::NOT_FOUND, "Not found".to_string()))
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn batch_reads_are_bounded() {
        let (state, path) = temp_state("read_batch_bounds").await;
        let db = &state.db;
        let cid = general_id(db).await;
        add_user(db, "dora", "dora").await;
        add_member(db, "rchat", "dora", 0, 0, 1).await;
        let c = format!("c{cid}");
        let many: Vec<String> = (0..=READ_BATCH_MAX).map(|i| format!("c{i}")).collect();
        assert_eq!(
            read_batch(&state, "dora", &many).await,
            Err(StatusCode::BAD_REQUEST)
        );
        assert_eq!(
            read_batch(&state, "dora", &[c.clone(), "x1".to_string()]).await,
            Err(StatusCode::BAD_REQUEST)
        );
        assert_eq!(
            read_batch(&state, "dora", &many[..READ_BATCH_MAX]).await,
            Ok(StatusCode::OK)
        );
        for _ in 1..READ_BATCHES_PER_MINUTE {
            assert_eq!(
                read_batch(&state, "dora", std::slice::from_ref(&c)).await,
                Ok(StatusCode::OK)
            );
        }
        assert_eq!(
            read_batch(&state, "dora", std::slice::from_ref(&c)).await,
            Err(StatusCode::TOO_MANY_REQUESTS)
        );
        done(state, path).await;
    }

    async fn unread_item(state: &AppState, name: &str, scope: &str) -> Option<Unread> {
        unreads(
            State(state.clone()),
            Authed(mem_user(name, false)),
            Query(UnreadsQuery { all: Some(true) }),
        )
        .await
        .expect("unreads")
        .0
        .items
        .into_iter()
        .find(|u| u.scope == scope)
    }

    fn read_echoes(rx: &mut tokio::sync::broadcast::Receiver<WsEvent>) -> Vec<(String, i64)> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|ev| match ev {
                WsEvent::ReadUpdated {
                    username: _,
                    scope,
                    last_read: _,
                    pings_until,
                } => Some((scope, pings_until)),
                _ => None,
            })
            .collect()
    }

    fn ping_ids(rx: &mut tokio::sync::broadcast::Receiver<WsEvent>) -> Vec<i64> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|ev| match ev {
                WsEvent::Ping { username: _, ping } => Some(ping.id),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn unread_mentions_survive_other_pings_and_recounts() {
        for (state, temp) in crate::api::test_util::each_db("unread_mentions").await {
            let db = &state.db;
            let cid = general_id(db).await;
            for name in ["alice", "bob"] {
                add_user(db, name, name).await;
                add_member(db, "rchat", name, 0, 0, 1).await;
            }
            let channel = (Some(cid), None, None);
            let scope = format!("c{cid}");
            let own = say(&state, channel, "bob", "my message").await;
            let mut rx = state.hub.subscribe();
            let first = say(&state, channel, "alice", "@bob one").await;
            let first_ping = ping_ids(&mut rx)[0];
            say_to(&state, channel, "alice", "reply", Some(own.id), true)
                .await
                .expect("reply");
            let reply_ping = ping_ids(&mut rx)[0];
            let second = say(&state, channel, "alice", "@bob two").await;
            let second_ping = ping_ids(&mut rx)[0];
            let _ = crate::api::reactions::add_reaction(
                State(state.clone()),
                Path((own.id, "👍".to_string())),
                Authed(mem_user("alice", false)),
            )
            .await
            .expect("react");
            let reaction_ping = ping_ids(&mut rx)[0];
            assert!(
                first_ping < reply_ping && reply_ping < second_ping && second_ping < reaction_ping
            );

            let summary = || async {
                let item = unread_item(&state, "bob", &scope)
                    .await
                    .expect("unread scope");
                (item.pings, item.pings_until, item.mention_until)
            };
            assert_eq!(summary().await, (4, reaction_ping, second_ping));

            let _ = delete_message(
                State(state.clone()),
                Path(second.id),
                Authed(mem_user("alice", false)),
            )
            .await
            .expect("delete second mention");
            let recount = std::iter::from_fn(|| rx.try_recv().ok()).find_map(|event| match event {
                WsEvent::PingCount {
                    username,
                    scope: counted,
                    pings,
                    pings_until,
                    mention_until,
                    ..
                } if username == "bob" && counted == scope => {
                    Some((pings, pings_until, mention_until))
                }
                _ => None,
            });
            assert_eq!(recount, Some((3, reaction_ping, Some(first_ping))));
            assert_eq!(summary().await, (3, reaction_ping, first_ping));

            read_as(&state, "bob", scope.clone(), first.id, Some(first_ping))
                .await
                .expect("read first mention");
            assert_eq!(summary().await, (2, reaction_ping, 0));
            read_as(&state, "bob", scope.clone(), first.id, None)
                .await
                .expect("read remaining pings");
            assert_eq!(summary().await, (0, 0, 0));
            temp.done(state).await;
        }
    }

    #[tokio::test]
    async fn reads_only_clear_pings_up_to_the_bound() {
        let (state, path) = temp_state("ping_bound").await;
        let db = &state.db;
        let cid = general_id(db).await;
        for name in ["alice", "bob"] {
            add_user(db, name, name).await;
            add_member(db, "rchat", name, 0, 0, 1).await;
        }
        let c = format!("c{cid}");
        let mut rx = state.hub.subscribe();
        let first = say(&state, (Some(cid), None, None), "alice", "@bob one").await;
        let shown = ping_ids(&mut rx)[0];
        let second = say(&state, (Some(cid), None, None), "alice", "@bob two").await;
        let late = ping_ids(&mut rx)[0];
        assert!(late > shown);
        let item = unread_item(&state, "bob", &c).await.expect("listed");
        assert_eq!(
            (item.pings, item.pings_until, item.mention_until),
            (2, late, late)
        );

        assert_eq!(
            read_as(&state, "bob", c.clone(), first.id, Some(shown))
                .await
                .expect("read"),
            first.id
        );
        assert_eq!(read_echoes(&mut rx), vec![(c.clone(), shown)]);
        let item = unread_item(&state, "bob", &c).await.expect("listed");
        assert_eq!(
            (item.pings, item.pings_until, item.mention_until),
            (1, late, late),
            "a ping newer than the bound keeps its badge"
        );

        read_as(&state, "bob", c.clone(), first.id, Some(shown))
            .await
            .expect("read again");
        assert_eq!(
            read_echoes(&mut rx),
            vec![(c.clone(), 0)],
            "nothing new to clear"
        );
        read_as(&state, "bob", c.clone(), second.id, None)
            .await
            .expect("read all");
        assert_eq!(read_echoes(&mut rx), vec![(c.clone(), late)]);
        assert_eq!(
            unread_item(&state, "bob", &c).await.expect("listed").pings,
            0
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn thread_pings_clear_only_with_their_thread() {
        let (state, path) = temp_state("ping_thread").await;
        let db = &state.db;
        let cid = general_id(db).await;
        for name in ["alice", "bob"] {
            add_user(db, name, name).await;
            add_member(db, "rchat", name, 0, 0, 1).await;
        }
        let c = format!("c{cid}");
        let mut rx = state.hub.subscribe();
        let root = say(&state, (Some(cid), None, None), "alice", "root").await;
        let reply = say(
            &state,
            (None, None, Some(root.id)),
            "alice",
            "@bob in the thread",
        )
        .await;
        let thread_ping = ping_ids(&mut rx)[0];
        let top = say(&state, (Some(cid), None, None), "alice", "@bob up top").await;
        let top_ping = ping_ids(&mut rx)[0];
        let stored: Option<i64> = sqlx::query("SELECT thread_root_id FROM pings WHERE id = $1")
            .bind(thread_ping)
            .fetch_one(db)
            .await
            .expect("ping")
            .try_get(0)
            .expect("root");
        assert_eq!(stored, Some(root.id));
        let item = unread_item(&state, "bob", &c).await.expect("listed");
        assert_eq!(
            (item.pings, item.pings_until, item.mention_until),
            (2, top_ping, top_ping)
        );
        assert_eq!(
            item.thread_pings,
            vec![ThreadPings {
                root_id: root.id,
                pings: 1,
                pings_until: thread_ping,
                mention_until: Some(thread_ping),
            }]
        );

        read_as(&state, "bob", c.clone(), top.id, None)
            .await
            .expect("read channel");
        assert_eq!(read_echoes(&mut rx), vec![(c.clone(), top_ping)]);
        let item = unread_item(&state, "bob", &c).await.expect("listed");
        assert_eq!(
            (item.pings, item.pings_until, item.mention_until),
            (1, 0, 0),
            "reading the channel keeps the thread ping"
        );

        assert_eq!(item.thread_pings.len(), 1);
        assert_eq!(item.thread_pings[0].mention_until, Some(thread_ping));
        let t = format!("t{}", root.id);
        assert_eq!(
            read_as(&state, "bob", t.clone(), reply.id, Some(thread_ping))
                .await
                .expect("read thread"),
            reply.id
        );
        assert_eq!(read_echoes(&mut rx), vec![(t.clone(), thread_ping)]);
        let item = unread_item(&state, "bob", &c).await.expect("listed");
        assert_eq!((item.pings, item.thread_pings.len()), (0, 0));
        let position: Option<i64> =
            sqlx::query("SELECT last_read FROM read_state WHERE username = 'bob' AND scope = $1")
                .bind(&t)
                .fetch_optional(db)
                .await
                .expect("read state")
                .map(|r| r.try_get(0).expect("last_read"));
        assert_eq!(
            position,
            Some(reply.id),
            "thread replies have their own read mark"
        );

        let hidden = add_channel(db, "hidden", "text").await;
        perm(db, hidden, "u:alice", 1).await;
        let secret = insert(db, Some(hidden), None, None, "alice").await;
        let missing = read_as(&state, "bob", "t999999".to_string(), 0, None)
            .await
            .expect_err("missing");
        let denied = read_as(&state, "bob", format!("t{secret}"), 0, None)
            .await
            .expect_err("hidden");
        assert_eq!(missing.0, StatusCode::NOT_FOUND);
        assert_eq!(
            (denied.0, denied.1.as_str()),
            (missing.0, missing.1.as_str())
        );
        let not_root = read_as(&state, "bob", format!("t{}", reply.id), 0, None)
            .await
            .expect_err("reply");
        assert_eq!(not_root.0, StatusCode::BAD_REQUEST);
        assert_eq!(
            read_as(&state, "bob", "x5".to_string(), 0, None)
                .await
                .expect_err("scope")
                .0,
            StatusCode::BAD_REQUEST
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn ping_recipients_match_channel_access() {
        let (state, path) = temp_state("ping_viewers").await;
        let db = &state.db;
        let names = [
            "admin", "manager", "granted", "rolled", "denied", "plain", "site", "gone", "outside",
        ];
        for name in names {
            add_user(db, name, name).await;
        }
        for (name, admin, perms) in [
            ("admin", 1, 0),
            ("manager", 0, 0),
            ("granted", 0, 0),
            ("rolled", 0, 0),
            ("denied", 0, 0),
            ("plain", 0, 0),
            ("site", 0, 0),
            ("gone", 0, 0),
        ] {
            add_member(db, "rchat", name, admin, perms, 1).await;
        }
        sqlx::query("UPDATE users SET is_site_admin = 1 WHERE username = 'site'")
            .execute(db)
            .await
            .expect("site admin");
        sqlx::query("UPDATE users SET password_hash = '!purging' WHERE username = 'gone'")
            .execute(db)
            .await
            .expect("purging");
        let private = add_channel(db, "private", "text").await;
        let mut roles = Vec::new();
        for (holder, perms) in [("manager", Perm::ManageChannels as i64), ("rolled", 0)] {
            let role: i64 = sqlx::query("INSERT INTO roles(server, name, color, perms) VALUES('rchat', $1, '#ffffff', $2) RETURNING id")
                .bind(holder)
                .bind(perms)
                .fetch_one(db)
                .await
                .expect("role")
                .try_get(0)
                .expect("role id");
            sqlx::query(
                "INSERT INTO user_roles(server, username, role_id) VALUES('rchat', $1, $2)",
            )
            .bind(holder)
            .bind(role)
            .execute(db)
            .await
            .expect("assign role");
            roles.push(role);
        }
        perm(db, private, "u:granted", 1).await;
        perm(db, private, "u:denied", 0).await;
        perm(db, private, &format!("r:{}", roles[1]), 1).await;
        let wanted: Vec<String> = names.iter().rev().map(|n| n.to_string()).collect();
        for cid in [general_id(db).await, private] {
            let channel = resolve_channel(db, cid, Some(&mem_user("admin", false)), &Proof::none())
                .await
                .expect("channel");
            let got = channel
                .viewers_among(db, &wanted, None)
                .await
                .expect("viewers");
            let mut expected = Vec::new();
            for name in &wanted {
                let member = name != "outside" && name != "gone";
                let Some(user) = crate::db::get_user(db, name).await.expect("user") else {
                    continue;
                };
                let user = User {
                    is_site_admin: false,
                    ..user
                };
                if member
                    && channel_access(db, "rchat", cid, Some(&user))
                        .await
                        .expect("access")
                        .view()
                {
                    expected.push(name.clone());
                }
            }
            assert_eq!(got, expected, "channel {cid}");
        }
        let channel = resolve_channel(db, private, Some(&mem_user("admin", false)), &Proof::none())
            .await
            .expect("channel");
        assert_eq!(
            channel
                .viewers_among(db, &wanted, None)
                .await
                .expect("viewers"),
            vec!["rolled", "granted", "manager", "admin"],
            "a site admin is pinged only where their membership sees the channel"
        );
        assert!(
            channel
                .viewers_among(db, &["outside".to_string()], None)
                .await
                .expect("none")
                .is_empty()
        );
        let bare = add_channel(db, "bare", "text").await;
        for (view, send) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
            sqlx::query(
                "UPDATE channels SET restrict_view = $1, restrict_send = $2 WHERE id IN ($3, $4)",
            )
            .bind(view)
            .bind(send)
            .bind(private)
            .bind(bare)
            .execute(db)
            .await
            .expect("restrict");
            for cid in [private, bare] {
                let channel =
                    resolve_channel(db, cid, Some(&mem_user("admin", false)), &Proof::none())
                        .await
                        .expect("channel");
                let got = channel
                    .viewers_among(db, &wanted, None)
                    .await
                    .expect("viewers");
                let mut expected = Vec::new();
                for name in &wanted {
                    let Some(user) = crate::db::get_user(db, name).await.expect("user") else {
                        continue;
                    };
                    let user = User {
                        is_site_admin: false,
                        ..user
                    };
                    if name != "outside"
                        && name != "gone"
                        && channel_access(db, "rchat", cid, Some(&user))
                            .await
                            .expect("access")
                            .view()
                    {
                        expected.push(name.clone());
                    }
                }
                assert_eq!(got, expected, "channel {cid} view {view} send {send}");
                if cid == bare && view == 1 {
                    assert_eq!(got, vec!["manager", "admin"]);
                }
            }
        }
        done(state, path).await;
    }

    #[tokio::test]
    async fn thread_pings_need_a_readable_root() {
        let (state, path) = temp_state("ping_root").await;
        let db = &state.db;
        let general = general_id(db).await;
        let quiet = add_channel(db, "quiet", "text").await;
        let names = ["alice", "early", "late", "history", "manager"];
        for (name, admin, joined) in [
            ("alice", 1, 1),
            ("early", 0, 1),
            ("late", 0, 200),
            ("history", 0, 200),
            ("manager", 0, 200),
        ] {
            add_user(db, name, name).await;
            add_member(db, "rchat", name, admin, 0, joined).await;
        }
        let role: i64 = sqlx::query("INSERT INTO roles(server, name, color, perms) VALUES('rchat', 'mod', '#ffffff', $1) RETURNING id")
            .bind(Perm::ManageChannels as i64)
            .fetch_one(db)
            .await
            .expect("role")
            .try_get(0)
            .expect("role id");
        sqlx::query(
            "INSERT INTO user_roles(server, username, role_id) VALUES('rchat', 'manager', $1)",
        )
        .bind(role)
        .execute(db)
        .await
        .expect("assign role");
        for (subject, history) in [("u:early", 0), ("u:late", 0), ("u:history", 1)] {
            sqlx::query("INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history) VALUES($1, $2, 1, 1, $3)")
                .bind(quiet)
                .bind(subject)
                .bind(history)
                .execute(db)
                .await
                .expect("perm");
            crate::api::test_util::restrict_ruled(db).await;
        }
        let mut roots = Vec::new();
        for cid in [general, quiet] {
            let root: i64 = sqlx::query("INSERT INTO messages(channel_id, author, content, created_at) VALUES($1, 'alice', 'root', 100) RETURNING id")
                .bind(cid)
                .fetch_one(db)
                .await
                .expect("root")
                .try_get(0)
                .expect("root id");
            roots.push((cid, root));
        }
        let wanted: Vec<String> = names.iter().map(|n| n.to_string()).collect();
        for (cid, root) in &roots {
            let channel =
                resolve_channel(db, *cid, Some(&mem_user("alice", false)), &Proof::none())
                    .await
                    .expect("channel");
            let got = channel
                .viewers_among(db, &wanted, Some(*root))
                .await
                .expect("viewers");
            let mut expected = Vec::new();
            for name in &wanted {
                let user = crate::db::get_user(db, name)
                    .await
                    .expect("user")
                    .expect("exists");
                if resolve_message(db, *root, Some(&user), &Proof::none())
                    .await
                    .is_ok()
                {
                    expected.push(name.clone());
                }
            }
            assert_eq!(got, expected, "root {root} matches resolve_message");
            let unthreaded = channel
                .viewers_among(db, &wanted, None)
                .await
                .expect("viewers");
            assert!(got.iter().all(|n| unthreaded.contains(n)));
        }
        let quiet_root = roots[1].1;
        let channel = resolve_channel(db, quiet, Some(&mem_user("alice", false)), &Proof::none())
            .await
            .expect("channel");
        assert_eq!(
            channel
                .viewers_among(db, &wanted, Some(quiet_root))
                .await
                .expect("viewers"),
            vec!["alice", "early", "history", "manager"]
        );
        assert!(
            channel
                .viewers_among(db, &wanted, Some(roots[0].1))
                .await
                .expect("other channel")
                .is_empty(),
            "a root from another channel never qualifies"
        );

        let mut rx = state.hub.subscribe();
        let reply = say(
            &state,
            (None, None, Some(quiet_root)),
            "alice",
            "@early @late @history thread",
        )
        .await;
        let pinged: Vec<(String, i64)> = std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|ev| match ev {
                WsEvent::Ping { username, ping } => Some((username, ping.id)),
                _ => None,
            })
            .collect();
        assert_eq!(
            pinged.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(),
            vec!["early", "history"],
            "a member who joined after the root without read history is not pinged"
        );
        let c = format!("c{quiet}");
        assert!(
            unread_item(&state, "late", &c)
                .await
                .is_none_or(|i| i.pings == 0)
        );
        let item = unread_item(&state, "history", &c).await.expect("listed");
        assert_eq!((item.pings, item.thread_pings.len()), (1, 1));
        read_as(
            &state,
            "history",
            format!("t{quiet_root}"),
            reply.id,
            Some(pinged[1].1),
        )
        .await
        .expect("read thread");
        assert_eq!(
            unread_item(&state, "history", &c)
                .await
                .expect("listed")
                .pings,
            0,
            "the thread ping clears by reading the thread"
        );
        done(state, path).await;
    }

    async fn edit(
        state: &AppState,
        id: i64,
        who: &str,
        content: &str,
    ) -> Result<Message, ApiError> {
        edit_message(
            State(state.clone()),
            Path(id),
            Authed(mem_user(who, false)),
            Json(EditReq {
                content: Some(content.to_string()),
                media_alt: None,
                embeds: None,
                embeds_hidden: None,
                e2ee: None,
            }),
        )
        .await
        .map(|r| r.0)
    }

    fn edits(rx: &mut tokio::sync::broadcast::Receiver<WsEvent>) -> Vec<WsEvent> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .filter(|ev| matches!(ev, WsEvent::MessageUpdated { .. } | WsEvent::Ping { .. }))
            .collect()
    }

    #[tokio::test]
    async fn message_edits_follow_the_server_and_the_dm_site_setting() {
        let (state, path) = temp_state("edit_levels").await;
        let db = &state.db;
        let cid = general_id(db).await;
        for name in ["alice", "bob"] {
            add_user(db, name, name).await;
            add_member(db, "rchat", name, 0, 0, 1).await;
        }
        let dm: i64 =
            sqlx::query("INSERT INTO dms(user_a,user_b) VALUES('alice','bob') RETURNING id")
                .fetch_one(db)
                .await
                .expect("DM")
                .get(0);
        let channel = say(&state, (Some(cid), None, None), "alice", "Room").await;
        let direct = say(&state, (None, Some(dm), None), "alice", "Direct").await;
        sqlx::query(
            "INSERT INTO server_features(server,feature,enabled) VALUES('rchat','edits',0)",
        )
        .execute(db)
        .await
        .expect("server switch");
        assert_eq!(
            edit(&state, channel.id, "alice", "New room")
                .await
                .err()
                .expect("server off")
                .1,
            "Message edits are turned off in this server"
        );
        let before = edit(&state, direct.id, "alice", "New direct")
            .await
            .expect("DM remains open");
        set_switch(db, "edits", false).await;
        assert_eq!(
            edit(&state, direct.id, "alice", "Another change")
                .await
                .err()
                .expect("site off")
                .1,
            "Message edits are turned off on this site"
        );
        let saved = edit(&state, direct.id, "alice", "New direct")
            .await
            .expect("unchanged text");
        assert_eq!(saved.edited_at, before.edited_at);
        done(state, path).await;
    }

    #[tokio::test]
    async fn only_authors_edit_their_messages() {
        let (state, path) = temp_state("edit_author").await;
        let db = &state.db;
        let cid = general_id(db).await;
        for name in ["alice", "bob", "carol"] {
            add_user(db, name, name).await;
            add_member(db, "rchat", name, 0, 0, 1).await;
        }
        add_user(db, "nora", "nora").await;
        let hidden = add_channel(db, "hidden", "text").await;
        perm(db, hidden, "u:alice", 1).await;
        let note = say(&state, (Some(cid), None, None), "alice", "hello").await;
        let secret = say(&state, (Some(hidden), None, None), "alice", "psst").await;
        let status = |r: Result<Message, ApiError>| r.err().map(|ApiError(code, _, _)| code);
        assert_eq!(
            status(edit(&state, note.id, "bob", "hijack").await),
            Some(StatusCode::FORBIDDEN)
        );
        assert_eq!(
            status(edit(&state, note.id, "nora", "hijack").await),
            Some(StatusCode::FORBIDDEN),
            "a readable message of a server you are not in"
        );
        let missing = status(edit(&state, secret.id + 1000, "bob", "x").await);
        let unreadable = status(edit(&state, secret.id, "bob", "x").await);
        assert_eq!(missing, Some(StatusCode::NOT_FOUND));
        assert_eq!(
            unreadable, missing,
            "unreadable and unknown ids look the same"
        );
        let dm: i64 =
            sqlx::query("INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob') RETURNING id")
                .fetch_one(db)
                .await
                .expect("dm")
                .try_get(0)
                .expect("id");
        let mine = say(&state, (None, Some(dm), None), "alice", "dm text").await;
        assert_eq!(
            status(edit(&state, mine.id, "carol", "x").await),
            Some(StatusCode::NOT_FOUND)
        );
        assert_eq!(
            status(edit(&state, mine.id, "bob", "x").await),
            Some(StatusCode::FORBIDDEN)
        );
        let call: i64 = sqlx::query("INSERT INTO messages(dm_id, author, content, kind, created_at) VALUES($1, 'alice', '', 'call', 5) RETURNING id")
            .bind(dm)
            .fetch_one(db)
            .await
            .expect("call log")
            .try_get(0)
            .expect("id");
        assert_eq!(
            edit(&state, call, "alice", "not a call")
                .await
                .err()
                .map(|e| e.1),
            Some("Cannot edit this message".to_string())
        );
        sqlx::query("INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history) VALUES($1, 'u:alice', 1, 0, 1)")
            .bind(cid)
            .execute(db)
            .await
            .expect("no send");
        crate::api::test_util::restrict_ruled(db).await;
        assert_eq!(
            status(edit(&state, note.id, "alice", "muted").await),
            Some(StatusCode::FORBIDDEN),
            "editing needs the send permission"
        );
        let kept = load_message(db, note.id, Quotes::Skip)
            .await
            .expect("load")
            .expect("note");
        assert_eq!(kept.content, "hello");
        assert_eq!(kept.edited_at, None);
        done(state, path).await;
    }

    #[tokio::test]
    async fn edits_are_validated_like_new_messages() {
        let (state, path) = temp_state("edit_validate").await;
        let db = &state.db;
        crate::api::test_util::profanity_on(db).await;
        let cid = general_id(db).await;
        add_user(db, "alice", "alice").await;
        add_member(db, "rchat", "alice", 0, 0, 1).await;
        let note = say(&state, (Some(cid), None, None), "alice", "hello").await;
        let error = |r: Result<Message, ApiError>| r.err().map(|ApiError(code, e, _)| (code, e));
        assert_eq!(
            error(edit(&state, note.id, "alice", "  \n ").await),
            Some((StatusCode::BAD_REQUEST, "Message is empty".to_string()))
        );
        assert_eq!(
            error(
                edit(
                    &state,
                    note.id,
                    "alice",
                    &"a".repeat(state.limits.message_max_chars + 1)
                )
                .await
            )
            .map(|e| e.0),
            Some(StatusCode::BAD_REQUEST)
        );
        assert!(
            edit(
                &state,
                note.id,
                "alice",
                &"😀".repeat(state.limits.message_max_chars)
            )
            .await
            .is_ok()
        );
        assert_eq!(
            error(edit(&state, note.id, "alice", "well fuck").await),
            Some((
                StatusCode::BAD_REQUEST,
                "Content blocked by profanity filter".to_string()
            ))
        );
        add_media(db, "pic", Some("alice")).await;
        let pic = send_with(&state, cid, "alice", "caption".to_string(), Some("pic"))
            .await
            .expect("send with media")
            .0;
        let blank = edit(&state, pic.id, "alice", "")
            .await
            .expect("attachment stays");
        assert_eq!(blank.content, "");
        assert!(blank.media.is_some() && blank.edited_at.is_some());
        add_media(db, "pic2", Some("alice")).await;
        let gone = send_with(&state, cid, "alice", "caption".to_string(), Some("pic2"))
            .await
            .expect("send with media")
            .0;
        for removed in [1, 2] {
            sqlx::query("UPDATE messages SET media_removed = $1 WHERE id = $2")
                .bind(removed)
                .bind(gone.id)
                .execute(db)
                .await
                .expect("attachment removed");
            assert_eq!(
                error(edit(&state, gone.id, "alice", " ").await),
                Some((StatusCode::BAD_REQUEST, "Message is empty".to_string())),
                "a removed attachment counts as none"
            );
        }
        done(state, path).await;
    }

    #[tokio::test]
    async fn edits_and_sends_share_the_one_sqlite_writer() {
        let (state, path) = crate::api::test_util::temp_state_env(
            "edit_writer",
            // Keep the one-connection assertion while allowing bounded contention waiting.
            &[("DATABASE_ACQUIRE_TIMEOUT_SECS", "10")],
        )
        .await;
        let db = &state.db;
        assert_eq!(db.options().get_max_connections(), 1);
        let cid = general_id(db).await;
        for name in ["alice", "bob"] {
            add_user(db, name, name).await;
            add_member(db, "rchat", name, 0, 0, 1).await;
        }
        let mut posts = Vec::new();
        for n in 0..4 {
            posts.push(
                say(
                    &state,
                    (Some(cid), None, None),
                    "alice",
                    &format!("draft {n}"),
                )
                .await,
            );
        }
        let mut rx = state.hub.subscribe();
        let mut tasks = tokio::task::JoinSet::new();
        for (n, post) in posts.iter().enumerate() {
            let (editor, id) = (state.clone(), post.id);
            tasks.spawn(async move {
                edit_message(
                    State(editor),
                    Path(id),
                    Authed(mem_user("alice", true)),
                    Json(EditReq {
                        content: Some(format!("final {n} https://example.com/{n}")),
                        media_alt: None,
                        embeds: None,
                        embeds_hidden: None,
                        e2ee: None,
                    }),
                )
                .await
                .map(|Json(m)| m.content)
                .map_err(|ApiError(code, text, _)| (code, text))
            });
            let sender = state.clone();
            tasks.spawn(async move {
                say_to(
                    &sender,
                    (Some(cid), None, None),
                    "bob",
                    "meanwhile",
                    None,
                    true,
                )
                .await
                .map(|m| m.content)
                .map_err(|ApiError(code, text, _)| (code, text))
            });
        }
        while let Some(done) = tasks.join_next().await {
            done.expect("task").expect("written");
        }
        let updates = std::iter::from_fn(|| rx.try_recv().ok())
            .filter(|ev| matches!(ev, WsEvent::MessageUpdated { .. }))
            .count();
        assert_eq!(updates, posts.len(), "every edit reaches the viewers");
        done(state, path).await;
    }

    #[tokio::test]
    async fn edits_reach_viewers_without_pinging() {
        let (state, path) = temp_state("edit_events").await;
        let db = &state.db;
        let cid = general_id(db).await;
        for name in ["alice", "bob"] {
            add_user(db, name, name).await;
            add_member(db, "rchat", name, 0, 0, 1).await;
        }
        let asked = say(&state, (Some(cid), None, None), "bob", "lunch?").await;
        let answer = say_to(
            &state,
            (Some(cid), None, None),
            "alice",
            "sure",
            Some(asked.id),
            true,
        )
        .await
        .expect("reply");
        let mut rx = state.hub.subscribe();
        let before = now();
        let edited = edit(&state, answer.id, "alice", "sure @bob, noon")
            .await
            .expect("edit");
        assert_eq!(edited.content, "sure @bob, noon");
        assert!(edited.edited_at.is_some_and(|t| t >= before));
        let quote = edited.reply_to.clone().expect("quote kept");
        assert_eq!(quote.id, asked.id);
        assert_eq!(quote.content, "lunch?");
        let events = edits(&mut rx);
        assert_eq!(events.len(), 1, "one update, no ping");
        let WsEvent::MessageUpdated {
            server,
            channel_id,
            update: Updated::Stub(stub),
            dm_users,
        } = &events[0]
        else {
            panic!("not an edit stub");
        };
        assert_eq!(server.as_deref(), Some("rchat"));
        assert_eq!(*channel_id, Some(cid));
        assert!(dm_users.is_empty());
        assert_eq!(stub.id, answer.id);
        assert_eq!(stub.thread_root_id, None);
        assert_eq!(stub.edited_at, edited.edited_at);
        assert!(stub.stub);
        let json = serde_json::to_string(&events[0]).expect("json");
        for leak in ["lunch?", "noon", "alice", "\"message\"", "content"] {
            assert!(!json.contains(leak), "{leak} in {json}");
        }
        assert!(json.contains("\"stub\":true"), "{json}");
        let reposted = crate::ws::current(&state, events[0].clone())
            .await
            .expect("repost");
        assert!(matches!(
            reposted,
            WsEvent::MessageUpdated { update: Updated::Stub(s), .. }
                if s.id == answer.id && s.edited_at == edited.edited_at
        ));
        assert_eq!(
            ping_rows(db, "bob").await.len(),
            1,
            "only the reply ping, nothing from the edit"
        );
        let same = edit(&state, answer.id, "alice", "sure @bob, noon")
            .await
            .expect("same text");
        assert_eq!(same.edited_at, edited.edited_at);
        assert!(edits(&mut rx).is_empty(), "no change, no event");
        let listed = list(&state, cid, Some("bob")).await.expect("list");
        let row = listed.iter().find(|m| m.id == answer.id).expect("listed");
        assert_eq!(row.edited_at, edited.edited_at);
        assert_eq!(row.content, "sure @bob, noon");
        assert_eq!(row.reply_to.as_ref().map(|q| q.id), Some(asked.id));
        let thread = say(&state, (None, None, Some(asked.id)), "alice", "in thread").await;
        edit(&state, thread.id, "alice", "in the thread")
            .await
            .expect("thread edit");
        let events = edits(&mut rx);
        assert!(matches!(
            events.as_slice(),
            [WsEvent::MessageUpdated { server: Some(s), channel_id: Some(c), update: Updated::Stub(stub), .. }]
                if s == "rchat" && *c == cid && stub.id == thread.id && stub.thread_root_id == Some(asked.id)
        ));
        let dm: i64 =
            sqlx::query("INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob') RETURNING id")
                .fetch_one(db)
                .await
                .expect("dm")
                .try_get(0)
                .expect("id");
        let mine = say(&state, (None, Some(dm), None), "alice", "dm text").await;
        edit(&state, mine.id, "alice", "dm text!")
            .await
            .expect("dm edit");
        let events = edits(&mut rx);
        assert!(matches!(
            events.as_slice(),
            [WsEvent::MessageUpdated { server: None, channel_id: None, update: Updated::Full { message }, dm_users }]
                if dm_users.len() == 2 && dm_users.iter().any(|u| u == "bob") && message.content == "dm text!"
        ));
        let reposted = crate::ws::current(&state, events[0].clone())
            .await
            .expect("repost");
        assert!(matches!(
            reposted,
            WsEvent::MessageUpdated { update: Updated::Full { message }, dm_users, .. }
                if message.content == "dm text!" && dm_users.len() == 2
        ));
        done(state, path).await;
    }

    #[tokio::test]
    async fn a_member_who_joins_again_reads_what_they_wrote_before() {
        let (state, path) = temp_state("history_own").await;
        let db = &state.db;
        let cid = general_id(db).await;
        for name in ["alice", "bob", "dave"] {
            add_user(db, name, name).await;
            add_member(db, "rchat", name, 0, 0, 1).await;
        }
        let joined = now() - 1000;
        let theirs = say(&state, (Some(cid), None, None), "alice", "alice early").await;
        let own = say(&state, (Some(cid), None, None), "dave", "dave early").await;
        let own_reply = say(&state, (None, None, Some(own.id)), "dave", "dave detail").await;
        let their_reply = say(&state, (None, None, Some(own.id)), "alice", "alice detail").await;
        let under_theirs = say(&state, (None, None, Some(theirs.id)), "dave", "dave aside").await;
        for id in [
            theirs.id,
            own.id,
            own_reply.id,
            their_reply.id,
            under_theirs.id,
        ] {
            sqlx::query("UPDATE messages SET created_at = $1, pinned_at = $2 WHERE id = $3")
                .bind(joined - 500)
                .bind((joined - 400) * 1000)
                .bind(id)
                .execute(db)
                .await
                .expect("backdate and pin");
        }
        let history = rchat_perms::masks::HISTORY as i64;
        let Json(set) = crate::api::servers::set_everyone_perms(
            State(state.clone()),
            Authed(mem_user("root", true)),
            Path("rchat".to_string()),
            Json(serde_json::from_value(serde_json::json!({"perms": 0, "mask": history})).unwrap()),
        )
        .await
        .expect("history from when they joined");
        assert_eq!(set.everyone_perms & history, 0);
        sqlx::query(
            "UPDATE members SET joined_at = $1 WHERE server = 'rchat' AND username = 'dave'",
        )
        .bind(joined)
        .execute(db)
        .await
        .expect("dave joined again");
        let late = say_to(
            &state,
            (Some(cid), None, None),
            "bob",
            "to dave",
            Some(own.id),
            false,
        )
        .await
        .expect("late");
        let late_theirs = say_to(
            &state,
            (Some(cid), None, None),
            "bob",
            "to alice",
            Some(theirs.id),
            false,
        )
        .await
        .expect("late quote");
        for id in [late.id, late_theirs.id] {
            sqlx::query("UPDATE messages SET created_at = $1 WHERE id = $2")
                .bind(joined + 500)
                .bind(id)
                .execute(db)
                .await
                .expect("a while ago");
        }
        let all = PageQuery {
            before: None,
            after: None,
            around: None,
            limit: Some(50),
        };
        let dave = mem_user("dave", false);
        let listed = channel_messages(
            State(state.clone()),
            MaybeAuthed(Some(dave.clone())),
            HeaderMap::new(),
            Path(cid),
            Query(all),
        )
        .await
        .expect("dave reads")
        .0;
        assert_eq!(
            listed.iter().map(|m| m.id).collect::<Vec<_>>(),
            vec![own.id, late.id, late_theirs.id],
            "their own early message stays, another member's does not"
        );
        let quote = |id: i64| {
            listed
                .iter()
                .find(|m| m.id == id)
                .and_then(|m| m.reply_to.as_ref())
                .map(|q| q.deleted)
        };
        assert_eq!(quote(late.id), Some(false), "a quote of their own message");
        assert_eq!(quote(late_theirs.id), Some(true), "a quote from before");
        let thread = thread_messages(
            State(state.clone()),
            MaybeAuthed(Some(dave.clone())),
            HeaderMap::new(),
            Path(own.id),
            Query(all),
        )
        .await
        .expect("their own thread")
        .0;
        assert_eq!(
            thread.iter().map(|m| m.id).collect::<Vec<_>>(),
            vec![own_reply.id]
        );
        let closed = thread_messages(
            State(state.clone()),
            MaybeAuthed(Some(dave.clone())),
            HeaderMap::new(),
            Path(theirs.id),
            Query(all),
        )
        .await;
        assert!(matches!(closed, Err(ApiError(StatusCode::NOT_FOUND, _, _))));
        let proof = Proof::none();
        for (id, readable) in [
            (own.id, true),
            (own_reply.id, true),
            (under_theirs.id, true),
            (theirs.id, false),
            (their_reply.id, false),
            (late.id, true),
        ] {
            let found = resolve_message(db, id, Some(&dave), &proof).await;
            assert_eq!(found.is_ok(), readable, "message {id}");
        }
        let channel = resolve_channel(db, cid, Some(&dave), &proof)
            .await
            .expect("channel");
        let floor = channel.history_floor(db).await.expect("floor");
        assert_eq!(floor.since(), Some(joined));
        let pins = pinned_messages(None, db, Pinned::Channel(channel.key()), &floor, 50)
            .await
            .expect("pins");
        assert_eq!(pins.iter().map(|m| m.id).collect::<Vec<_>>(), vec![own.id]);
        let bob = resolve_channel(db, cid, Some(&mem_user("bob", false)), &proof)
            .await
            .expect("bob");
        let since = bob.history_floor(db).await.expect("bob's floor").since();
        assert_eq!(since, Some(1), "nobody reads earlier messages of others");
        crate::api::test_util::site_sets(&state, serde_json::json!({"guests_enabled": true})).await;
        let guest = channel_messages(
            State(state.clone()),
            MaybeAuthed(None),
            HeaderMap::new(),
            Path(cid),
            Query(all),
        )
        .await
        .expect("a visitor reads")
        .0;
        assert!(
            guest.is_empty(),
            "a visitor gets only what is said from now"
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn edits_of_old_messages_tell_no_history_viewers_nothing() {
        let (state, path) = temp_state("edit_no_history").await;
        let db = &state.db;
        let cid = general_id(db).await;
        for name in ["alice", "bob"] {
            add_user(db, name, name).await;
            add_member(db, "rchat", name, 0, 0, 1).await;
        }
        let joined = now() - 1000;
        let early = say(&state, (Some(cid), None, None), "alice", "early plan").await;
        let early_reply = say(
            &state,
            (None, None, Some(early.id)),
            "alice",
            "early detail",
        )
        .await;
        for id in [early.id, early_reply.id] {
            sqlx::query("UPDATE messages SET created_at = $1 WHERE id = $2")
                .bind(joined - 500)
                .bind(id)
                .execute(db)
                .await
                .expect("backdate");
        }
        add_user(db, "dave", "dave").await;
        add_member(db, "rchat", "dave", 0, 0, joined).await;
        sqlx::query("INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history) VALUES($1, 'u:dave', 1, 1, 0)")
            .bind(cid)
            .execute(db)
            .await
            .expect("no history");
        crate::api::test_util::restrict_ruled(db).await;
        perm(db, cid, "u:alice", 1).await;
        perm(db, cid, "u:bob", 1).await;
        let late = say(&state, (Some(cid), None, None), "bob", "after dave").await;
        let mut rx = state.hub.subscribe();
        edit(
            &state,
            early.id,
            "alice",
            "secret new plan https://edit.example/x",
        )
        .await
        .map(|_| ())
        .expect("edit");
        edit(&state, early_reply.id, "alice", "secret new detail")
            .await
            .expect("thread edit");
        let events = edits(&mut rx);
        assert_eq!(events.len(), 2);
        for (ev, id, root) in [
            (&events[0], early.id, None),
            (&events[1], early_reply.id, Some(early.id)),
        ] {
            assert!(matches!(
                ev,
                WsEvent::MessageUpdated { server: Some(s), channel_id: Some(c), update: Updated::Stub(stub), .. }
                    if s == "rchat" && *c == cid && stub.id == id && stub.thread_root_id == root
            ));
            let json = serde_json::to_string(ev).expect("json");
            for leak in [
                "secret",
                "early",
                "edit.example",
                "alice",
                "content",
                "author",
            ] {
                assert!(!json.contains(leak), "{leak} in {json}");
            }
        }
        let page = |id: i64| PageQuery {
            before: None,
            after: None,
            around: Some(id),
            limit: Some(1),
        };
        let reread = |user: &'static str, id: i64| {
            channel_messages(
                State(state.clone()),
                MaybeAuthed(Some(mem_user(user, false))),
                HeaderMap::new(),
                Path(cid),
                Query(page(id)),
            )
        };
        let hidden = reread("dave", early.id).await.expect("dave").0;
        assert!(hidden.iter().all(|m| m.id != early.id));
        assert_eq!(
            hidden.iter().map(|m| m.id).collect::<Vec<_>>(),
            vec![late.id]
        );
        let thread = thread_messages(
            State(state.clone()),
            MaybeAuthed(Some(mem_user("dave", false))),
            HeaderMap::new(),
            Path(early.id),
            Query(page(early_reply.id)),
        )
        .await;
        assert!(matches!(thread, Err(ApiError(StatusCode::NOT_FOUND, _, _))));
        let shown = reread("bob", early.id).await.expect("bob").0;
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].id, early.id);
        assert_eq!(shown[0].content, "secret new plan https://edit.example/x");
        assert!(shown[0].edited_at.is_some());
        let shown = thread_messages(
            State(state.clone()),
            MaybeAuthed(Some(mem_user("bob", false))),
            HeaderMap::new(),
            Path(early.id),
            Query(page(early_reply.id)),
        )
        .await
        .expect("bob thread")
        .0;
        assert_eq!(shown[0].id, early_reply.id);
        assert_eq!(shown[0].content, "secret new detail");
        done(state, path).await;
    }

    #[tokio::test]
    async fn stored_previews_of_spoilered_links_are_not_served() {
        let (state, path) = temp_state("spoiler_embeds").await;
        let db = &state.db;
        let cid = general_id(db).await;
        add_user(db, "alice", "alice").await;
        add_member(db, "rchat", "alice", 0, 0, 1).await;
        let note = say(
            &state,
            (Some(cid), None, None),
            "alice",
            "||see https://hidden.example/a|| ||https://bare.example|| ||https://Mixed.Example/p|| ||https://dl.example/f.zip?sig=abc&exp=9|| and https://open.example/b",
        )
        .await;
        for (ord, url) in [
            (0, "https://hidden.example/a"),
            (1, "https://open.example/b"),
            (2, "https://bare.example/"),
            (3, "https://mixed.example/p"),
            (4, "https://dl.example/f.zip?exp=9"),
            (5, "https://elsewhere.example/"),
        ] {
            sqlx::query("INSERT INTO embeds(url, title, fetched_at) VALUES($1, 'T', $2)")
                .bind(url)
                .bind(now())
                .execute(db)
                .await
                .expect("cached preview");
            sqlx::query("INSERT INTO message_embeds(message_id, ord, url, banner_removed, removed) VALUES($1, $2, $3, 0, 0)")
                .bind(note.id)
                .bind(ord)
                .bind(url)
                .execute(db)
                .await
                .expect("stored by an older build");
        }
        let listed = list(&state, cid, Some("alice")).await.expect("list");
        let row = listed.iter().find(|m| m.id == note.id).expect("listed");
        let urls: Vec<&str> = row.embeds.iter().map(|e| e.url.as_str()).collect();
        assert_eq!(
            urls,
            ["https://open.example/b", "https://elsewhere.example/"]
        );
        crate::api::test_util::done(state, path).await;
    }

    #[tokio::test]
    async fn edits_replace_link_previews_when_links_change() {
        let (state, path) = temp_state("edit_embeds").await;
        let db = &state.db;
        let cid = general_id(db).await;
        add_user(db, "alice", "alice").await;
        add_member(db, "rchat", "alice", 0, 0, 1).await;
        for (url, title) in [
            ("https://old.example/a", "Old"),
            ("https://new.example/b", "New"),
        ] {
            sqlx::query("INSERT INTO embeds(url, title, fetched_at) VALUES($1, $2, $3)")
                .bind(url)
                .bind(title)
                .bind(now())
                .execute(db)
                .await
                .expect("cached preview");
        }
        let mut initial = state.hub.subscribe();
        let note = say(
            &state,
            (Some(cid), None, None),
            "alice",
            "see https://old.example/a",
        )
        .await;
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if matches!(initial.recv().await.expect("preview event"), WsEvent::EmbedsResolved { message_id, .. } if message_id == note.id) {
                    break;
                }
            }
        }).await.expect("the first link has its cached preview");
        let hidden = sqlx::query(
            "UPDATE message_embeds SET banner_removed = 1 WHERE message_id = $1 AND ord = 0",
        )
        .bind(note.id)
        .execute(db)
        .await
        .expect("hide the image");
        assert_eq!(hidden.rows_affected(), 1);
        let titles = |m: &Message| m.embeds.iter().map(|e| e.title.clone()).collect::<Vec<_>>();
        let same = edit(&state, note.id, "alice", "look https://old.example/a")
            .await
            .expect("same link");
        assert_eq!(titles(&same), vec![Some("Old".to_string())]);
        assert!(
            same.embeds[0].banner_removed,
            "a kept preview keeps its state"
        );
        let mut rx = state.hub.subscribe();
        let moved = edit(&state, note.id, "alice", "now https://new.example/b")
            .await
            .expect("new link");
        assert!(
            titles(&moved).iter().all(|t| t.as_deref() == Some("New")),
            "old previews are removed"
        );
        let mut stubs = 0;
        let resolved = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                match rx.recv().await {
                    Ok(WsEvent::EmbedsResolved { message_id, .. }) if message_id == note.id => {
                        panic!("previews of an edited channel message travel as a stub")
                    }
                    Ok(WsEvent::MessageUpdated {
                        server,
                        channel_id,
                        update: Updated::Stub(stub),
                        ..
                    }) if stub.id == note.id => {
                        stubs += 1;
                        if stubs == 2 {
                            break (server, channel_id, stub);
                        }
                    }
                    Ok(_) => continue,
                    Err(e) => panic!("{e}"),
                }
            }
        })
        .await
        .expect("a second stub once the new previews are stored");
        assert_eq!(resolved.0.as_deref(), Some("rchat"));
        assert_eq!(resolved.1, Some(cid));
        assert_eq!(resolved.2.edited_at, moved.edited_at);
        let listed = list(&state, cid, Some("alice")).await.expect("list");
        let row = listed.iter().find(|m| m.id == note.id).expect("listed");
        assert_eq!(titles(row), vec![Some("New".to_string())]);
        assert!(!row.embeds[0].banner_removed);
        sqlx::query("UPDATE messages SET content = 'gone' WHERE id = $1")
            .bind(note.id)
            .execute(db)
            .await
            .expect("edited behind the job");
        sqlx::query("DELETE FROM message_embeds WHERE message_id = $1")
            .bind(note.id)
            .execute(db)
            .await
            .expect("clear");
        embeds::spawn_unfurl(
            &state,
            Some("rchat".to_string()),
            Some(cid),
            None,
            None,
            (note.id, "now https://new.example/b"),
            None,
        );
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert_eq!(
            list(&state, cid, Some("alice"))
                .await
                .expect("list")
                .iter()
                .find(|m| m.id == note.id)
                .map(|m| m.embeds.len()),
            Some(0),
            "a job for links the message no longer has stores nothing"
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn spoilered_links_get_no_previews_and_edits_reevaluate() {
        let (state, path) = temp_state("spoiler_embeds").await;
        let db = &state.db;
        let cid = general_id(db).await;
        add_user(db, "alice", "alice").await;
        add_member(db, "rchat", "alice", 0, 0, 1).await;
        sqlx::query(
            "INSERT INTO embeds(url, title, fetched_at) VALUES('https://old.example/a', 'Old', $1)",
        )
        .bind(now())
        .execute(db)
        .await
        .expect("cached preview");
        let note = say(
            &state,
            (Some(cid), None, None),
            "alice",
            "see ||https://old.example/a||",
        )
        .await;
        let embeds_of = |state: AppState| async move {
            list(&state, cid, Some("alice"))
                .await
                .expect("list")
                .into_iter()
                .find(|m| m.id == note.id)
                .map(|m| m.embeds.len())
        };
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert_eq!(embeds_of(state.clone()).await, Some(0), "never fetched");
        edit(&state, note.id, "alice", "see https://old.example/a")
            .await
            .expect("out of the spoiler");
        let mut shown = Some(0);
        for _ in 0..50 {
            shown = embeds_of(state.clone()).await;
            if shown == Some(1) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        assert_eq!(shown, Some(1), "a link out of the spoiler gets its preview");
        let hidden = edit(&state, note.id, "alice", "see || https://old.example/a ||")
            .await
            .expect("into a spoiler");
        assert!(
            hidden.embeds.is_empty(),
            "the preview is dropped with the edit"
        );
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert_eq!(
            embeds_of(state.clone()).await,
            Some(0),
            "and not fetched again"
        );
        done(state, path).await;
    }

    async fn forward(
        state: &AppState,
        to: (Option<i64>, Option<i64>, Option<i64>),
        author: &str,
        source: i64,
    ) -> Result<Message, ApiError> {
        forward_as(state, to, mem_user(author, false), source, None).await
    }

    async fn forward_as(
        state: &AppState,
        to: (Option<i64>, Option<i64>, Option<i64>),
        author: User,
        source: i64,
        show_source: Option<bool>,
    ) -> Result<Message, ApiError> {
        let req = SendReq {
            content: "ignored".to_string(),
            media_id: None,
            media_spoiler: None,
            media_alt: None,
            p2p: None,
            reply_to: Some(source),
            mention_reply: true,
            forward_of: Some(source),
            show_source,
            include_attachments: None,
            poll: None,
            embeds: Vec::new(),
            no_previews: false,
            e2ee: None,
            expires_in: None,
        };
        let user = Authed(author);
        let sent = match to {
            (Some(cid), _, _) => {
                send_channel_message(State(state.clone()), Path(cid), user, Json(req)).await
            }
            (_, Some(dm), _) => {
                send_dm_message(State(state.clone()), Path(dm), user, Json(req)).await
            }
            (_, _, Some(root)) => {
                send_thread_message(State(state.clone()), Path(root), user, Json(req)).await
            }
            (None, None, None) => panic!("no target"),
        };
        sent.map(|r| r.0)
    }

    async fn locate(
        state: &AppState,
        user: Option<&str>,
        id: i64,
    ) -> Result<MessageLocation, ApiError> {
        message_location(
            State(state.clone()),
            MaybeAuthed(user.map(|name| mem_user(name, false))),
            HeaderMap::new(),
            Path(id),
        )
        .await
        .map(|r| r.0)
    }

    #[tokio::test]
    async fn forwarded_copies_name_the_current_label_of_their_origin() {
        let (state, path) = temp_state("forward_origin_label").await;
        let db = &state.db;
        let cid = general_id(db).await;
        add_user(db, "alice", "Alice").await;
        add_member(db, "rchat", "alice", 0, 0, 1).await;
        let proofs = add_channel(db, "proofs", "text").await;
        let source = post(db, proofs, "alice", "Amber folio", 1).await;
        let copy = forward(&state, (Some(cid), None, None), "alice", source)
            .await
            .expect("forward");
        let sent = copy.forward.as_ref().expect("forward ref");
        assert_eq!(
            (sent.origin_channel_id, sent.origin_sensitive),
            (Some(proofs), false)
        );
        sqlx::query("UPDATE channels SET sensitive = 1 WHERE id = $1")
            .bind(proofs)
            .execute(db)
            .await
            .expect("label");
        let answer = say_to(
            &state,
            (Some(cid), None, None),
            "alice",
            "about that",
            Some(copy.id),
            false,
        )
        .await
        .expect("reply");
        let read = list(&state, cid, Some("alice")).await.expect("history");
        let quoted = read
            .iter()
            .find(|m| m.id == answer.id)
            .and_then(|m| m.reply_to.as_ref())
            .and_then(|q| q.forward.as_ref())
            .expect("quoted copy");
        assert_eq!(
            (quoted.origin_channel_id, quoted.origin_sensitive),
            (Some(proofs), true)
        );
        let read = read
            .iter()
            .find(|m| m.id == copy.id)
            .and_then(|m| m.forward.as_ref())
            .expect("copy");
        assert!(read.origin_sensitive);
        let located = locate(&state, Some("alice"), copy.id)
            .await
            .expect("location")
            .forward
            .expect("location forward");
        assert_eq!(
            (
                located.source_id,
                located.origin_channel_id,
                located.origin_sensitive
            ),
            (source, Some(proofs), true)
        );
        let original = locate(&state, Some("alice"), source).await.expect("source");
        assert!(original.forward.is_none());
        let again = forward(&state, (Some(cid), None, None), "alice", source)
            .await
            .expect("forward again");
        assert!(again.forward.expect("ref").origin_sensitive);
        done(state, path).await;
    }

    async fn server_with_lobby(db: &Db, name: &str, display: &str, password: Option<&str>) -> i64 {
        sqlx::query("INSERT INTO servers(name, display_name, creator, password_hash, created_at) VALUES($1, $2, 'alice', $3, 0)")
            .bind(name)
            .bind(display)
            .bind(password)
            .execute(db)
            .await
            .expect("server");
        server_channel(db, name, "lobby", false).await
    }

    async fn server_channel(db: &Db, server: &str, name: &str, restricted: bool) -> i64 {
        sqlx::query("INSERT INTO channels(server, name, restrict_view, created_at) VALUES($1, $2, $3, 0) RETURNING id")
            .bind(server)
            .bind(name)
            .bind(i64::from(restricted))
            .fetch_one(db)
            .await
            .expect("channel")
            .try_get(0)
            .expect("id")
    }

    type Named = (
        Option<String>,
        bool,
        Option<String>,
        Option<i64>,
        Option<String>,
        Option<String>,
    );

    fn named(m: &Message) -> Named {
        let ForwardRef {
            post_title: _,
            author: _,
            created_at: _,
            source_id: _,
            origin,
            origin_dm,
            origin_channel,
            origin_channel_id,
            origin_sensitive: _,
            origin_server,
            origin_server_channel,
            dropped: _,
        } = m.forward.clone().expect("forward ref");
        (
            origin,
            origin_dm,
            origin_channel,
            origin_channel_id,
            origin_server,
            origin_server_channel,
        )
    }

    fn name(s: &str) -> Option<String> {
        Some(s.to_string())
    }

    const NAMES_NOTHING: Named = (None, false, None, None, None, None);

    #[tokio::test]
    async fn forward_source_names_a_private_server_only_when_asked() {
        let (state, path) = temp_state("forward_source_private").await;
        let db = &state.db;
        let cid = general_id(db).await;
        for user in ["alice", "bob"] {
            add_user(db, user, &user.to_uppercase()).await;
            add_member(db, "rchat", user, 0, 0, 1).await;
        }
        let lobby = server_with_lobby(db, "vault", "Vault", Some("x")).await;
        add_member(db, "vault", "alice", 0, 0, 1).await;
        let dm: i64 =
            sqlx::query("INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob') RETURNING id")
                .fetch_one(db)
                .await
                .expect("dm")
                .try_get(0)
                .expect("id");
        let source = post(db, lobby, "alice", "amber folio", 1).await;
        let alice = || mem_user("alice", false);
        for to in [(Some(cid), None, None), (None, Some(dm), None)] {
            for show in [None, Some(false)] {
                let copy = forward_as(&state, to, alice(), source, show)
                    .await
                    .expect("forward");
                assert_eq!(named(&copy), NAMES_NOTHING, "{show:?}");
                assert!(
                    !serde_json::to_string(&copy)
                        .expect("json")
                        .contains("Vault"),
                    "{show:?}"
                );
            }
            let shown = forward_as(&state, to, alice(), source, Some(true))
                .await
                .expect("forward");
            assert_eq!(
                named(&shown),
                (
                    name("Vault"),
                    false,
                    None,
                    None,
                    name("Vault"),
                    name("lobby")
                )
            );
            assert_eq!(shown.forward.as_ref().map(|f| f.source_id), Some(source));
        }
        let listed = list(&state, cid, Some("bob")).await.expect("list");
        let mut read: Vec<Named> = listed
            .iter()
            .filter(|m| m.forward.is_some())
            .map(named)
            .collect();
        read.sort();
        assert_eq!(
            read,
            vec![
                NAMES_NOTHING,
                NAMES_NOTHING,
                (
                    name("Vault"),
                    false,
                    None,
                    None,
                    name("Vault"),
                    name("lobby")
                )
            ]
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn forward_source_never_names_restricted_channels() {
        let (state, path) = temp_state("forward_source_restricted").await;
        let db = &state.db;
        let cid = general_id(db).await;
        add_user(db, "alice", "Alice").await;
        add_member(db, "rchat", "alice", 0, 0, 1).await;
        server_with_lobby(db, "vault", "Vault", Some("x")).await;
        add_member(db, "vault", "alice", 0, 0, 1).await;
        let hushroom = server_channel(db, "vault", "hushroom", true).await;
        perm(db, hushroom, "u:alice", 1).await;
        let modnook = server_channel(db, "vault", "modnook", false).await;
        perm(db, modnook, "u:alice", 1).await;
        let secretden = add_channel(db, "secretden", "text").await;
        perm(db, secretden, "u:alice", 1).await;
        for (channel, server) in [
            (hushroom, "Vault"),
            (modnook, "Vault"),
            (secretden, "RChat"),
        ] {
            let source = post(db, channel, "alice", "amber folio", 1).await;
            for show in [None, Some(true)] {
                let copy = forward_as(
                    &state,
                    (Some(cid), None, None),
                    mem_user("alice", false),
                    source,
                    show,
                )
                .await
                .expect("forward");
                let json = serde_json::to_string(&copy).expect("json");
                for hidden in ["hushroom", "modnook", "secretden"] {
                    assert!(!json.contains(hidden), "{hidden} in {json}");
                }
                let expected = match (show, server) {
                    (None, "Vault") => NAMES_NOTHING,
                    (_, _) => (name(server), false, None, None, name(server), None),
                };
                assert_eq!(named(&copy), expected, "{server} {show:?}");
            }
        }
        done(state, path).await;
    }

    #[tokio::test]
    async fn forward_source_off_names_nothing_and_location_answers_readers() {
        let (state, path) = temp_state("forward_source_off").await;
        let db = &state.db;
        let cid = general_id(db).await;
        for user in ["alice", "bob", "carol"] {
            add_user(db, user, &user.to_uppercase()).await;
            add_member(db, "rchat", user, 0, 0, 1).await;
        }
        let lobby = server_with_lobby(db, "vault", "Vault", Some("x")).await;
        add_member(db, "vault", "alice", 0, 0, 1).await;
        let dm: i64 =
            sqlx::query("INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob') RETURNING id")
                .fetch_one(db)
                .await
                .expect("dm")
                .try_get(0)
                .expect("id");
        let general = (Some(cid), None, None);
        let here = say(&state, general, "bob", "amber folio").await;
        let away = post(db, lobby, "alice", "vault talk", 2).await;
        for (source, readers, outsiders) in [
            (here.id, vec!["bob", "carol"], vec![]),
            (away, vec!["alice"], vec!["bob", "carol"]),
        ] {
            let copy = forward_as(
                &state,
                general,
                mem_user("alice", false),
                source,
                Some(false),
            )
            .await
            .expect("forward");
            assert_eq!(named(&copy), NAMES_NOTHING);
            let found = copy.forward.as_ref().map(|f| f.source_id).expect("source");
            assert_eq!(found, source);
            for reader in readers {
                let at = locate(&state, Some(reader), found).await.expect("readable");
                assert_eq!(at.id, source);
                assert!(at.channel_id.is_some());
            }
            for outsider in outsiders {
                let refused = locate(&state, Some(outsider), found)
                    .await
                    .err()
                    .map(|ApiError(c, m, _)| (c, m));
                assert_eq!(
                    refused,
                    Some((StatusCode::NOT_FOUND, "Not found".to_string())),
                    "{outsider}"
                );
            }
        }
        let secret = say(&state, (None, Some(dm), None), "bob", "dm talk").await;
        let copy = forward_as(
            &state,
            general,
            mem_user("alice", false),
            secret.id,
            Some(false),
        )
        .await
        .expect("forward");
        assert_eq!(
            named(&copy),
            (name("Direct message"), true, None, None, None, None),
            "a direct message is always named as one"
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn staff_reads_forward_with_the_default_source() {
        let (state, path) = temp_state("forward_source_staff").await;
        let db = &state.db;
        let cid = general_id(db).await;
        for user in ["alice", "root"] {
            add_user(db, user, &user.to_uppercase()).await;
            add_member(db, "rchat", user, 0, 0, 1).await;
        }
        let lobby = server_with_lobby(db, "vault", "Vault", Some("x")).await;
        add_member(db, "vault", "alice", 0, 0, 1).await;
        let open = server_with_lobby(db, "pub", "Pub Hall", None).await;
        let hidden = post(db, lobby, "alice", "vault talk", 1).await;
        let public = post(db, open, "alice", "pub talk", 2).await;
        let root = || mem_user("root", true);
        let general = (Some(cid), None, None);
        let copy = forward_as(&state, general, root(), hidden, Some(true))
            .await
            .expect("staff reads it");
        assert_eq!(named(&copy), NAMES_NOTHING);
        assert!(
            !serde_json::to_string(&copy)
                .expect("json")
                .contains("Vault")
        );
        let copy = forward_as(&state, general, root(), public, Some(true))
            .await
            .expect("anyone reads it");
        assert_eq!(
            named(&copy),
            (
                name("Pub Hall"),
                false,
                None,
                None,
                name("Pub Hall"),
                name("lobby")
            )
        );
        done(state, path).await;
    }

    async fn place_of(
        state: &AppState,
        user: Option<User>,
        id: i64,
    ) -> Result<MessagePlace, ApiError> {
        let found = message_lookup(
            State(state.clone()),
            MaybeAuthed(user),
            HeaderMap::new(),
            Path(id),
            Query(LocationQuery {
                preview: Some(false),
            }),
        )
        .await?
        .0;
        match found {
            LocationResult::Place(place) => Ok(place),
            LocationResult::Preview(_) => panic!("a preview"),
        }
    }

    #[tokio::test]
    async fn locations_say_what_a_shown_source_would_name() {
        let (state, path) = temp_state("forward_source_location").await;
        let db = &state.db;
        for user in ["alice", "bob", "carol", "root"] {
            add_user(db, user, &user.to_uppercase()).await;
        }
        let lobby = server_with_lobby(db, "vault", "Vault", Some("x")).await;
        for user in ["alice", "carol"] {
            add_member(db, "vault", user, 0, 0, 1).await;
        }
        let modnook = server_channel(db, "vault", "modnook", false).await;
        perm(db, modnook, "u:alice", 1).await;
        perm(db, modnook, "u:carol", 0).await;
        let open = post(db, lobby, "alice", "vault talk", 1).await;
        let denied = post(db, modnook, "alice", "mods talk", 2).await;
        let dm: i64 =
            sqlx::query("INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob') RETURNING id")
                .fetch_one(db)
                .await
                .expect("dm")
                .try_get(0)
                .expect("id");
        let direct = say(&state, (None, Some(dm), None), "bob", "dm talk").await;
        let alice = || Some(mem_user("alice", false));
        let shown =
            |place: MessagePlace| serde_json::to_value(place).expect("json")["shown"].clone();
        assert_eq!(
            shown(place_of(&state, alice(), open).await.expect("lobby")),
            serde_json::json!({"server": "Vault", "channel": "lobby"})
        );
        assert_eq!(
            shown(place_of(&state, alice(), denied).await.expect("modnook")),
            serde_json::json!({"server": "Vault"}),
            "a channel some members may not see names only its server"
        );
        assert_eq!(
            shown(place_of(&state, alice(), direct.id).await.expect("dm")),
            serde_json::Value::Null
        );
        let staff = place_of(&state, Some(mem_user("root", true)), open)
            .await
            .expect("staff reads it");
        assert_eq!(staff.channel_id, Some(lobby));
        assert_eq!(
            shown(staff),
            serde_json::Value::Null,
            "staff reads name nothing"
        );
        let refused = |r: Result<MessagePlace, ApiError>| r.err().map(|ApiError(c, m, _)| (c, m));
        let missing = refused(place_of(&state, alice(), 999_999).await);
        assert_eq!(
            missing,
            Some((StatusCode::NOT_FOUND, "Not found".to_string()))
        );
        assert_eq!(
            refused(place_of(&state, Some(mem_user("bob", false)), open).await),
            missing
        );
        assert_eq!(
            refused(place_of(&state, Some(mem_user("carol", false)), denied).await),
            missing
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn thread_forwards_show_their_source_when_asked() {
        let (state, path) = temp_state("forward_source_thread").await;
        let db = &state.db;
        let cid = general_id(db).await;
        add_user(db, "alice", "Alice").await;
        add_member(db, "rchat", "alice", 0, 0, 1).await;
        let lobby = server_with_lobby(db, "vault", "Vault", Some("x")).await;
        add_member(db, "vault", "alice", 0, 0, 1).await;
        let source = post(db, lobby, "alice", "vault talk", 1).await;
        let root = say(&state, (Some(cid), None, None), "alice", "a thread").await;
        let thread = (None, None, Some(root.id));
        let alice = || mem_user("alice", false);
        let shown = forward_as(&state, thread, alice(), source, Some(true))
            .await
            .expect("forward");
        assert_eq!(shown.thread_root_id, Some(root.id));
        assert_eq!(
            named(&shown),
            (
                name("Vault"),
                false,
                None,
                None,
                name("Vault"),
                name("lobby")
            )
        );
        for show in [None, Some(false)] {
            let copy = forward_as(&state, thread, alice(), source, show)
                .await
                .expect("forward");
            assert_eq!(named(&copy), NAMES_NOTHING, "{show:?}");
        }
        done(state, path).await;
    }

    #[tokio::test]
    async fn a_forward_of_a_copy_names_the_copy_place_and_keeps_its_author() {
        let (state, path) = temp_state("forward_source_again").await;
        let db = &state.db;
        let cid = general_id(db).await;
        for user in ["alice", "bob"] {
            add_user(db, user, &user.to_uppercase()).await;
            add_member(db, "rchat", user, 0, 0, 1).await;
        }
        let lobby = server_with_lobby(db, "vault", "Vault", Some("x")).await;
        add_member(db, "vault", "alice", 0, 0, 1).await;
        let dm: i64 =
            sqlx::query("INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob') RETURNING id")
                .fetch_one(db)
                .await
                .expect("dm")
                .try_get(0)
                .expect("id");
        let source = post(db, lobby, "alice", "vault talk", 7).await;
        let copy = forward_as(
            &state,
            (Some(cid), None, None),
            mem_user("alice", false),
            source,
            Some(true),
        )
        .await
        .expect("forward");
        assert_eq!(named(&copy).5, name("lobby"));
        let again = forward_as(
            &state,
            (None, Some(dm), None),
            mem_user("bob", false),
            copy.id,
            Some(true),
        )
        .await
        .expect("bob forwards the copy");
        let fwd = again.forward.as_ref().expect("ref");
        assert_eq!(
            (
                fwd.author.as_ref().map(|a| a.username.as_str()),
                fwd.created_at,
                fwd.source_id
            ),
            (Some("alice"), 7, copy.id)
        );
        assert_eq!(
            named(&again),
            (
                name("RChat"),
                false,
                None,
                None,
                name("RChat"),
                name("general")
            ),
            "the copy's place, not the vault"
        );
        assert!(
            !serde_json::to_string(&again)
                .expect("json")
                .contains("Vault")
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn forwards_without_show_source_keep_the_default() {
        let (state, path) = temp_state("forward_source_default").await;
        let db = &state.db;
        let cid = general_id(db).await;
        add_user(db, "alice", "Alice").await;
        add_member(db, "rchat", "alice", 0, 0, 1).await;
        let open = server_with_lobby(db, "pub", "Pub Hall", None).await;
        let lobby = server_with_lobby(db, "vault", "Vault", Some("x")).await;
        add_member(db, "vault", "alice", 0, 0, 1).await;
        let here = say(&state, (Some(cid), None, None), "alice", "here").await;
        let public = post(db, open, "alice", "pub talk", 2).await;
        let hidden = post(db, lobby, "alice", "vault talk", 3).await;
        let req: SendReq =
            serde_json::from_value(serde_json::json!({"content": "", "forward_of": here.id}))
                .expect("send req");
        assert_eq!(req.show_source, None);
        let same = send_channel_message(
            State(state.clone()),
            Path(cid),
            Authed(mem_user("alice", false)),
            Json(req),
        )
        .await
        .expect("forward")
        .0;
        assert_eq!(
            named(&same),
            (
                name("#general - RChat"),
                false,
                name("general"),
                Some(cid),
                name("RChat"),
                None
            )
        );
        let general = (Some(cid), None, None);
        let from_pub = forward(&state, general, "alice", public)
            .await
            .expect("forward");
        assert_eq!(
            named(&from_pub),
            (name("Pub Hall"), false, None, None, name("Pub Hall"), None)
        );
        let from_vault = forward(&state, general, "alice", hidden)
            .await
            .expect("forward");
        assert_eq!(named(&from_vault), NAMES_NOTHING);
        done(state, path).await;
    }

    #[tokio::test]
    async fn forwards_are_server_side_copies_of_readable_messages() {
        let (state, path) = temp_state("forwards").await;
        let db = &state.db;
        let cid = general_id(db).await;
        for name in ["alice", "bob", "carol", "dave"] {
            add_user(db, name, &name.to_uppercase()).await;
        }
        for name in ["alice", "bob", "carol"] {
            add_member(db, "rchat", name, 0, 0, 1).await;
        }
        let secret = add_channel(db, "secret", "text").await;
        perm(db, secret, "u:alice", 1).await;
        let mut servers = HashMap::new();
        for (name, display, hash) in [("pub", "Pub Hall", None), ("vault", "Vault", Some("x"))] {
            sqlx::query("INSERT INTO servers(name, display_name, creator, password_hash, created_at) VALUES($1, $2, 'alice', $3, 0)")
                .bind(name)
                .bind(display)
                .bind(hash)
                .execute(db)
                .await
                .expect("server");
            let id: i64 = sqlx::query("INSERT INTO channels(server, name, created_at) VALUES($1, 'lobby', 0) RETURNING id")
                .bind(name)
                .fetch_one(db)
                .await
                .expect("channel")
                .try_get(0)
                .expect("id");
            add_member(db, name, "alice", 0, 0, 1).await;
            servers.insert(name, id);
        }
        let dm: i64 =
            sqlx::query("INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob') RETURNING id")
                .fetch_one(db)
                .await
                .expect("dm")
                .try_get(0)
                .expect("id");
        let general = (Some(cid), None, None);
        let to_dm = (None, Some(dm), None);

        let media_id = "ab".repeat(16);
        crate::api::media::store_media(
            db,
            &media_id,
            "cat.png",
            "image/png",
            1,
            Some(&[1]),
            "alice",
            now(),
        )
        .await
        .expect("store media");
        let hidden: i64 = sqlx::query("INSERT INTO messages(channel_id, author, content, media_id, media_filename, media_spoiler, media_kind, media_expires_at, created_at) VALUES($1, 'alice', '@bob @carol look https://example.com', $2, 'cat.png', 1, 'server', $3, 5) RETURNING id")
            .bind(secret)
            .bind(&media_id)
            .bind(now() + 3600)
            .fetch_one(db)
            .await
            .expect("hidden")
            .try_get(0)
            .expect("id");
        sqlx::query("INSERT INTO embeds(url, site_name, title, fetched_at) VALUES('https://example.com', 'Example', 'Example Domain', $1)")
            .bind(now())
            .execute(db)
            .await
            .expect("embed");
        sqlx::query(
            "INSERT INTO message_embeds(message_id, ord, url) VALUES($1, 0, 'https://example.com')",
        )
        .bind(hidden)
        .execute(db)
        .await
        .expect("message embed");
        let see = |who: &'static str| {
            let state = state.clone();
            let media_id = media_id.clone();
            async move {
                crate::api::media::media_view_ok(
                    &state.db,
                    &Proof::none(),
                    &media_id,
                    Some(&mem_user(who, false)),
                )
                .await
                .is_ok()
            }
        };
        assert!(
            !see("bob").await,
            "bob cannot see the hidden channel's file"
        );

        let refused = |r: Result<Message, ApiError>| match r {
            Ok(_) => panic!("forwarded"),
            Err(ApiError(code, msg, _)) => (code, msg),
        };
        let cannot = (
            StatusCode::BAD_REQUEST,
            "Cannot forward that message".to_string(),
        );
        assert_eq!(
            refused(forward(&state, general, "bob", hidden).await),
            cannot
        );
        assert_eq!(
            refused(forward(&state, general, "bob", 999_999).await),
            cannot
        );
        let vault_msg = say(
            &state,
            (Some(servers["vault"]), None, None),
            "alice",
            "vault talk",
        )
        .await;
        assert_eq!(
            refused(forward(&state, to_dm, "bob", vault_msg.id).await),
            cannot
        );

        let mut rx = state.hub.subscribe();
        let copy = forward(&state, general, "alice", hidden)
            .await
            .expect("forward");
        assert_eq!(copy.content, "@bob @carol look https://example.com");
        assert!(copy.reply_to.is_none(), "reply_to is ignored");
        let fwd = copy.forward.clone().expect("forward ref");
        assert_eq!(
            fwd.author.as_ref().map(|a| a.username.as_str()),
            Some("alice")
        );
        assert_eq!(fwd.created_at, 5);
        assert_eq!(fwd.source_id, hidden);
        assert_eq!(
            (
                fwd.origin.as_deref(),
                fwd.origin_channel.as_deref(),
                fwd.origin_server.as_deref()
            ),
            (Some("RChat"), None, Some("RChat")),
            "a restricted channel is not named"
        );
        assert_eq!(fwd.dropped, None);
        let media = copy.media.clone().expect("media");
        assert_eq!(
            (media.id.as_str(), media.filename.as_str(), media.spoiler),
            (media_id.as_str(), "cat.png", true)
        );
        assert_eq!(copy.embeds.len(), 1, "previews are copied");
        assert!(reply_pings(&mut rx).is_empty(), "forwards never ping");
        assert!(see("bob").await, "the copy's audience can open its file");
        assert!(
            resolve_message(db, hidden, Some(&mem_user("bob", false)), &Proof::none())
                .await
                .is_err()
        );
        let listed = list(&state, cid, Some("bob")).await.expect("list");
        let shown = listed.iter().find(|m| m.id == copy.id).expect("listed");
        assert_eq!(
            serde_json::to_value(shown).expect("json")["forward"],
            serde_json::to_value(&copy.forward).expect("json")
        );

        sqlx::query("UPDATE messages SET content = 'changed', edited_at = 9 WHERE id = $1")
            .bind(hidden)
            .execute(db)
            .await
            .expect("edit original");
        let listed = list(&state, cid, Some("bob")).await.expect("list");
        assert_eq!(
            listed
                .iter()
                .find(|m| m.id == copy.id)
                .expect("copy")
                .content,
            "@bob @carol look https://example.com"
        );
        let edit = edit_message(
            State(state.clone()),
            Path(copy.id),
            Authed(mem_user("alice", false)),
            Json(EditReq {
                content: Some("forged".to_string()),
                media_alt: None,
                embeds: None,
                embeds_hidden: None,
                e2ee: None,
            }),
        )
        .await;
        assert_eq!(
            edit.err().map(|ApiError(c, m, _)| (c, m)),
            Some((
                StatusCode::BAD_REQUEST,
                "Cannot edit this message".to_string()
            ))
        );

        let quoting = say_to(&state, general, "bob", "nice", Some(copy.id), false)
            .await
            .expect("reply to the forward");
        let quote = quoting.reply_to.expect("quote");
        assert!(
            quote.forwarded && !quote.deleted,
            "a quoted forward is marked"
        );
        let listed = list(&state, cid, Some("bob")).await.expect("list");
        let quoted = listed
            .iter()
            .find(|m| m.id == quoting.id)
            .and_then(|m| m.reply_to.as_ref())
            .expect("listed quote");
        assert!(quoted.forwarded);
        let plain = say_to(&state, general, "bob", "plain", Some(quoting.id), false)
            .await
            .expect("reply");
        assert!(!plain.reply_to.expect("quote").forwarded);

        let open_msg = say(&state, general, "bob", "hello").await;
        let same = forward(&state, general, "carol", open_msg.id)
            .await
            .expect("same server");
        let same_fwd = same.forward.clone().expect("ref");
        assert_eq!(
            (
                same_fwd.origin.as_deref(),
                same_fwd.origin_dm,
                same_fwd.origin_channel.as_deref(),
                same_fwd.origin_server.as_deref()
            ),
            (
                Some("#general - RChat"),
                false,
                Some("general"),
                Some("RChat")
            )
        );
        let pub_msg = say(
            &state,
            (Some(servers["pub"]), None, None),
            "alice",
            "pub talk",
        )
        .await;
        let from_pub = forward(&state, to_dm, "bob", pub_msg.id)
            .await
            .expect("public, not a member");
        let pub_fwd = from_pub.forward.clone().expect("ref");
        assert_eq!(
            (
                pub_fwd.origin.as_deref(),
                pub_fwd.origin_dm,
                pub_fwd.origin_channel.as_deref(),
                pub_fwd.origin_server.as_deref()
            ),
            (Some("Pub Hall"), false, None, Some("Pub Hall"))
        );
        let from_vault = forward(&state, to_dm, "alice", vault_msg.id)
            .await
            .expect("member of vault");
        let vault_fwd = from_vault.forward.clone().expect("ref");
        assert_eq!(
            (
                vault_fwd.origin,
                vault_fwd.origin_dm,
                vault_fwd.origin_channel,
                vault_fwd.origin_server
            ),
            (None, false, None, None),
            "a protected server is never named"
        );
        assert!(
            !serde_json::to_string(&from_vault)
                .expect("json")
                .contains("Vault")
        );
        for joining in ["invites", "nobody", "everyone"] {
            sqlx::query("INSERT INTO settings(key, value) VALUES('server_joining', $1) ON CONFLICT(key) DO UPDATE SET value = excluded.value")
                .bind(joining)
                .execute(&state.db)
                .await
                .expect("joining");
            Settings::forget(&state.db);
            let named = forward(&state, to_dm, "alice", pub_msg.id)
                .await
                .expect("a member forwards")
                .forward
                .expect("ref")
                .origin;
            let outsider = forward(&state, to_dm, "bob", pub_msg.id).await;
            match joining {
                "everyone" => {
                    assert_eq!(named.as_deref(), Some("Pub Hall"));
                    assert!(outsider.is_ok());
                }
                _ => {
                    assert_eq!(
                        named, None,
                        "{joining}: closed to people who aren't members, so not named"
                    );
                    assert!(outsider.is_err(), "{joining}: and they can't read it");
                }
            }
        }
        let dm_msg = say(&state, to_dm, "bob", "dm secret").await;
        let from_dm = forward(&state, general, "alice", dm_msg.id)
            .await
            .expect("dm source");
        let dm_fwd = from_dm.forward.clone().expect("ref");
        assert_eq!(
            (
                dm_fwd.origin.as_deref(),
                dm_fwd.origin_dm,
                dm_fwd.origin_channel,
                dm_fwd.origin_server
            ),
            (Some("Direct message"), true, None, None)
        );
        assert_eq!(
            refused(forward(&state, general, "carol", dm_msg.id).await),
            cannot
        );
        assert!(reply_pings(&mut rx).is_empty(), "no pings for any forward");

        let again = forward(&state, (None, None, Some(open_msg.id)), "alice", copy.id)
            .await
            .expect("forward a forward");
        let again_fwd = again.forward.clone().expect("ref");
        assert_eq!(
            (
                again_fwd.author.as_ref().map(|a| a.username.as_str()),
                again_fwd.created_at,
                again_fwd.source_id
            ),
            (Some("alice"), 5, copy.id)
        );
        assert_eq!(again.thread_root_id, Some(open_msg.id));
        assert_eq!(
            again.media.as_ref().map(|m| m.id.as_str()),
            Some(media_id.as_str())
        );

        let p2p: i64 = sqlx::query("INSERT INTO messages(channel_id, author, content, media_id, media_filename, media_kind, media_hoster, created_at) VALUES($1, 'bob', '', $2, 'notes.pdf', 'p2p', 'bob', 6) RETURNING id")
            .bind(cid)
            .bind("cd".repeat(16))
            .fetch_one(db)
            .await
            .expect("p2p")
            .try_get(0)
            .expect("id");
        let dropped = forward(&state, to_dm, "alice", p2p)
            .await
            .expect("p2p forward");
        assert!(dropped.media.is_none());
        assert_eq!(
            dropped.forward.and_then(|f| f.dropped).as_deref(),
            Some("notes.pdf")
        );
        let call: i64 = sqlx::query("INSERT INTO messages(dm_id, author, content, kind, created_at) VALUES($1, 'alice', '', 'call', 7) RETURNING id")
            .bind(dm)
            .fetch_one(db)
            .await
            .expect("call")
            .try_get(0)
            .expect("id");
        assert_eq!(
            refused(forward(&state, general, "alice", call).await),
            cannot
        );
        let outsider = forward(
            &state,
            (Some(servers["pub"]), None, None),
            "bob",
            open_msg.id,
        )
        .await;
        assert_eq!(
            outsider.err().map(|ApiError(c, _, _)| c),
            Some(StatusCode::FORBIDDEN),
            "sending still needs membership"
        );

        let hidden_where = locate(&state, Some("bob"), hidden)
            .await
            .err()
            .map(|ApiError(c, m, _)| (c, m));
        let missing_where = locate(&state, Some("bob"), 999_999)
            .await
            .err()
            .map(|ApiError(c, m, _)| (c, m));
        let vault_where = locate(&state, Some("bob"), vault_msg.id)
            .await
            .err()
            .map(|ApiError(c, m, _)| (c, m));
        assert_eq!(
            hidden_where,
            Some((StatusCode::NOT_FOUND, "Not found".to_string()))
        );
        assert_eq!(hidden_where, missing_where);
        assert_eq!(hidden_where, vault_where);
        let pub_where = locate(&state, Some("dave"), pub_msg.id)
            .await
            .expect("public preview");
        assert_eq!(
            (pub_where.server.as_deref(), pub_where.channel_id),
            (Some("pub"), Some(servers["pub"]))
        );
        let thread_where = locate(&state, Some("bob"), again.id).await.expect("thread");
        assert_eq!(thread_where.thread_root_id, Some(open_msg.id));
        let dm_where = locate(&state, Some("alice"), dm_msg.id).await.expect("dm");
        assert_eq!((dm_where.server, dm_where.dm_id), (None, Some(dm)));
        assert_eq!(dm_where.author.username, dm_msg.author.username);
        assert_eq!(dm_where.created_at, dm_msg.created_at);
        assert!(locate(&state, Some("carol"), dm_msg.id).await.is_err());
        done(state, path).await;
    }

    #[tokio::test]
    async fn one_file_is_carried_by_a_bounded_number_of_messages() {
        let (state, path) = temp_state("media_refs").await;
        let db = &state.db;
        let cid = general_id(db).await;
        add_member(db, "rchat", "alice", 0, 0, 0).await;
        let file = "ef".repeat(16);
        add_media(db, &file, Some("alice")).await;
        let source = send_with(&state, cid, "alice", String::new(), Some(&file))
            .await
            .expect("attach")
            .0
            .id;
        for _ in 1..crate::api::media::MEDIA_REFS_MAX {
            sqlx::query("INSERT INTO messages(channel_id, author, content, media_id, media_filename, created_at) VALUES($1, 'alice', '', $2, 'a.txt', 1)")
                .bind(cid)
                .bind(&file)
                .execute(db)
                .await
                .expect("copy");
        }
        assert_eq!(
            crate::api::media::references(db, &file)
                .await
                .expect("count"),
            crate::api::media::MEDIA_REFS_MAX
        );
        let copy = forward(&state, (Some(cid), None, None), "alice", source)
            .await
            .expect("forward");
        assert!(copy.media.is_none(), "past the cap only the name travels");
        assert_eq!(
            copy.forward.and_then(|f| f.dropped).as_deref(),
            Some("a.txt")
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn one_sender_and_concurrent_forwards_stay_within_the_file_caps() {
        use crate::api::media::{MEDIA_REFS_MAX, MEDIA_REFS_PER_SENDER, references};
        let (state, path) = temp_state("media_refs_sender").await;
        let db = &state.db;
        let cid = general_id(db).await;
        let senders: Vec<String> = (0..12).map(|n| format!("user{n}")).collect();
        for name in ["alice", "bob"]
            .into_iter()
            .chain(senders.iter().map(String::as_str))
        {
            add_member(db, "rchat", name, 0, 0, 0).await;
        }
        let file = "ab".repeat(16);
        add_media(db, &file, Some("alice")).await;
        let source = send_with(&state, cid, "alice", String::new(), Some(&file))
            .await
            .expect("attach")
            .0
            .id;
        let carried = |m: &Message| m.media.is_some();
        for n in 1..MEDIA_REFS_PER_SENDER {
            let copy = forward(&state, (Some(cid), None, None), "alice", source)
                .await
                .expect("forward");
            assert!(carried(&copy), "forward {n} carries the file");
        }
        let past = forward(&state, (Some(cid), None, None), "alice", source)
            .await
            .expect("forward");
        assert!(
            !carried(&past),
            "one sender carries the file at most 5 times"
        );
        let other = forward(&state, (Some(cid), None, None), "bob", source)
            .await
            .expect("forward");
        assert!(carried(&other), "others still can");
        let used = references(db, &file).await.expect("count");
        for _ in used..MEDIA_REFS_MAX - 3 {
            sqlx::query("INSERT INTO messages(channel_id, author, content, media_id, media_filename, created_at) VALUES($1, 'carol', '', $2, 'a.txt', 1)")
                .bind(cid)
                .bind(&file)
                .execute(db)
                .await
                .expect("copy");
        }
        let results = futures_util::future::join_all(
            senders
                .iter()
                .map(|name| forward(&state, (Some(cid), None, None), name, source)),
        )
        .await;
        let with_file = results
            .iter()
            .filter(|r| r.as_ref().is_ok_and(carried))
            .count();
        assert_eq!(with_file, 3, "the cap is counted inside the insert");
        assert_eq!(references(db, &file).await.expect("count"), MEDIA_REFS_MAX);
        done(state, path).await;
    }

    async fn new_role(db: &Db, name: &str, perms: i64, mentionable: bool) -> i64 {
        sqlx::query("INSERT INTO roles(server, name, color, perms, mentionable) VALUES('rchat', $1, '#336699', $2, $3) RETURNING id")
            .bind(name)
            .bind(perms)
            .bind(i64::from(mentionable))
            .fetch_one(db)
            .await
            .expect("role")
            .try_get(0)
            .expect("id")
    }

    async fn give_role(db: &Db, username: &str, role: i64) {
        sqlx::query("INSERT INTO user_roles(server, username, role_id) VALUES('rchat', $1, $2)")
            .bind(username)
            .bind(role)
            .execute(db)
            .await
            .expect("assign");
    }

    async fn group_items(state: &AppState, name: &str) -> HashMap<String, Vec<GroupPing>> {
        unreads(
            State(state.clone()),
            Authed(mem_user(name, false)),
            Query(UnreadsQuery { all: Some(false) }),
        )
        .await
        .expect("unreads")
        .0
        .items
        .into_iter()
        .filter(|u| !u.group_pings.is_empty())
        .map(|u| (u.scope, u.group_pings))
        .collect()
    }

    fn kinds(list: &[GroupMention]) -> Vec<(crate::api::pings::GroupKind, Option<i64>)> {
        list.iter().map(|g| (g.kind, g.role_id)).collect()
    }

    async fn group_rows(db: &Db) -> i64 {
        sqlx::query("SELECT COUNT(*) FROM group_pings")
            .fetch_one(db)
            .await
            .expect("count")
            .try_get(0)
            .expect("n")
    }

    #[tokio::test]
    async fn mention_caps_are_configurable() {
        use crate::api::pings::GroupKind::Role;
        let (state, path) = temp_state("mention_caps").await;
        let db = &state.db;
        let cid = general_id(db).await;
        for name in ["alice", "bob", "carol", "dave"] {
            add_user(db, name, name).await;
            add_member(db, "rchat", name, 0, 0, 1).await;
        }
        let roles = [
            new_role(db, "owls", 0, true).await,
            new_role(db, "larks", 0, true).await,
            new_role(db, "bats", 0, true).await,
        ];
        let state = state.with_limits(std::sync::Arc::new(crate::limits::Limits {
            message_user_mentions_max: 2,
            message_role_mentions_max: 2,
            ..crate::limits::Limits::default()
        }));
        let mut rx = state.hub.subscribe();
        let m = say(
            &state,
            (Some(cid), None, None),
            "alice",
            "@bob @carol @dave @owls @larks @bats",
        )
        .await;
        let c = format!("c{cid}");
        assert_eq!(
            pings_sent(&mut rx),
            vec![
                ("bob".to_string(), c.clone(), m.id),
                ("carol".to_string(), c.clone(), m.id)
            ],
            "two names are pinged"
        );
        assert_eq!(
            kinds(&m.group_mentions),
            vec![(Role, Some(roles[0])), (Role, Some(roles[1]))],
            "two roles are pinged"
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn everyone_switch_keeps_text_and_other_mentions() {
        use crate::api::pings::GroupKind::{Everyone, Here, Role};
        let (state, path) = temp_state("everyone_switch").await;
        let db = &state.db;
        let cid = general_id(db).await;
        for name in ["boss", "bob"] {
            add_user(db, name, name).await;
        }
        add_member(db, "rchat", "boss", 1, 0, 1).await;
        add_member(db, "rchat", "bob", 0, 0, 1).await;
        let staff = new_role(db, "staff", 0, false).await;
        let body = "@everyone @here @staff @bob";
        let post = async || say(&state, (Some(cid), None, None), "boss", body).await;
        let first = post().await;
        let all = vec![(Everyone, None), (Here, None), (Role, Some(staff))];
        assert_eq!(kinds(&first.group_mentions), all);
        for level in ["channel", "server", "site"] {
            match level {
                "channel" => {
                    sqlx::query("INSERT INTO channel_features(channel_id,server,feature,enabled) VALUES($1,'rchat','mention_everyone',0)")
                        .bind(cid).execute(db).await.expect("channel switch");
                }
                "server" => {
                    sqlx::query("DELETE FROM channel_features WHERE feature='mention_everyone'")
                        .execute(db)
                        .await
                        .expect("reset channel switch");
                    sqlx::query("INSERT INTO server_features(server,feature,enabled) VALUES('rchat','mention_everyone',0)").execute(db).await.expect("server switch");
                }
                _ => {
                    sqlx::query("DELETE FROM server_features WHERE feature='mention_everyone'")
                        .execute(db)
                        .await
                        .expect("reset server switch");
                    sqlx::query("UPDATE settings SET value='0' WHERE key='mention_everyone'")
                        .execute(db)
                        .await
                        .expect("site switch");
                    Settings::forget(db);
                }
            }
            let sent = post().await;
            assert_eq!(sent.content, body, "{level}");
            assert_eq!(
                kinds(&sent.group_mentions),
                [(Role, Some(staff))],
                "{level}"
            );
            assert!(
                sqlx::query(
                    "SELECT 1 FROM pings WHERE username='bob' AND kind='mention' AND message_id=$1"
                )
                .bind(sent.id)
                .fetch_optional(db)
                .await
                .expect("direct ping")
                .is_some(),
                "{level}"
            );
        }
        let stored = load_message(db, first.id, Quotes::Skip)
            .await
            .expect("read")
            .expect("first");
        assert_eq!(kinds(&stored.group_mentions), all);
        done(state, path).await;
    }

    #[tokio::test]
    async fn group_mentions_need_the_permission_or_a_mentionable_role() {
        use crate::api::pings::GroupKind::{Everyone, Here, Role};
        let (state, path) = temp_state("group_perm").await;
        let db = &state.db;
        let cid = general_id(db).await;
        let c = format!("c{cid}");
        for name in ["alice", "boss", "mod", "bob", "carol", "sa"] {
            add_user(db, name, name).await;
        }
        add_member(db, "rchat", "alice", 0, 0, 1).await;
        add_member(db, "rchat", "boss", 1, 0, 1).await;
        add_member(db, "rchat", "limited", 1, Perm::Kick as i64, 1).await;
        for name in ["mod", "bob", "carol", "sa"] {
            add_member(db, "rchat", name, 0, 0, 1).await;
        }
        let owls = new_role(db, "Night Owls", 0, true).await;
        let staff = new_role(db, "staff", 0, false).await;
        let mods = new_role(db, "mods", Perm::MentionEveryone as i64, false).await;
        give_role(db, "mod", mods).await;
        give_role(db, "bob", owls).await;
        give_role(db, "bob", staff).await;

        let plain = say(
            &state,
            (Some(cid), None, None),
            "alice",
            "@everyone @here @night owls @staff",
        )
        .await;
        assert_eq!(kinds(&plain.group_mentions), vec![(Role, Some(owls))]);
        let boss = say(
            &state,
            (Some(cid), None, None),
            "boss",
            "@everyone hi @STAFF",
        )
        .await;
        assert_eq!(
            kinds(&boss.group_mentions),
            vec![(Everyone, None), (Role, Some(staff))]
        );
        let limited = say(&state, (Some(cid), None, None), "limited", "@everyone").await;
        assert!(
            limited.group_mentions.is_empty(),
            "an admin without the bit"
        );
        let modded = say(&state, (Some(cid), None, None), "mod", "@here and @staff").await;
        assert_eq!(
            kinds(&modded.group_mentions),
            vec![(Here, None), (Role, Some(staff))]
        );
        let site = say_as(&state, cid, mem_user("sa", true), "@everyone").await;
        assert!(
            site.group_mentions.is_empty(),
            "site admins get nothing extra"
        );
        let rows = group_rows(db).await;
        for (to, content) in [
            ((Some(cid), None, None), "`@everyone` and mail@everyone"),
            ((None, None, Some(boss.id)), "@everyone in a thread"),
        ] {
            let m = say(&state, to, "boss", content).await;
            assert!(m.group_mentions.is_empty(), "{content}");
        }
        assert_eq!(group_rows(db).await, rows);
        let loaded = load_message(db, boss.id, Quotes::Skip)
            .await
            .expect("load")
            .expect("message");
        assert_eq!(loaded.group_mentions, boss.group_mentions);

        edit_message(
            State(state.clone()),
            Path(plain.id),
            Authed(mem_user("alice", false)),
            Json(EditReq {
                content: Some("@everyone now".to_string()),
                media_alt: None,
                embeds: None,
                embeds_hidden: None,
                e2ee: None,
            }),
        )
        .await
        .map(|_| ())
        .expect("edit");
        let edited = load_message(db, plain.id, Quotes::Skip)
            .await
            .expect("load")
            .expect("message");
        assert_eq!(kinds(&edited.group_mentions), vec![(Role, Some(owls))]);
        assert_eq!(group_rows(db).await, rows, "edits never add group pings");
        let personal: i64 = sqlx::query("SELECT COUNT(*) FROM pings")
            .fetch_one(db)
            .await
            .expect("count")
            .try_get(0)
            .expect("n");
        assert_eq!(personal, 0, "no per-member rows");

        let bob = group_items(&state, "bob").await;
        let bob_c: Vec<(i64, Vec<crate::api::pings::GroupKind>)> = bob[&c]
            .iter()
            .map(|g| (g.message_id, g.kinds.clone()))
            .collect();
        assert_eq!(
            bob_c,
            vec![
                (modded.id, vec![Role]),
                (boss.id, vec![Everyone, Role]),
                (plain.id, vec![Role]),
            ]
        );
        let carol = group_items(&state, "carol").await;
        assert_eq!(
            carol[&c].iter().map(|g| g.message_id).collect::<Vec<_>>(),
            vec![boss.id]
        );
        assert!(
            !group_items(&state, "boss").await.contains_key(&c),
            "own messages never ping"
        );

        let both = say(
            &state,
            (Some(cid), None, None),
            "boss",
            "@everyone and @carol",
        )
        .await;
        let carol = group_items(&state, "carol").await;
        assert!(
            !carol[&c].iter().any(|g| g.message_id == both.id),
            "counted as a mention"
        );

        sqlx::query("DELETE FROM user_roles WHERE username = 'bob' AND role_id = $1")
            .bind(owls)
            .execute(db)
            .await
            .expect("unassign");
        let bob = group_items(&state, "bob").await;
        assert!(
            !bob[&c].iter().any(|g| g.message_id == plain.id),
            "role taken away"
        );

        mark_read(
            State(state.clone()),
            Authed(mem_user("bob", false)),
            Json(ReadReq {
                scope: c.clone(),
                last_read: boss.id,
                pings_until: None,
            }),
        )
        .await
        .map(|_| ())
        .expect("read");
        let bob = group_items(&state, "bob").await;
        assert_eq!(
            bob[&c].iter().map(|g| g.message_id).collect::<Vec<_>>(),
            vec![both.id, modded.id]
        );
        mark_read_batch(
            State(state.clone()),
            Authed(mem_user("bob", false)),
            Json(ReadBatchReq {
                scopes: vec![c.clone()],
            }),
        )
        .await
        .map(|_| ())
        .expect("batch");
        assert!(group_items(&state, "bob").await.is_empty(), "read clears");
        done(state, path).await;
    }

    async fn say_as(state: &AppState, cid: i64, user: User, content: &str) -> Message {
        let req = SendReq {
            content: content.to_string(),
            media_id: None,
            media_spoiler: None,
            media_alt: None,
            p2p: None,
            reply_to: None,
            mention_reply: false,
            forward_of: None,
            show_source: None,
            include_attachments: None,
            poll: None,
            embeds: Vec::new(),
            no_previews: false,
            e2ee: None,
            expires_in: None,
        };
        send_channel_message(State(state.clone()), Path(cid), Authed(user), Json(req))
            .await
            .expect("send")
            .0
    }

    #[tokio::test]
    async fn group_pings_follow_view_access_presence_and_join_time() {
        let (state, path) = temp_state("group_access").await;
        let db = &state.db;
        let cid = general_id(db).await;
        let c = format!("c{cid}");
        for name in ["boss", "bob", "carol", "late"] {
            add_user(db, name, name).await;
        }
        add_member(db, "rchat", "boss", 1, 0, 1).await;
        add_member(db, "rchat", "bob", 0, 0, 1).await;
        add_member(db, "rchat", "carol", 0, 0, 1).await;
        let secret = add_channel(db, "secret", "text").await;
        perm(db, secret, "u:bob", 1).await;
        let s = format!("c{secret}");
        let conn = state.hub.next_conn();
        state.hub.set_online("bob", conn, &["elsewhere", "rchat"]);
        let away = state.hub.next_conn();
        state.hub.set_online("outsider", away, &["rchat"]);
        let quiet = state.hub.next_conn();
        state.hub.set_online("carol", quiet, &[] as &[&str]);

        let all = say(&state, (Some(cid), None, None), "boss", "@everyone").await;
        let here = say(&state, (Some(cid), None, None), "boss", "@here").await;
        let hidden = say(&state, (Some(secret), None, None), "boss", "@everyone").await;
        let stored: Vec<String> = sqlx::query("SELECT username FROM here_pings ORDER BY username")
            .fetch_all(db)
            .await
            .expect("here")
            .iter()
            .map(|r| r.try_get(0).expect("name"))
            .collect();
        assert_eq!(stored, vec!["bob".to_string()], "online viewers only");
        add_member(db, "rchat", "late", 0, 0, now() + 10).await;

        let ids = |items: &HashMap<String, Vec<GroupPing>>, scope: &str| {
            items
                .get(scope)
                .map(|l| l.iter().map(|g| g.message_id).collect::<Vec<_>>())
                .unwrap_or_default()
        };
        let bob = group_items(&state, "bob").await;
        assert_eq!(ids(&bob, &c), vec![here.id, all.id]);
        assert_eq!(ids(&bob, &s), vec![hidden.id]);
        let carol = group_items(&state, "carol").await;
        assert_eq!(ids(&carol, &c), vec![all.id], "offline: no @here");
        assert!(ids(&carol, &s).is_empty(), "cannot view");
        assert!(group_items(&state, "late").await.is_empty(), "joined after");

        sqlx::query("DELETE FROM messages WHERE id = $1")
            .bind(here.id)
            .execute(db)
            .await
            .expect("delete");
        let left: i64 = sqlx::query("SELECT COUNT(*) FROM here_pings")
            .fetch_one(db)
            .await
            .expect("count")
            .try_get(0)
            .expect("n");
        assert_eq!(left, 0, "cascade");
        sqlx::query("UPDATE group_pings SET created_at = 1")
            .execute(db)
            .await
            .expect("age");
        crate::db::sweep_stale(db, &state.limits)
            .await
            .expect("sweep");
        assert_eq!(group_rows(db).await, 0, "30 days");
        done(state, path).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn group_mentions_are_stored_with_the_message_before_it_is_announced() {
        let (state, path) = temp_state("group_order").await;
        let db = &state.db;
        let cid = general_id(db).await;
        add_user(db, "boss", "boss").await;
        add_member(db, "rchat", "boss", 1, 0, 1).await;
        let crew = new_role(db, "crew", 0, true).await;
        let mut rx = state.hub.subscribe();
        let watched = sqlx::any::AnyPoolOptions::new()
            .max_connections(1)
            .connect(&format!("sqlite://{}", path.display()))
            .await
            .expect("own connection");
        let probe = "SELECT m.group_mentions, (SELECT COUNT(*) FROM group_pings g WHERE g.message_id = m.id) FROM messages m WHERE m.id = $1";
        sqlx::query(probe)
            .bind(0_i64)
            .fetch_optional(&watched)
            .await
            .expect("warm");
        let watcher = tokio::spawn(async move {
            loop {
                if let Ok(WsEvent::Message { message, .. }) = rx.try_recv() {
                    let row = sqlx::query(probe)
                        .bind(message.id)
                        .fetch_one(&watched)
                        .await
                        .expect("row");
                    return (
                        row.try_get::<Option<String>, _>(0).expect("stored"),
                        row.try_get::<i64, _>(1).expect("rows"),
                    );
                }
                std::hint::spin_loop();
            }
        });
        let m = say(&state, (Some(cid), None, None), "boss", "@everyone @crew").await;
        let (stored, rows) = watcher.await.expect("watcher");
        assert_eq!(stored, Some(format!("everyone r{crew}")), "in the insert");
        assert_eq!(rows, 2, "group pings stored before the message event");
        assert_eq!(m.group_mentions.len(), 2);
        done(state, path).await;
    }

    #[tokio::test]
    async fn hidden_channels_never_use_up_the_group_ping_cap() {
        let (state, path) = temp_state("group_cap").await;
        let db = &state.db;
        let cid = general_id(db).await;
        for name in ["boss", "bob", "carol"] {
            add_user(db, name, name).await;
        }
        add_member(db, "rchat", "boss", 1, 0, 1).await;
        add_member(db, "rchat", "bob", 0, 0, 1).await;
        add_member(db, "rchat", "carol", 0, 0, 1).await;
        let secret = add_channel(db, "secret", "text").await;
        perm(db, secret, "u:bob", 1).await;
        let seen = say(&state, (Some(cid), None, None), "boss", "@everyone").await;
        let n = crate::api::pings::GROUP_PINGS_MAX + 5;
        sqlx::query("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < $1) INSERT INTO messages(channel_id, author, content, group_mentions, created_at) SELECT $2, 'boss', '@everyone', 'everyone', $3 FROM n")
            .bind(n)
            .bind(secret)
            .bind(now())
            .execute(db)
            .await
            .expect("messages");
        sqlx::query("INSERT INTO group_pings(message_id, channel_id, server, kind, role_id, actor, created_at) SELECT id, channel_id, 'rchat', 'everyone', NULL, 'boss', created_at FROM messages WHERE channel_id = $1")
            .bind(secret)
            .execute(db)
            .await
            .expect("group pings");
        let carol = group_items(&state, "carol").await;
        assert_eq!(
            carol
                .get(&format!("c{cid}"))
                .map(|l| l.iter().map(|g| g.message_id).collect::<Vec<_>>()),
            Some(vec![seen.id]),
            "older viewable ping still counted"
        );
        assert!(!carol.contains_key(&format!("c{secret}")));
        let bob = group_items(&state, "bob").await;
        assert_eq!(
            bob[&format!("c{secret}")].len() as i64,
            crate::api::pings::GROUP_PINGS_MAX,
            "viewers still capped"
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn group_mentions_cost_one_row_however_many_members() {
        const MEMBERS: i64 = 5000;
        let (state, path) = temp_state("group_scale").await;
        let db = &state.db;
        let cid = general_id(db).await;
        let c = format!("c{cid}");
        add_user(db, "boss", "boss").await;
        add_member(db, "rchat", "boss", 1, 0, 1).await;
        let mut tx = db.begin().await.expect("begin");
        for i in 1..=MEMBERS {
            crate::db::NewUser::plain(&format!("u{i}"))
                .at(1)
                .add(&mut *tx)
                .await;
        }
        tx.commit().await.expect("users");
        sqlx::query("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < $1) INSERT INTO members(server, username, is_admin, perms, joined_at) SELECT 'rchat', 'u' || i, 0, 0, 1 FROM n")
            .bind(MEMBERS)
            .execute(db)
            .await
            .expect("members");
        let crew = new_role(db, "crew", 0, true).await;
        sqlx::query("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 2 FROM n WHERE i < $1) INSERT INTO user_roles(server, username, role_id) SELECT 'rchat', 'u' || i, $2 FROM n")
            .bind(MEMBERS)
            .bind(crew)
            .execute(db)
            .await
            .expect("roles");
        for i in 1..=50 {
            let conn = state.hub.next_conn();
            state.hub.set_online(&format!("u{i}"), conn, &["rchat"]);
        }
        let count = |sql: &'static str| async move {
            sqlx::query(sql)
                .fetch_one(db)
                .await
                .expect(sql)
                .try_get::<i64, _>(0)
                .expect("n")
        };
        let started = tokio::time::Instant::now();
        let m = say(&state, (Some(cid), None, None), "boss", "@everyone @crew").await;
        let _sent = started.elapsed();
        assert_eq!(m.group_mentions.len(), 2);
        assert_eq!(
            count("SELECT COUNT(*) FROM group_pings").await,
            2,
            "one row per mention"
        );
        assert_eq!(count("SELECT COUNT(*) FROM pings").await, 0, "no fan-out");
        let started = tokio::time::Instant::now();
        let here = say(&state, (Some(cid), None, None), "boss", "@here").await;
        let _here_sent = started.elapsed();
        assert_eq!(here.group_mentions.len(), 1);
        assert_eq!(count("SELECT COUNT(*) FROM group_pings").await, 3);
        assert_eq!(
            count("SELECT COUNT(*) FROM here_pings").await,
            50,
            "online only"
        );

        let started = tokio::time::Instant::now();
        let odd = group_items(&state, "u1").await;
        let _read_odd = started.elapsed();
        let even = group_items(&state, "u4000").await;
        assert_eq!(odd[&c][1].kinds, vec![GroupKind::Everyone, GroupKind::Role]);
        assert_eq!(odd[&c][0].kinds, vec![GroupKind::Here]);
        assert_eq!(even[&c].len(), 1);
        assert_eq!(even[&c][0].kinds, vec![GroupKind::Everyone]);
        let plan: Vec<String> = sqlx::query(sqlx::AssertSqlSafe(format!(
            "EXPLAIN QUERY PLAN {}",
            crate::api::pings::group_unseen_sql(&[cid + 100, cid + 101])
        )))
        .bind("u1")
        .bind(1000_i64)
        .fetch_all(db)
        .await
        .expect("plan")
        .iter()
        .map(|r| r.try_get::<String, _>(3).expect("detail"))
        .collect();
        let plan = plan.join("\n");
        assert!(plan.contains("idx_group_pings_channel"), "{plan}");
        for table in ["g", "mem", "rs", "h", "ur", "p", "b"] {
            assert!(
                !plan.lines().any(|l| l.trim() == format!("SCAN {table}")),
                "full scan of {table}:\n{plan}"
            );
        }
        done(state, path).await;
    }
}
