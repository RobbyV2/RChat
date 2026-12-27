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
    budget, disappearing,
    forum::offline::{BulkForum, ForumDownload},
    guarded, lookup, messages,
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
    /// Forum settings and per-message state. Absent for other conversations.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(required = false)]
    forum: Option<BulkForum>,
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
    let mut settings = Settings::cached(db).await;
    settings.bulk = super::access_profiles::for_caller(
        &state.db,
        &viewer.username,
        rchat_access_policy::Switch::Bulk,
        settings.bulk,
        &rchat_settings::items::FEATURE_BULK,
    )
    .await?;
    let channel;
    let dm;
    let (place, floor, switches, forum) = match kind {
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
                (channel.kind() == ChannelKind::Forum).then_some(&channel),
            )
        }
        _ => {
            dm = resolve_dm(db, id, &viewer).await?;
            (
                History::Dm(dm.key()),
                HistoryFloor::NONE,
                dm.switches(&settings),
                None,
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
        forum,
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
    forum: Option<&'a super::access::ResolvedChannel>,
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
            forum,
        } = self;
        let mut forum = match forum {
            Some(channel) => Some(ForumDownload::new(db, channel, viewer).await?),
            None => None,
        };
        let viewer = Some(&**viewer);
        let mut messages = Vec::new();
        let mut scratch = Vec::new();
        // Leave room for scope, cursor and JSON framing. Always fit one message to make progress.
        let mut size = 128;
        if let Some(forum) = &forum {
            size += serde_json::to_vec(&forum.page)
                .map_err(ApiError::internal)?
                .len();
        }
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
            let mut entries = match &forum {
                Some(forum) => forum.entries(db, self.viewer, &items).await?,
                None => Default::default(),
            };
            for item in items {
                scratch.clear();
                serde_json::to_writer(&mut scratch, &item).map_err(ApiError::internal)?;
                let entry = entries.remove(&item.id);
                if let Some(entry) = &entry {
                    serde_json::to_writer(&mut scratch, entry).map_err(ApiError::internal)?;
                    size += 1;
                }
                size += scratch.len() + 1;
                if size > cap && !messages.is_empty() {
                    break 'page true;
                }
                before = item.id;
                if let (Some(forum), Some(entry)) = (&mut forum, entry) {
                    forum.page.entries.push(entry);
                }
                messages.push(item);
                left -= 1;
            }
            if !more || left == 0 {
                break more;
            }
        };
        messages.reverse();
        if let Some(forum) = &mut forum {
            forum.page.entries.reverse();
        }
        Ok(BulkPage {
            scope,
            messages,
            forum: forum.map(|forum| forum.page),
            next: more.then_some(before),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{
        forum::offline::voter_key,
        test_util::{add_member, done, mem_user, temp_state},
    };

    #[tokio::test]
    async fn forum_metadata_follows_the_page_boundary_and_the_downloading_account() {
        let (state, path) = temp_state("bulk_forum").await;
        let db = &state.db;
        for who in ["writer", "reader"] {
            crate::db::NewUser::plain(who).hash("x").add(db).await;
            add_member(db, "rchat", who, 0, 0, 0).await;
        }
        let viewer = mem_user("reader", false);
        let id: i64 = sqlx::query_scalar("INSERT INTO channels(server,name,kind,subkind,created_at) VALUES('rchat','help','text','forum',0) RETURNING id")
            .fetch_one(db).await.unwrap();
        let tag: i64 = sqlx::query_scalar("INSERT INTO forum_tags(channel_id,name,created_at) VALUES($1,'Support',0) RETURNING id")
            .bind(id).fetch_one(db).await.unwrap();
        let root: i64 = sqlx::query_scalar("INSERT INTO messages(channel_id,author,content,created_at) VALUES($1,'writer','details',100) RETURNING id")
            .bind(id).fetch_one(db).await.unwrap();
        sqlx::query("INSERT INTO forum_posts(message_id,channel_id,author,title,created_at,last_activity_at,faq_position,faq_question,closed_at) VALUES($1,$2,'writer','Hours',100,200,0,'When?',201)")
            .bind(root).bind(id).execute(db).await.unwrap();
        sqlx::query("INSERT INTO forum_post_tags(message_id,tag_id) VALUES($1,$2)")
            .bind(root)
            .bind(tag)
            .execute(db)
            .await
            .unwrap();
        sqlx::query("INSERT INTO thread_follows(username,root_id,level,created_at) VALUES('reader',$1,'mentions',$2)")
            .bind(root).bind(viewer.created_at).execute(db).await.unwrap();
        let reply: i64 = sqlx::query_scalar("INSERT INTO messages(channel_id,thread_root_id,author,content,created_at) VALUES($1,$2,'writer','Monday',200) RETURNING id")
            .bind(id).bind(root).fetch_one(db).await.unwrap();
        let pepper = crate::db::pepper(db).await.unwrap();
        let mine = voter_key(&pepper, "reader", viewer.created_at, "rchat");
        let old = voter_key(&pepper, "reader", viewer.created_at - 1, "rchat");
        sqlx::query("INSERT INTO votes(message_id,voter,server,value,created_at) VALUES($1,$2,'rchat',1,200),($1,$3,'rchat',-1,201)")
            .bind(reply).bind(&mine).bind(old).execute(db).await.unwrap();
        let channel = resolve_channel(db, id, Some(&viewer), &Proof::none())
            .await
            .unwrap();
        let switches = channel.switches(&Settings::cached(db).await);
        let download = Download {
            db,
            viewer: &viewer,
            enabled: switches.part::<Bulk>().unwrap(),
            place: History::Channel {
                key: channel.key(),
                notices: false,
            },
            floor: channel.history_floor(db).await.unwrap(),
            forum: Some(&channel),
        };
        let first = download
            .read(format!("c:{id}"), i64::MAX, 20, 1)
            .await
            .unwrap();
        assert_eq!(first.next, Some(reply));
        assert_eq!(first.messages.len(), 1);
        assert!(!serde_json::to_string(&first).unwrap().contains(&mine));
        let entries = first.forum.unwrap().entries;
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, reply);
        assert_eq!(entries[0].vote, Some(1));
        assert!(entries[0].post.is_none() && entries[0].follow.is_none());
        let last = download
            .read(format!("c:{id}"), reply, 20, 4096)
            .await
            .unwrap();
        assert!(last.next.is_none());
        let section = last.forum.unwrap();
        assert_eq!(section.config.tags[0].name, "Support");
        assert_eq!(section.entries.len(), 1);
        let entry = &section.entries[0];
        assert_eq!(entry.follow.as_deref(), Some("mentions"));
        assert_eq!(entry.faq_question.as_deref(), Some("When?"));
        let post = entry.post.as_ref().unwrap();
        assert_eq!(post.faq, Some(0));
        assert!(post.closed);
        assert_eq!(post.tags, vec![tag]);
        done(state, path).await;
    }
}
