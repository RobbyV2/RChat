//! Leased retries are independent of event delivery. No file bytes enter
//! the log or an unprotected staging table, even after a partial response.
use super::*;
use futures_util::{StreamExt, stream};

mod publish;

const LEASE: i64 = 120;

#[derive(Debug, PartialEq, Eq)]
struct Pull {
    room: String,
    event: String,
    attempt: i64,
    host: String,
    server: String,
    channel: i64,
    message: i64,
    author: String,
    file: Attachment,
}

// The home obtains a remote member's bytes from their own door. A replica
// obtains forwarded uploads only through its live link to the home. A signed
// source register alone never creates a transport relationship.
async fn pending(
    state: &AppState,
    tx: &mut AnyConnection,
    room: &str,
    event: &str,
    attempt: i64,
) -> Result<Pull, ApiError> {
    let row = sqlx::query(carriers!(
        "a.attempts",
        "",
        "a.room=$1 AND a.event=$2 AND a.attempts=$3 AND a.media IS NULL
         AND l.local_event=0 AND m.media_id IS NULL AND m.media_removed=1 AND m.media_filename=$4
         AND p.host=CASE WHEN r.host=r.home THEN r.home ELSE i.door END"
    ))
    .bind(room)
    .bind(event)
    .bind(attempt)
    .bind(UNAVAILABLE)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_found)?;
    policy::authorize(state, tx, &row).await?;
    let file = Attachment::signed(&row)?;
    let author = row.try_get("member")?;
    Ok(Pull {
        room: room.to_owned(),
        event: event.to_owned(),
        attempt,
        host: row.try_get("host")?,
        server: row.try_get("server")?,
        channel: row.try_get("channel")?,
        message: row.try_get("message")?,
        author,
        file,
    })
}

fn validate(part: &pb::FileResponse, size: u64, offset: u64, max: u32) -> Result<(), ApiError> {
    let end = offset
        .checked_add(part.data.len() as u64)
        .ok_or_else(not_found)?;
    if !part.found
        || part.size != size
        || end > size
        || part.data.len() > max as usize
        || part.eof != (end == size)
        || (!part.eof && part.data.is_empty())
    {
        return Err(not_found());
    }
    Ok(())
}

impl Pull {
    async fn current(
        &self,
        state: &AppState,
        tx: &mut AnyConnection,
    ) -> Result<Settings, ApiError> {
        if pending(state, tx, &self.room, &self.event, self.attempt).await? != *self {
            return Err(not_found());
        }
        policy::check(state, tx, &self.author, &self.file).await
    }

    async fn part(
        &self,
        state: &AppState,
        peer: &Origin,
        offset: u64,
    ) -> Result<pb::FileResponse, ApiError> {
        if !allowed(&state.db, peer, Dir::Out).await? {
            return Err(not_found());
        }
        {
            let mut tx = db::begin_write(&state.db).await?;
            self.current(state, &mut tx).await?;
            let changed = sqlx::query(
                "UPDATE fed_room_files SET next_at=$4
                WHERE room=$1 AND event=$2 AND attempts=$3 AND media IS NULL",
            )
            .bind(&self.room)
            .bind(&self.event)
            .bind(self.attempt)
            .bind(state.clock.unix() + LEASE)
            .execute(&mut *tx)
            .await?;
            if changed.rows_affected() != 1 {
                return Err(not_found());
            }
            tx.commit().await?;
        }
        let max = (self.file.size - offset).min(chunk(state) as u64) as u32;
        let request = pb::FileRequest {
            room: id_bytes(&self.room)?,
            sha256: hex::decode(&self.file.sha256).map_err(|_| invalid())?,
            offset,
            max,
        };
        let limit = ceiling(state);
        if request.encoded_len() > limit || !request.in_range() {
            return Err(not_found());
        }
        let wire = outgoing::call(state, peer, protocol::FILE, request.encode_to_vec(), limit)
            .await
            .map_err(|_| unavailable("The file holder is unavailable."))?;
        let reply = pb::decode_ranged(&wire, limit).map_err(|_| invalid())?;
        validate(&reply, self.file.size, offset, max)?;
        Ok(reply)
    }

