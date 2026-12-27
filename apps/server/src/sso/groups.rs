mod profiles;
use super::config::GroupMap;
use crate::api::SettingsExt as _;
use crate::{
    api::{
        ApiError,
        access::{self, Proof},
        instance_audit, servers,
        system_messages::announce_system,
    },
    db,
    fed::rooms::{admission, frozen},
    state::AppState,
    ws::WsEvent,
};
pub(crate) use profiles::{
    Origin, lock_assignments, named_profile, profile_groups, reconcile_profile, release_profile_pin,
};
use serde_json::json;
use sqlx::{AnyConnection, Row};
use std::collections::{BTreeMap, BTreeSet};

/// Replace this provider's snapshot in the transaction that verified the account link.
async fn set_claim_groups(
    conn: &mut AnyConnection,
    map: &GroupMap,
    username: &str,
    id: &super::accounts::Identity,
    rules: &[crate::api::sso_rules::SsoGroupProfile],
) -> Result<(), ApiError> {
    let referenced: BTreeSet<_> = rules.iter().map(|rule| rule.group.as_str()).collect();
    sqlx::query("DELETE FROM sso_user_groups WHERE username=$1 AND source=$2")
        .bind(username)
        .bind(&id.provider)
        .execute(&mut *conn)
        .await?;
    for group in id
        .groups
        .iter()
        .filter(|g| map.0.contains_key(*g) || referenced.contains(g.as_str()))
        .collect::<BTreeSet<_>>()
    {
        sqlx::query("INSERT INTO sso_user_groups(username,source,grp,alias_key) VALUES($1,$2,$3,$4) ON CONFLICT DO NOTHING")
            .bind(username)
            .bind(&id.provider)
            .bind(group)
            .bind(super::accounts::oidc_key(group).as_str())
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

/// Preserve the origin of a match even when a directory account also signs in
/// through a provider whose own claim supplies the winning group.
async fn group_sources<'e>(
    ex: impl sqlx::Executor<'e, Database = sqlx::Any>,
    username: &str,
) -> sqlx::Result<BTreeMap<String, &'static str>> {
    let rows = sqlx::query_as::<_, (String, i32)>(
        "WITH scim AS (
            SELECT g.display_name, g.external_id FROM scim_groups g
            JOIN scim_group_members m ON m.group_id=g.id WHERE m.username=$1
              AND NOT EXISTS (SELECT 1 FROM scim_users d WHERE d.username=$1 AND d.deleted_at IS NOT NULL)
        ) SELECT c.grp,0 FROM sso_user_groups c WHERE c.username=$1
          AND NOT EXISTS (SELECT 1 FROM scim_owned_aliases a WHERE a.source=c.source
              AND (c.alias_key IS NULL OR a.alias_key=c.alias_key) AND a.grp=c.grp)
        UNION ALL SELECT display_name,1 FROM scim
        UNION ALL SELECT external_id,1 FROM scim WHERE external_id IS NOT NULL",
    )
    .bind(username)
    .fetch_all(ex)
    .await?;
    let mut sources = BTreeMap::new();
    for (group, directory) in rows {
        if directory != 0 {
            sources.insert(group, "scim_rule");
        } else {
            sources.entry(group).or_insert("sso_rule");
        }
    }
    Ok(sources)
}

pub async fn effective_groups<'e>(
    ex: impl sqlx::Executor<'e, Database = sqlx::Any>,
    username: &str,
) -> sqlx::Result<BTreeSet<String>> {
    Ok(group_sources(ex, username).await?.into_keys().collect())
}

/// The IdP group map's decision that an account belongs in the servers it names.
pub struct GroupJoin(());

#[derive(Default, Debug, PartialEq, Eq)]
pub struct Reconciled {
    pub joined: Vec<String>,
    pub left: Vec<String>,
    pub roles_added: Vec<(String, i64)>,
    pub roles_removed: Vec<(String, i64)>,
}

