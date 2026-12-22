use crate::api::SettingsExt as _;
use serde::{Deserialize, Serialize};
use sqlx::Row;
use utoipa::ToSchema;

use super::subscriptions::{FollowCounts, FollowStateView, RowData, Selection, follower_count};
use crate::api::{ApiError, Channel, Settings};
use crate::db::Db;
use crate::state::AppState;
use crate::ws::WsEvent;

/// The source and state of a channel subscription in the manager's webhook list.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct HookFollow {
    /// Source server display name retained at the most recent delivery.
    pub server: String,
    /// Source channel name retained at the most recent delivery.
    pub channel: String,
    /// Current delivery state and the reason for a pause or end.
    pub state: FollowStateView,
}

pub(in crate::api) async fn hook_follow(db: &Db, id: i64) -> Result<Option<HookFollow>, ApiError> {
    let Some(row) = RowData::read_page(db, Selection::Id, id, 0).await?.pop() else {
        return Ok(None);
    };
    let state = row.state(db, &Settings::cached(db).await).await?.into();
    Ok(Some(HookFollow {
        server: row.source_server,
        channel: row.source_channel,
        state,
    }))
}

async fn dest_counts(db: &Db, settings: &Settings, id: i64) -> Result<FollowCounts, ApiError> {
    use rchat_content::follows::State;
    let mut counts = FollowCounts::default();
    let mut after = 0;
    loop {
        let rows = RowData::read_page(db, Selection::Destination, id, after).await?;
        let more = rows.len() == 51;
        for row in rows {
            after = row.id;
            match row.state(db, settings).await? {
                State::Live => counts.live += 1,
                State::Paused(_) => counts.paused += 1,
                State::Ended(_) => counts.ended += 1,
            }
        }
        if !more {
            return Ok(counts);
        }
    }
}

/// The server-detail caller already knows which channels this viewer can open. Only read
/// subscription state for channels with followers, and only for the appropriate managers.
pub(in crate::api) async fn fill_channels(
    db: &Db,
    settings: &Settings,
    server: &str,
    perms: i64,
    channels: &mut [Channel],
) -> Result<(), ApiError> {
    if perms & crate::api::webhooks::MANAGE_BITS == 0 {
        return Ok(());
    }
    let with_follows:std::collections::HashSet<i64>=sqlx::query_scalar("SELECT DISTINCT h.channel_id FROM channel_follows f JOIN webhooks h ON h.id=f.hook_id WHERE f.server=$1")
        .bind(server).fetch_all(db).await?.into_iter().collect();
    let sources = if perms & crate::api::access::perms::Perm::ManageChannels as i64 != 0 {
        let rows=sqlx::query("SELECT c.id, COUNT(f.hook_id) FROM channels c LEFT JOIN channel_follows f ON f.source_channel_id=c.id AND f.ended_at IS NULL WHERE c.server=$1 AND c.announce=1 GROUP BY c.id")
            .bind(server).fetch_all(db).await?;
        rows.iter()
            .map(|r| Ok((r.try_get::<i64, _>(0)?, r.try_get::<i64, _>(1)?)))
            .collect::<sqlx::Result<std::collections::HashMap<_, _>>>()?
    } else {
        std::collections::HashMap::new()
    };
    for channel in channels.iter_mut().filter(|c| {
        c.kind == crate::db::ChannelKind::Text || c.kind == crate::db::ChannelKind::Forum
    }) {
        channel.followers = sources.get(&channel.id).copied();
        channel.follows = Some(if with_follows.contains(&channel.id) {
            dest_counts(db, settings, channel.id).await?
        } else {
            FollowCounts::default()
        });
    }
    Ok(())
}

/// Rebuild a manager event from current state, including when it is replayed from the bus.
pub(crate) async fn counts_event(
    db: &Db,
    channel: i64,
    source: bool,
) -> Result<Option<WsEvent>, ApiError> {
    let Some(server) = sqlx::query_scalar::<_, String>("SELECT server FROM channels WHERE id=$1")
        .bind(channel)
        .fetch_optional(db)
        .await?
    else {
        return Ok(None);
    };
    Ok(Some(if source {
        WsEvent::FollowersChanged {
            server,
            channel_id: channel,
            count: follower_count(&mut *db.acquire().await?, channel).await?,
        }
    } else {
        let settings = Settings::cached(db).await;
        WsEvent::FollowsChanged {
            server,
            channel_id: channel,
            counts: dest_counts(db, &settings, channel).await?,
        }
    }))
}

pub(super) async fn changed(
    state: &AppState,
    source: Option<i64>,
    dest: Option<i64>,
) -> Result<(), ApiError> {
    for (id, is_source) in [(source, true), (dest, false)] {
        if let Some(id) = id
            && let Some(event) = counts_event(&state.db, id, is_source).await?
        {
            state.hub.broadcast(event);
        }
    }
    Ok(())
}

/// Change counts for both sides of the subscriptions affected by one site, server or
/// receiving channel switch. Each database read and public event batch is bounded.
pub(in crate::api) async fn switches_changed(
    state: &AppState,
    server: Option<&str>,
    channel: Option<i64>,
) -> Result<(), ApiError> {
    let mut cursor = 0;
    loop {
        let condition = match (server, channel) {
            (Some(_), None) => "AND (s.server=$2 OR h.server=$2)",
            (_, Some(_)) => "AND h.channel_id=$2",
            _ => "",
        };
        let sql=format!("SELECT f.hook_id,f.source_channel_id,h.channel_id FROM channel_follows f JOIN webhooks h ON h.id=f.hook_id
            LEFT JOIN channels s ON s.id=f.source_channel_id WHERE f.hook_id>$1 AND f.ended_at IS NULL {condition} ORDER BY f.hook_id LIMIT 50");
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(cursor);
        if let Some(ch) = channel {
            query = query.bind(ch);
        } else if let Some(s) = server {
            query = query.bind(s);
        }
        let rows = query.fetch_all(&state.db).await?;
        let more = rows.len() == 50;
        let mut places = std::collections::BTreeSet::new();
        for row in rows {
            cursor = row.try_get::<i64, _>(0)?;
            if let Some(source) = row.try_get::<Option<i64>, _>(1)? {
                places.insert((source, true));
            }
            places.insert((row.try_get::<i64, _>(2)?, false));
        }
        for (ch, source) in places {
            if let Some(event) = counts_event(&state.db, ch, source).await? {
                state.hub.broadcast(event);
            }
        }
        if !more {
            return Ok(());
        }
        tokio::task::yield_now().await;
    }
}
