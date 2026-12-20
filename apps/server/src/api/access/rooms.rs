//! P2P rooms published through the instance's bridge, as people outside them read them.

use crate::api::SettingsExt as _;
use rchat_perms::masks::{GUEST_CHAT, GUEST_VOICE, HISTORY, VIEW};
use rchat_perms::registry::value;
use rchat_perms::{Mask, visitor};
use rchat_settings::features::{GuestChat, GuestVoice, P2pFeature, PublicReading, WidgetBridge};
use sqlx::Row;

use super::not_found;
use super::switches::{On, Switches};
use crate::api::{ApiError, Settings, User};
use crate::db::Db;

/// A published room a visitor reads right now, and the most they hold in it. Only
/// `resolve_room` and `readable_room` make one.
#[derive(Clone, Debug)]
pub struct ResolvedRoom {
    publication: String,
    room: String,
    caps: Mask,
}

impl ResolvedRoom {
    /// The publication's id on this instance.
    pub fn publication(&self) -> &str {
        &self.publication
    }

    /// The room id the bridge knows it under.
    pub fn room(&self) -> &str {
        &self.room
    }

    /// The most the visitor holds anywhere in the room.
    pub fn caps(&self) -> Mask {
        self.caps
    }

    /// A guest's text in this room, while the site's guest chat switch is on and the room lets
    /// guests send. Which channels take it is the bridge's decision.
    pub fn guest_send(&self, _: &On<'_, GuestChat>) -> Result<RoomSend<'_>, ApiError> {
        match self.caps & GUEST_CHAT == GUEST_CHAT {
            true => Ok(RoomSend { room: self }),
            false => Err(not_found()),
        }
    }

    /// A guest's seat in the voice of this room, while the site's guest voice switch is on and the
    /// room lets guests into voice. Which channels take it is the bridge's decision.
    pub fn guest_seat(&self, _: &On<'_, GuestVoice>) -> Result<RoomSeat<'_>, ApiError> {
        match self.caps & GUEST_VOICE == GUEST_VOICE {
            true => Ok(RoomSeat { room: self }),
            false => Err(not_found()),
        }
    }

    /// What the visitor holds in a voice channel the bridge shows them: View channels, and
    /// Connect and Speak where the bridge says guests may join and talk there.
    pub fn voice_perms(&self, connect: bool, speak: bool) -> Mask {
        let joined = match (connect, speak) {
            (true, true) => GUEST_VOICE,
            (true, false) => value("Connect"),
            (false, _) => 0,
        };
        self.caps & (VIEW | joined)
    }

    /// What the visitor holds in a channel the bridge shows them, with or without what was
    /// said before they came, and with or without guest text there.
    pub fn channel_perms(&self, history: bool, send: bool) -> Mask {
        let shown = match history {
            true => VIEW | HISTORY,
            false => VIEW,
        };
        let sent = match send {
            true => GUEST_CHAT,
            false => 0,
        };
        self.caps & (shown | sent | !(VIEW | HISTORY | GUEST_CHAT))
    }
}

/// A guest may send text in this published room. Only `ResolvedRoom::guest_send` makes one.
pub struct RoomSend<'a> {
    room: &'a ResolvedRoom,
}

impl RoomSend<'_> {
    pub fn room(&self) -> &ResolvedRoom {
        self.room
    }
}

/// A guest may join the voice of this published room. Only `ResolvedRoom::guest_seat` makes
/// one.
pub struct RoomSeat<'a> {
    room: &'a ResolvedRoom,
}

impl RoomSeat<'_> {
    pub fn room(&self) -> &ResolvedRoom {
        self.room
    }
}

/// Whether the site lets anyone outside read published rooms at all.
fn site_reads(settings: &Settings) -> bool {
    let switches = Switches::site(settings);
    switches.part::<P2pFeature>().is_some()
        && switches.part::<WidgetBridge>().is_some()
        && switches.part::<PublicReading>().is_some()
}

struct Row3 {
    id: String,
    room: String,
    place: visitor::PlaceOptIn,
}

fn row(r: &sqlx::any::AnyRow) -> sqlx::Result<Row3> {
    Ok(Row3 {
        id: r.try_get(0)?,
        room: r.try_get(1)?,
        place: visitor::PlaceOptIn {
            read: r.try_get::<i64, _>(2)? != 0,
            chat: r.try_get::<i64, _>(3)? != 0,
            voice: r.try_get::<i64, _>(4)? != 0,
        },
    })
}

