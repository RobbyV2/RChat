//! A checkpoint is an immutable signed prefix, including on a retry.
//! A manifest is just transport metadata. No table is projected until the
//! complete transfer has also passed the normal owner and ACL verification.
use super::*;
use sha2::{Digest, Sha256};

const MANIFEST: &[u8] = b"rchat-room-checkpoint-v1\n";
const PART: usize = BODY - 512;
pub(super) const MAX_TRANSFER: usize = 64 * 1024 * 1024;
const RETENTION: i64 = 30 * 86_400;

pub(super) fn since(state: &AppState, now: i64) -> i64 {
    let days = state.limits.fed_room_history_days;
    if days == 0 {
        0
    } else {
        now.saturating_sub(i64::from(days) * 86_400).max(0)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    bytes: usize,
    digest: String,
    frontier: String,
}

fn frontier(data: &[u8]) -> Result<String, ApiError> {
    #[derive(Deserialize)]
    struct Header {
        cp: Heads,
    }
    #[derive(Deserialize)]
    struct Heads {
        frontier: Vec<String>,
    }
    let header: Header = serde_json::from_slice(data).map_err(|_| invalid())?;
    let first = header.cp.frontier.into_iter().next().ok_or_else(invalid)?;
    id_bytes(&first)?;
    Ok(first)
}

pub(super) fn offer(data: Vec<u8>, genesis_len: usize) -> Result<Vec<u8>, ApiError> {
    if data.len() > MAX_TRANSFER {
        return Err(unavailable(
            "The checkpoint exceeds the verified transfer limit.",
        ));
    }
    if data.len() + genesis_len + 1024 <= BODY {
        return Ok(data);
    }
    let descriptor = Manifest {
        bytes: data.len(),
        digest: b64u(&Sha256::digest(&data)),
        frontier: frontier(&data)?,
    };
    let mut wire = MANIFEST.to_vec();
    serde_json::to_writer(&mut wire, &descriptor).map_err(ApiError::internal)?;
    Ok(wire)
}

pub(super) fn page(
    data: Vec<u8>,
    request: &pb::CheckpointRequest,
    pending_offer: bool,
) -> Result<pb::CheckpointResponse, ApiError> {
    let frontier = id_bytes(&frontier(&data)?)?;
    // A named recipient fetching the offer has to present its exact
    // frontier. A pending offer grants no other room services.
    if ((pending_offer || request.part != 0 || !request.frontier.is_empty())
        && request.frontier != frontier)
        || data.len() > MAX_TRANSFER
    {
        return Err(not_found());
    }
    let start = (request.part as usize)
        .checked_mul(PART)
        .filter(|n| *n < data.len())
        .ok_or_else(not_found)?;
    let end = (start + PART).min(data.len());
    let last = end == data.len();
    Ok(pb::CheckpointResponse {
        found: true,
        frontier,
        data: if start == 0 && last {
            data
        } else {
            data[start..end].to_vec()
        },
        last,
    })
}

impl Manifest {
    fn check(
        &self,
        room: &[u8],
        part: u32,
        page: pb::CheckpointResponse,
        assembled: &mut Vec<u8>,
    ) -> Result<(), ApiError> {
        let offset = (part as usize).checked_mul(PART).ok_or_else(invalid)?;
        if room.len() != 32
            || !page.found
            || offset != assembled.len()
            || offset >= self.bytes
            || page.frontier != id_bytes(&self.frontier)?
            || page.data.len() != (self.bytes - offset).min(PART)
            || page.last != (offset + page.data.len() == self.bytes)
        {
            return Err(invalid());
        }
        assembled.extend_from_slice(&page.data);
        if page.last
            && (b64u(&Sha256::digest(&*assembled)) != self.digest
                || frontier(assembled)? != self.frontier)
        {
            return Err(invalid());
        }
        Ok(())
    }
}

pub(super) async fn fetch(
    state: &AppState,
    peer: &Origin,
    request: &mut pb::OfferRequest,
) -> Result<(), ApiError> {
    let Some(raw) = request.server.strip_prefix(MANIFEST) else {
        return Ok(());
    };
    let manifest: Manifest = serde_json::from_slice(raw).map_err(|_| invalid())?;
    if !(1..=MAX_TRANSFER).contains(&manifest.bytes)
        || manifest.bytes + request.genesis.len() + 1024 <= BODY
    {
        return Err(invalid());
    }
    id_bytes(&manifest.digest)?;
    let frontier = id_bytes(&manifest.frontier)?;
    let genesis = Event::parse(request.genesis.clone())?;
    if genesis.id != b64u(&request.room)
        || genesis.field("t") != "genesis"
        || genesis.value["c"]["shared"]["home"] != peer.authority()
        || rchat_p2p_proto::event2::wire_checks(
            &genesis.value,
            None,
            Some(&json!(engine::RULES)),
            true,
        )
        .is_err()
    {
        return Err(invalid());
    }
    let mut data = Vec::new();
    for part in 0..manifest.bytes.div_ceil(PART) as u32 {
        let page = delivery::call(
            state,
            peer,
            protocol::CHECKPOINT,
            pb::CheckpointRequest {
                room: request.room.clone(),
                frontier: frontier.clone(),
                part,
            },
        )
        .await
        .map_err(|_| ApiError::unavailable("Waiting for a checkpoint page.", Some(2)))?;
        manifest.check(&request.room, part, page, &mut data)?;
    }
    request.server = data;
    Ok(())
}

/// Record the end of sharing once. A retry, a late Leave, and a later
/// partnership may never shorten the previous room's retention period.
pub(super) async fn archive(tx: &mut AnyConnection, id: &str, now: i64) -> Result<(), ApiError> {
    let added=sqlx::query(links!(
        "INSERT INTO fed_room_archives(room,archived_until)
         SELECT room,$2 FROM fed_rooms r WHERE r.room=$1 AND r.home<>r.host
           AND NOT EXISTS(SELECT 1 FROM links WHERE room=$1 AND state IN ('offered','joining','live'))
         ON CONFLICT(room) DO NOTHING"
    )).bind(id).bind(now.saturating_add(RETENTION)).execute(&mut *tx).await?;
    if added.rows_affected() == 1 {
        sqlx::query(links!(
            "INSERT INTO fed_room_lineage(server,room)
             SELECT server,room FROM fed_rooms WHERE room=$1
               AND EXISTS(SELECT 1 FROM links WHERE room=$1 AND last_ok IS NOT NULL)
             ON CONFLICT(server) DO UPDATE SET room=excluded.room"
        ))
        .bind(id)
        .execute(tx)
        .await?;
    }
    Ok(())
}

/// Delete only expired home logs. A stopped projection remains read-only
/// until its operator deletes it. A queued Leave keeps its durable link.
pub(super) async fn expire(db: &Db, now: i64) -> Result<(), ApiError> {
    let row:Option<(String,String)>=sqlx::query_as(links!(
        "SELECT r.room,r.server FROM fed_room_archives a JOIN fed_rooms r ON r.room=a.room
         WHERE a.archived_until<=$1 AND r.home<>r.host
           AND NOT EXISTS(SELECT 1 FROM links l WHERE l.room=r.room AND l.state NOT IN ('stopped','refused'))
         ORDER BY a.archived_until,r.room LIMIT 1"
    )).bind(now).fetch_optional(db).await?;
    let Some((id, server)) = row else {
        return Ok(());
    };
    let mut tx = db::begin_write(db).await?;
    db::lock_server(&mut tx, &server).await?;
    if sqlx::query(links!(
        "SELECT 1 FROM fed_room_archives a JOIN fed_rooms r ON r.room=a.room
         WHERE a.room=$1 AND a.archived_until<=$2 AND r.server=$3 AND r.home<>r.host
         AND NOT EXISTS(SELECT 1 FROM links WHERE room=$1 AND state NOT IN ('stopped','refused'))
         AND NOT EXISTS(SELECT 1 FROM fed_room_identities WHERE room=$1 AND secrets IS NOT NULL)"
    ))
    .bind(&id)
    .bind(now)
    .bind(&server)
    .fetch_optional(&mut *tx)
    .await?
    .is_none()
    {
        return Ok(());
    }
    let n = sqlx::query(
        "DELETE FROM fed_room_log WHERE room=$1 AND position IN
        (SELECT position FROM fed_room_log WHERE room=$1 ORDER BY position LIMIT 512)",
    )
    .bind(&id)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if n < 512 {
        sqlx::query(
            "DELETE FROM fed_rooms WHERE room=$1 AND server=$2 AND home<>host
          AND NOT EXISTS(SELECT 1 FROM fed_room_log WHERE room=$1)",
        )
        .bind(&id)
        .bind(server)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Migrate a stable prefix of hosted messages under the existing server
/// lock. Each earlier page is already mapped when a later reply is signed.
/// System lines are local presentation, never re-signed as user messages.
pub(super) async fn migrate(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &Room,
    mapped: &std::collections::HashMap<i64, String>,
    now: i64,
) -> Result<(), ApiError> {
    let floor = since(state, now);
    let mut after = 0_i64;
    loop {
        let rows=sqlx::query(
            "SELECT m.id,m.channel_id,m.author,m.created_at,i.ik,m.reply_to,m.thread_root_id FROM messages m
             JOIN channels c ON c.id=m.channel_id
             LEFT JOIN fed_room_identities i ON i.room=$1 AND i.member=m.author AND i.joined=1 AND i.secrets IS NOT NULL
             WHERE c.server=$2 AND m.id>$3 AND m.created_at>=$4 AND m.kind NOT IN ('join','leave','pin')
             ORDER BY m.id LIMIT 64"
        ).bind(&room.id).bind(&room.server).bind(after).bind(floor).fetch_all(&mut *tx).await?;
        if rows.is_empty() {
            return Ok(());
        }
        let mut devices = std::collections::HashMap::new();
        let mut posts = Vec::with_capacity(rows.len());
        let mut next = after;
        for row in rows {
            let id: i64 = row.try_get(0)?;
            let channel: i64 = row.try_get(1)?;
            let author: String = row.try_get(2)?;
            let created: i64 = row.try_get(3)?;
            let ik = row.try_get::<Option<String>, _>(4)?.ok_or_else(|| {
                unavailable("Existing history includes an author without a local signing identity.")
            })?;
            // A reply cannot be signed until its target has an admitted id.
            // Flush just the preceding page, never sign a bare hosted id.
            if !posts.is_empty()
                && [
                    row.try_get::<Option<i64>, _>(5)?,
                    row.try_get::<Option<i64>, _>(6)?,
                ]
                .into_iter()
                .flatten()
                .any(|target| target > after)
            {
                break;
            }
            let ch = mapped.get(&channel).ok_or_else(unsupported)?;
            let mut body = message_body(tx, room, channel, ch, id, &author).await?;
            body["orig_ts"] = json!(created.min(now));
            let body = Box::pin(files::outbound(state, tx, room, id, body)).await?;
            if !devices.contains_key(&ik) {
                let signer = keys(state, tx, room, &ik).await?;
                let chain = chain_for(tx, &room.id, &signer.dk.id()).await?;
                devices.insert(ik.clone(), (signer, chain));
            }
            posts.push((id, ik, body, created.min(now).saturating_mul(1000)));
            next = id;
        }
        let mut page = replica(tx, &room.id, None).await?;
        page.heads=sqlx::query_scalar("SELECT event FROM fed_room_log WHERE room=$1 AND layer='c' ORDER BY position DESC LIMIT 1")
            .bind(&room.id).fetch_all(&mut *tx).await?;
        let signed = work(move || page.posts(devices, posts)).await?;
        for (event, id) in signed {
            append_content(state, tx, room, &event, true, id).await?;
        }
        after = next;
    }
}

#[cfg(test)]
mod tests;
