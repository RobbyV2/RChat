use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use rchat_content::follows::{Cap, Counts, Limits};
use rchat_settings::features as fs;
use serde::Deserialize;
use sqlx::{AnyConnection, Row};
use utoipa::{IntoParams, ToSchema};

use super::subscriptions::{Follow, FollowPage, FollowerPage, RowData, Selection, follower_count};
use crate::api::access::{
    Proof, ResolvedChannel, grants, plain_member_perms, resolve_channel, switches::Switches,
};
use crate::api::audit::{self, Action, Actor, Details, Entry, Target, TargetKind};
use crate::api::rare::{self, Rare};
use crate::api::{
    ApiError, ApiErrorBody, Authed, OkResp, Settings, allowed, ok, user_refs, webhooks,
};
use crate::db::{ChannelKind, Db, User, is_sqlite, lock_server};
use crate::state::AppState;

/// The destination text channel for a new subscription.
#[derive(Deserialize, ToSchema)]
pub struct NewFollow {
    /// Id of a text channel in another server managed by the caller.
    pub channel_id: i64,
}

/// Changes the receiving channel, or transfers the subscription to the caller.
#[derive(Deserialize, ToSchema)]
pub struct FollowPatch {
    /// Another text channel in the same destination server.
    pub channel_id: Option<i64>,
    /// Make the caller the owner whose access new deliveries use.
    pub take_over: Option<bool>,
}

/// Cursor for reading a bounded page in ascending id order.
#[derive(Default, Deserialize, IntoParams)]
pub struct After {
    /// Return entries after this id. Omit it for the first page.
    pub after: Option<i64>,
}

fn unknown() -> ApiError {
    crate::api::access::not_found().retext("Unknown follow")
}

struct FollowManage {
    channel: ResolvedChannel,
    actor: Actor,
}

impl FollowManage {
    async fn for_channel(
        state: &AppState,
        user: &User,
        id: i64,
        plain: bool,
    ) -> Result<Self, ApiError> {
        let db = &state.db;
        let channel = resolve_channel(db, id, Some(user), &Proof::none()).await?;
        let access = channel.server();
        webhooks::check_manager(db, access).await?;
        if plain
            && (!access.is_member()
                || plain_member_perms(db, access.name(), &user.username).await?
                    & webhooks::MANAGE_BITS
                    == 0)
        {
            return Err(ApiError::perm("Missing permission", "ManageWebhooks"));
        }
        if channel.kind() != ChannelKind::Text {
            return Err(ApiError::invalid("Choose a text channel", "channel_id"));
        }
        let actor = webhooks::manager_actor(db, access, user).await?;
        Ok(Self { channel, actor })
    }

    async fn existing(
        state: &AppState,
        user: &User,
        follow: i64,
    ) -> Result<(Self, RowData), ApiError> {
        let row = RowData::read_page(&state.db, Selection::Id, follow, 0)
            .await?
            .pop()
            .ok_or_else(unknown)?;
        // An inaccessible destination reveals the same answer as an unknown subscription.
        let place =
            allowed(resolve_channel(&state.db, row.dest, Some(user), &Proof::none()).await)?
                .ok_or_else(unknown)?;
        let access = place.server();
        webhooks::check_manager(&state.db, access).await?;
        let actor = webhooks::manager_actor(&state.db, access, user).await?;
        Ok((
            Self {
                channel: place,
                actor,
            },
            row,
        ))
    }

    async fn log(
        &self,
        tx: &mut AnyConnection,
        action: Action,
        id: i64,
        source_server: &str,
        source_channel: &str,
    ) -> Result<(), ApiError> {
        let ch = audit::channel_ref(&mut *tx, self.channel.id())
            .await?
            .ok_or_else(unknown)?;
        let details = Details::new()
            .channel(&ch)
            .set("source_server", source_server)
            .set("source_channel", source_channel);
        audit::record(
            tx,
            Entry::new(self.channel.server().name(), &self.actor, action)
                .target(Target::with_id(
                    TargetKind::Webhook,
                    id,
                    Some(source_channel),
                ))
                .details(details),
        )
        .await?;
        Ok(())
    }
}

