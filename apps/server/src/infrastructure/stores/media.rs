//! Adapts a hosted upload to the instance backend. Existing sealed chunks
//! retain their ring keys and range reads. End-to-end bodies already contain
//! the sender's ciphertext. Neither path creates a second, unreadable envelope.

use std::io::{self, Write};

use rchat_placement::{Class, Exposure, KeyHome, Level, Placement, Store};
use rchat_stores::{Error, Stage, StoredRef};
use serde::Serialize;
use sqlx::{AnyConnection, Row};
use utoipa::ToSchema;

use super::{Choice, Policy};
use crate::api::access::{Missing, missing};
use crate::api::media::stored::Stored;
use crate::api::{ApiError, MediaRef};
use crate::db::{self, Db};

/// A successful upload keeps the ordinary media reference at the top level.
#[derive(Serialize)]
pub(crate) struct UploadedMedia {
    /// The reference used to attach the file to a message.
    #[serde(flatten)]
    pub(crate) media: MediaRef,
    /// Where the accepted bytes live and how they are protected.
    pub(crate) placement: MediaPlacement,
}

/// A reader's view of one file. No secret or operator address is included.
#[derive(Serialize, ToSchema)]
pub(crate) struct MediaPlacement {
    /// The file type whose storage rule was used.
    #[schema(value_type = String)]
    class: Class,
    /// The destination. Both database chunks and operator S3 use instance.
    #[schema(value_type = String)]
    store: Store,
    /// Clear for plain bytes, ciphertext for sealed or end-to-end bytes.
    exposure: &'static str,
    /// Content identifier, absent on the instance backend.
    cid: Option<String>,
    /// Storage tier, absent on the instance backend.
    tier: Option<String>,
    /// File size in bytes after public-store padding. Instance files have no padding.
    padded_size: u64,
}

impl MediaPlacement {
    pub(crate) fn of(placement: &Placement) -> Self {
        Self::instance(
            placement.class(),
            placement.exposure() != Exposure::Clear,
            placement.size(),
        )
    }

    fn instance(class: Class, encrypted: bool, size: u64) -> Self {
        Self {
            class,
            store: Store::Instance,
            exposure: if encrypted { "ciphertext" } else { "clear" },
            cid: None,
            tier: None,
            padded_size: size,
        }
    }

    /// Read the live seal state. An earlier plain upload can become sealed
    /// when attached to a message or when the place changes its settings.
    pub(super) async fn read(db: &Db, id: &str, now: i64) -> Result<Self, ApiError> {
        let row = sqlx::query(
            "SELECT m.size, m.seal_key, m.e2ee, p.class FROM media m
             LEFT JOIN media_placement p ON p.media_id = m.id
             WHERE m.id = $1 AND (m.disappear_at IS NULL OR
             (m.disappear_at > $2 AND m.disappear_at > (SELECT instant FROM message_clock)))",
        )
        .bind(id)
        .bind(now)
        .fetch_optional(db)
        .await?
        .ok_or_else(|| missing(Missing::Media))?;
        let size = u64::try_from(row.try_get::<i64, _>(0)?).map_err(ApiError::internal)?;
        let encrypted =
            row.try_get::<Option<i64>, _>(1)?.is_some() || row.try_get::<i64, _>(2)? != 0;
        Ok(Self::instance(
            file_class(row.try_get(3)?)?,
            encrypted,
            size,
        ))
    }
}

fn file_class(class: Option<String>) -> Result<Class, ApiError> {
    match class.as_deref() {
        None | Some("attachment") => Ok(Class::Attachment),
        Some("voice_message") => Ok(Class::VoiceMessage),
        _ => Err(ApiError::internal("Invalid media placement class")),
    }
}

/// Never reinterpret an outside placement as permission to use the instance.
pub(crate) fn require_instance(placement: &Placement, size: usize) -> Result<(), ApiError> {
    if placement.store() != Store::Instance || placement.size() != size as u64 {
        return Err(ApiError::internal(
            "The file does not match its instance placement",
        ));
    }
    Ok(())
}

/// The existing upload buffer is immutable and already charged to the sender.
/// Check each clear block against it so commit can release the same bytes to
/// the asynchronous backend without allocating a second file-sized buffer.
struct BufferedStage<'a>(&'a [u8]);

