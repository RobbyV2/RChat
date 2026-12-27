use super::*;

const BATCH: usize = 500;

pub(super) async fn queue(
    conn: &mut AnyConnection,
    id: i64,
    what: &str,
    now: i64,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE room_events SET notice = $2, notice_at = $3, notice_after = '', revision = revision + 1 WHERE id = $1")
        .bind(id).bind(what).bind(now).execute(conn).await?;
    Ok(())
}

// The event is the durable job. A cancelled or live stage never produces an
// overdue time reminder, even after jobs have been offline for several hours.
async fn advance(state: &AppState, now: i64) -> sqlx::Result<()> {
    let db = &state.db;
    let expired = sqlx::query(
        "UPDATE room_events SET status = 'cancelled', notice = 'cancelled', notice_at = $1, notice_after = '', revision = revision + 1
         WHERE status = 'scheduled' AND starts_at <= $2 AND id IN
         (SELECT id FROM room_events WHERE status = 'scheduled' AND starts_at <= $2 ORDER BY starts_at LIMIT 500)
         RETURNING id, server, channel_id"
    ).bind(now).bind(now - GRACE).fetch_all(db).await?;
    for row in expired {
        state.hub.broadcast(WsEvent::RoomEvent {
            server: row.try_get(1)?,
            channel_id: row.try_get(2)?,
            id: row.try_get(0)?,
            event: None,
        });
    }
    sqlx::query(
        "UPDATE room_events SET reminded = 1, notice = 'due', notice_at = $1, notice_after = '', revision = revision + 1
         WHERE status = 'scheduled' AND reminded = 0 AND starts_at <= $1 AND starts_at > $2 AND id IN
         (SELECT id FROM room_events WHERE status = 'scheduled' AND reminded = 0 AND starts_at <= $1 AND starts_at > $2 ORDER BY starts_at LIMIT 500)"
    ).bind(now).bind(now - GRACE).execute(db).await?;
    Ok(())
}

async fn batch(state: &AppState, now: i64) -> sqlx::Result<bool> {
    let db = &state.db;
    // After a long outage there can be more overdue events than advance()
    // can transition in one sweep. Wait for their latest notice.
    let Some(job) = sqlx::query(
        "SELECT id, server, channel_id, title, notice, notice_at, notice_after, revision
         FROM room_events WHERE notice IS NOT NULL
         AND (status <> 'scheduled' OR starts_at > $1)
         AND (notice <> 'moved' OR starts_at > $2)
         ORDER BY notice_at, id LIMIT 1",
    )
    .bind(now - GRACE)
    .bind(now)
    .fetch_optional(db)
    .await?
    else {
        return Ok(false);
    };
    let id: i64 = job.try_get(0)?;
    let server: String = job.try_get(1)?;
    let channel: i64 = job.try_get(2)?;
    let title: String = job.try_get(3)?;
    let what: String = job.try_get(4)?;
    let at: i64 = job.try_get(5)?;
    let after: String = job.try_get(6)?;
    let revision: i64 = job.try_get(7)?;
    let recipients: Vec<String> = sqlx::query_scalar(
        "SELECT username FROM room_event_interest WHERE event_id = $1 AND username > $2 AND created_at <= $3 ORDER BY username LIMIT 500"
    ).bind(id).bind(&after).bind(at).fetch_all(db).await?;
    let allowed = event_viewers(db, &server, channel, &recipients).await?;
    let next = recipients.last().map_or("", String::as_str);
    let mut tx = db.begin().await?;
    // A newer edit, another jobs process, or a cancellation invalidates this
    // batch. The cursor and the pings always commit together.
    let claimed = sqlx::query(
        "UPDATE room_events SET notice_after = $3, notice = CASE WHEN $4 = 1 THEN NULL ELSE notice END, revision = revision + 1
         WHERE id = $1 AND revision = $2 AND notice IS NOT NULL"
    ).bind(id).bind(revision).bind(next).bind(i64::from(recipients.len() < BATCH)).execute(&mut *tx).await?.rows_affected();
    if claimed == 0 {
        return Ok(true);
    }
    let mut delivered = Vec::new();
    if !allowed.is_empty() {
        // Select again under the event lock so an opt-out or account deletion
        // which won the race cannot leave a ping. A fresh id protects the new
        // update from a stale 'mark read' request for the previous one.
        let mut query = sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO room_event_pings(username, event_id, what, created_at)
             SELECT username, event_id, $2, $3 FROM room_event_interest
             WHERE event_id = $1 AND username IN ({}) AND created_at <= $3
             AND NOT EXISTS(SELECT 1 FROM blocks b JOIN room_events e ON e.id = $1
                            WHERE b.blocker = room_event_interest.username AND b.blocked = e.created_by)
             ON CONFLICT(username, event_id) DO UPDATE SET stamp = excluded.id, what = excluded.what, created_at = excluded.created_at, seen = 0
             RETURNING username, COALESCE(stamp, id)", placeholders(4, allowed.len())
        ))).bind(id).bind(&what).bind(at);
        for name in &allowed {
            query = query.bind(name);
        }
        delivered = query.fetch_all(&mut *tx).await?;
    }
    tx.commit().await?;
    for row in delivered {
        state.hub.broadcast(WsEvent::Inbox {
            username: row.try_get(0)?,
            server: server.clone(),
            channel_id: channel,
            id: row.try_get(1)?,
            title: title.clone(),
            what: what.clone(),
        });
    }
    Ok(true)
}

pub(crate) async fn run_due(job: crate::run::Jobs<'_>) -> sqlx::Result<()> {
    let state = job.state();
    run_at(state, state.clock.unix()).await
}

pub(super) async fn run_at(state: &AppState, now: i64) -> sqlx::Result<()> {
    crate::api::rooms::controls::sweep(state, now).await?;
    // Give the replicated voice hub time to apply a just-issued start. When a
    // room empties, no moderator remains to explicitly end its event.
    let live = sqlx::query(
        "SELECT id, channel_id FROM room_events WHERE status = 'live' AND started_at <= $1",
    )
    .bind(now - 30)
    .fetch_all(&state.db)
    .await?;
    for row in live {
        let id: i64 = row.try_get(0)?;
        let channel: i64 = row.try_get(1)?;
        if state.hub.live_event(channel) != Some(id) {
            finish(state, channel, id).await?;
        }
    }
    if !Settings::cached(&state.db).await.room_events {
        return Ok(());
    }
    advance(state, now).await?;
    for _ in 0..32 {
        if !batch(state, now).await? {
            break;
        }
    }
    Ok(())
}