fn decided(settings: &Settings, found: Row3, signed_in: bool) -> Option<ResolvedRoom> {
    let Row3 { id, room, place } = found;
    let site = visitor::Site {
        guests: settings.guests_enabled,
        chat: settings.guest_chat_enabled,
        voice: settings.guest_voice_enabled,
    };
    let caps = visitor::caps(site, place, signed_in);
    (site_reads(settings) && caps & VIEW != 0).then_some(ResolvedRoom {
        publication: id,
        room,
        caps,
    })
}

/// What a visitor shows besides who they are.
pub enum RoomProof<'a> {
    /// Nothing: they read what the room opens to everyone outside.
    None,
    /// The key of a private read link of the room, which `link` holds.
    ReadLink(&'a ReadLink),
}

/// A private read link whose key the visitor showed. Only the frames module makes one, for a
/// frame session that was opened with the link's key.
pub struct ReadLink {
    publication: String,
}

impl ReadLink {
    pub(in crate::api) fn of(publication: &str) -> Self {
        Self {
            publication: publication.to_string(),
        }
    }
}

/// Whether the site serves published rooms through its bridge at all.
fn site_serves(settings: &Settings) -> bool {
    let switches = Switches::site(settings);
    switches.part::<P2pFeature>().is_some() && switches.part::<WidgetBridge>().is_some()
}

/// The published room `publication` as `viewer` reads it from outside: only while the site
/// serves P2P rooms through its bridge and lets people outside read, the room is published here
/// and its members let visitors read. The holder of a private read link of the room reads
/// through it whatever the room opens to everyone else, and holds nothing more. Everything else
/// is the same 404; a guest while guest access is off gets that refusal.
pub async fn resolve_room(
    db: &Db,
    publication: &str,
    viewer: Option<&User>,
    proof: &RoomProof<'_>,
) -> Result<ResolvedRoom, ApiError> {
    crate::api::require_guest_ok(db, viewer).await?;
    let settings = Settings::cached(db).await;
    let linked = matches!(proof, RoomProof::ReadLink(link) if link.publication == publication);
    let open = match linked {
        true => site_serves(&settings),
        false => site_reads(&settings),
    };
    if !open {
        return Err(not_found());
    }
    let found =
        sqlx::query("SELECT id, room, read, chat, voice FROM room_publications WHERE id = $1")
            .bind(publication)
            .fetch_optional(db)
            .await?
            .ok_or_else(not_found)?;
    let found = row(&found)?;
    if linked {
        return Ok(ResolvedRoom {
            publication: found.id,
            room: found.room,
            caps: VIEW | HISTORY,
        });
    }
    decided(&settings, found, viewer.is_some()).ok_or_else(not_found)
}

/// The published room `publication` for a realtime connection that asks to follow it. The
/// socket has already admitted the connection as an account or a guest.
pub(crate) async fn follow_room(
    db: &Db,
    publication: &str,
    signed_in: bool,
) -> sqlx::Result<Option<ResolvedRoom>> {
    let settings = Settings::cached(db).await;
    if !site_reads(&settings) {
        return Ok(None);
    }
    let found =
        sqlx::query("SELECT id, room, read, chat, voice FROM room_publications WHERE id = $1")
            .bind(publication)
            .fetch_optional(db)
            .await?;
    Ok(match found {
        Some(found) => decided(&settings, row(&found)?, signed_in),
        None => None,
    })
}

/// The publication of `room` while people outside read it, as a visitor without an account
/// holds it. For what the bridge sends about the room on its own.
pub(crate) async fn readable_room(db: &Db, room: &str) -> sqlx::Result<Option<ResolvedRoom>> {
    let settings = Settings::cached(db).await;
    if !site_reads(&settings) {
        return Ok(None);
    }
    let found =
        sqlx::query("SELECT id, room, read, chat, voice FROM room_publications WHERE room = $1")
            .bind(room)
            .fetch_optional(db)
            .await?;
    Ok(match found {
        Some(found) => decided(&settings, row(&found)?, true),
        None => None,
    })
}