impl Write for BufferedStage<'_> {
    fn write(&mut self, block: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .strip_prefix(block)
            .ok_or(io::ErrorKind::InvalidData)?;
        Ok(block.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Stage for BufferedStage<'_> {
    type Receipt = ();

    fn commit(self, object: &StoredRef) -> Result<(), Error> {
        if !self.0.is_empty() || object.store() != Store::Instance || object.key_ref().is_some() {
            return Err(Error::Access);
        }
        Ok(())
    }
}

/// Device ciphertext remains opaque even in a place that also seals at rest.
pub(crate) fn level(end_to_end: bool, sealed: bool) -> Level {
    if end_to_end {
        Level::EndToEnd
    } else if sealed {
        Level::Sealed
    } else {
        Level::Plain
    }
}

/// This endpoint accepts only ordinary attachments and voice messages.
/// The early check uses zero bytes and is never used to publish the file.
pub(crate) async fn upload_plan(
    db: &Db,
    server: Option<&str>,
    class: Class,
    choice: Choice,
    level: Level,
    max: usize,
    size: usize,
) -> Result<Placement, ApiError> {
    if !matches!(class, Class::Attachment | Class::VoiceMessage) {
        return Err(ApiError::invalid(
            "Choose attachment or voice_message",
            "class",
        ));
    }
    let policy = Policy::load(&mut *db.acquire().await?, server, max as u64).await?;
    policy.placement(class, level, size, choice)
}

/// Decide after the upload treatment. Clear uploads go through the shared
/// store's length and staging checks off the request thread. Ciphertext is
/// bound to its existing key path at the instance write boundary.
pub(crate) async fn prepare(
    db: &Db,
    server: Option<&str>,
    class: Class,
    choice: Choice,
    sealed: bool,
    max: usize,
    data: Stored,
) -> Result<(Placement, Stored), ApiError> {
    let placement = upload_plan(
        db,
        server,
        class,
        choice,
        level(data.end_to_end(), sealed),
        max,
        data.len(),
    )
    .await?;
    if placement.exposure() != Exposure::Clear {
        return Ok((placement, data));
    }
    tokio::task::spawn_blocking(move || {
        let mut source = &data[..];
        rchat_stores::put(&placement, None, &mut source, BufferedStage(&data))
            .map_err(|_| ApiError::internal("Could not stage the instance file"))?;
        Ok((placement, data))
    })
    .await
    .map_err(ApiError::internal)?
}

/// Keep non-default classes in the same transaction as the file. All older
/// uploads, and ordinary attachments, need no additional row or backfill.
pub(crate) async fn record(
    conn: &mut AnyConnection,
    id: &str,
    placement: &Placement,
) -> Result<(), ApiError> {
    match placement.class() {
        Class::Attachment => {}
        Class::VoiceMessage => {
            sqlx::query(
                "INSERT INTO media_placement(media_id, class) VALUES ($1, 'voice_message')",
            )
            .bind(id)
            .execute(&mut *conn)
            .await?;
        }
        _ => return Err(ApiError::internal("Invalid upload class")),
    }
    if placement.exposure() == Exposure::Ciphertext(KeyHome::Envelope) {
        db::media::mark_e2ee(conn, id).await?;
    }
    Ok(())
}

/// A file may have been uploaded before the sender picked a place. Recheck
/// the actual destination after ownership and message access are established
/// and before the message commits, including for forwarded attachments.
pub(crate) async fn at_send(
    conn: &mut AnyConnection,
    channel: Option<i64>,
    id: &str,
) -> Result<(), ApiError> {
    let server = match channel {
        Some(id) => Some(
            db::kept::server_of(conn, id)
                .await?
                .ok_or_else(crate::api::access::not_found)?,
        ),
        None => None,
    };
    let class = sqlx::query_scalar("SELECT class FROM media_placement WHERE media_id = $1")
        .bind(id)
        .fetch_optional(&mut *conn)
        .await?;
    // Size limits were charged at upload. A later lower limit must not
    // retroactively block a file already accepted by the instance.
    let policy = Policy::load(conn, server.as_deref(), u64::MAX).await?;
    policy.placement(
        file_class(class)?,
        Level::Plain,
        0,
        Choice {
            store: Some(Store::Instance),
            saved: None,
        },
    )?;
    Ok(())
}
