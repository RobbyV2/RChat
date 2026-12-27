use super::*;
use sqlx::AnyConnection;

pub(super) const EMPTY_GRACE: i64 = 300;

pub(super) fn end(span: &str, now: i64) -> Result<Option<i64>, ApiError> {
    match span {
        "empty" => Ok(None),
        "hour" => Ok(Some(now + 3600)),
        "day" => Ok(Some(now + 86400)),
        _ => Err(ApiError::invalid("Choose empty, hour or day", "span")),
    }
}

async fn log(
    conn: &mut AnyConnection,
    channel: &ResolvedChannel,
    target: &str,
    kind: Action,
    until: Option<i64>,
) -> Result<(), ApiError> {
    let at = audit::channel_ref(&mut *conn, channel.id())
        .await?
        .ok_or_else(not_found)?;
    let server = channel.server();
    let entry = audit::Entry::new(server.name(), &server.channel_actor(false), kind)
        .target(audit::Target::user(target))
        .details(Details::new().channel(&at).set("until", until));
    audit::record(conn, entry).await?;
    Ok(())
}

async fn sync(state: &AppState, id: i64, user: &str, revision: i64, on: bool) {
    if state.hub.room_server(id).is_some() {
        let _ = state
            .hub
            .room_control(
                id,
                RoomControl::Mute {
                    username: user.into(),
                    revision,
                    on,
                },
            )
            .await;
    }
}

pub(super) async fn mute(
    state: &AppState,
    channel: &ResolvedChannel,
    actor: &str,
    user: &str,
    span: Option<&str>,
) -> Result<(), ApiError> {
    let id = channel.id();
    let server = channel.server().name();
    events::moderation::check_target(state, channel, actor, user, span.is_some()).await?;
    let now = state.clock.unix();
    let until = span.map(|s| end(s, now)).transpose()?.flatten();
    let mut tx = state.db.begin().await?;
    lock_server(&mut tx, server).await?;
    // Take a new row id for a changed duration. PostgreSQL identity
    // columns cannot be assigned the excluded id in an upsert.
    let previous: Option<i64> = sqlx::query_scalar(
        "DELETE FROM room_mutes WHERE channel_id=$1 AND username=$2 RETURNING id",
    )
    .bind(id)
    .bind(user)
    .fetch_optional(&mut *tx)
    .await?;
    let revision = if span.is_some() {
        Some(
            sqlx::query_scalar(
                "INSERT INTO room_mutes(channel_id,server,username,created_at,until)
             VALUES($1,$2,$3,$4,$5) RETURNING id",
            )
            .bind(id)
            .bind(server)
            .bind(user)
            .bind(now)
            .bind(until)
            .fetch_one(&mut *tx)
            .await?,
        )
    } else {
        previous
    };
    if let Some(revision) = revision {
        let action = if span.is_some() {
            Action::VoiceMute
        } else {
            Action::VoiceUnmute
        };
        log(&mut tx, channel, user, action, until).await?;
        tx.commit().await?;
        sync(state, id, user, revision, span.is_some()).await;
    }
    Ok(())
}

async fn block(
    conn: &mut AnyConnection,
    channel: &ResolvedChannel,
    user: &str,
    what: &str,
    until: i64,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO room_blocks(channel_id,server,username,what,until) VALUES($1,$2,$3,$4,$5)
         ON CONFLICT(channel_id,username,what) DO UPDATE SET until=excluded.until",
    )
    .bind(channel.id())
    .bind(channel.server().name())
    .bind(user)
    .bind(what)
    .bind(until)
    .execute(conn)
    .await?;
    Ok(())
}

pub(super) async fn disconnect(
    state: &AppState,
    channel: &ResolvedChannel,
    actor: &str,
    user: &str,
    minutes: Option<i64>,
) -> Result<(), ApiError> {
    if !matches!(minutes, None | Some(5 | 15 | 60 | 1440)) {
        return Err(ApiError::invalid(
            "Choose 5, 15, 60 or 1440 minutes",
            "keep_out_minutes",
        ));
    }
    events::moderation::check_target(state, channel, actor, user, true).await?;
    let until = minutes.map(|m| state.clock.unix() + m * 60);
    let mut tx = state.db.begin().await?;
    lock_server(&mut tx, channel.server().name()).await?;
    if let Some(until) = until {
        block(&mut tx, channel, user, "join", until).await?;
    }
    log(&mut tx, channel, user, Action::VoiceDisconnect, until).await?;
    tx.commit().await?;
    state.hub.end_voice(
        user,
        channel.id(),
        "A moderator disconnected you from this room",
    );
    Ok(())
}

