//! Channel management stays with the core grant and transaction. Call the
//! plugin before taking the write lock and only publish committed changes.

use std::sync::Arc;

use rchat_server_api::{
    AccountRef, Caller, DomainId,
    points::{channel, gate},
};
use rchat_server_plugin_host::{
    Live,
    access::{Audience, PendingChannel},
};
use sqlx::AnyConnection;
use tokio::sync::OwnedSemaphorePermit;

use super::messages::{permit, refusal};
use crate::api::{
    ApiError, ProfanityTarget, TOPIC_MAX,
    access::{
        Proof, ServerAccess,
        grants::{ManageChannels, ManagedChannel, Managing},
        not_found,
        overwrite_sql::private_sql,
        perms::Perm,
        resolve_server,
    },
    audit::Actor,
    auth::clean_multiline,
    check_profanity,
};
use crate::db::{ChannelKind, User};
use crate::fed::rooms::roles::frozen;
use crate::state::AppState;

fn manager<'a>(access: &'a ServerAccess, actor: &Actor) -> Option<&'a User> {
    let user = access.viewer()?;
    (user.uid > 0
        && user.principal.grant().is_none()
        && access.is_member()
        && access.joined().acts()
        && actor.named() == Some(user.username.as_str()))
    .then_some(user)
}

/// Check visibility before disclosing even the proposed name. A category
/// that removes View for anyone could create a private channel. The final
/// check uses the actual copied rules under the layout lock.
async fn eligible(
    state: &AppState,
    access: &ServerAccess,
    category: Option<i64>,
) -> Result<bool, ApiError> {
    // Shared rooms need an additional signed owner decision inside the
    // write transaction. No handler receives a proposal before that check.
    let mut conn = state.db.acquire().await?;
    if frozen(&mut conn, access.name()).await? {
        return Ok(false);
    }
    let ok = sqlx::query(
        "SELECT 1 FROM servers s WHERE s.name=$1
         AND COALESCE(s.password_hash,'') <> '!purging'
         AND (COALESCE(s.everyone_perms,$2) & $3) <> 0
         AND NOT EXISTS (SELECT 1 FROM e2ee_spaces WHERE server=s.name AND state='on')
         AND (CAST($4 AS BIGINT) IS NULL OR (
            EXISTS (SELECT 1 FROM channel_categories WHERE id=$4 AND server=s.name)
            AND NOT EXISTS (SELECT 1 FROM category_perms WHERE category_id=$4 AND (deny & $3) <> 0)
         ))",
    )
    .bind(access.key())
    .bind(rchat_perms::eval::DEFAULT_EVERYONE as i64)
    .bind(rchat_perms::masks::VIEW as i64)
    .bind(category)
    .fetch_optional(&mut *conn)
    .await?;
    Ok(ok.is_some())
}

async fn visible(
    conn: &mut AnyConnection,
    access: &ServerAccess,
    id: i64,
) -> Result<bool, ApiError> {
    // The server layout lock serializes this check with the first offer
    // to share the room. A new account reusing the manager's name cannot
    // take over an outstanding proposal.
    let Some(user) = access.viewer() else {
        return Ok(false);
    };
    if frozen(conn, access.name()).await? || !access.member_in(&mut *conn, &user.username).await? {
        return Ok(false);
    }
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT 1 FROM channels c WHERE c.server=$1 AND c.id=$2 AND NOT {}
         AND EXISTS (SELECT 1 FROM users u WHERE u.uid=$3 AND u.username=$4
                     AND u.suspended_at IS NULL AND u.password_hash <> '!purging')
         AND EXISTS (SELECT 1 FROM members vm
                     WHERE vm.server=c.server AND vm.username=$4 AND vm.gate IS NOT NULL)
         AND NOT EXISTS (SELECT 1 FROM e2ee_spaces WHERE server=c.server AND state='on')",
        private_sql()
    )))
    .bind(access.key())
    .bind(id)
    .bind(user.uid)
    .bind(&user.username)
    .fetch_optional(conn)
    .await?;
    Ok(row.is_some())
}

#[derive(Default)]
pub(crate) struct Creation(Option<Proposal>);

struct Proposal {
    pending: PendingChannel,
    topic: Option<String>,
    _permit: OwnedSemaphorePermit,
}

