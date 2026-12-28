use crate::api::SettingsExt as _;
use std::collections::HashMap;

use rchat_settings::features::{self as fs, AssetUploads};
use sqlx::Row;

use crate::api::access::switches::{On, Switches};
use crate::api::{ApiError, MediaRef, Message, ProfanityTarget, Settings};
use crate::db::{Db, MediaKind, User};

/// Most delivered copies that one file view looks through, each checked by the access gate.
const COPY_VIEWS_MAX: i64 = 50;

/// The original's live server file, allowed in the receiving channel.
pub(in crate::api) struct CopiedFile<'a> {
    media: &'a MediaRef,
    _files: On<'a, fs::Attachments>,
    _uploads: On<'a, AssetUploads>,
}

impl<'a> CopiedFile<'a> {
    pub(super) fn of(
        original: &'a Message,
        switches: &'a Switches,
        settings: &Settings,
    ) -> Result<Option<Self>, ApiError> {
        let Some(media) = original
            .media
            .as_ref()
            .filter(|m| m.kind == MediaKind::Server && !m.removed)
        else {
            return Ok(None);
        };
        let (files, uploads) = crate::api::messages::server_files(switches)?;
        settings.check_profanity(ProfanityTarget::FileNames, &media.filename)?;
        if let Some(alt) = &media.alt {
            settings.check_profanity(ProfanityTarget::Messages, alt)?;
        }
        Ok(Some(Self {
            media,
            _files: files,
            _uploads: uploads,
        }))
    }

    pub(in crate::api) fn media(&self) -> &MediaRef {
        self.media
    }
}

/// The file of a copy row: live while its published original still carries it.
pub(crate) struct Carried {
    id: String,
    size: Option<i64>,
    mime: Option<String>,
    spoiler: bool,
    live: Option<Option<i64>>,
}

/// The follow columns `Carried::read` takes, after the caller's own.
pub(crate) const CARRIED_COLS: &str =
    "f.media_id,f.media_size,f.media_mime,f.media_spoiler,o.id,o.media_expires_at";
/// Joins the original only while it carries the copy's file.
pub(crate) const CARRIED_JOIN: &str = "LEFT JOIN messages o ON o.id=f.source_id AND o.media_id=f.media_id AND o.media_kind='server' AND o.media_removed=0";

impl Carried {
    pub(crate) fn read(row: &sqlx::any::AnyRow, at: usize) -> sqlx::Result<Option<Self>> {
        let Some(id) = row.try_get::<Option<String>, _>(at)? else {
            return Ok(None);
        };
        Ok(Some(Self {
            id,
            size: row.try_get(at + 1)?,
            mime: row.try_get(at + 2)?,
            spoiler: row.try_get::<i64, _>(at + 3)? != 0,
            live: row
                .try_get::<Option<i64>, _>(at + 4)?
                .map(|_| row.try_get(at + 5))
                .transpose()?,
        }))
    }

    /// The copy's file under the name and description stored with the copy.
    fn media(self, filename: String, alt: Option<String>) -> MediaRef {
        let Self {
            id,
            size,
            mime,
            spoiler,
            live,
        } = self;
        MediaRef {
            id,
            filename,
            kind: MediaKind::Server,
            hoster: None,
            expires_at: live.flatten(),
            size: live.and(size),
            mime,
            sha256: None,
            removed: live.is_none(),
            removed_by_author: false,
            spoiler,
            alt: live.and(alt),
            placeholder: None,
            placement: None,
        }
    }
}

/// Resolve copies from their follow rows. A shared room with no local file
/// carries only an unavailable marker and has no follow row to resolve.
pub(crate) fn fill(messages: &mut [Message], mut found: HashMap<i64, Carried>) {
    for m in messages {
        if m.media.as_ref().is_some_and(|f| f.id.is_empty()) {
            m.media = match (found.remove(&m.id), m.media.take()) {
                (Some(file), Some(named)) => {
                    let mut media = file.media(named.filename, named.alt);
                    crate::api::disappearing::bound(&mut media, m.expires_at);
                    Some(media)
                }
                (None, Some(marker))
                    if m.follow.is_none()
                        && marker.removed
                        && marker.filename == crate::fed::rooms::FILE_UNAVAILABLE =>
                {
                    Some(marker)
                }
                (_, _) => None,
            };
        }
    }
}

/// The live file of the copy `id`, named as the copy names it.
pub(in crate::api) async fn copied(
    db: &Db,
    id: i64,
    filename: String,
    alt: Option<String>,
) -> Result<Option<MediaRef>, ApiError> {
    let sql = format!(
        "SELECT {CARRIED_COLS} FROM follow_copies f {CARRIED_JOIN} WHERE f.message_id=$1 AND f.media_id IS NOT NULL"
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_optional(db)
        .await?;
    Ok(match row {
        Some(row) => Carried::read(&row, 0)?
            .map(|c| c.media(filename, alt))
            .filter(|m| !m.removed),
        None => None,
    })
}

/// Copies carrying the live file `media_id` in servers `user` belongs to, for the access gate.
/// Guests and readers without an account see a copied file only through its original.
pub(in crate::api) async fn copies_of(
    db: &Db,
    media_id: &str,
    user: Option<&User>,
) -> Result<Vec<i64>, ApiError> {
    let Some(user) = user else {
        return Ok(Vec::new());
    };
    let listed =
        crate::api::access::joining::Joined::listed_sql(&crate::api::Settings::cached(db).await);
    let sql = format!(
        "SELECT f.message_id FROM follow_copies f {CARRIED_JOIN} WHERE f.media_id=$1 AND f.message_id IS NOT NULL AND o.id IS NOT NULL AND EXISTS (SELECT 1 FROM members m WHERE m.server=f.server AND m.username=$2 AND {listed}) LIMIT $3"
    );
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(media_id)
        .bind(&user.username)
        .bind(COPY_VIEWS_MAX)
        .fetch_all(db)
        .await?)
}