pub(super) async fn lower(
    state: &AppState,
    channel: &ResolvedChannel,
    actor: &str,
    users: Vec<String>,
) -> Result<(), ApiError> {
    let mut tx = state.db.begin().await?;
    lock_server(&mut tx, channel.server().name()).await?;
    let until = state.clock.unix() + 600;
    for user in &users {
        block(&mut tx, channel, user, "hand", until).await?;
    }
    tx.commit().await?;
    if !state
        .hub
        .room_control(
            channel.id(),
            RoomControl::Lower {
                by: actor.into(),
                users,
            },
        )
        .await
    {
        return Err(conflict("This stage has ended"));
    }
    Ok(())
}

async fn blocked(state: &AppState, id: i64, user: &str, what: &str) -> sqlx::Result<bool> {
    Ok(sqlx::query(
        "SELECT 1 FROM room_blocks WHERE channel_id=$1 AND username=$2 AND what=$3 AND until>$4",
    )
    .bind(id)
    .bind(user)
    .bind(what)
    .bind(state.clock.unix())
    .fetch_optional(&state.db)
    .await?
    .is_some())
}

pub(super) async fn can_raise(state: &AppState, id: i64, user: &str) -> Result<(), ApiError> {
    if blocked(state, id, user, "hand").await? {
        return Err(conflict("You can raise your hand again in a few minutes"));
    }
    if state
        .hub
        .room_stage(id)
        .is_some_and(|s| s.hands.len() >= 200 && !s.hands.iter().any(|name| name == user))
    {
        return Err(conflict("Too many raised hands right now"));
    }
    Ok(())
}

async fn admission(state: &AppState, id: i64, user: &str) -> Result<Option<i64>, ApiError> {
    if blocked(state, id, user, "join").await? {
        return Err(ApiError::perm(
            "You can't join this room right now",
            "Connect",
        ));
    }
    let now = state.clock.unix();
    Ok(sqlx::query_scalar(
        "SELECT id FROM room_mutes WHERE channel_id=$1 AND username=$2
         AND (until>$3 OR (until IS NULL AND (empty_since IS NULL OR empty_since>$4)))",
    )
    .bind(id)
    .bind(user)
    .bind(now)
    .bind(now - EMPTY_GRACE)
    .fetch_optional(&state.db)
    .await?)
}

pub(crate) async fn admit(state: &AppState, id: i64, user: &str) -> Result<bool, ApiError> {
    Ok(admission(state, id, user).await?.is_some())
}

pub(crate) async fn joined(state: &AppState, id: i64, user: &str) -> Result<(), ApiError> {
    let restore = async {
        let revision = admission(state, id, user).await?;
        if let Some(revision) = revision {
            sync(state, id, user, revision, true).await;
        }
        sqlx::query(
            "UPDATE room_mutes SET empty_since=NULL WHERE channel_id=$1 AND empty_since>$2",
        )
        .bind(id)
        .bind(state.clock.unix() - EMPTY_GRACE)
        .execute(&state.db)
        .await?;
        Ok::<(), ApiError>(())
    }
    .await;
    if let Err(e) = &restore {
        state.hub.end_voice(user, id, e.error());
    }
    restore
}

// Run independently of the scheduled-events feature switch. Only a
// continuous five minutes without any seat ends an empty-room mute.
pub(crate) async fn sweep(state: &AppState, now: i64) -> sqlx::Result<()> {
    let db = &state.db;
    sqlx::query("DELETE FROM room_blocks WHERE until<=$1")
        .bind(now)
        .execute(db)
        .await?;
    let rooms = sqlx::query("SELECT channel_id, MAX(empty_since) FROM room_mutes WHERE until IS NULL GROUP BY channel_id")
        .fetch_all(db).await?;
    for row in rooms {
        let id: i64 = row.try_get(0)?;
        let empty_since: Option<i64> = row.try_get(1)?;
        let empty = state.hub.room_server(id).is_none();
        if empty && empty_since.is_none() {
            sqlx::query("UPDATE room_mutes SET empty_since=$2 WHERE channel_id=$1 AND until IS NULL AND empty_since IS NULL")
                .bind(id).bind(now).execute(db).await?;
        } else if !empty && empty_since.is_some() {
            sqlx::query(
                "UPDATE room_mutes SET empty_since=NULL WHERE channel_id=$1 AND empty_since>$2",
            )
            .bind(id)
            .bind(now - EMPTY_GRACE)
            .execute(db)
            .await?;
        }
    }
    let expired = sqlx::query(
        "DELETE FROM room_mutes WHERE until<=$1 OR (until IS NULL AND empty_since<=$2)
         RETURNING channel_id,username,id",
    )
    .bind(now)
    .bind(now - EMPTY_GRACE)
    .fetch_all(db)
    .await?;
    for row in expired {
        let user: String = row.try_get(1)?;
        sync(state, row.try_get(0)?, &user, row.try_get(2)?, false).await;
    }
    Ok(())
}
