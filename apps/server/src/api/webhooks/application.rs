//! A webhook approved during sign-in. Authorization and name checks use the
//! same preparation as a webhook created by hand. Persistence and ownership
//! are part of the token transaction, so a failed exchange leaves no hook.
use super::*;
use sqlx::AnyConnection;

pub(in crate::api) struct Prepared {
    access: ServerAccess,
    channel: ResolvedChannel,
    user: User,
    name: String,
    kind: AvatarKind,
    color: Option<String>,
    actor: Actor,
    pub(super) token: String,
    hash: String,
}

pub(super) async fn prepare(
    state: &AppState,
    user: User,
    server: &str,
    req: NewWebhook,
) -> Result<Prepared, ApiError> {
    let settings = Manage::Incoming.require(&state.db, &user.username).await?;
    switched_on(&Switches::site(&settings))?;
    let access = manager(state, &user, server).await?;
    let db = &state.db;
    if !access.is_member() || access.member_perms(db, &user.username).await? & MANAGE_BITS == 0 {
        return Err(ApiError::perm("Missing permission", "ManageWebhooks"));
    }
    rare::take(state, Rare::Webhook, Some(&user))?;
    let channel = manager_channel(db, &access, &user, req.channel_id).await?;
    let name = check_name(db, &settings, access.name(), &req.name).await?;
    let kind = req.avatar_kind.unwrap_or(AvatarKind::Identicon);
    let color = check_avatar(kind, req.avatar_color.as_deref())?;
    let token = new_token();
    let hash = token_hash(&pepper(db).await?, &token);
    let actor = manager_actor(db, &access, &user).await?;
    Ok(Prepared {
        access,
        channel,
        user,
        name,
        kind,
        color,
        actor,
        token,
        hash,
    })
}

pub(in crate::api) async fn for_application(
    state: &AppState,
    uid: i64,
    client: &str,
    server: &str,
    channel_id: i64,
) -> Result<Prepared, ApiError> {
    let row=sqlx::query("SELECT u.*,a.name AS app_name FROM users u JOIN applications a ON a.id=$1 WHERE u.uid=$2 AND u.suspended_at IS NULL AND u.password_hash<>'!purging' AND a.deleted_at IS NULL AND a.paused_at IS NULL")
        .bind(client).bind(uid).fetch_optional(&state.db).await?.ok_or_else(crate::api::access::not_found)?;
    let user = User::from_row(&row)?.plain();
    prepare(
        state,
        user,
        server,
        NewWebhook {
            channel_id,
            name: row.try_get("app_name")?,
            avatar_kind: None,
            avatar_color: None,
        },
    )
    .await
}

impl Prepared {
    pub(super) async fn save(
        &self,
        state: &AppState,
        tx: &mut AnyConnection,
        through: Option<(&str, i64)>,
    ) -> Result<sqlx::any::AnyRow, ApiError> {
        let access = &self.access;
        let channel = &self.channel;
        let name = &self.name;
        let username = &self.user.username;
        lock_server(tx, access.name()).await?;
        let bits = access.member_perms_in(tx, username).await?.unwrap_or(0);
        if bits & MANAGE_BITS == 0
            || crate::api::access::timed_out(&mut *tx, access.name(), username)
                .await?
                .is_some()
        {
            return Err(ApiError::perm("Missing permission", "ManageWebhooks"));
        }
        takes_hook(tx, channel.id()).await?;
        let place = audit::channel_ref(&mut *tx, channel.id())
            .await?
            .ok_or_else(crate::api::access::not_found)?;
        let row = stored::add(
            tx,
            access.key(),
            channel.key(),
            &stored::NewHook {
                name,
                avatar_kind: self.kind.as_str(),
                avatar_color: self.color.as_deref(),
                token_hash: &self.hash,
                creator: username,
                creator_mentions: bits & Perm::MentionEveryone as i64 != 0,
                at: state.clock.unix(),
                channel_max: state.limits.channel_webhooks_max,
                server_max: state.limits.server_webhooks_max,
            },
        )
        .await?;
        let Some(row) = row else {
            let count = stored::count_in(tx, channel.key()).await?;
            return Err(hooks_full(
                &state.limits,
                count >= state.limits.channel_webhooks_max,
            ));
        };
        let id: i64 = row.try_get(0)?;
        let mut details = Details::new().channel(&place);
        if let Some((client, grant)) = through {
            sqlx::query("INSERT INTO application_webhooks(hook_id,grant_id) VALUES($1,$2)")
                .bind(id)
                .bind(grant)
                .execute(&mut *tx)
                .await?;
            details = details.set("via", client).set("via_name", name.as_str());
        }
        audit::record(
            tx,
            webhook_entry(access.name(), &self.actor, Action::WebhookCreate, id, name)
                .details(details),
        )
        .await?;
        Ok(row)
    }

    pub(in crate::api) async fn issue(
        self,
        state: &AppState,
        tx: &mut AnyConnection,
        client: &str,
        grant: i64,
    ) -> Result<(i64, String), ApiError> {
        let id = self
            .save(state, tx, Some((client, grant)))
            .await?
            .try_get(0)?;
        Ok((id, self.token))
    }
}

/// Removing access can also remove hooks which are still owned by the
/// person. The server may have handed some of the hooks to another manager.
pub(in crate::api) async fn remove(
    tx: &mut AnyConnection,
    grant: i64,
    person: &str,
    app: &str,
) -> Result<(), ApiError> {
    let rows:Vec<(i64,String,String,i64)>=sqlx::query_as("SELECT w.id,w.server,w.name,w.channel_id FROM application_webhooks h JOIN webhooks w ON h.hook_id=w.id WHERE h.grant_id=$1 AND w.creator=$2 ORDER BY w.server,w.id")
        .bind(grant).bind(person).fetch_all(&mut *tx).await?;
    for (id, server, name, channel) in rows {
        let n=sqlx::query("DELETE FROM webhooks WHERE id=$1 AND creator=$2 AND EXISTS(SELECT 1 FROM application_webhooks WHERE hook_id=$1 AND grant_id=$3)")
            .bind(id).bind(person).bind(grant).execute(&mut *tx).await?.rows_affected();
        if n == 0 {
            continue;
        }
        let mut details = Details::new().set("via", app);
        if let Some(place) = audit::channel_ref(&mut *tx, channel).await? {
            details = details.channel(&place)
        }
        audit::record(
            tx,
            webhook_entry(
                &server,
                &Actor::recorded(person, false),
                Action::WebhookDelete,
                id,
                &name,
            )
            .details(details),
        )
        .await?;
    }
    Ok(())
}