    async fn transfer(&self, state: &AppState) -> Result<(), ApiError> {
        let peer = peers::origin(&self.host).ok_or_else(not_found)?;
        let db = &state.db;
        let size = usize::try_from(self.file.size).map_err(|_| not_found())?;
        {
            let mut tx = db::begin_write(db).await?;
            self.current(state, &mut tx).await?;
            capacity::room_store(state, &mut tx, size).await?;
            tx.commit().await?;
        }
        let charge = media::Charge::own(&self.author);
        let rules = api::access_profiles::content::upload(state, charge, media::budget()).await?;
        if size > rules.max {
            return Err(media::too_large(rules.max));
        }
        media::check_budget(db, charge, self.file.size, rules.budget, state.clock.unix()).await?;
        stores::upload_plan(
            db,
            Some(&self.server),
            self.file.class(),
            Default::default(),
            rchat_placement::Level::Plain,
            rules.max,
            size,
        )
        .await?;
        let slot = media::reading_slot(db, &self.author)?;
        let held = media::reserve(
            slot,
            Some(self.file.size),
            state.limits.upload_body_bytes(),
            false,
        )
        .await?;
        let mut data = Vec::new();
        data.try_reserve_exact(size).map_err(ApiError::internal)?;
        // Honor the same ten-minute body deadline as a hosted upload. An
        // empty file also needs a positive reply from its current source.
        tokio::time::timeout(std::time::Duration::from_secs(600), async {
            loop {
                let part = self.part(state, &peer, data.len() as u64).await?;
                data.extend_from_slice(&part.data);
                if part.eof {
                    return Ok::<_, ApiError>(());
                }
            }
        })
        .await
        .map_err(|_| unavailable("The file transfer timed out."))??;
        self.store(state, held.filled(data)?).await
    }
}

async fn run(state: &AppState, room: String, event: String) -> Result<(), ApiError> {
    let now = state.clock.unix();
    let Some(attempt) = sqlx::query_scalar::<_, i64>(
        "UPDATE fed_room_files SET attempts=attempts+1,next_at=$4
         WHERE room=$1 AND event=$2 AND media IS NULL AND next_at<=$3 RETURNING attempts",
    )
    .bind(&room)
    .bind(&event)
    .bind(now)
    .bind(now + LEASE)
    .fetch_optional(&state.db)
    .await?
    else {
        return Ok(());
    };
    let result = async {
        let job = pending(
            state,
            &mut *state.db.acquire().await?,
            &room,
            &event,
            attempt,
        )
        .await?;
        Box::pin(job.transfer(state)).await
    }
    .await;
    if let Err(error) = result {
        let wait = (2_i64 << attempt.clamp(0, 11)).min(3600);
        sqlx::query(
            "UPDATE fed_room_files SET next_at=$4
            WHERE room=$1 AND event=$2 AND media IS NULL AND attempts=$3",
        )
        .bind(&room)
        .bind(&event)
        .bind(attempt)
        .bind(state.clock.unix() + wait)
        .execute(&state.db)
        .await?;
        if error.failed() {
            return Err(error);
        }
    }
    Ok(())
}

pub(crate) async fn sync(state: &AppState) -> Result<(), ApiError> {
    let rows: Vec<(String, String)> = sqlx::query_as(links!(
        "SELECT a.room,a.event FROM fed_room_files a JOIN messages m ON m.id=a.message
         WHERE a.media IS NULL AND m.media_id IS NULL AND m.media_removed=1 AND a.next_at<=$1
         AND EXISTS(SELECT 1 FROM links p WHERE p.room=a.room AND p.state='live')
         ORDER BY a.next_at,a.message LIMIT 8"
    ))
    .bind(state.clock.unix())
    .fetch_all(&state.db)
    .await?;
    let jobs = stream::iter(rows)
        .map(|(room, event)| run(state, room, event))
        .buffer_unordered(2);
    for result in jobs.collect::<Vec<_>>().await {
        result?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