async fn remember(
    conn: &mut AnyConnection,
    username: &str,
    server: &str,
    id: i64,
    group: &str,
) -> sqlx::Result<()> {
    sqlx::query("INSERT INTO sso_grants(username,server,role_id,created_at,grp) VALUES($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING").bind(username).bind(server).bind(id).bind(db::now()).bind(group).execute(conn).await?;
    Ok(())
}

async fn audit(
    conn: &mut AnyConnection,
    action: &str,
    username: &str,
    server: &str,
    group: Option<&str>,
    role: Option<i64>,
) -> Result<(), ApiError> {
    let mut detail = json!({"via":"sso","group":group,"server":server});
    if let Some(id) = role {
        detail["role"] = json!(id);
    }
    Ok(instance_audit::record_system(conn, action, Some(username), detail, db::now()).await?)
}

/// Fold role names identically on SQLite and Postgres. Two matching IDs make a name ambiguous.
async fn desired_grants<'a>(
    conn: &mut AnyConnection,
    server: &str,
    entries: &[(&'a str, Option<&str>)],
) -> sqlx::Result<BTreeMap<i64, &'a str>> {
    let mut roles = BTreeMap::<String, Option<i64>>::new();
    if entries.iter().any(|(_, role)| role.is_some()) {
        for row in sqlx::query("SELECT name, id FROM roles WHERE server=$1")
            .bind(server)
            .fetch_all(conn)
            .await?
        {
            let name: String = row.try_get(0)?;
            let id: i64 = row.try_get(1)?;
            roles
                .entry(name.to_lowercase())
                .and_modify(|id| *id = None)
                .or_insert(Some(id));
        }
    }
    let mut warned = BTreeSet::new();
    let mut desired = BTreeMap::new();
    for &(group, role) in entries {
        if let Some(name) = role {
            let folded = name.to_lowercase();
            let Some(Some(id)) = roles.get(&folded) else {
                if warned.insert(folded) {
                    tracing::warn!(
                        server,
                        role = name,
                        "Missing or ambiguous SSO group map role"
                    );
                }
                continue;
            };
            desired.insert(*id, group);
        }
        desired.insert(0, group);
    }
    Ok(desired)
}

// These two refusals are returned by insert_member_locked before any writes.
pub(crate) fn is_membership_limit(error: &ApiError) -> bool {
    use crate::api::ReasonKind;
    matches!(
        error
            .reason()
            .as_ref()
            .map(|reason| (reason.kind, reason.control.as_deref())),
        Some(
            (ReasonKind::Limit, Some("servers_per_account"))
                | (ReasonKind::Capacity, Some("server_members_max"))
        )
    )
}

/// A login already resolved the profile and claim completeness before issuing
/// a session. Do not run the unmatched policy again after that transaction.
pub(super) async fn reconcile_grants(
    state: &AppState,
    username: &str,
) -> Result<Reconciled, ApiError> {
    reconcile_after_lookup(state, username, GrantChanges::Apply, std::future::ready(())).await
}

enum GrantChanges {
    Apply,
    WithdrawOnly,
}

