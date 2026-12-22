//! History downloads share the normal access and trust gates, with a separate request budget.

use std::{
    sync::{Arc, LazyLock},
    time::Duration,
};

use axum::{
    Extension, Json, Router,
    extract::{Path, Query, Request, State},
    http::HeaderMap,
    middleware::{Next, from_fn_with_state},
    response::Response,
    routing::get,
};
use rchat_pow::BulkAsk;
use rchat_settings::features::Bulk;
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;
use tower_http::compression::CompressionLayer;
use utoipa::{IntoParams, ToSchema};

use super::{
    ApiError, ApiErrorBody, MaybeAuthed, Message, Settings, SettingsExt,
    access::{HistoryFloor, Proof, not_found, resolve_channel, resolve_dm, switches::On},
    budget, disappearing, guarded, lookup, messages,
    oauth::scope_map::Use,
    polls, reactions,
    trust::Priced,
};
use crate::{
    db::{
        ChannelKind, Db, User,
        messages::{History, history},
    },
    e2ee::content::Reader,
    limits::{bucket::Policy, shared::Rate},
    server::client_ip::ClientIp,
    state::AppState,
};

static ACCOUNTS: LazyLock<Rate> = LazyLock::new(|| Rate::new("bulk-account", 100_000));
static NETWORKS: LazyLock<Rate> = LazyLock::new(|| Rate::new("bulk-network", 100_000));

pub(super) fn routes(state: AppState, key: ClientIp) -> Router<AppState> {
    let slots = Arc::new(Semaphore::new(state.limits.bulk_concurrent));
    let routes = Router::new()
        .route(
            "/bulk/{scope}/messages",
            disappearing::history(get(bulk_messages)),
        )
        .layer(Extension(slots))
        .layer(CompressionLayer::new());
    guarded(routes, state.clone(), key.clone()).layer(from_fn_with_state((state, key), network))
}

fn policy(state: &AppState, share: f64) -> Policy {
    Policy::Tokens {
        burst: share * f64::from(state.limits.bulk_burst),
        per_sec: share * 1000.0 / f64::from(state.limits.bulk_gap_ms),
    }
}

fn slow(wait: Duration) -> ApiError {
    lookup::limited("bulk", "Slow down", wait)
}

async fn network(
    State((state, key)): State<(AppState, ClientIp)>,
    req: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let ip = key
        .extract(&req)
        .ok_or_else(|| ApiError::internal("no client address for the rate limiter"))?;
    NETWORKS
        .take(
            &state,
            &budget::wide(ip).to_string(),
            policy(&state, 100.0),
            1.0,
        )
        .await
        .map_err(slow)?;
    Ok(next.run(req).await)
}

#[derive(Deserialize, IntoParams)]
pub struct BulkQuery {
    /// Request messages with ids strictly lower than this id. Omit for the newest page.
    before: Option<i64>,
    /// Default 2000. Clamped to 1..=5000 and to the site's message limit per page.
    limit: Option<i64>,
}

/// A bounded page of readable channel or direct-message history.
#[derive(Serialize, ToSchema)]
pub struct BulkPage {
    /// The requested channel or DM.
    scope: String,
    /// Permanent messages and thread replies in ascending id order.
    messages: Vec<Message>,
    /// Pass this id as `before` for the next older page. Null at the start of history.
    #[schema(required)]
    next: Option<i64>,
}

