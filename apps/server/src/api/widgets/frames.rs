//! Frames of published P2P servers. The members who manage a server configure its frames in
//! the server itself; the instance's bridge, a member device, reports them, and the instance
//! keeps for each one an id, the parent origins it may be framed by and the secret its sessions
//! and read keys come from. What a frame shows is always what the bridge answers at that moment.

use crate::api::SettingsExt as _;
use crate::api::guest_switch::GuestSwitch as _;
use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::Row;

use super::{Mode, allowed_origins, read_key, stored_origins};
use crate::api::access::switches::On;
use crate::api::access::{ReadLink, ResolvedRoom, RoomProof, not_found, resolve_room};
use crate::api::bridge::Question;
use crate::api::rooms::{
    DOWN, ID_MAX, NAME_MAX, PAGE_MAX, RoomMessage, ShownPage, asked, clip, message,
};
use crate::api::{ApiError, Settings, User, require_guest_ok};
use crate::db::{ChannelKind, Db};
use crate::identity::random_id;
use crate::state::AppState;
use rchat_automation::onboarding::{self, Rules, When};
use rchat_settings::features::{Calls, WidgetChat};
use utoipa::ToSchema;

/// The most frames kept for one published room, and the most parent origins of one frame.
pub(crate) const FRAMES_MAX: usize = 50;
pub(crate) const ORIGINS_MAX: usize = 20;
const FRAME_ID_MAX: usize = 64;

/// A frame as the bridge reports it from the room's own configuration.
#[derive(Clone, Debug, Deserialize)]
pub(crate) struct FrameFact {
    pub id: String,
    #[serde(default)]
    pub ch: String,
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub on: bool,
    #[serde(default)]
    pub composer: bool,
    #[serde(default)]
    pub origins: Vec<String>,
    #[serde(default)]
    pub rev: i64,
}

/// A frame of a published room as the instance keeps it.
pub(crate) struct RoomFrame {
    pub id: String,
    pub publication: String,
    pub frame: String,
    pub ch: String,
    pub mode: Mode,
    pub enabled: bool,
    pub origins: Vec<String>,
    pub(super) revision: String,
}

/// The id and, for a private read link, the key of a kept frame, for the members who manage the
/// room.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct FrameLink {
    pub frame: String,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

/// What bringing a room's frames in line gave: every kept frame's link, and whether any frame
/// was added, changed or removed.
pub(crate) struct Kept {
    pub links: Vec<FrameLink>,
    pub changed: bool,
}

/// The mode a room's frame may have. A frame for members only is none: members read a P2P
/// server on their own devices.
fn room_mode(word: &str) -> Option<Mode> {
    match serde_json::from_value::<Mode>(word.into()).ok()? {
        Mode::Members => None,
        mode @ (Mode::PublicRead | Mode::PublicChat | Mode::ReadLink | Mode::Voice) => Some(mode),
    }
}

struct Wanted {
    ch: String,
    mode: Mode,
    enabled: bool,
    composer: bool,
    origins: String,
    rev: i64,
}

/// A reported frame the instance can keep; None for one with a field it can't serve, so that
/// a frame never opens wider than it was written.
fn wanted(fact: &FrameFact) -> Option<(String, Wanted)> {
    let FrameFact {
        id,
        ch,
        mode,
        on,
        composer,
        origins,
        rev,
    } = fact;
    if id.is_empty() || id.len() > FRAME_ID_MAX || ch.is_empty() || ch.len() > ID_MAX {
        return None;
    }
    let list = allowed_origins(origins, ORIGINS_MAX).ok()?;
    let mode = room_mode(mode)?;
    if mode == Mode::ReadLink && list.is_empty() {
        return None;
    }
    Some((
        id.clone(),
        Wanted {
            ch: ch.clone(),
            mode,
            enabled: *on,
            composer: *composer,
            origins: serde_json::to_string(&list).expect("string list"),
            rev: (*rev).max(0),
        },
    ))
}

