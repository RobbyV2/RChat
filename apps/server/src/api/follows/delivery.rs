use crate::api::SettingsExt as _;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use super::subscriptions::{RowData, Selection};
use crate::api::access::switches::refusal;
use crate::api::{ApiError, Settings};
use crate::limits::{bucket::Policy, shared::Rate};
use crate::state::AppState;
use axum::http::StatusCode;
use rchat_content::follows::State as FollowState;
use rchat_settings::features::{FOLLOW_IN, FOLLOW_OUT, FOLLOWING, OffAt};
use sqlx::{AnyConnection, Row};
use tokio::sync::Mutex;

static PUBLISHES: LazyLock<Rate> = LazyLock::new(|| Rate::new("follow_publishes", 16_384));
static DELIVERIES: LazyLock<Rate> = LazyLock::new(|| Rate::new("follow_deliveries", 16_384));

/// Last observed queue depth plus reservations this process has made since reading it.
#[derive(Default)]
pub(crate) struct Runtime {
    depth: Mutex<Option<Depth>>,
}
struct Depth {
    at: i64,
    used: i64,
}

pub(super) struct Reservation {
    runtime: Arc<Runtime>,
    at: i64,
    count: i64,
}

impl Reservation {
    /// Give an unused reservation back when configuration changed or another request won.
    pub(super) async fn give_back(self) {
        let mut depth = self.runtime.depth.lock().await;
        if let Some(depth) = depth.as_mut().filter(|d| d.at == self.at) {
            depth.used = depth.used.saturating_sub(self.count).max(0);
        }
    }
}

async fn space(state: &AppState, followers: i64, max: i64) -> Result<Reservation, ApiError> {
    let now = state.clock.unix();
    let runtime = state.follows.clone();
    let mut cached = runtime.depth.lock().await;
    if cached
        .as_ref()
        .is_none_or(|d| now < d.at || now.saturating_sub(d.at) >= 5)
    {
        let n = sqlx::query_scalar("SELECT COUNT(*) FROM follow_jobs")
            .fetch_one(&state.db)
            .await?;
        *cached = Some(Depth { at: now, used: n });
    }
    let depth = cached.as_mut().expect("queue depth read");
    if max > 0 && depth.used.saturating_add(followers) > max {
        return Err(ApiError::capacity(
            StatusCode::SERVICE_UNAVAILABLE,
            "Followers can't take more posts right now. Try again later.",
            &rchat_settings::items::FOLLOW_QUEUE_MAX,
            None,
        ));
    }
    depth.used = depth.used.saturating_add(followers);
    let at = depth.at;
    drop(cached);
    Ok(Reservation {
        runtime,
        at,
        count: followers,
    })
}

pub(super) async fn pace(
    rate: &Rate,
    state: &AppState,
    channel: i64,
    limit: i64,
) -> Result<(), Duration> {
    if limit <= 0 {
        return Ok(());
    }
    let max = u32::try_from(limit).unwrap_or(u32::MAX);
    rate.take(
        state,
        &channel.to_string(),
        Policy::per_minute(max, max),
        1.,
    )
    .await
}

pub(super) async fn delivery_pace(
    state: &AppState,
    channel: i64,
    limit: i64,
) -> Result<(), Duration> {
    pace(&DELIVERIES, state, channel, limit).await
}

/// Follows whose owners could read the source when the change happened. Recording these
/// before queuing prevents a pause from delivering past changes when an owner regains access.
pub(in crate::api) struct Recipients {
    live: Vec<(i64, String)>,
    reservation: Option<Reservation>,
}

impl Recipients {
    pub(super) async fn release(self) {
        if let Some(fence) = self.reservation {
            fence.give_back().await;
        }
    }

    pub(super) async fn publish_rate(
        &self,
        state: &AppState,
        channel: i64,
        limit: i64,
    ) -> Result<(), ApiError> {
        if !self.live.is_empty() {
            pace(&PUBLISHES, state, channel, limit)
                .await
                .map_err(|wait| {
                    ApiError::rate(
                        "This channel published too many messages.",
                        Some(wait.as_secs().max(1)),
                    )
                })?;
        }
        Ok(())
    }