pub(crate) async fn creating(
    state: &AppState,
    manage: &Managing<'_, ManageChannels>,
    name: &str,
    kind: ChannelKind,
    restricted: bool,
    category: Option<i64>,
) -> Result<Creation, ApiError> {
    let Some(runtime) = &state.server_plugins else {
        return Ok(Creation::default());
    };
    if restricted
        || (!runtime.live.handles::<channel::Create1>() && !runtime.live.handles::<gate::View1>())
    {
        return Ok(Creation::default());
    }
    let access = manage.access();
    let Some(user) = manager(access, manage.actor()) else {
        return Ok(Creation::default());
    };
    if !eligible(state, access, category).await? {
        return Ok(Creation::default());
    }
    let permit = permit(runtime)?;
    let seal = runtime.host.seal;
    let viewer = Caller::issue(
        seal,
        Some(AccountRef::issue(
            seal,
            user.uid,
            &user.username,
            &user.display_name,
        )),
        false,
        DomainId::issue(seal, crate::infrastructure::domains::request_id()),
    );
    let gate = runtime.views.server(access.name().to_owned());
    let view = gate
        .begin()
        .narrow(Some((
            Audience::Member {
                viewer,
                member_bits: 0,
            },
            Default::default(),
        )))
        .await
        .map_err(|_| not_found())?;
    let pending = view
        .create_channel(name, kind.as_str())
        .await
        .map_err(refusal)?;
    let proposed = pending
        .current()
        .map_err(refusal)?
        .topic()
        .unwrap_or_default();
    let topic = clean_multiline(proposed, TOPIC_MAX, "Topic")?;
    if let Some(text) = &topic {
        check_profanity(&state.db, ProfanityTarget::ChannelTopics, text).await?;
    }
    // A role, membership or onboarding decision may have changed during a
    // check. Reopen as an ordinary member, without any instance authority.
    let fresh = resolve_server(
        &state.db,
        access.name(),
        Some(&user.plain()),
        &Proof::none(),
    )
    .await?;
    let grant = fresh.grant::<ManageChannels>(&state.db).await?;
    manager(&fresh, grant.actor()).ok_or_else(not_found)?;
    pending.current().map_err(refusal)?;
    Ok(Creation(Some(Proposal {
        pending,
        topic,
        _permit: permit,
    })))
}

impl Creation {
    pub(crate) fn topic(&self) -> Option<&str> {
        self.0.as_ref()?.topic.as_deref()
    }

    /// The core INSERT binds topic() under the original management grant.
    /// Recheck its permission and scope before the transaction can commit.
    pub(crate) async fn store(
        &self,
        conn: &mut AnyConnection,
        manage: &Managing<'_, ManageChannels>,
        id: i64,
    ) -> Result<(), ApiError> {
        let Some(proposal) = &self.0 else {
            return Ok(());
        };
        let access = manage.access();
        let (_, own) = access.role_authority_in(conn, Perm::ManageChannels).await?;
        if own & Perm::ManageChannels as i64 == 0 || !visible(conn, access, id).await? {
            return Err(not_found());
        }
        proposal.pending.current().map_err(refusal)?;
        Ok(())
    }

    pub(crate) fn committed(self, id: i64) -> Option<String> {
        let proposal = self.0?;
        proposal.pending.committed(id, proposal.topic.clone());
        proposal.topic
    }
}

pub(crate) struct Deletion {
    live: Arc<Live>,
    generation: u64,
    domain: DomainId,
    server: String,
    id: i64,
}

/// Called under the same server layout lock as the DELETE. A racing second
/// operation can no longer find the channel, so cannot emit another event.
pub(crate) async fn deleting(
    state: &AppState,
    conn: &mut AnyConnection,
    managed: &ManagedChannel<'_>,
) -> Result<Option<Deletion>, ApiError> {
    let Some(runtime) = &state.server_plugins else {
        return Ok(None);
    };
    let channel = managed.channel();
    let access = channel.server();
    if !runtime.live.handles::<channel::Deleted1>()
        || channel.staff_view()
        || manager(access, managed.actor()).is_none()
        || !visible(conn, access, channel.id()).await?
    {
        return Ok(None);
    }
    Ok(Some(Deletion {
        live: runtime.live.clone(),
        generation: runtime.live.generation(),
        domain: DomainId::issue(
            runtime.host.seal,
            crate::infrastructure::domains::request_id(),
        ),
        server: access.name().to_owned(),
        id: channel.id(),
    }))
}

impl Deletion {
    pub(crate) fn committed(self) {
        if self.live.generation() == self.generation {
            self.live
                .channel_deleted(self.domain, &self.server, self.id);
        }
    }
}