/// Download channel or DM history
///
/// Returns readable messages including thread replies and current reactions, polls and previews.
/// Disappearing messages are excluded. Each request checks access without instance staff powers.
/// All sessions of one account share the download rate in `limits.bulk`. Pages support gzip and
/// zstd compression. Continue with `next` even when a page is shorter than the requested limit.
#[utoipa::path(get, path = "/api/v1/bulk/{scope}/messages", tag = "Offline",
    params(("scope" = String, Path, description = "`c:` and a channel id, or `d:` and a DM id"), BulkQuery),
    responses(
        (status = 200, description = "One page of messages", body = BulkPage),
        (status = 400, description = "Invalid numeric query", content_type = "text/plain", body = String),
        (status = 404, description = "Unknown or inaccessible conversation, missing account or downloads disabled", body = ApiErrorBody),
        (status = 429, description = "Download limit reached. Wait the seconds in Retry-After and try again.", body = ApiErrorBody)
    ), security(("bearer" = []))
)]
pub(crate) async fn bulk_messages(
    State(state): State<AppState>,
    Extension(priced): Extension<Priced<BulkAsk>>,
    Extension(slots): Extension<Arc<Semaphore>>,
    MaybeAuthed(user): MaybeAuthed,
    headers: HeaderMap,
    Path(scope): Path<String>,
    Query(BulkQuery { before, limit }): Query<BulkQuery>,
) -> Result<Json<BulkPage>, ApiError> {
    let viewer = user.ok_or_else(not_found)?.plain();
    let (kind, raw) = scope.split_once(':').ok_or_else(not_found)?;
    let id = raw
        .parse::<i64>()
        .ok()
        .filter(|n| *n > 0 && n.to_string() == raw)
        .ok_or_else(not_found)?;
    let usage = match kind {
        "c" => Use::Channel,
        "d" => Use::Dm,
        _ => return Err(not_found()),
    };
    viewer.principal.require("bulk_messages", usage)?;
    let BulkAsk::Page { messages } = priced.ask() else {
        return Err(not_found());
    };
    let limit = limit
        .unwrap_or(messages)
        .clamp(1, messages)
        .min(state.limits.bulk_page_messages);
    ACCOUNTS
        .take(&state, &viewer.uid.to_string(), policy(&state, 1.0), 1.0)
        .await
        .map_err(slow)?;
    let _slot = slots
        .try_acquire()
        .map_err(|_| slow(Duration::from_millis(u64::from(state.limits.bulk_gap_ms))))?;
    let db = &state.read();
    let settings = Settings::cached(db).await;
    let channel;
    let dm;
    let (place, floor, switches) = match kind {
        "c" => {
            channel = resolve_channel(
                db,
                id,
                Some(&viewer),
                &Proof::headers(&headers, &state.limits),
            )
            .await?;
            if channel.kind() != ChannelKind::Text && channel.kind() != ChannelKind::Forum {
                return Err(not_found());
            }
            (
                History::Channel {
                    key: channel.key(),
                    notices: channel.shows_membership_notices(),
                },
                channel.history_floor(db).await?,
                channel.switches(&settings),
            )
        }
        _ => {
            dm = resolve_dm(db, id, &viewer).await?;
            (
                History::Dm(dm.key()),
                HistoryFloor::NONE,
                dm.switches(&settings),
            )
        }
    };
    let enabled = switches.part::<Bulk>().ok_or_else(not_found)?;
    let page = Download {
        db,
        enabled,
        viewer: &viewer,
        place,
        floor,
    };
    page.read(
        scope,
        before.unwrap_or(i64::MAX),
        limit,
        state.limits.bulk_page_kib * 1024,
    )
    .await
    .map(Json)
}

struct Download<'a> {
    db: &'a Db,
    enabled: On<'a, Bulk>,
    viewer: &'a User,
    place: History<'a>,
    floor: HistoryFloor,
}

impl Download<'_> {
    async fn read(
        &self,
        scope: String,
        mut before: i64,
        mut left: i64,
        cap: usize,
    ) -> Result<BulkPage, ApiError> {
        let Self {
            db,
            enabled,
            viewer,
            place,
            floor,
        } = self;
        let viewer = Some(&**viewer);
        let mut messages = Vec::new();
        let mut scratch = Vec::new();
        // Leave room for scope, cursor and JSON framing. Always fit one message to make progress.
        let mut size = 128;
        let more = 'page: loop {
            let batch = left.min(200);
            let mut rows = history(db, enabled, *place, floor, before, batch + 1).await?;
            let more = rows.len() > batch as usize;
            rows.truncate(batch as usize);
            let mut items = messages::rows_messages(
                Reader::Viewer(viewer),
                db,
                &rows,
                messages::Quotes::Since(floor),
            )
            .await?;
            messages::attach_embeds(db, &mut items).await?;
            reactions::attach_reactions(db, &mut items, viewer).await?;
            polls::personalize(db, &mut items, viewer).await?;
            for item in items {
                scratch.clear();
                serde_json::to_writer(&mut scratch, &item).map_err(ApiError::internal)?;
                size += scratch.len() + 1;
                if size > cap && !messages.is_empty() {
                    break 'page true;
                }
                before = item.id;
                messages.push(item);
                left -= 1;
            }
            if !more || left == 0 {
                break more;
            }
        };
        messages.reverse();
        Ok(BulkPage {
            scope,
            messages,
            next: more.then_some(before),
        })
    }
}
