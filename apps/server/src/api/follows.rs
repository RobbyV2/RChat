mod cleanup;
pub(crate) use cleanup::sweep;
pub(in crate::api) use cleanup::{EndedFollow, changed_channels, end_source};
mod delivery;
pub(super) mod manage;
pub(crate) mod subscriptions;
mod worker;
pub(crate) use delivery::Runtime;
pub(in crate::api) use delivery::{Recipients, prepare_edit, takes_follows};
pub(crate) use manage::{
    create_follow, delete_follow, list_followers, list_follows, remove_follower, update_follow,
};
pub(in crate::api) use worker::FollowSend;
pub(crate) use worker::spawn;
pub(crate) mod files;
pub(in crate::api) use files::{copied, copies_of};
mod pipeline;
pub(in crate::api) use pipeline::AutoBudget;
mod notices;
use crate::db::follows as store;
pub(in crate::api) use manage::remove_owned;
pub use notices::HookFollow;
use notices::changed;
pub(crate) use notices::counts_event;
pub(in crate::api) use notices::{fill_channels, hook_follow, switches_changed};
pub(in crate::api) use store::attach;
pub(crate) use store::publication_event;

use axum::{
    Json,
    extract::{Path, State},
};
use rchat_settings::features as fs;
use serde::{Deserialize, Serialize};
use sqlx::AnyConnection;
use utoipa::ToSchema;

use super::access::{
    Proof, ResolvedChannel, ResolvedMessage, not_found, resolve_message,
    switches::{On, Switches},
};
use super::{ApiError, ApiErrorBody, Authed, OkResp, Settings, audit, ok};
use crate::db::Db;
use crate::state::AppState;
use crate::ws::WsEvent;

/// The source carried by a message delivered from a followed channel.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct MessageFollow {
    /// Subscription id, absent after removal.
    pub follow_id: Option<i64>,
    /// Original message id, absent after deletion or withdrawal.
    pub source_id: Option<i64>,
    /// Source server display name at delivery.
    pub server: String,
    /// Source channel name at delivery.
    pub channel: String,
    /// When the original was published, in Unix seconds.
    pub published_at: i64,
}

pub use subscriptions::FollowCounts;

/// A message published for this channel's followers.
#[derive(Deserialize, Serialize, ToSchema)]
pub struct Published {
    /// The source message id.
    pub id: i64,
    /// When the message was published, in Unix seconds.
    pub published_at: i64,
    /// The number of channels following the source at the time of this request.
    pub followers: i64,
}

pub(crate) fn not_announcement() -> ApiError {
    ApiError::invalid_control(
        "This channel isn't an announcement channel",
        "announcement",
        "announce",
    )
}

/// The resolved message, channel and two live switches that authorized this publication.
pub(crate) struct PublishRight<'a> {
    message: &'a ResolvedMessage,
    channel: &'a ResolvedChannel,
    _site: On<'a, fs::Following>,
    _source: On<'a, fs::FollowOut>,
    audit_actor: Option<audit::Actor>,
}

impl ResolvedMessage {
    async fn publish_right<'a>(
        &'a self,
        db: &Db,
        switches: &'a Switches,
    ) -> Result<PublishRight<'a>, ApiError> {
        let site = switches.on::<fs::Following>()?;
        let channel = self.channel().ok_or_else(not_announcement)?;
        if !channel.announcement() {
            return Err(not_announcement());
        }
        let source = switches.on::<fs::FollowOut>()?;
        let scope = self.scope();
        if scope.expires_at().is_some() {
            return Err(ApiError::invalid(
                "Disappearing messages cannot be published",
                "id",
            ));
        }
        if scope.thread_root_id().is_some() || !matches!(scope.kind(), "user" | "poll") {
            return Err(ApiError::invalid(
                "Only top-level messages can be published",
                "id",
            ));
        }
        let server = channel.server();
        let viewer = server.viewer().ok_or_else(not_found)?;
        let mine = scope.author() == viewer.username;
        let moderates = channel.moderates_messages(db).await?;
        let may_send = if mine && !moderates {
            channel.send_right(db).await?;
            true
        } else {
            false
        };
        if !rchat_content::follows::may_publish(mine, may_send, moderates) {
            return Err(ApiError::perm(
                "You can't publish this message",
                "ManageMessages",
            ));
        }
        let audit_actor = if mine {
            None
        } else {
            let bypassed = match server.as_member().as_ref().and_then(|s| s.viewer()) {
                Some(member) => match super::allowed(
                    resolve_message(db, scope.id(), Some(member), &Proof::none()).await,
                )? {
                    Some(m) => match m.channel() {
                        Some(plain) => !plain.moderates_messages(db).await?,
                        None => true,
                    },
                    None => true,
                },
                None => false,
            };
            Some(server.channel_actor(bypassed))
        };
        Ok(PublishRight {
            message: self,
            channel,
            _site: site,
            _source: source,
            audit_actor,
        })
    }
}

pub(crate) struct AutoPublish {
    channel: i64,
}

impl AutoPublish {
    pub(crate) fn channel(&self) -> i64 {
        self.channel
    }
}