// Acquire the same server locks for a follow in either direction. Two destinations competing
// for a source's last allowed follower must see each other's committed count.
async fn locked<'a>(
    db: &'a Db,
    destination: &str,
    source: &str,
) -> Result<sqlx::Transaction<'a, sqlx::Any>, ApiError> {
    let mut tx = if is_sqlite(db) {
        db.begin_with("BEGIN IMMEDIATE").await?
    } else {
        db.begin().await?
    };
    let mut keys = [destination, source];
    keys.sort_unstable();
    lock_server(&mut tx, keys[0]).await?;
    if keys[1] != keys[0] {
        lock_server(&mut tx, keys[1]).await?;
    }
    Ok(tx)
}

fn reached(cap: Cap) -> ApiError {
    use rchat_settings::items as s;
    let (text, setting) = match cap {
        Cap::Channel => (
            "This channel follows the most channels it can",
            &s::FOLLOWS_PER_CHANNEL,
        ),
        Cap::Server => (
            "This server follows the most channels it can",
            &s::FOLLOWS_PER_SERVER,
        ),
        Cap::Followers => (
            "This channel has the most followers it can have",
            &s::FOLLOWERS_PER_CHANNEL,
        ),
    };
    ApiError::limit(StatusCode::BAD_REQUEST, text, setting)
}