async fn reconcile_after_lookup(
    state: &AppState,
    username: &str,
    changes: GrantChanges,
    after_lookup: impl Future<Output = ()>,
) -> Result<Reconciled, ApiError> {
    let mut after_lookup = Some(after_lookup);
    let db = &state.db;
    let Some(user) = db::get_user(db, username).await? else {
        return Ok(Reconciled::default());
    };
    let suspended = user.suspended_at.is_some();
    let withdraw_only = suspended || matches!(changes, GrantChanges::WithdrawOnly);
    let username = user.username.as_str();
    // Resolve access without occupying a transaction connection. Recheck the source snapshot
    // under the account lock before using these results (also works with a one-connection pool).
    let join = GroupJoin(());
    let settings = crate::api::Settings::cached(db).await;
    let sealer = if !withdraw_only && !state.sso.config.group_map.0.is_empty() {
        Some(crate::crypt::secrets::Sealer::of(db).await?)
    } else {
        None
    };
    let (mut tx, targets, accesses, servers) = loop {
        let groups = effective_groups(db, username).await?;
        let mut targets = BTreeMap::<String, Vec<(&str, Option<&str>)>>::new();
        for (group, grants) in &state.sso.config.group_map.0 {
            if groups.contains(group) {
                for grant in grants {
                    targets
                        .entry(grant.server.to_lowercase())
                        .or_default()
                        .push((group, grant.role.as_deref()));
                }
            }
        }
        let mut accesses = BTreeMap::new();
        for server in targets.keys().filter(|_| !withdraw_only) {
            match access::resolve_server(db, server, Some(&user), &Proof::managed(&join)).await {
                Ok(access) => {
                    accesses.insert(server.clone(), access);
                }
                Err(e) if e.error() == access::BANNED => {}
                Err(e) if e.status() == axum::http::StatusCode::NOT_FOUND => {
                    tracing::warn!(server, "Unknown SSO group map server");
                }
                Err(e) => return Err(e),
            }
        }
        if let Some(after_lookup) = after_lookup.take() {
            after_lookup.await;
        }
        let mut tx = crate::db::begin_write(db).await?;
        servers::lock_account(&mut tx, username).await?;
        if db::get_user(&mut *tx, username)
            .await?
            .is_none_or(|u| u.uid != user.uid || u.suspended_at.is_some() != suspended)
        {
            return Ok(Reconciled::default());
        }
        // Ordinary suspension preserves grants. A directory deletion withdraws
        // only grants no longer supported by another live group. It must never
        // create new memberships or roles for the suspended account.
        if suspended
            && sqlx::query("SELECT 1 FROM scim_users WHERE username=$1 AND deleted_at IS NOT NULL")
                .bind(username)
                .fetch_optional(&mut *tx)
                .await?
                .is_none()
        {
            return Ok(Reconciled::default());
        }
        if effective_groups(&mut *tx, username).await? != groups {
            tx.rollback().await?;
            continue;
        }
        // A group can map to a server outside the assigned profile. Skip that
        // target and withdraw any prior managed grants for it in this pass.
        if !withdraw_only && !targets.is_empty() {
            let policy =
                crate::api::access_profiles::policy_in(&mut tx, username, &settings, None).await?;
            targets.retain(|server, _| policy.listed(server));
            accesses.retain(|server, _| targets.contains_key(server));
        }
        let mut servers = BTreeSet::new();
        if !withdraw_only {
            servers.extend(targets.keys().cloned());
        }
        servers.extend(
            sqlx::query_scalar::<_, String>(
                "SELECT DISTINCT server FROM sso_grants WHERE username=$1",
            )
            .bind(username)
            .fetch_all(&mut *tx)
            .await?,
        );
        for server in &servers {
            db::lock_server(&mut tx, server).await?;
        }
        if withdraw_only {
            break (tx, targets, accesses, servers);
        }
        // Managed access admits every existing, non-purging server unless banned.
        // Validate both allowed and denied decisions while holding all writer locks.
        let mut current = true;
        for server in targets.keys() {
            let target: Option<String> = sqlx::query_scalar(
                "SELECT CASE WHEN EXISTS(SELECT 1 FROM fed_rooms WHERE server=$1 AND home=host)
                    THEN 'held' ELSE 'local' END
                 FROM servers WHERE name=$1 AND COALESCE(password_hash,'') <> '!purging'
                 AND NOT EXISTS(SELECT 1 FROM server_bans WHERE server=$1 AND username=$2
                 AND (expires_at IS NULL OR expires_at > $3))",
            )
            .bind(server)
            .bind(username)
            .bind(state.clock.unix())
            .fetch_optional(&mut *tx)
            .await?;
            // A held copy is visible only to existing members. Its home
            // instance owns the membership, so a local map cannot admit it.
            if target.as_deref() == Some("held") {
                accesses.remove(server);
                continue;
            }
            if target.is_some() != accesses.contains_key(server) {
                current = false;
                break;
            }
        }
        if current {
            break (tx, targets, accesses, servers);
        }
        tx.rollback().await?;
    };
    let mut result = Reconciled::default();
    let mut admission_error = None;
    let mut joins = Vec::new();
    let mut leaves = Vec::new();
    let (removed, retained): (Vec<_>, Vec<_>) = servers
        .into_iter()
        .partition(|server| !targets.contains_key(server));
    for server in removed.into_iter().chain(retained) {
        let mut grants = BTreeMap::<i64, Option<String>>::new();
        for row in sqlx::query("SELECT role_id,grp FROM sso_grants WHERE username=$1 AND server=$2")
            .bind(username)
            .bind(&server)
            .fetch_all(&mut *tx)
            .await?
        {
            grants.insert(row.try_get(0)?, row.try_get(1)?);
        }
        let mut desired = BTreeMap::new();
        if withdraw_only && let Some(entries) = targets.get(&server) {
            desired = desired_grants(&mut tx, &server, entries).await?;
        } else if let Some(access) = accesses.get(&server) {
            desired = desired_grants(&mut tx, &server, &targets[&server]).await?;
            if let Some(&group) = desired.get(&0) {
                let shared = frozen(&mut tx, &server).await?;
                let sealer = sealer.as_ref().ok_or_else(access::not_found)?;
                let action = shared.then_some(admission::Managed::Join(sealer));
                let member =
                    admission::managed(state, &mut tx, &server, username, action, async |conn| {
                        servers::insert_member_locked(
                            db,
                            conn,
                            &state.limits,
                            &settings,
                            access.managed_pass(&join),
                            username,
                            None,
                            None,
                            state.clock.unix(),
                        )
                        .await
                    })
                    .await;
                let member = match member {
                    Ok(member) => member,
                    Err(error)
                        if is_membership_limit(&error)
                            || (shared && error.status().is_client_error()) =>
                    {
                        admission_error.get_or_insert(error);
                        desired.clear();
                        None
                    }
                    Err(error) => return Err(error),
                };
                if let Some(member) = member {
                    remember(&mut tx, username, &server, 0, group).await?;
                    audit(
                        &mut tx,
                        "sso.group_join",
                        username,
                        &server,
                        Some(group),
                        None,
                    )
                    .await?;
                    result.joined.push(server.clone());
                    if member.gate == rchat_automation::onboarding::Gate::In {
                        joins.push((server.clone(), access.lite().creator.clone(), member.notice));
                    }
                }
                for (&id, &group) in desired.range(1..) {
                    if servers::grant_role(&mut tx, &server, username, id, None).await? > 0 {
                        remember(&mut tx, username, &server, id, group).await?;
                        audit(
                            &mut tx,
                            "sso.role_grant",
                            username,
                            &server,
                            Some(group),
                            Some(id),
                        )
                        .await?;
                        result.roles_added.push((server.clone(), id));
                    }
                }
            }
        }
        for (&id, group) in grants.range(1..) {
            if !desired.contains_key(&id)
                && servers::revoke_role(&mut tx, &server, username, id, None).await? > 0
            {
                audit(
                    &mut tx,
                    "sso.role_revoke",
                    username,
                    &server,
                    group.as_deref(),
                    Some(id),
                )
                .await?;
                result.roles_removed.push((server.clone(), id));
            }
        }
        if let Some(group) = grants.get(&0)
            && !desired.contains_key(&0)
        {
            // Independent roles and direct permissions still need their membership.
            if sqlx::query(crate::api::access::stored::INDEPENDENT_GRANT)
                .bind(&server)
                .bind(username)
                .fetch_optional(&mut *tx)
                .await?
                .is_some()
            {
                sqlx::query("DELETE FROM sso_grants WHERE server=$1 AND username=$2 AND role_id=0")
                    .bind(&server)
                    .bind(username)
                    .execute(&mut *tx)
                    .await?;
                continue;
            }
            let shared = frozen(&mut tx, &server).await?;
            let action = shared.then_some(admission::Managed::Leave);
            let ended =
                admission::managed(state, &mut tx, &server, username, action, async |conn| {
                    Ok(servers::end_membership(
                        conn,
                        &server,
                        username,
                        crate::automations::members::Left::Managed,
                        state.clock.unix(),
                    )
                    .await?)
                })
                .await;
            let ended = match ended {
                Err(error) if shared && error.status().is_client_error() => {
                    admission_error.get_or_insert(error);
                    continue;
                }
                result => result?,
            };
            if let Some(ended) = ended {
                audit(
                    &mut tx,
                    "sso.group_leave",
                    username,
                    &server,
                    group.as_deref(),
                    None,
                )
                .await?;
                result.left.push(server.clone());
                leaves.push((server.clone(), ended.notice));
            }
        }
    }
    tx.commit().await?;
    for (server, creator, notice) in joins {
        if let Err(error) =
            servers::announce_join(state, &server, creator.as_deref(), username, notice).await
        {
            tracing::warn!(server, username = %crate::log::Personal(username), reason = %error.error(), "Could not announce committed SSO join");
        }
    }
    for (server, notice) in leaves {
        announce_system(state, &server, notice).await;
        state.hub.broadcast(WsEvent::MemberLeft {
            server,
            username: username.to_owned(),
        });
    }
    for server in result
        .roles_added
        .iter()
        .chain(&result.roles_removed)
        .map(|(s, _)| s)
        .collect::<BTreeSet<_>>()
    {
        servers::announce_member_roles(state, server, username).await;
    }
    admission_error.map_or(Ok(result), Err)
}