    pub(in crate::api) async fn queue(
        &self,
        tx: &mut AnyConnection,
        source: i64,
        message: i64,
        at: i64,
        edit: bool,
    ) -> sqlx::Result<()> {
        // Every row is keyed by its captured owner as well as its id. A takeover or move
        // in flight cannot cause a new owner to receive a former owner's pending post.
        for chunk in self.live.chunks(150) {
            let marks = (0..chunk.len())
                .map(|i| format!("(${},${})", i * 2 + 4, i * 2 + 5))
                .collect::<Vec<_>>()
                .join(",");
            let copied = if edit {
                "AND EXISTS (SELECT 1 FROM follow_copies c WHERE c.hook_id=f.hook_id AND c.source_id=$1 AND c.message_id IS NOT NULL)"
            } else {
                ""
            };
            let sql=format!("INSERT INTO follow_jobs(server,hook_id,source_id,next_at,created_at)
                 SELECT f.server,f.hook_id,$1,$2,$2 FROM channel_follows f JOIN webhooks h ON h.id=f.hook_id
                 WHERE f.source_channel_id=$3 AND f.ended_at IS NULL AND (f.hook_id,h.creator) IN (VALUES {marks}) {copied}
                 ON CONFLICT(hook_id,source_id) DO UPDATE SET again=1");
            let mut query = sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(message)
                .bind(at)
                .bind(source);
            for (id, owner) in chunk {
                query = query.bind(*id).bind(owner);
            }
            query.execute(&mut *tx).await?;
        }
        Ok(())
    }
}

pub(super) async fn recipients(
    state: &AppState,
    settings: &Settings,
    source: i64,
    reserve: bool,
) -> Result<Recipients, ApiError> {
    let db = &state.db;
    let mut live = Vec::new();
    // Every entry on this page names the same source. Resolve each distinct owner's
    // ordinary account once, even when that person manages many receiving channels.
    let mut owners = std::collections::HashMap::<String, bool>::new();
    let mut cursor = 0;
    loop {
        let page = RowData::read_page(db, Selection::Source, source, cursor).await?;
        for row in &page {
            if row.with_owner(settings, rchat_content::follows::OwnerSees::Yes) != FollowState::Live
            {
                continue;
            }
            let Some(name) = row.owner.as_ref() else {
                continue;
            };
            let visible = if let Some(sees) = owners.get(name) {
                *sees
            } else {
                let sees = match row.owner(db).await? {
                    Some(account) => RowData::see(db, Some(source), &account).await?.is_some(),
                    None => false,
                };
                owners.insert(name.clone(), sees);
                sees
            };
            if visible {
                live.push((row.id, name.clone()));
            }
        }
        if page.len() < 51 {
            break;
        }
        cursor = page.last().expect("full page").id;
    }
    let reservation = if reserve && !live.is_empty() {
        Some(
            space(
                state,
                i64::try_from(live.len()).unwrap_or(i64::MAX),
                settings.follow_queue_max,
            )
            .await?,
        )
    } else {
        None
    };
    Ok(Recipients { live, reservation })
}

pub(in crate::api) async fn prepare_edit(
    state: &AppState,
    id: i64,
) -> Result<Option<(i64, Recipients)>, ApiError> {
    let source: Option<i64> =
        sqlx::query_scalar("SELECT channel_id FROM published_messages WHERE message_id=$1")
            .bind(id)
            .fetch_optional(&state.db)
            .await?;
    let Some(ch) = source else { return Ok(None) };
    let settings = Settings::cached(&state.db).await;
    Ok(Some((ch, recipients(state, &settings, ch, false).await?)))
}

pub(in crate::api) async fn takes_follows(
    tx: &mut AnyConnection,
    dest: i64,
) -> Result<(), ApiError> {
    let row=sqlx::query("SELECT (SELECT enabled FROM server_features WHERE server=c.server AND feature='follow_in'),
        (SELECT enabled FROM channel_features WHERE channel_id=c.id AND feature='follow_in'),c.kind FROM channels c WHERE c.id=$1")
        .bind(dest).fetch_optional(tx).await?.ok_or_else(crate::api::access::not_found)?;
    if row.try_get::<String, _>(2)? != "text" {
        return Err(ApiError::invalid("Choose a text channel", "channel_id"));
    }
    if row.try_get::<Option<i64>, _>(0)? == Some(0) {
        return Err(refusal(&FOLLOW_IN, OffAt::Server));
    }
    if row.try_get::<Option<i64>, _>(1)? == Some(0) {
        return Err(refusal(&FOLLOW_IN, OffAt::Channel));
    }
    Ok(())
}

pub(super) async fn locked_switches(
    tx: &mut AnyConnection,
    source: i64,
    dest: i64,
) -> Result<(), ApiError> {
    if tx.backend_name() == "PostgreSQL" {
        sqlx::query("SELECT id FROM channels WHERE id IN ($1,$2) ORDER BY id FOR SHARE")
            .bind(source)
            .bind(dest)
            .fetch_all(&mut *tx)
            .await?;
    }
    let row=sqlx::query("SELECT (SELECT value FROM settings WHERE key='following'),
        (SELECT enabled FROM server_features WHERE server=c.server AND feature='follow_out'),c.announce FROM channels c WHERE c.id=$1")
        .bind(source).fetch_optional(&mut *tx).await?.ok_or_else(crate::api::access::not_found)?;
    if row.try_get::<Option<String>, _>(0)?.as_deref() == Some("0") {
        return Err(refusal(&FOLLOWING, OffAt::Site));
    }
    if row.try_get::<i64, _>(2)? == 0 {
        return Err(super::not_announcement());
    }
    if row.try_get::<Option<i64>, _>(1)? == Some(0) {
        return Err(refusal(&FOLLOW_OUT, OffAt::Server));
    }
    takes_follows(tx, dest).await
}
