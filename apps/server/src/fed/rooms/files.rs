//! Shared attachments are ordinary hosted uploads. A room event commits to
//! the native block root and the SHA-256 used by RoomsService.File. Neither
//! digest nor a peer-provided identifier ever grants access to local media.
use super::*;
use crate::{
    api::{access::switches::Switches, media, upload_expiry},
    fed::servers::capacity,
    infrastructure::{placement::buckets, stores},
};
use rchat_p2p_proto::{
    content::is_attachment,
    event2::wire_checks,
    hashing::{BLOCK, blob_root_of, block_count},
};
use rchat_placement::Class;
use rchat_settings::features::{AssetUploads, Attachments};
use sha2::{Digest, Sha256};

// The same relationship must still exist when we serve a chunk, request
// another one, and publish a local copy. No global lookup by digest.
macro_rules! carriers {
    ($cols:literal, $joins:literal, $filter:literal) => {
        concat!(links!("SELECT a.room,a.event,a.message,a.sha256,l.wire,l.local_event,
          i.ik,i.dk,i.member,i.door,k.ch,k.channel,r.home,r.original,r.server,r.owner_ik,p.host,"),
          $cols,
          " FROM fed_room_files a JOIN fed_room_log l
            ON l.room=a.room AND l.event=a.event AND l.message=a.message AND l.layer='c'
          JOIN fed_rooms r ON r.room=a.room
          JOIN links p ON p.room=r.room AND p.state='live'
          JOIN fed_room_identities i ON i.room=l.room AND i.ik=l.author AND i.dk=l.dev AND i.joined=1
          JOIN fed_room_channels k ON k.room=l.room AND k.ch=l.ch
          JOIN channels c ON c.id=k.channel AND c.server=r.server AND c.text_only=0
          JOIN members s ON s.server=r.server AND s.username=i.member AND s.gate=0
          JOIN messages m ON m.id=l.message AND m.channel_id=k.channel AND m.author=i.member ",
          $joins,
          " WHERE m.kind='user' AND m.media_kind='server' AND m.e2ee=0 AND m.body IS NULL
          AND m.expires_at IS NULL AND m.fwd_created_at IS NULL AND m.webhook_id IS NULL
          AND NOT EXISTS(SELECT 1 FROM fed_room_parked z WHERE z.room=a.room AND z.event=a.event)
          AND NOT EXISTS(SELECT 1 FROM room_hidden h WHERE h.room=a.room AND (
              (h.kind='event' AND h.target=a.event) OR (h.kind='file' AND h.target=a.sha256)
              OR (h.kind='host' AND h.target=i.door)))
          AND NOT EXISTS(SELECT 1 FROM server_fed_hosts x WHERE x.server=r.server
              AND x.list='ban' AND (x.host=p.host OR x.host=i.door))
          AND ((l.local_event=1 AND i.secrets IS NOT NULL AND EXISTS(
              SELECT 1 FROM users u WHERE u.username=i.member AND u.uid=i.uid
              AND u.suspended_at IS NULL AND u.password_hash<>'!purging'))
            OR (l.local_event=0 AND i.uid IS NULL AND i.secrets IS NULL
              AND NOT EXISTS(SELECT 1 FROM users u WHERE u.username=i.member)
              AND EXISTS(SELECT 1 FROM fed_people f WHERE f.name=i.member
              AND f.host=i.door AND f.name=f.username || '@' || f.host AND f.gone_at IS NULL))) AND ",
          $filter)
    };
}

mod policy;
mod pull;
mod restore;
mod source;
#[cfg(test)]
mod tests;

pub(crate) use pull::sync;
pub(super) use restore::restored;
pub(super) use source::file;

// row_message presents a name without an id as unavailable. Do not give
// clients a URL, the sender's name for a refused file, or a synthetic id.
pub(crate) const UNAVAILABLE: &str = "File unavailable on the local copy";

// Even a full chunk must fit alongside its protobuf fields.
fn ceiling(state: &AppState) -> usize {
    BODY.min(state.limits.fed_body_kib.saturating_mul(1024))
}

fn chunk(state: &AppState) -> usize {
    ceiling(state).saturating_sub(32)
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Attachment {
    h: String,
    size: u64,
    blocks: u64,
    sha256: String,
    name: String,
    mime: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    spoiler: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    alt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    class: Option<Class>,
}

impl Attachment {
    fn parse(value: &Value) -> Result<Self, ApiError> {
        let [item] = value.as_array().ok_or_else(invalid)?.as_slice() else {
            return Err(invalid());
        };
        if !is_attachment(item) {
            return Err(invalid());
        }
        let file: Self = serde_json::from_value(item.clone()).map_err(|_| invalid())?;
        if file.sha256.len() != 64
            || !file
                .sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || !matches!(
                file.class,
                None | Some(Class::Attachment | Class::VoiceMessage)
            )
        {
            return Err(invalid());
        }
        Ok(file)
    }

    // Re-read the admitted bytes. Neither the lookup index nor a replacement
    // hosted row may introduce a different file, device or channel.
    fn signed(row: &sqlx::any::AnyRow) -> Result<Self, ApiError> {
        let e = Event::parse(row.try_get("wire")?)?;
        let room: String = row.try_get("room")?;
        let checked = wire_checks(&e.value, Some(&room), Some(&json!(engine::RULES)), true)
            .map_err(|_| not_found())?;
        if checked.id != row.try_get::<String, _>("event")?
            || e.field("L") != "c"
            || e.field("t") != "msg"
            || e.field("a") != row.try_get::<String, _>("ik")?
            || e.field("dev") != row.try_get::<String, _>("dk")?
            || e.body("ch") != row.try_get::<String, _>("ch")?
        {
            return Err(not_found());
        }
        let file = Self::parse(&e.value["c"]["att"])?;
        if file.sha256 != row.try_get::<String, _>("sha256")? {
            return Err(not_found());
        }
        Ok(file)
    }

    fn class(&self) -> Class {
        self.class.unwrap_or(Class::Attachment)
    }

    fn matches(&self, hashes: &[u8]) -> bool {
        hashes.len() as u64 == block_count(self.size) * 32
            && self.h == blob_root_of(self.size, hashes)
    }
}

async fn index(
    tx: &mut AnyConnection,
    id: &str,
    file: &Attachment,
    hashes: &[u8],
) -> Result<(), ApiError> {
    sqlx::query(
        "INSERT INTO fed_room_file_blocks(media,sha256,hashes) VALUES($1,$2,$3)
        ON CONFLICT(media) DO UPDATE SET sha256=excluded.sha256,hashes=excluded.hashes",
    )
    .bind(id)
    .bind(&file.sha256)
    .bind(hashes)
    .execute(tx)
    .await?;
    Ok(())
}

/// Called inside the same writer as both the new message and its signature,
/// including when converting existing history. Preserve reply/thread fields.
pub(super) async fn outbound(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
    id: i64,
    mut body: Value,
) -> Result<Value, ApiError> {
    if body.get("att").is_some() {
        return Err(invalid());
    }
    let Some(upload) = source::Upload::of(tx, room, id, &body).await? else {
        return Ok(body);
    };
    let (file, hashes) = upload.describe(state, tx).await?;
    index(tx, &upload.id, &file, &hashes).await?;
    body["att"] = json!([file]);
    Ok(body)
}

/// The caller has just inserted the admitted event in this transaction.
/// A refusal of the file by local policy must never break the device chain.
pub(super) async fn record(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
    event: &Event,
    local: bool,
    id: i64,
) -> Result<(), ApiError> {
    let Some(value) = event.value["c"].get("att") else {
        return Ok(());
    };
    let file = Attachment::parse(value)?;
    if event.field("L") != "c" || event.field("t") != "msg" {
        return Err(invalid());
    }
    let media: Option<String> = if local {
        let (media, hashes): (String, Vec<u8>) = sqlx::query_as(
            "SELECT m.media_id,b.hashes FROM messages m JOIN fed_room_file_blocks b ON b.media=m.media_id
             WHERE m.id=$1 AND m.media_kind='server' AND m.media_removed=0 AND b.sha256=$2")
            .bind(id).bind(&file.sha256).fetch_optional(&mut *tx).await?.ok_or_else(invalid)?;
        if !file.matches(&hashes) {
            return Err(invalid());
        }
        Some(media)
    } else {
        let changed = sqlx::query(
            "UPDATE messages SET media_filename=$2,media_removed=1 WHERE id=$1
             AND media_id IS NULL AND media_filename IS NULL AND media_removed=0 AND e2ee=0 AND body IS NULL")
            .bind(id).bind(UNAVAILABLE).execute(&mut *tx).await?;
        if changed.rows_affected() != 1 {
            return Err(invalid());
        }
        None
    };
    let result = sqlx::query(
        "INSERT INTO fed_room_files(room,event,message,sha256,media)
         SELECT l.room,l.event,l.message,$4,$5 FROM fed_room_log l
         JOIN fed_room_identities i ON i.room=l.room AND i.ik=l.author AND i.dk=l.dev AND i.joined=1
         JOIN fed_room_channels k ON k.room=l.room AND k.ch=l.ch
         JOIN messages m ON m.id=l.message AND m.channel_id=k.channel AND m.author=i.member
         WHERE l.room=$1 AND l.event=$2 AND l.message=$3 AND l.layer='c' AND l.local_event=$6",
    )
    .bind(&room.id)
    .bind(&event.id)
    .bind(id)
    .bind(&file.sha256)
    .bind(media)
    .bind(i64::from(local))
    .execute(&mut *tx)
    .await?;
    if result.rows_affected() != 1 {
        return Err(invalid());
    }
    if local {
        // Counting the resulting bindings covers wire + media and charges
        // the same local upload only once across repeated conversions.
        capacity::room_store(state, tx, 0).await?;
    }
    Ok(())
}
