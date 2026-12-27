use super::*;
use crate::api::seal;
use crate::crypt::body::{Parts, Scope};
use rchat_settings::features::MentionEveryone;

pub(crate) async fn allowed(state: &AppState, channel: &ResolvedChannel) -> Result<bool, ApiError> {
    let settings = Settings::cached(&state.db).await;
    Ok(channel.switches(&settings).on::<MentionEveryone>().is_ok()
        && channel.member_rights(&state.db).await?.holds(held::MENTION))
}

pub(crate) async fn authorize(state: &AppState, channel: &ResolvedChannel) -> Result<(), ApiError> {
    if !allowed(state, channel).await? {
        return Err(ApiError::perm(
            "You can't mention everyone in this room",
            "MentionEveryone",
        ));
    }
    Ok(())
}

// The announcement and its single group ping commit with the event, so
// recipients use the normal read state, block rules and group preferences.
pub(crate) async fn store(
    state: &AppState,
    conn: &mut sqlx::AnyConnection,
    channel: &ResolvedChannel,
    user: &str,
    topic: &str,
    now: i64,
) -> Result<i64, ApiError> {
    let writer = seal::writer_of(&state.crypt, conn, Scope::Channel(channel.id())).await?;
    let parts = Parts::text(format!("{user} started a stage: {topic}"));
    let stored = seal::columns(writer.as_ref(), &parts);
    let reserved = seal::reserve(
        conn,
        crate::db::is_sqlite(&state.db),
        "messages",
        writer.as_ref(),
    )
    .await?;
    let message: i64 = match (reserved, writer.as_ref()) {
        (Some(id), Some(writer)) => {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "INSERT INTO messages(channel_id,author,content,kind,group_mentions,created_at,no_previews,id,body,grams)
                 OVERRIDING SYSTEM VALUE VALUES($1,$2,$3,'stage_start','everyone',$4,1,$5,$6,{})",
                seal::grams_value(7)
            ))).bind(channel.id()).bind(user).bind(&stored.content).bind(now).bind(id)
                .bind(writer.message(id, user, &parts)).bind(writer.grams(&parts))
                .execute(&mut *conn).await?;
            id
        }
        _ => {
            let id = sqlx::query_scalar(
                "INSERT INTO messages(channel_id,author,content,kind,group_mentions,created_at,no_previews)
                 VALUES($1,$2,$3,'stage_start','everyone',$4,1) RETURNING id"
            ).bind(channel.id()).bind(user).bind(&stored.content).bind(now)
                .fetch_one(&mut *conn).await?;
            if let Some(writer) = &writer {
                seal::set_body(conn, "messages", "id", id, writer.message(id, user, &parts))
                    .await?;
            }
            id
        }
    };
    sqlx::query(
        "INSERT INTO group_pings(message_id,channel_id,server,kind,actor,created_at)
         VALUES($1,$2,$3,'everyone',$4,$5)",
    )
    .bind(message)
    .bind(channel.id())
    .bind(channel.server().name())
    .bind(user)
    .bind(now)
    .execute(conn)
    .await?;
    Ok(message)
}

pub(crate) async fn publish(
    state: &AppState,
    channel: &ResolvedChannel,
    id: i64,
) -> Result<(), ApiError> {
    if let Some(message) = crate::api::messages::load_broadcast(&state.db, id).await? {
        state.hub.broadcast(crate::ws::WsEvent::Message {
            at: crate::ws::At {
                server: Some(channel.server().name().into()),
                channel_id: Some(channel.id()),
                dm_id: None,
                dm_users: None,
            },
            message: Box::new(message),
        });
    }
    Ok(())
}