impl PublishRight<'_> {
    pub(crate) fn message(&self) -> &ResolvedMessage {
        self.message
    }

    pub(crate) fn channel(&self) -> &ResolvedChannel {
        self.channel
    }
}

impl AutoPublish {
    /// The caller holds the channel's message-write lock through the insert and publication.
    pub(in crate::api) async fn for_write(
        conn: &mut AnyConnection,
        channel: Option<i64>,
        thread: Option<i64>,
        writer: rchat_content::follows::Writer,
        switches: &Switches,
    ) -> Result<Option<Self>, ApiError> {
        let Some(channel) = channel else {
            return Ok(None);
        };
        if thread.is_some()
            || !matches!(
                writer,
                rchat_content::follows::Writer::Member | rchat_content::follows::Writer::Webhook
            )
            || switches.part::<fs::Following>().is_none()
            || switches.part::<fs::FollowOut>().is_none()
        {
            return Ok(None);
        }
        let enabled: bool = sqlx::query_scalar::<_,i64>("SELECT CASE WHEN announce=1 AND auto_publish=1 THEN CAST(1 AS BIGINT) ELSE CAST(0 AS BIGINT) END FROM channels WHERE id=$1")
            .bind(channel).fetch_optional(conn).await?.is_some_and(|n|n!=0);
        Ok(enabled.then_some(AutoPublish { channel }))
    }
}

async fn record(
    tx: &mut AnyConnection,
    right: &PublishRight<'_>,
    action: audit::Action,
) -> Result<(), ApiError> {
    if let Some(actor) = &right.audit_actor {
        let channel = audit::channel_ref(&mut *tx, right.channel.id())
            .await?
            .ok_or_else(not_found)?;
        let scope = right.message.scope();
        audit::record(
            tx,
            audit::message_entry(
                right.channel.server().name(),
                actor,
                action,
                scope.id(),
                scope.author(),
                &channel,
            ),
        )
        .await?;
    }
    Ok(())
}

/// Publish an announcement
///
/// Publishes a top-level message or poll from an announcement channel. Its author may publish while allowed to send. Moderators with Manage messages may publish another author's or webhook's post. Repeated requests return the original publication time.
#[utoipa::path(post, path="/api/v1/messages/{id}/publish", tag="Messages",
    params(("id"=i64,Path,description="Message id")),
    responses((status=200,description="Publication time and follower count",body=Published),(status=400,description="The message or channel cannot be published",body=ApiErrorBody),(status=401,description="Missing or unknown bearer token",body=ApiErrorBody),(status=403,description="The viewer lacks permission, is timed out or the source disables following",body=ApiErrorBody),(status=404,description="The message cannot be read or the site disables following",body=ApiErrorBody),(status=429,description="The request or publication rate was exceeded",body=ApiErrorBody)), security(("bearer"=[])))]
pub(crate) async fn publish_message(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
) -> Result<Json<Published>, ApiError> {
    let settings = Settings::cached(&state.db).await;
    Switches::site(&settings).on::<fs::Following>()?;
    let message = resolve_message(&state.db, id, Some(&user), &Proof::none()).await?;
    let switches = message.switches(&settings);
    let right = message.publish_right(&state.db, &switches).await?;
    let (published, new) = pipeline::publish(&state, &settings, &right).await?;
    if new {
        state.hub.broadcast(WsEvent::MessagePublished {
            server: right.channel.server().name().into(),
            channel_id: right.channel.id(),
            id,
            published_at: published.published_at,
            created_at: message.created_at(),
        });
    }
    Ok(Json(published))
}

/// Unpublish an announcement
///
/// Withdraws a published message from its followers. Requires the same access as publishing the original.
#[utoipa::path(delete, path="/api/v1/messages/{id}/publish", tag="Messages",
    params(("id"=i64,Path,description="Message id")),
    responses((status=200,description="The publication was withdrawn",body=OkResp),(status=400,description="The message is unpublished or the channel cannot publish",body=ApiErrorBody),(status=401,description="Missing or unknown bearer token",body=ApiErrorBody),(status=403,description="The viewer lacks permission, is timed out or the source disables following",body=ApiErrorBody),(status=404,description="The message cannot be read or the site disables following",body=ApiErrorBody),(status=429,description="The request rate was exceeded",body=ApiErrorBody)), security(("bearer"=[])))]
pub(crate) async fn unpublish_message(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
) -> Result<Json<OkResp>, ApiError> {
    let settings = Settings::cached(&state.db).await;
    Switches::site(&settings).on::<fs::Following>()?;
    let message = resolve_message(&state.db, id, Some(&user), &Proof::none()).await?;
    let switches = message.switches(&settings);
    let right = message.publish_right(&state.db, &switches).await?;
    let mut tx = store::lock(&state.db, &right).await?;
    store::unpublish(&mut tx, &right).await?;
    record(&mut tx, &right, audit::Action::MessageUnpublish).await?;
    tx.commit().await?;
    state.hub.broadcast(WsEvent::MessageUnpublished {
        server: right.channel.server().name().into(),
        channel_id: right.channel.id(),
        id,
        created_at: message.created_at(),
    });
    Ok(ok())
}

#[cfg(test)]
mod tests;