// A move checks the other subscriptions, leaving the moving id out of all three counts.
async fn room_for(
    tx: &mut AnyConnection,
    dest: &FollowManage,
    source: i64,
    except: i64,
    settings: &Settings,
) -> Result<(), ApiError> {
    let row=sqlx::query("SELECT c.follows_max,
        (SELECT COUNT(*) FROM channel_follows f JOIN webhooks h ON h.id=f.hook_id WHERE f.ended_at IS NULL AND f.hook_id<>$3 AND h.channel_id=c.id AND f.source_channel_id=$2),
        (SELECT COUNT(*) FROM channel_follows f JOIN webhooks h ON h.id=f.hook_id WHERE f.ended_at IS NULL AND f.hook_id<>$3 AND h.channel_id=c.id),
        (SELECT COUNT(*) FROM channel_follows f WHERE f.ended_at IS NULL AND f.hook_id<>$3 AND f.server=c.server),
        (SELECT COUNT(*) FROM channel_follows f WHERE f.ended_at IS NULL AND f.hook_id<>$3 AND f.source_channel_id=$2)
        FROM channels c WHERE c.id=$1").bind(dest.channel.id()).bind(source).bind(except).fetch_optional(tx).await?.ok_or_else(unknown)?;
    if row.try_get::<i64, _>(1)? > 0 {
        return Err(ApiError::conflict(
            StatusCode::CONFLICT,
            "That channel already follows the source channel.",
        ));
    }
    let count = |n: i64| u32::try_from(n).unwrap_or(u32::MAX);
    let counts = Counts {
        channel: count(row.try_get(2)?),
        server: count(row.try_get(3)?),
        followers: count(row.try_get(4)?),
    };
    let limits = Limits {
        channel: count(settings.follows_per_channel),
        server: count(settings.follows_per_server),
        followers: count(settings.followers_per_channel),
        channel_override: row.try_get::<Option<i64>, _>(0)?.map(count),
    };
    rchat_content::follows::caps(counts, limits).map_err(reached)
}

async fn returned(db: &Db, settings: &Settings, user: &User, id: i64) -> Result<Follow, ApiError> {
    let row = RowData::read_page(db, Selection::Id, id, 0)
        .await?
        .pop()
        .ok_or_else(unknown)?;
    let owners: Vec<_> = row.owner.clone().into_iter().collect();
    row.follow(db, settings, user, &user_refs(db, &owners).await)
        .await
}

/// Follow an announcement channel
///
/// Copies new publications into a text channel on this site. The caller must be able to open
/// the source and manage webhooks through ordinary membership of a different destination server.
#[utoipa::path(post,path="/api/v1/channels/{id}/follow",tag="Channels",params(("id"=i64,Path,description="Source channel id")),request_body=NewFollow,responses((status=200,description="The new subscription",body=Follow),(status=400,description="A channel is ineligible or the relevant channel or server limit was reached",body=ApiErrorBody),(status=401,description="Missing or unknown bearer token",body=ApiErrorBody),(status=403,description="Missing destination permission or following disabled in one of the channels",body=ApiErrorBody),(status=404,description="Source or destination inaccessible or site following disabled",body=ApiErrorBody),(status=409,description="The destination already follows this source",body=ApiErrorBody),(status=429,description="Too many creation requests",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn create_follow(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(body): Json<NewFollow>,
) -> Result<Json<Follow>, ApiError> {
    let settings = Settings::cached(&state.db).await;
    Switches::site(&settings).on::<fs::Following>()?;
    let plain_user = user.plain();
    let source = resolve_channel(&state.db, id, Some(&plain_user), &Proof::none()).await?;
    if !source.announcement() {
        return Err(super::not_announcement());
    }
    source.switches(&settings).on::<fs::FollowOut>()?;
    let dest = FollowManage::for_channel(&state, &user, body.channel_id, true).await?;
    let from = source.server().name();
    let into = dest.channel.server().name();
    if from == into {
        return Err(ApiError::invalid(
            "Pick a channel in another server",
            "channel_id",
        ));
    }
    dest.channel.switches(&settings).on::<fs::FollowIn>()?;
    rare::take(&state, Rare::Webhook, Some(&user))?;
    let mut tx = locked(&state.db, into, from).await?;
    super::delivery::locked_switches(&mut tx, id, dest.channel.id()).await?;
    room_for(&mut tx, &dest, id, 0, &settings).await?;
    let hook_name = format!("{} #{}", source.server().lite().display_name, source.name());
    let at = state.clock.unix();
    let hook:i64=sqlx::query_scalar("INSERT INTO webhooks(kind,server,channel_id,name,avatar_kind,token_hash,creator,creator_mentions,created_at)
        VALUES('follow',$1,$2,$3,'identicon','!follow',$4,0,$5) RETURNING id")
        .bind(into).bind(dest.channel.id()).bind(&hook_name).bind(&user.username).bind(at).fetch_one(&mut *tx).await?;
    sqlx::query("INSERT INTO channel_follows(hook_id,server,source_channel_id,source_server_name,source_channel_name,created_at) VALUES($1,$2,$3,$4,$5,$6)")
        .bind(hook).bind(into).bind(id).bind(&source.server().lite().display_name).bind(source.name()).bind(at).execute(&mut *tx).await?;
    dest.log(
        &mut tx,
        Action::FollowCreate,
        hook,
        &source.server().lite().display_name,
        source.name(),
    )
    .await?;
    tx.commit().await?;
    super::changed(&state, Some(id), Some(dest.channel.id())).await?;
    returned(&state.db, &settings, &user, hook).await.map(Json)
}

/// List a text channel's subscriptions
///
/// Destination webhook managers can inspect live, paused and ended subscriptions, fifty at a time.
#[utoipa::path(get,path="/api/v1/channels/{id}/follows",tag="Channels",params(("id"=i64,Path,description="Destination channel id"),After),responses((status=200,description="Subscriptions and the next cursor",body=FollowPage),(status=401,description="Missing or unknown bearer token",body=ApiErrorBody),(status=403,description="Missing webhook management permission",body=ApiErrorBody),(status=404,description="The channel is inaccessible",body=ApiErrorBody),(status=429,description="Too many requests",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn list_follows(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Query(q): Query<After>,
) -> Result<Json<FollowPage>, ApiError> {
    let dest = FollowManage::for_channel(&state, &user, id, false).await?;
    let mut rows = RowData::read_page(
        &state.db,
        Selection::Destination,
        dest.channel.id(),
        q.after.unwrap_or(0),
    )
    .await?;
    let next = window(&mut rows);
    let owners = rows
        .iter()
        .filter_map(|r| r.owner.clone())
        .collect::<Vec<_>>();
    let users = user_refs(&state.db, &owners).await;
    let settings = Settings::cached(&state.db).await;
    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        items.push(row.follow(&state.db, &settings, &user, &users).await?);
    }
    Ok(Json(FollowPage { items, next }))
}

fn window(rows: &mut Vec<RowData>) -> Option<i64> {
    if rows.len() <= 50 {
        return None;
    }
    rows.truncate(50);
    rows.last().map(|r| r.id)
}

/// List the servers following an announcement channel
///
/// Channel managers can see destination servers, the subscription date and state.
#[utoipa::path(get,path="/api/v1/channels/{id}/followers",tag="Channels",params(("id"=i64,Path,description="Source channel id"),After),responses((status=200,description="Follower count, page and next cursor",body=FollowerPage),(status=401,description="Missing or unknown bearer token",body=ApiErrorBody),(status=403,description="Missing channel management permission",body=ApiErrorBody),(status=404,description="The channel is inaccessible",body=ApiErrorBody),(status=429,description="Too many requests",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn list_followers(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Query(q): Query<After>,
) -> Result<Json<FollowerPage>, ApiError> {
    let db = &state.db;
    let channel = resolve_channel(db, id, Some(&user), &Proof::none()).await?;
    channel.server().grant::<grants::ManageChannels>(db).await?;
    let mut rows = RowData::read_page(db, Selection::Source, id, q.after.unwrap_or(0)).await?;
    let next = window(&mut rows);
    let settings = Settings::cached(db).await;
    let count = follower_count(&mut *db.acquire().await?, id).await?;
    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        items.push(row.follower(db, &settings).await?);
    }
    Ok(Json(FollowerPage { count, items, next }))
}

