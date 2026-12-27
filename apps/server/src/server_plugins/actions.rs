//! The only inputs to these hooks are decisions already issued by the server.
//! A reaction carries the target id, author, reactor, place and canonical
//! emoji. Deletions disclose only the id, place and kind of actor.

use std::collections::BTreeMap;
use std::sync::Arc;

use rchat_server_api::{
    AccountRef, Deleted, DeletedBy, DomainId, PlaceRef,
    points::{gate, message, reaction},
};
use rchat_server_plugin_host::{
    Live,
    access::{Audience, PendingReaction},
};
use tokio::sync::OwnedSemaphorePermit;

use super::messages::{caller, permit, refusal};
use crate::api::{
    ApiError, Settings, SettingsExt as _,
    access::{
        DeleteRight, Proof, ReactRight, ResolvedChannel, ResolvedMessage, not_found, perms::held,
        resolve_message,
    },
    audit,
};
use crate::{db::User, state::AppState};

fn channel_for<'m>(user: &User, message: &'m ResolvedMessage) -> Option<&'m ResolvedChannel> {
    let channel = message.channel()?;
    let scope = message.scope();
    (user.uid > 0
        && user.principal.grant().is_none()
        && channel.server().is_member()
        && !channel.staff_view()
        && channel
            .server()
            .viewer()
            .is_some_and(|v| v.uid == user.uid && v.username == user.username)
        && scope.channel_id() == Some(channel.id())
        && scope.dm_id().is_none()
        && !scope.e2ee()
        && matches!(scope.kind(), "user" | "poll"))
    .then_some(channel)
}

// Synthetic posters, purging accounts and remote display records do not
// become plugin accounts. The query never reads a body, a file or a secret.
async fn local_author(
    conn: &mut sqlx::AnyConnection,
    message: &ResolvedMessage,
    channel: &ResolvedChannel,
) -> Result<Option<AccountRef>, ApiError> {
    let name = message.scope().author();
    let row: Option<(i64, String)> = sqlx::query_as(
        "SELECT u.uid,u.display_name FROM messages m JOIN users u ON u.username=m.author
         WHERE m.id=$1 AND m.channel_id=$2 AND m.author=$3 AND m.dm_id IS NULL
         AND m.e2ee=0 AND m.webhook_id IS NULL AND u.uid>0 AND u.password_hash<>'!purging'
         AND NOT EXISTS (SELECT 1 FROM e2ee_spaces WHERE server=$4 AND state='on')",
    )
    .bind(message.key())
    .bind(channel.key())
    .bind(name)
    .bind(channel.server().key())
    .fetch_optional(conn)
    .await?;
    let seal = super::authority().map_err(ApiError::internal)?.seal();
    Ok(row.map(|(uid, display)| AccountRef::issue(seal, uid, name, &display)))
}

pub(crate) struct ReactionWrite {
    pending: PendingReaction,
    _permit: OwnedSemaphorePermit,
}

impl ReactionWrite {
    pub(crate) fn current(&self) -> Result<(), ApiError> {
        self.pending.current().map_err(refusal)
    }

    pub(crate) async fn committed(self) {
        self.pending.committed().await;
    }
}

pub(crate) async fn reaction(
    state: &AppState,
    right: &ReactRight<'_>,
    emoji: &str,
) -> Result<Option<ReactionWrite>, ApiError> {
    let Some(runtime) = state.server_plugins.as_ref() else {
        return Ok(None);
    };
    if !runtime.live.handles::<reaction::Add1>()
        && !runtime.live.handles::<gate::View1>()
        && !runtime.live.handles::<gate::Send1>()
    {
        return Ok(None);
    }
    let user = right.actor();
    let message = right.target().message();
    let Some(channel) = channel_for(user, message) else {
        return Ok(None);
    };
    let permit = permit(runtime)?;
    let author = {
        let mut conn = state.db.acquire().await?;
        local_author(&mut conn, message, channel).await?
    };
    let Some(author) = author else {
        return Ok(None);
    };
    let viewer = caller(user, channel)?;
    let gate = runtime.views.server(channel.server().name().to_owned());
    let places = BTreeMap::from([(channel.id(), channel.name().to_owned())]);
    let view = gate
        .begin()
        .narrow(Some((
            Audience::Member {
                viewer,
                member_bits: 0,
            },
            places,
        )))
        .await
        .map_err(|_| not_found())?;
    let id = message.scope().id();
    let pending = view
        .reaction(channel.id(), id, author, emoji)
        .await
        .map_err(|e| {
            if e.status == 403 {
                ApiError::perm("No permission to react in this channel", "AddReactions")
            } else {
                refusal(e)
            }
        })?;
    // Recheck access after waiting for a handler without consuming the
    // member's pace budget twice. No member write needs instance powers.
    let fresh = resolve_message(&state.db, id, Some(&user.plain()), &Proof::none()).await?;
    let now = channel_for(user, &fresh).ok_or_else(not_found)?;
    if now.id() != channel.id()
        || now.server().name() != channel.server().name()
        || fresh.scope().author() != message.scope().author()
    {
        return Err(not_found());
    }
    now.require_held(
        &state.db,
        held::REACT,
        "No permission to react in this channel",
    )
    .await?;
    now.timeout_gate(&state.db).await?;
    fresh
        .switches(&Settings::cached(&state.db).await)
        .on::<rchat_settings::features::Reactions>()?;
    pending.current().map_err(refusal)?;
    Ok(Some(ReactionWrite {
        pending,
        _permit: permit,
    }))
}

pub(crate) struct Deletion {
    live: Arc<Live>,
    generation: u64,
    domain: DomainId,
    deleted: Deleted,
}

impl Deletion {
    pub(crate) fn committed(self) {
        if self.live.generation() == self.generation {
            self.live.deleted(self.domain, self.deleted);
        }
    }
}

pub(crate) async fn deletion(
    state: &AppState,
    conn: &mut sqlx::AnyConnection,
    user: &User,
    right: &DeleteRight<'_>,
    audit_actor: Option<&audit::Actor>,
) -> Result<Option<Deletion>, ApiError> {
    let Some(runtime) = state.server_plugins.as_ref() else {
        return Ok(None);
    };
    if !runtime.live.handles::<message::Deleted1>() {
        return Ok(None);
    }
    let message = right.message();
    let Some(channel) = channel_for(user, message) else {
        return Ok(None);
    };
    let by = match audit_actor {
        None if message.scope().author() == user.username => DeletedBy::Author,
        Some(actor) if actor.named() == Some(user.username.as_str()) => DeletedBy::Moderator,
        _ => return Ok(None),
    };
    // On Postgres, serialize the existence check with the actual delete.
    // A racing second delete must not generate another committed event.
    crate::db::messages::lock(&state.db, conn, message.key()).await?;
    if local_author(conn, message, channel).await?.is_none() {
        return Ok(None);
    }
    let seal = super::authority().map_err(ApiError::internal)?.seal();
    let place = PlaceRef::issue(
        seal,
        channel.server().name(),
        Some((channel.id(), channel.name())),
    );
    Ok(Some(Deletion {
        live: runtime.live.clone(),
        generation: runtime.live.generation(),
        domain: DomainId::issue(seal, crate::infrastructure::domains::request_id()),
        deleted: Deleted::issue(seal, message.scope().id(), place, by),
    }))
}
