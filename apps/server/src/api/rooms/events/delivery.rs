use super::*;

#[cfg(test)]
mod timing;

const BATCH: usize = 500;
// Every automatic transition also records an audit entry in the same transaction.
const TRANSITIONS: usize = 100;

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

// A timed event is live on [starts_at, ends_at). Recover a missed interval
// directly to ended, without first announcing it or notifying subscribers.
async fn advance(state: &AppState, now: i64) -> sqlx::Result<()> {
    let db = &state.db;
    let elapsed = "e.status IN ('scheduled','live') AND e.kind IN ('channel','voice','external')
                   AND e.ends_at <= $1";
    let due = format!(
        "e.status = 'scheduled' AND e.kind IN ('channel','voice','external')
         AND e.starts_at <= $1 AND e.ends_at > $1
         AND EXISTS (SELECT 1 FROM channels c WHERE c.id = e.channel_id AND {CHANNEL_MATCH})"
    );
    let missed_stage =
        format!("e.status = 'scheduled' AND e.kind = 'stage' AND e.starts_at <= $1 - {GRACE}");
    for (condition, order, changes) in [
        (
            elapsed,
            "ends_at",
            "status = 'ended', notice = NULL, reminded = 1",
        ),
        (
            due.as_str(),
            "starts_at",
            "status = 'live', started_at = starts_at, notice = 'live', reminded = 1",
        ),
        (
            missed_stage.as_str(),
            "starts_at",
            "status = 'cancelled', notice = 'cancelled'",
        ),
    ] {
        // Recheck the full predicate on the write. A concurrent edit, manual
        // transition or another worker may win after the candidate scan.
        let mut tx = begin_write(db).await?;
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE room_events AS e
             SET {changes}, notice_at = $1, notice_after = '', revision = revision + 1
             WHERE {condition} AND e.id IN (
                 SELECT e.id FROM room_events e WHERE {condition}
                 ORDER BY e.{order}, e.id LIMIT {TRANSITIONS}
             ) RETURNING {EVENT_COLUMNS}"
        )))
        .bind(now)
        .fetch_all(&mut *tx)
        .await?;
        let changed = rows.iter().map(event).collect::<sqlx::Result<Vec<_>>>()?;
        for item in &changed {
            automatic_change(
                &mut tx,
                &item.server,
                item.channel_id,
                item.id,
                &item.status,
            )
            .await?;
        }
        tx.commit().await?;
        for item in changed {
            announce(state, &item);
        }
    }
    // A stage needs a moderator. Only its scheduled-time reminder uses the
    // two-hour grace interval; a timed event queues one live notice instead.
    sqlx::query(
        "UPDATE room_events SET reminded = 1, notice = 'due', notice_at = $1, notice_after = '', revision = revision + 1
         WHERE kind = 'stage' AND status = 'scheduled' AND reminded = 0 AND starts_at <= $1 AND starts_at > $2 AND id IN
         (SELECT id FROM room_events WHERE kind = 'stage' AND status = 'scheduled' AND reminded = 0 AND starts_at <= $1 AND starts_at > $2 ORDER BY starts_at, id LIMIT 500)"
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
         AND (notice <> 'moved' OR starts_at > $2)
         AND ((kind = 'stage' AND (status <> 'scheduled' OR starts_at > $1))
              OR (kind IN ('channel','voice','external') AND (
                   (notice = 'live' AND status = 'live' AND ends_at > $2)
                OR (notice = 'moved' AND status = 'scheduled')
                OR (notice = 'cancelled' AND status = 'cancelled'))))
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
    let waiting = Joined::waiting_sql(&Settings::cached(db).await);
    let mut tx = begin_write(db).await?;
    // A newer edit, another jobs process, or a cancellation invalidates this
    // batch. Check deadlines again after the permission lookup and lock wait.
    // The cursor and the pings always commit together.
    let current = now.max(state.clock.unix());
    let claimed = sqlx::query(
        "UPDATE room_events SET notice_after = $3, notice = CASE WHEN $4 = 1 THEN NULL ELSE notice END, revision = revision + 1
         WHERE id = $1 AND revision = $2 AND notice IS NOT NULL
           AND (notice <> 'live' OR ends_at > $5)
           AND (notice <> 'moved' OR starts_at > $5)
           AND (notice <> 'due' OR starts_at > $6)"
    )
    .bind(id)
    .bind(revision)
    .bind(next)
    .bind(i64::from(recipients.len() < BATCH))
    .bind(current)
    .bind(current - GRACE)
    .execute(&mut *tx)
    .await?
    .rows_affected();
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
             SELECT i.username, i.event_id, $2, $3 FROM room_event_interest i
             JOIN room_events e ON e.id = i.event_id
             JOIN channels c ON c.id = e.channel_id
             JOIN members m ON m.server = e.server AND m.username = i.username
             WHERE i.event_id = $1 AND i.username IN ({}) AND i.created_at <= $3
             AND {CHANNEL_MATCH} AND m.gate NOT IN {waiting}
             AND NOT EXISTS(SELECT 1 FROM blocks b WHERE b.blocker = i.username AND b.blocked = e.created_by)
             ON CONFLICT(username, event_id) DO UPDATE SET stamp = excluded.id, what = excluded.what, created_at = excluded.created_at, seen = 0
             RETURNING username, COALESCE(stamp, id)", placeholders(4, allowed.len())
        ))).bind(id).bind(&what).bind(at);
        for name in &allowed {
            query = query.bind(name);
        }
        delivered = query.fetch_all(&mut *tx).await?;
    }
    tx.commit().await?;
    if delivered.is_empty() {
        return Ok(true);
    }
    // The permission snapshot can predate a concurrent role change. The
    // inbox checks visibility on read. Do the same before pushing its title.
    let viewers: HashSet<String> = event_viewers(db, &server, channel, &allowed)
        .await?
        .into_iter()
        .collect();
    for row in delivered {
        let username = row.try_get::<String, _>(0)?;
        if !viewers.contains(&username) {
            continue;
        }
        state.hub.broadcast(WsEvent::Inbox {
            username,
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
    // Only real stages own a seat in the voice hub. Page by the unique
    // live-stage channel so healthy rooms cannot starve later orphans.
    let mut after = 0_i64;
    loop {
        let live = sqlx::query(
            "SELECT id, channel_id FROM room_events WHERE status = 'live' AND kind = 'stage'
             AND started_at <= $1 AND channel_id > $2 ORDER BY channel_id LIMIT 500",
        )
        .bind(now - 30)
        .bind(after)
        .fetch_all(&state.db)
        .await?;
        for row in &live {
            let id: i64 = row.try_get(0)?;
            after = row.try_get(1)?;
            if state.hub.live_event(after) != Some(id) {
                finish(state, after, id).await?;
            }
        }
        if live.len() < BATCH {
            break;
        }
    }
    if !Settings::cached(&state.db).await.room_events {
        return Ok(());
    }
    advance(state, now).await?;
    for _ in 0..32 {
        if !batch(state, now.max(state.clock.unix())).await? {
            break;
        }
    }
    Ok(())
}