/// Change a destination subscription
///
/// Only a manager of its destination can move a subscription. Taking it over requires ordinary membership there and access to the source channel without staff powers.
#[utoipa::path(patch,path="/api/v1/follows/{id}",tag="Channels",params(("id"=i64,Path,description="Destination subscription id")),request_body=FollowPatch,responses((status=200,description="The current subscription",body=Follow),(status=400,description="The target channel is ineligible, full or in a different server",body=ApiErrorBody),(status=401,description="Missing or unknown bearer token",body=ApiErrorBody),(status=403,description="Missing permission, source access or destination intake",body=ApiErrorBody),(status=404,description="The subscription is inaccessible",body=ApiErrorBody),(status=409,description="The destination already follows this source or the subscription has ended",body=ApiErrorBody),(status=429,description="Too many requests",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn update_follow(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(patch): Json<FollowPatch>,
) -> Result<Json<Follow>, ApiError> {
    let (previous, row) = FollowManage::existing(&state, &user, id).await?;
    let settings = Settings::cached(&state.db).await;
    let taking = patch.take_over == Some(true) && row.owner.as_deref() != Some(&user.username);
    let moved = patch.channel_id.is_some_and(|ch| ch != row.dest);
    if !taking && !moved {
        return returned(&state.db, &settings, &user, id).await.map(Json);
    }
    if let Some(end) = row.ended {
        let ended =
            super::subscriptions::FollowStateView::from(rchat_content::follows::State::Ended(end));
        let why = ended
            .reason
            .as_ref()
            .and_then(|r| r.control.as_deref())
            .unwrap_or("source_deleted");
        return Err(ApiError::ended("This follow has ended.", why));
    }
    let source = row
        .source
        .ok_or_else(|| ApiError::ended("The source channel was deleted.", "source_deleted"))?;
    let dest =
        FollowManage::for_channel(&state, &user, patch.channel_id.unwrap_or(row.dest), taking)
            .await?;
    if dest.channel.server().name() != row.server {
        return Err(ApiError::invalid(
            "Pick a channel in this server",
            "channel_id",
        ));
    }
    if taking
        && RowData::see(&state.db, Some(source), &user.plain())
            .await?
            .is_none()
    {
        return Err(ApiError::perm(
            "You can't open the source channel.",
            "source",
        ));
    }
    if moved {
        dest.channel.switches(&settings).on::<fs::FollowIn>()?;
    }
    let mut tx = locked(
        &state.db,
        &row.server,
        row.source_key.as_deref().unwrap_or(&row.server),
    )
    .await?;
    let live:bool=sqlx::query_scalar::<_,i64>("SELECT COUNT(*) FROM channel_follows f JOIN webhooks h ON h.id=f.hook_id WHERE f.hook_id=$1 AND h.channel_id=$2 AND f.ended_at IS NULL")
        .bind(id).bind(row.dest).fetch_one(&mut *tx).await?==1;
    if !live {
        return Err(ApiError::conflict(
            StatusCode::CONFLICT,
            "This follow changed. Open it again.",
        ));
    }
    // Work queued under the previous owner's access or for the previous destination
    // cannot deliver into the new subscription. Future publications enqueue fresh work.
    sqlx::query("DELETE FROM follow_jobs WHERE hook_id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    if moved {
        super::delivery::takes_follows(&mut tx, dest.channel.id()).await?;
        room_for(&mut tx, &dest, source, id, &settings).await?;
        sqlx::query("UPDATE webhooks SET channel_id=$1 WHERE id=$2")
            .bind(dest.channel.id())
            .bind(id)
            .execute(&mut *tx)
            .await?;
        dest.log(
            &mut tx,
            Action::FollowMove,
            id,
            &row.source_server,
            &row.source_channel,
        )
        .await?;
    }
    if taking {
        sqlx::query("UPDATE webhooks SET creator=$1 WHERE id=$2")
            .bind(&user.username)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        dest.log(
            &mut tx,
            Action::FollowTakeOver,
            id,
            &row.source_server,
            &row.source_channel,
        )
        .await?;
    }
    tx.commit().await?;
    super::changed(&state, row.source, Some(dest.channel.id())).await?;
    if moved {
        super::changed(&state, None, Some(previous.channel.id())).await?;
    }
    returned(&state.db, &settings, &user, id).await.map(Json)
}

