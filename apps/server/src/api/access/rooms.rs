//! P2P rooms published through the instance's bridge, as people outside them read them.

use rchat_perms::masks::{HISTORY, VIEW};
use rchat_perms::{Mask, visitor};
use rchat_settings::features::{P2pFeature, PublicReading, WidgetBridge};
use sqlx::Row;

use super::not_found;
use super::switches::Switches;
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

    /// What the visitor holds in a channel the bridge shows them, with or without what was
    /// said before they came.
    pub fn channel_perms(&self, history: bool) -> Mask {
        let shown = match history {
            true => VIEW | HISTORY,
            false => VIEW,
        };
        self.caps & (shown | !(VIEW | HISTORY))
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

/// The published room `publication` as `viewer` reads it from outside: only while the site
/// serves P2P rooms through its bridge and lets people outside read, the room is published here
/// and its members let visitors read. Everything else is the same 404; a guest while guest
/// access is off gets that refusal.
pub async fn resolve_room(
    db: &Db,
    publication: &str,
    viewer: Option<&User>,
) -> Result<ResolvedRoom, ApiError> {
    crate::api::require_guest_ok(db, viewer).await?;
    let settings = Settings::cached(db).await;
    if !site_reads(&settings) {
        return Err(not_found());
    }
    let found =
        sqlx::query("SELECT id, room, read, chat, voice FROM room_publications WHERE id = $1")
            .bind(publication)
            .fetch_optional(db)
            .await?
            .ok_or_else(not_found)?;
    decided(&settings, row(&found)?, viewer.is_some()).ok_or_else(not_found)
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