pub async fn reconcile(state: &AppState, username: &str) -> Result<Reconciled, ApiError> {
    let mut tx = db::begin_write(&state.db).await?;
    lock_assignments(&mut tx).await?;
    servers::lock_account(&mut tx, username).await?;
    let changed = match reconcile_profile(&mut tx, state, username, Origin::Refresh).await {
        Ok(events) => events,
        Err(error) if error.status().is_client_error() => {
            // A broken target or an admin lockout guard must not keep a
            // withdrawn group role alive. No new grant can use the old policy.
            tx.rollback().await?;
            reconcile_after_lookup(
                state,
                username,
                GrantChanges::WithdrawOnly,
                std::future::ready(()),
            )
            .await?;
            return Err(error);
        }
        Err(error) => return Err(error),
    };
    tx.commit().await?;
    for event in changed {
        state.hub.broadcast(event);
    }
    reconcile_grants(state, username).await
}

pub async fn reconcile_all(state: &AppState) -> Result<u64, ApiError> {
    let mut after = String::new();
    let mut count = 0;
    let mut first_failure = None;
    loop {
        let names: Vec<String> = sqlx::query_scalar(
            "SELECT username FROM (
                SELECT username FROM sso_user_groups UNION SELECT username FROM scim_group_members
                UNION SELECT username FROM sso_grants
                UNION SELECT username FROM scim_users WHERE deleted_at IS NULL
                UNION SELECT username FROM sso_links
            ) candidates WHERE username>$1 ORDER BY username LIMIT 500",
        )
        .bind(&after)
        .fetch_all(&state.db)
        .await?;
        if names.is_empty() {
            return first_failure.map_or(Ok(count), Err);
        }
        for name in names {
            match reconcile(state, &name).await {
                Ok(_) => count += 1,
                Err(error) => {
                    tracing::warn!(username = %crate::log::Personal(&name), reason = %error.error(), "SSO account reconciliation failed");
                    first_failure.get_or_insert(error);
                }
            }
            after = name;
        }
    }
}

pub fn spawn_reconcile(state: &AppState, usernames: Vec<String>) -> tokio::task::JoinHandle<()> {
    let state = state.clone();
    tokio::spawn(async move {
        for batch in usernames.chunks(100) {
            for username in batch {
                if let Err(error) = reconcile(&state, username).await {
                    tracing::warn!(?error, "SCIM group reconciliation failed");
                }
            }
            tokio::task::yield_now().await;
        }
    })
}

#[cfg(test)]
mod tests;