/// Whether every parent origin the stored list `was` admitted is admitted by `now` too.
fn still_admits(was: &str, now: &str) -> bool {
    let (Ok(was), Ok(now)) = (
        stored_origins(was, ORIGINS_MAX),
        stored_origins(now, ORIGINS_MAX),
    ) else {
        return false;
    };
    now.is_empty() || (!was.is_empty() && was.iter().all(|o| now.contains(o)))
}

/// Brings the kept frames of `room` in line with what the bridge reports: new frames get an id
/// and a secret. Changing the channel, permissions or revision or dropping a parent
/// ends its sessions and read key. Frames the room no longer has are
/// removed. None for a room that is not published.
pub(crate) async fn reconcile(
    db: &Db,
    room: &str,
    facts: Vec<FrameFact>,
) -> sqlx::Result<Option<Kept>> {
    let mut tx = crate::db::begin_write(db).await?;
    let lock = match tx.backend_name() {
        "PostgreSQL" => "SELECT id FROM room_publications WHERE room = $1 FOR UPDATE",
        _ => "SELECT id FROM room_publications WHERE room = $1",
    };
    let Some(publication) = sqlx::query_scalar::<_, String>(lock)
        .bind(room)
        .fetch_optional(&mut *tx)
        .await?
    else {
        return Ok(None);
    };
    let rows = sqlx::query("SELECT frame, id, ch, mode, enabled, composer, origins, rev, revision FROM room_widgets WHERE publication = $1")
        .bind(&publication)
        .fetch_all(&mut *tx)
        .await?;
    let mut had = HashMap::with_capacity(rows.len());
    for r in &rows {
        let frame: String = r.try_get(0)?;
        let id: String = r.try_get(1)?;
        let same: (String, String, i64, i64, String, i64) = (
            r.try_get(2)?,
            r.try_get(3)?,
            r.try_get(4)?,
            r.try_get(5)?,
            r.try_get(6)?,
            r.try_get(7)?,
        );
        let revision: String = r.try_get(8)?;
        had.insert(frame, (id, same, revision));
    }
    let mut links = Vec::new();
    let mut changed = false;
    for (frame, want) in facts.iter().filter_map(wanted).take(FRAMES_MAX) {
        if links.iter().any(|l: &FrameLink| l.frame == frame) {
            continue;
        }
        let Wanted {
            ch,
            mode,
            enabled,
            composer,
            origins,
            rev,
        } = want;
        let now = (
            ch,
            mode.word().to_string(),
            i64::from(enabled),
            i64::from(composer),
            origins,
            rev,
        );
        let (id, revision) = match had.remove(&frame) {
            Some((id, was, revision)) if was == now => (id, revision),
            Some((id, was, revision)) => {
                changed = true;
                let same_scope = was.0 == now.0
                    && was.1 == now.1
                    && was.2 == now.2
                    && was.3 == now.3
                    && was.5 == now.5;
                let revision = if same_scope && still_admits(&was.4, &now.4) {
                    revision
                } else {
                    random_id()
                };
                sqlx::query("UPDATE room_widgets SET ch = $1, mode = $2, enabled = $3, composer = $4, origins = $5, rev = $6, revision = $7 WHERE id = $8")
                    .bind(&now.0)
                    .bind(&now.1)
                    .bind(now.2)
                    .bind(now.3)
                    .bind(&now.4)
                    .bind(now.5)
                    .bind(&revision)
                    .bind(&id)
                    .execute(&mut *tx)
                    .await?;
                (id, revision)
            }
            None => {
                changed = true;
                let id = format!("r{}", random_id());
                let revision = random_id();
                sqlx::query("INSERT INTO room_widgets(id, publication, frame, ch, mode, enabled, composer, origins, rev, revision) VALUES($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)")
                    .bind(&id)
                    .bind(&publication)
                    .bind(&frame)
                    .bind(&now.0)
                    .bind(&now.1)
                    .bind(now.2)
                    .bind(now.3)
                    .bind(&now.4)
                    .bind(now.5)
                    .bind(&revision)
                    .execute(&mut *tx)
                    .await?;
                (id, revision)
            }
        };
        links.push(FrameLink {
            frame,
            id,
            key: (mode == Mode::ReadLink).then(|| read_key(&revision)),
        });
    }
    for (id, _, _) in had.into_values() {
        changed = true;
        sqlx::query("DELETE FROM room_widgets WHERE id = $1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(Some(Kept { links, changed }))
}

/// Whether the frame may be shown under any parent: only one whose room lets everyone outside
/// read, and never a private read link.
pub(super) async fn frames_anywhere(db: &Db, frame: &RoomFrame) -> Result<bool, ApiError> {
    if frame.mode == Mode::ReadLink {
        return Ok(false);
    }
    let read: Option<i64> = sqlx::query_scalar("SELECT read FROM room_publications WHERE id = $1")
        .bind(&frame.publication)
        .fetch_optional(db)
        .await?;
    Ok(read.is_some_and(|read| read != 0))
}

/// The kept frame `id`, or the uniform 404.
pub(super) async fn fetch(db: &Db, id: &str) -> Result<RoomFrame, ApiError> {
    let row = sqlx::query("SELECT id, publication, frame, ch, mode, enabled, origins, revision FROM room_widgets WHERE id = $1")
        .bind(id)
        .fetch_optional(db)
        .await?
        .ok_or_else(not_found)?;
    let mode: String = row.try_get(4)?;
    Ok(RoomFrame {
        id: row.try_get(0)?,
        publication: row.try_get(1)?,
        frame: row.try_get(2)?,
        ch: row.try_get(3)?,
        mode: room_mode(&mode).ok_or_else(not_found)?,
        enabled: row.try_get::<i64, _>(5)? != 0,
        origins: stored_origins(&row.try_get::<String, _>(6)?, ORIGINS_MAX)?,
        revision: row.try_get(7)?,
    })
}

/// What a public chat frame can show before the visitor joins with their own P2P identity.
/// No invitation, member identity or list of the room's channels goes through the widget.
#[derive(Deserialize, Serialize, ToSchema)]
pub struct FrameOnboarding {
    /// The listed room, for matching against the chosen account's search results.
    pub room: String,
    /// The current rules to agree to before joining.
    pub rules: Rules,
    /// Public questions shown before joining, without roles or channel references.
    pub questions: Vec<onboarding::Question>,
}

impl FrameOnboarding {
    fn for_room(mut self, room: &str) -> Option<Self> {
        if self.room != room {
            return None;
        }
        self.questions.retain(|q| q.when == When::Before);
        for choice in self.questions.iter_mut().flat_map(|q| &mut q.options) {
            choice.channels.clear();
            choice.roles.clear();
        }
        Some(self)
    }
}

#[derive(Deserialize)]
struct ShownFrame {
    ch: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    sensitive: bool,
    #[serde(default)]
    mode: String,
    #[serde(default)]
    composer: bool,
    #[serde(default)]
    send: bool,
    #[serde(default)]
    onboarding: Option<FrameOnboarding>,
}

/// The channel a room's frame shows to one viewer right now.
pub(crate) struct FrameRoom {
    pub frame: RoomFrame,
    pub room: ResolvedRoom,
    pub name: String,
    pub kind: ChannelKind,
    pub sensitive: bool,
    /// Whether the viewer, a guest, may send text through the frame, or join its voice channel.
    pub participate: bool,
    pub onboarding: Option<FrameOnboarding>,
}

impl FrameRoom {
    /// The channel and its shared sensitive label, as a later read can be pinned to them.
    pub(super) fn viewing_revision(&self) -> String {
        format!("{}.{}", self.frame.ch, u8::from(self.sensitive))
    }
}

/// The room behind `frame` as `user` sees it through the frame: the site and the room must
/// still let them in, and the bridge must still show the frame's channel under the frame's
/// mode. Everything else is the uniform 404; a bridge that does not answer is 503.
pub(super) async fn frame_room(
    state: &AppState,
    frame: RoomFrame,
    user: Option<&User>,
) -> Result<FrameRoom, ApiError> {
    let db = &state.db;
    require_guest_ok(db, user).await.map_err(|_| not_found())?;
    let link = ReadLink::of(&frame.publication);
    let proof = match frame.mode {
        Mode::ReadLink => RoomProof::ReadLink(&link),
        Mode::PublicRead | Mode::PublicChat | Mode::Voice | Mode::Members => RoomProof::None,
    };
    let room = resolve_room(db, &frame.publication, user, &proof).await?;
    let question = Question::Frame {
        frame: &frame.frame,
    };
    let ShownFrame {
        ch,
        name,
        kind,
        sensitive,
        mode,
        composer,
        send,
        onboarding,
    } = serde_json::from_value(asked(state, &room, question).await?)
        .map_err(|_| ApiError::unavailable(DOWN, Some(30)))?;
    let kind = match kind.as_str() {
        "text" => ChannelKind::Text,
        "forum" => ChannelKind::Forum,
        "voice" => ChannelKind::Voice,
        _ => return Err(not_found()),
    };
    if ch != frame.ch || room_mode(&mode) != Some(frame.mode) || !frame.mode.accepts(kind) {
        return Err(not_found());
    }
    let settings = Settings::cached(db).await;
    let guest_text = settings
        .guest_chat()
        .is_some_and(|on| room.guest_send(&on).is_ok());
    let guest_voice = settings
        .guest_voice()
        .is_some_and(|on| room.guest_seat(&on).is_ok())
        && On::<Calls>::at_site(&settings).is_some();
    let participate = user.is_none()
        && send
        && match (frame.mode, kind) {
            (Mode::PublicChat, ChannelKind::Text) => composer && guest_text,
            (Mode::Voice, ChannelKind::Voice) => guest_voice,
            (_, _) => false,
        };
    let onboarding = onboarding
        .filter(|_| {
            kind == ChannelKind::Text
                && frame.mode == Mode::PublicChat
                && composer
                && On::<WidgetChat>::at_site(&settings).is_some()
        })
        .and_then(|steps| steps.for_room(room.room()));
    Ok(FrameRoom {
        onboarding,
        frame,
        room,
        name: clip(name, NAME_MAX),
        kind,
        sensitive,
        participate,
    })
}

/// The newest messages of the frame's channel, oldest first, as the bridge shows them.
pub(super) async fn frame_messages(
    state: &AppState,
    shown: &FrameRoom,
) -> Result<Vec<RoomMessage>, ApiError> {
    let question = Question::FramePage {
        frame: &shown.frame.frame,
    };
    let ShownPage { messages, next: _ } =
        serde_json::from_value::<ShownPage>(asked(state, &shown.room, question).await?)
            .map_err(|_| ApiError::unavailable(DOWN, Some(30)))?;
    Ok(messages
        .into_iter()
        .take(PAGE_MAX)
        .filter_map(|shown: Value| message(shown, state.clock.unix()))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::FrameOnboarding;
    use serde_json::json;

    #[test]
    fn public_chat_frames_only_show_the_current_rooms_before_questions() {
        let steps = || {
            serde_json::from_value::<FrameOnboarding>(json!({
                "room": "listed",
                "rules": {"version": 3},
                "questions": [
                    {"id":"pick","options":[{"id":"art","roles":["role"],"channels":["gallery"]}]},
                    {"id":"later","when":"after"}
                ]
            }))
            .unwrap()
        };
        assert!(steps().for_room("another").is_none());
        let shown = steps().for_room("listed").unwrap();
        assert_eq!(shown.rules.version, 3);
        assert_eq!(shown.questions.len(), 1);
        let choice = &shown.questions[0].options[0];
        assert_eq!(choice.id, "art");
        assert!(choice.roles.is_empty());
        assert!(choice.channels.is_empty());
    }
}
