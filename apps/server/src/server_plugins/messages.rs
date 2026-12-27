//! The store stays on the request's task. It already owns the authorization,
//! moderation and transaction context that must never be given to a plugin.
//! A host `next` offers the checked draft once, and gets the id only on commit.

use std::collections::BTreeMap;

use rchat_server_api::{
    AccountRef, Caller, DomainId,
    points::{gate, message},
};
use rchat_server_plugin_host::ApiError as HostError;
use rchat_server_plugin_host::access::{Audience, PendingMessage};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::api::access::switches::Switches;
use crate::api::access::{Proof, ResolvedChannel, not_found, resolve_channel};
use crate::api::messages::group_tokens;
use crate::api::pings::{GroupMention, group_mentions};
use crate::api::text::{Text, TextParts};
use crate::api::{ApiError, Settings};
use crate::automations::guard;
use crate::db::User;
use crate::state::AppState;

/// Dropping this value without committing closes the host's store channel.
/// The host then suppresses the event, and the caller keeps the core error.
pub(crate) struct Write {
    pending: PendingMessage,
    commit: oneshot::Sender<i64>,
    chain: JoinHandle<Result<(), HostError>>,
}

impl Write {
    pub(crate) fn text(&self) -> Result<&str, ApiError> {
        self.pending
            .current()
            .map_err(refusal)?
            .text()
            .ok_or_else(not_found)
    }

    pub(crate) fn current(&self) -> Result<(), ApiError> {
        self.pending.current().map_err(refusal).map(|_| ())
    }

    pub(crate) async fn committed(self, id: i64) {
        // Once the database has committed, a failed observer must never turn
        // success into a retry that would insert a second message.
        if self.commit.send(id).is_err() || !matches!(self.chain.await, Ok(Ok(()))) {
            tracing::warn!("A server plugin chain ended after the message was committed");
        }
    }
}

pub(super) fn refusal(error: HostError) -> ApiError {
    match error.status {
        404 => not_found(),
        403 => ApiError::perm("No permission to send in this channel", "SendMessages"),
        400 | 409 => ApiError::blocked(Some(error.message)),
        503 => {
            let body = serde_json::from_str::<serde_json::Value>(&error.body).unwrap_or_default();
            let control = body["reason"]["control"].as_str().unwrap_or("plugins");
            ApiError::unavailable_by(error.message, control)
        }
        _ => ApiError::server(crate::api::error::SERVER_ERROR),
    }
}

fn active_for<P: rchat_server_api::Point>(state: &AppState) -> bool {
    state.server_plugins.as_ref().is_some_and(|runtime| {
        runtime.live.handles::<P>()
            || runtime.live.handles::<gate::View1>()
            || runtime.live.handles::<gate::Send1>()
    })
}

pub(crate) fn active(state: &AppState) -> bool {
    active_for::<message::Edit1>(state)
}

/// Never call a plugin on a DM or a channel the caller opened through
/// instance powers, including a staff view of a member's own server.
pub(crate) async fn target(
    state: &AppState,
    user: &User,
    channel: Option<i64>,
) -> Result<Option<ResolvedChannel>, ApiError> {
    let Some(id) = channel.filter(|_| active_for::<message::Create1>(state)) else {
        return Ok(None);
    };
    let channel = resolve_channel(&state.db, id, Some(user), &Proof::none()).await?;
    Ok((!channel.staff_view()).then_some(channel))
}

/// A rewrite may change both the words a guard examines and the recipients
/// of a ping. Recompute both under the writer's own permissions.
pub(crate) async fn screen_rewrite(
    state: &AppState,
    channel: &ResolvedChannel,
    settings: &Settings,
    switches: &Switches,
    proposed: &str,
    mut shape: guard::Shape,
) -> Result<(TextParts, Vec<GroupMention>), ApiError> {
    let member = channel.server().viewer().ok_or_else(not_found)?;
    let groups = if shape.thread {
        Vec::new()
    } else {
        group_mentions(
            &state.db,
            channel,
            proposed,
            switches.part(),
            state.limits.message_role_mentions_max,
        )
        .await?
    };
    shape.groups = group_tokens(&groups);
    let sent = guard::Sent {
        server: channel.server().name(),
        channel: channel.id(),
        writer: guard::Writer::Member(&member.username),
        shape,
        edit: None,
    };
    let screened = Text::screened(settings, proposed.to_owned())?;
    let passed = Box::pin(guard::message(state, sent, screened)).await?;
    Ok((Text::guarded(passed).into_parts(), groups))
}