pub(in crate::api) async fn remove_owned(
    state: &AppState,
    user: &User,
    id: i64,
    server: Option<&str>,
) -> Result<(), ApiError> {
    let (dest, row) = FollowManage::existing(state, user, id).await?;
    if server.is_some_and(|expected| expected != row.server) {
        return Err(unknown());
    }
    let mut tx = locked(
        &state.db,
        &row.server,
        row.source_key.as_deref().unwrap_or(&row.server),
    )
    .await?;
    let removed =
        sqlx::query("DELETE FROM webhooks WHERE id=$1 AND kind='follow' AND channel_id=$2")
            .bind(id)
            .bind(row.dest)
            .execute(&mut *tx)
            .await?
            .rows_affected();
    if removed != 1 {
        return Err(unknown());
    }
    dest.log(
        &mut tx,
        Action::FollowDelete,
        id,
        &row.source_server,
        &row.source_channel,
    )
    .await?;
    tx.commit().await?;
    super::changed(state, row.source, Some(row.dest)).await?;
    Ok(())
}

/// Remove a destination subscription
///
/// A destination webhook manager can stop following a source. Copies already delivered remain in their channel.
#[utoipa::path(delete,path="/api/v1/follows/{id}",tag="Channels",params(("id"=i64,Path,description="Destination subscription id")),responses((status=200,description="The subscription was removed",body=OkResp),(status=401,description="Missing or unknown bearer token",body=ApiErrorBody),(status=403,description="Missing destination management permission",body=ApiErrorBody),(status=404,description="The subscription is inaccessible",body=ApiErrorBody),(status=429,description="Too many requests",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn delete_follow(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
) -> Result<Json<OkResp>, ApiError> {
    remove_owned(&state, &user, id, None).await?;
    Ok(ok())
}

/// Stop sending announcements to one follower
///
/// Source channel managers can end the selected subscription. Previously delivered copies remain visible to their destination, and deletions of source messages continue to remove the corresponding copies.
#[utoipa::path(delete,path="/api/v1/channels/{id}/followers/{follow_id}",tag="Channels",params(("id"=i64,Path,description="Source channel id"),("follow_id"=i64,Path,description="Follower subscription id")),responses((status=200,description="The subscription was ended",body=OkResp),(status=401,description="Missing or unknown bearer token",body=ApiErrorBody),(status=403,description="Missing source channel management permission",body=ApiErrorBody),(status=404,description="The channel or the follower is inaccessible",body=ApiErrorBody),(status=429,description="Too many requests",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn remove_follower(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((source, id)): Path<(i64, i64)>,
) -> Result<Json<OkResp>, ApiError> {
    let db = &state.db;
    let channel = resolve_channel(db, source, Some(&user), &Proof::none()).await?;
    let grant = channel.server().grant::<grants::ManageChannels>(db).await?;
    let row = RowData::read_page(db, Selection::Id, id, 0)
        .await?
        .pop()
        .filter(|r| r.source == Some(source) && r.ended.is_none())
        .ok_or_else(unknown)?;
    let mut tx = locked(db, &row.server, channel.server().name()).await?;
    let changed=sqlx::query("UPDATE channel_follows SET ended_at=$1,ended_reason='removed_by_source' WHERE hook_id=$2 AND source_channel_id=$3 AND ended_at IS NULL")
        .bind(state.clock.unix()).bind(id).bind(source).execute(&mut *tx).await?.rows_affected();
    if changed != 1 {
        return Err(unknown());
    }
    let named = audit::channel_ref(&mut *tx, source)
        .await?
        .ok_or_else(unknown)?;
    audit::record(
        &mut tx,
        Entry::new(
            channel.server().name(),
            grant.actor(),
            Action::FollowerRemove,
        )
        .target(Target::with_id(TargetKind::Webhook, id, Some(&row.server)))
        .details(
            Details::new()
                .channel(&named)
                .set("destination_server", row.server.as_str()),
        ),
    )
    .await?;
    tx.commit().await?;
    super::changed(&state, Some(source), Some(row.dest)).await?;
    Ok(ok())
}