pub(super) fn caller(user: &User, channel: &ResolvedChannel) -> Result<Caller, ApiError> {
    if user.uid <= 0
        || !channel.server().is_member()
        || channel.staff_view()
        || !channel
            .server()
            .viewer()
            .is_some_and(|v| v.uid == user.uid && v.username == user.username)
    {
        return Err(not_found());
    }
    let seal = super::authority().map_err(ApiError::internal)?.seal();
    Ok(Caller::issue(
        seal,
        Some(AccountRef::issue(
            seal,
            user.uid,
            &user.username,
            &user.display_name,
        )),
        false,
        DomainId::issue(seal, crate::infrastructure::domains::request_id()),
    ))
}

pub(super) fn permit(
    runtime: &super::Runtime,
) -> Result<tokio::sync::OwnedSemaphorePermit, ApiError> {
    runtime.pending.clone().try_acquire_owned().map_err(|_| {
        ApiError::unavailable("Server plugin checks are busy. Try again later.", Some(1))
    })
}

pub(crate) async fn begin(
    state: &AppState,
    user: &User,
    channel: &ResolvedChannel,
    text: &str,
    edit: Option<(i64, &str)>,
) -> Result<Write, ApiError> {
    let runtime = state.server_plugins.as_ref().ok_or_else(not_found)?.clone();
    let viewer = caller(user, channel)?;
    let permit = permit(&runtime)?;
    let id = channel.id();
    let places = BTreeMap::from([(id, channel.name().to_owned())]);
    let gate = runtime.views.server(channel.server().name().to_owned());
    let text = text.to_owned();
    let editing = edit.is_some();
    let edit = edit.map(|(id, old)| (id, old.to_owned()));
    let (offer, offered) = oneshot::channel();
    let (commit, committed) = oneshot::channel();
    let mut chain = tokio::spawn(async move {
        let _permit = permit;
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
            .map_err(|_| HostError::not_found())?;
        let store = move |pending: PendingMessage| async move {
            offer.send(pending).map_err(|_| HostError::not_found())?;
            committed.await.map_err(|_| HostError::not_found())
        };
        if let Some((message, old)) = edit {
            view.edit_message(id, message, Some(old), Some(text), move |pending| {
                Box::pin(async move { store(pending).await.map(|_| ()) })
            })
            .await?;
        } else {
            view.create_message(
                id,
                Ok(Some(text)),
                |draft| {
                    // Until a store has extension columns it cannot acknowledge
                    // extension data as durable in an around answer or event.
                    if !draft.__ext_all().is_empty() {
                        return Err(HostError::bad(
                            "Message extension storage is not available.",
                        ));
                    }
                    Ok(())
                },
                move |pending| Box::pin(store(pending)),
            )
            .await?;
        }
        Ok(())
    });
    // A plugin can retain its expired Next. That may keep the offer sender
    // alive past a refusal, so wait for the chain itself as well.
    let pending = tokio::select! {
        Ok(pending) = offered => pending,
        result = &mut chain => return Err(match result {
            Ok(Err(error)) => refusal(error),
            _ => ApiError::server(crate::api::error::SERVER_ERROR),
        }),
    };
    let write = Write {
        pending,
        commit,
        chain,
    };
    // Time spent in hooks must not let a removed or timed-out member post.
    let fresh = resolve_channel(&state.db, id, Some(&user.plain()), &Proof::none()).await?;
    if fresh.server().name() != channel.server().name() || !fresh.server().is_member() {
        return Err(not_found());
    }
    // The original request already paid any rate and slow mode costs. An
    // edit needs the author's send permission but is not a new member post.
    if editing {
        if !fresh.member_rights(&state.db).await?.send() {
            return Err(not_found());
        }
        fresh.timeout_gate(&state.db).await?;
    } else if !fresh.can_send_text(&state.db).await? {
        return Err(not_found());
    }
    write.current()?;
    Ok(write)
}
