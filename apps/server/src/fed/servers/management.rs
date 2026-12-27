//! Site and server policy editors. Site policy is an upper bound on the
//! per-server lists. Permission changes are rechecked under the server lock.
use super::*;
use axum::{
    extract::Query,
    routing::{get, put},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::{IntoParams, ToSchema};

use crate::api::{
    ApiErrorBody, OkResp,
    access::{
        Proof, ServerAccess,
        grants::{BanMembers, ManageServer, ServerManager},
    },
    admin::SiteAdmin,
    audit::{self, Action, Details, Entry, Target},
};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/servers/{name}/federation",
            get(server_federation).patch(update_server_federation),
        )
        .route(
            "/servers/{name}/federation/hosts",
            get(server_federation_hosts),
        )
        .route(
            "/servers/{name}/federation/hosts/{host}",
            put(put_server_federation_host).delete(delete_server_federation_host),
        )
        .route("/admin/fed/policies", get(server_policies))
        .route(
            "/admin/fed/policies/{pattern}",
            put(put_server_policy).delete(delete_server_policy),
        )
}

/// Current membership from other instances.
#[derive(Serialize, ToSchema)]
pub struct FederationCounts {
    /// Number of members whose accounts are on other instances.
    pub remote_members: i64,
    /// Number of distinct instances those members come from.
    pub hosts: i64,
}

/// How this server accepts members from other instances.
#[derive(Serialize, ToSchema)]
pub struct ServerFederation {
    /// Admission mode. `none` closes remote membership, `listed` uses the allow list, and `any`
    /// accepts other permitted instances.
    pub members_in: String,
    /// Maximum remote members for this server. Null follows the site limit.
    pub remote_cap: Option<i64>,
    /// `home` for a server held here, `sharing` while setting up a partner, or `shared` when
    /// replication is live.
    pub kind: String,
    /// Current remote membership and host totals.
    pub counts: FederationCounts,
}

/// Changes to remote membership. Omitted fields keep their current values.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ServerFederationPatch {
    /// One of none, listed or any. The default is none.
    members_in: Option<String>,
    /// Omit to keep the cap, or send null to follow the site.
    #[serde(default, deserialize_with = "crate::api::auth::present")]
    #[schema(value_type=Option<i64>)]
    remote_cap: Option<Option<i64>>,
}

async fn settings(conn: &mut AnyConnection, server: &str) -> sqlx::Result<ServerFederation> {
    let row: Option<(String, Option<i64>)> =
        sqlx::query_as("SELECT members_in,remote_cap FROM server_fed WHERE server=$1")
            .bind(server)
            .fetch_optional(&mut *conn)
            .await?;
    let (members_in, remote_cap) = row.unwrap_or_else(|| ("none".into(), None));
    let (remote_members,hosts)=sqlx::query_as(
        "SELECT COUNT(*), COUNT(DISTINCT p.host) FROM members m JOIN fed_people p ON m.username=p.name WHERE server=$1",
    ).bind(server).fetch_one(&mut *conn).await?;
    Ok(ServerFederation {
        members_in,
        remote_cap,
        kind: crate::fed::rooms::kind(conn, server).await?,
        counts: FederationCounts {
            remote_members,
            hosts,
        },
    })
}

/// Read the server's settings for other instances
///
/// Requires Manage server. Returns the admission mode, member limit and current remote membership
/// counts.
#[utoipa::path(get,path="/api/v1/servers/{name}/federation",tag="Servers",
    params(("name"=String,Path,description="Server name")),
    responses((status=200,description="Membership policy",body=ServerFederation),
    (status=403,description="Manage server required",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn server_federation(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
) -> Result<Json<ServerFederation>, ApiError> {
    let manager = ServerManager::open(&state.db, &name, &user).await?;
    Ok(Json(
        settings(&mut *state.db.acquire().await?, manager.access().name()).await?,
    ))
}

/// Set which instances may join this server
///
/// Requires Manage server. The remote member limit cannot exceed the site limit. Encrypted
/// servers cannot admit remote members.
#[utoipa::path(patch,path="/api/v1/servers/{name}/federation",tag="Servers",
    params(("name"=String,Path,description="Server name")),request_body=ServerFederationPatch,
    responses((status=200,description="Updated membership policy",body=ServerFederation),
    (status=403,description="Manage server required or encrypted server",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn update_server_federation(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
    Json(patch): Json<ServerFederationPatch>,
) -> Result<Json<ServerFederation>, ApiError> {
    let manager = ServerManager::open(&state.db, &name, &user).await?;
    let mut edit = manager.grant().editing(&state.db).await?;
    let server = edit.server();
    let mut current = settings(edit.conn(), server).await?;
    if let Some(v) = patch.members_in {
        if !matches!(v.as_str(), "none" | "listed" | "any") {
            return Err(ApiError::invalid(
                "Choose none, listed or any",
                "members_in",
            ));
        }
        current.members_in = v;
    }
    if let Some(cap) = patch.remote_cap {
        if cap.is_some_and(|v| {
            !(0..=i64::from(state.limits.fed_remote_members_per_server)).contains(&v)
        }) {
            return Err(ApiError::invalid("Invalid remote member cap", "remote_cap"));
        }
        current.remote_cap = cap;
    }
    if current.members_in != "none"
        && sqlx::query("SELECT 1 FROM e2ee_spaces WHERE server=$1 AND state='on'")
            .bind(server)
            .fetch_optional(edit.conn())
            .await?
            .is_some()
    {
        return Err(refusal("encrypted", None));
    }
    sqlx::query("INSERT INTO server_fed(server,members_in,remote_cap,updated_at) VALUES($1,$2,$3,$4)
        ON CONFLICT(server) DO UPDATE SET members_in=excluded.members_in,remote_cap=excluded.remote_cap,updated_at=excluded.updated_at")
        .bind(server).bind(&current.members_in).bind(current.remote_cap).bind(state.clock.unix()).execute(edit.conn()).await?;
    let entry = Entry::new(server, edit.actor(), Action::ServerUpdate).details(
        Details::new()
            .set("members_in", current.members_in.as_str())
            .set("remote_cap", current.remote_cap),
    );
    audit::record(edit.conn(), entry).await?;
    edit.commit().await?;
    Ok(Json(current))
}

/// Choose a server allow list or ban list and a starting position.
#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct HostListQuery {
    /// The allow or ban list.
    list: String,
    /// Continue after this host.
    cursor: Option<String>,
}

/// One instance on a server's allow list or ban list.
#[derive(Serialize, ToSchema)]
pub struct ServerHost {
    /// Instance host and optional port.
    pub host: String,
    /// Account that added this instance, when the actor is named.
    pub set_by: Option<String>,
    /// Explanation supplied when the entry was created, if any.
    pub reason: Option<String>,
    /// Unix seconds when this instance was added to the list.
    pub created_at: i64,
}

/// One page of instances on the selected server list.
#[derive(Serialize, ToSchema)]
pub struct ServerHosts {
    /// Up to 50 entries in ascending host order.
    pub items: Vec<ServerHost>,
    /// Use this host as the next cursor. Null on the last page.
    pub next: Option<String>,
}

/// Choose the server list to change and optionally record why.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ServerHostChange {
    /// The allow or ban list.
    list: String,
    /// Optional explanation for the list change and any resulting bans.
    reason: Option<String>,
}

/// Effect of the list change on existing remote members.
#[derive(Default, Serialize, ToSchema)]
pub struct ServerHostResult {
    /// Number of members banned by this change.
    pub banned: i64,
    /// Number of members the caller lacked sufficient rank to ban.
    pub outranked: i64,
}

async fn open(
    state: &AppState,
    user: &User,
    name: &str,
    list: &str,
) -> Result<ServerAccess, ApiError> {
    let access = access::resolve_server(&state.db, name, Some(user), &Proof::none()).await?;
    match list {
        "allow" => {
            access.grant::<ManageServer>(&state.db).await?;
        }
        "ban" => {
            access.grant::<BanMembers>(&state.db).await?;
        }
        _ => return Err(ApiError::invalid("Choose allow or ban", "list")),
    }
    Ok(access)
}

/// List allowed or banned instances for a server
///
/// Use `list=allow` with Manage server or `list=ban` with Ban members. Pass the last page's
/// `next` value to continue.
#[utoipa::path(get,path="/api/v1/servers/{name}/federation/hosts",tag="Servers",
    params(("name"=String,Path,description="Server name"),HostListQuery),
    responses((status=200,description="Up to 50 instances",body=ServerHosts),
    (status=403,description="Manage server or Ban members required",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn server_federation_hosts(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
    Query(q): Query<HostListQuery>,
) -> Result<Json<ServerHosts>, ApiError> {
    let access = open(&state, &user, &name, &q.list).await?;
    let mut rows=sqlx::query("SELECT host,set_by,reason,created_at FROM server_fed_hosts WHERE server=$1 AND list=$2 AND host>$3 ORDER BY host LIMIT 51")
        .bind(access.name()).bind(&q.list).bind(q.cursor.unwrap_or_default()).fetch_all(&state.db).await?;
    let more = rows.len() > 50;
    rows.truncate(50);
    let mut items = Vec::new();
    for r in rows {
        items.push(ServerHost {
            host: r.try_get(0)?,
            set_by: r.try_get(1)?,
            reason: r.try_get(2)?,
            created_at: r.try_get(3)?,
        });
    }
    let next = if more {
        items.last().map(|r| r.host.clone())
    } else {
        None
    };
    Ok(Json(ServerHosts { items, next }))
}

struct Change<'a> {
    server: &'a str,
    host: &'a str,
    list: &'a str,
    remove: bool,
    reason: Option<String>,
    now: i64,
}

impl Change<'_> {
    async fn save(&self, conn: &mut AnyConnection, actor: &audit::Actor) -> Result<(), ApiError> {
        let Self {
            server,
            host,
            list,
            remove,
            ref reason,
            now,
        } = *self;
        let existing =
            sqlx::query("SELECT 1 FROM server_fed_hosts WHERE server=$1 AND list=$2 AND host=$3")
                .bind(server)
                .bind(list)
                .bind(host)
                .fetch_optional(&mut *conn)
                .await?
                .is_some();
        if remove {
            sqlx::query("DELETE FROM server_fed_hosts WHERE server=$1 AND list=$2 AND host=$3")
                .bind(server)
                .bind(list)
                .bind(host)
                .execute(&mut *conn)
                .await?;
        } else if !existing {
            let n: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM server_fed_hosts WHERE server=$1 AND list=$2",
            )
            .bind(server)
            .bind(list)
            .fetch_one(&mut *conn)
            .await?;
            if n >= if list == "ban" { 1000 } else { 200 } {
                return Err(ApiError::invalid("This list is full", "list"));
            }
            sqlx::query("INSERT INTO server_fed_hosts(server,list,host,set_by,reason,created_at) VALUES($1,$2,$3,$4,$5,$6)")
                .bind(server).bind(list).bind(host).bind(actor.named()).bind(reason.as_deref()).bind(now).execute(&mut *conn).await?;
        }
        audit::record(
            conn,
            Entry::new(server, actor, Action::ServerUpdate).details(
                Details::new()
                    .set("list", list)
                    .set("host", host)
                    .set("removed", remove)
                    .set("reason", reason.as_deref()),
            ),
        )
        .await?;
        Ok(())
    }
}

async fn change_host(
    state: AppState,
    user: User,
    name: String,
    host: String,
    input: ServerHostChange,
    remove: bool,
) -> Result<Json<ServerHostResult>, ApiError> {
    let db = &state.db;
    let access = open(&state, &user, &name, &input.list).await?;
    let server = access.name();
    let peer = peers::origin(&host).ok_or_else(|| ApiError::invalid("Invalid instance", "host"))?;
    if state
        .instance
        .public_url
        .as_ref()
        .is_some_and(|u| u.origin().ascii_serialization() == peer.as_str())
    {
        return Err(ApiError::invalid("Choose another instance", "host"));
    }
    let now = state.clock.unix();
    let change = Change {
        server,
        host: &host,
        list: &input.list,
        remove,
        reason: api::timeouts::clean_reason(input.reason)?,
        now,
    };
    let mut result = ServerHostResult::default();
    if input.list == "allow" {
        let mut edit = access.grant::<ManageServer>(db).await?.editing(db).await?;
        let actor = edit.actor().clone();
        change.save(edit.conn(), &actor).await?;
        edit.commit().await?;
        return Ok(Json(result));
    }
    let grant = access.grant::<BanMembers>(db).await?;
    let mut edit = grant.editing(db).await?;
    let actor = edit.actor().clone();
    let prior = sqlx::query_scalar::<_, Option<String>>(
        "SELECT set_by FROM server_fed_hosts WHERE server=$1 AND host=$2 AND list='ban'",
    )
    .bind(server)
    .bind(&host)
    .fetch_optional(edit.conn())
    .await?;
    if let Some(by) = prior
        && !edit.lifts_from(by.as_deref()).await?
    {
        return Err(ApiError::perm("You cannot change this ban", "rank"));
    }
    use crate::fed::rooms::admission;
    Box::pin(admission::host(
        &state,
        edit.conn(),
        server,
        actor.named(),
        &host,
        !remove,
        change.reason.as_deref(),
    ))
    .await?;
    change.save(edit.conn(), &actor).await?;
    let mut announcements = Vec::new();
    let mut after = String::new();
    let options = api::bans::options(None, change.reason.clone(), None, now)?;
    loop {
        let query = if remove {
            "SELECT username FROM server_fed_bans WHERE server=$1 AND host=$2 AND username>$3 ORDER BY username LIMIT 50"
        } else {
            "SELECT m.username FROM members m JOIN fed_people p ON p.name=m.username WHERE m.server=$1 AND p.host=$2 AND m.username>$3 ORDER BY m.username LIMIT 50"
        };
        let names: Vec<String> = sqlx::query_scalar(query)
            .bind(server)
            .bind(&host)
            .bind(&after)
            .fetch_all(edit.conn())
            .await?;
        let full = names.len() == 50;
        for target in names {
            after.clone_from(&target);
            if remove {
                let lifted = edit.lift(&target).await?;
                let room_change = Box::pin(admission::change(
                    &state,
                    edit.conn(),
                    server,
                    actor.named(),
                    &target,
                    admission::Change::Unban,
                ))
                .await?;
                if db::members::unban(edit.conn(), &lifted).await? {
                    room_change.finish(edit.conn()).await?;
                    audit::record(
                        edit.conn(),
                        Entry::new(server, lifted.actor(), Action::MemberUnban)
                            .target(Target::user(&target)),
                    )
                    .await?;
                    outbox::changed(edit.conn(), server, &target, pb::NoticeKind::Unbanned, now)
                        .await?;
                }
            } else {
                let ban = match edit.moderate(&target).await {
                    Ok(decision) => decision,
                    Err(e) if !e.failed() => {
                        result.outranked += 1;
                        continue;
                    }
                    Err(e) => return Err(e),
                };
                let room_change = Box::pin(admission::change(
                    &state,
                    edit.conn(),
                    server,
                    actor.named(),
                    &target,
                    admission::Change::HostBan(&options, &host),
                ))
                .await?;
                let banned =
                    hosted::ban_in(edit.conn(), &ban, &user.username, now, &options, &None).await?;
                room_change.finish(edit.conn()).await?;
                sqlx::query("INSERT INTO server_fed_bans(server,username,host) VALUES($1,$2,$3)")
                    .bind(server)
                    .bind(&target)
                    .bind(&host)
                    .execute(edit.conn())
                    .await?;
                outbox::changed(
                    edit.conn(),
                    server,
                    &target,
                    pb::NoticeKind::HostBanned,
                    now,
                )
                .await?;
                announcements.push((ban, banned.ended));
                result.banned += 1;
            }
        }
        if !full {
            break;
        }
    }
    edit.commit().await?;
    for (ban, ended) in announcements {
        hosted::banned_out(&state, &ban, ended).await;
    }
    Ok(Json(result))
}

/// Allow an instance or ban the members the caller can moderate
///
/// Adding an allow entry requires Manage server. A ban requires Ban members and removes members
/// the caller can moderate.
#[utoipa::path(put,path="/api/v1/servers/{name}/federation/hosts/{host}",tag="Servers",
    params(("name"=String,Path,description="Server name"),("host"=String,Path,description="Host and optional port")),
    request_body=ServerHostChange,responses((status=200,description="Ban and rank counts",body=ServerHostResult),
    (status=403,description="Insufficient permission",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn put_server_federation_host(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((name, host)): Path<(String, String)>,
    Json(input): Json<ServerHostChange>,
) -> Result<Json<ServerHostResult>, ApiError> {
    change_host(state, user, name, host, input, false).await
}

/// Remove an instance from the allow or ban list
///
/// Removing a host ban lifts only the bans created by that entry. Members must join again to
/// regain access.
#[utoipa::path(delete,path="/api/v1/servers/{name}/federation/hosts/{host}",tag="Servers",
    params(("name"=String,Path,description="Server name"),("host"=String,Path,description="Host and optional port")),
    request_body=ServerHostChange,responses((status=200,description="List updated",body=ServerHostResult),
    (status=403,description="Insufficient permission",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn delete_server_federation_host(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((name, host)): Path<(String, String)>,
    Json(input): Json<ServerHostChange>,
) -> Result<Json<ServerHostResult>, ApiError> {
    change_host(state, user, name, host, input, true).await
}

/// Select one federation service and a page of its instance rules.
#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ServerPolicyQuery {
    /// One of servers.in, servers.out or servers.hold.
    service: String,
    /// Opaque continuation from the previous page for this service.
    cursor: Option<String>,
}

/// An instance-wide rule for one federation service and one host or domain.
#[derive(Serialize, ToSchema)]
pub struct ServerPolicy {
    /// Service governed by the rule, one of `servers.in`, `servers.out` or `servers.hold`.
    pub service: String,
    /// `host` matches an instance address and `domain` matches a registrable domain.
    pub kind: String,
    /// Host with optional port or registrable domain matched by this rule.
    pub pattern: String,
    /// Whether to `allow` or `block` the matching instances.
    pub policy: String,
}

/// One page of instance rules for the selected federation service.
#[derive(Serialize, ToSchema)]
pub struct ServerPolicyPage {
    /// Up to 50 rules ordered by kind and pattern.
    pub items: Vec<ServerPolicy>,
    /// Pass this value as `cursor` to continue. Null on the last page.
    pub next: Option<String>,
}

/// Select a service and pattern type for adding, replacing or removing a rule.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ServerPolicyChange {
    /// One of servers.in, servers.out or servers.hold.
    service: String,
    /// A host with optional port or a registrable domain.
    kind: String,
    /// Either allow or block. Omit for deletion.
    policy: Option<String>,
}

fn service(name: &str) -> Result<Scope, ApiError> {
    match name {
        "servers.in" => Ok(Scope::AcceptMembers),
        "servers.out" => Ok(Scope::JoinElsewhere),
        "servers.hold" => Ok(Scope::HoldCopies),
        _ => Err(ApiError::invalid("Invalid service", "service")),
    }
}

/// List instance rules for a federation service
///
/// Returns one page of rules for accepting remote members, joining other servers or holding
/// server copies.
#[utoipa::path(get,path="/api/v1/admin/fed/policies",tag="Admin",params(ServerPolicyQuery),
    responses((status=200,description="Up to 50 rules",body=ServerPolicyPage),
    (status=404,description="Not found",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn server_policies(
    State(state): State<AppState>,
    Authed(user): Authed,
    Query(q): Query<ServerPolicyQuery>,
) -> Result<Json<ServerPolicyPage>, ApiError> {
    SiteAdmin::of(user)?;
    service(&q.service)?;
    let after = match q.cursor {
        Some(c) => api::decode_cursor(&c, 2)?,
        None => vec![String::new(), String::new()],
    };
    let rows = sqlx::query(
        "SELECT kind,pattern,policy FROM fed_server_policies
        WHERE service=$1 AND (kind>$2 OR (kind=$2 AND pattern>$3)) ORDER BY kind,pattern LIMIT 51",
    )
    .bind(&q.service)
    .bind(&after[0])
    .bind(&after[1])
    .fetch_all(&state.db)
    .await?;
    let mut items = Vec::new();
    for r in rows.iter().take(50) {
        items.push(ServerPolicy {
            service: q.service.clone(),
            kind: r.try_get(0)?,
            pattern: r.try_get(1)?,
            policy: r.try_get(2)?,
        });
    }
    let next = if rows.len() > 50 {
        items
            .last()
            .map(|r| api::encode_cursor(&[&r.kind, &r.pattern]))
    } else {
        None
    };
    Ok(Json(ServerPolicyPage { items, next }))
}

async fn policy(
    state: AppState,
    user: User,
    pattern: String,
    change: ServerPolicyChange,
    delete: bool,
) -> Result<Json<OkResp>, ApiError> {
    let admin = SiteAdmin::of(user)?;
    let scope = service(&change.service)?;
    match change.kind.as_str() {
        "host" if peers::origin(&pattern).is_some() => {}
        "domain" if Policy::default().set_domain(&pattern, scope, Rule::Allow) => {}
        _ => {
            return Err(ApiError::invalid(
                "Use a host or registrable domain",
                "pattern",
            ));
        }
    }
    let mut tx = db::begin_write(&state.db).await?;
    if delete {
        sqlx::query("DELETE FROM fed_server_policies WHERE service=$1 AND kind=$2 AND pattern=$3")
            .bind(&change.service)
            .bind(&change.kind)
            .bind(&pattern)
            .execute(&mut *tx)
            .await?;
    } else {
        let value = change
            .policy
            .as_deref()
            .filter(|s| matches!(*s, "allow" | "block"))
            .ok_or_else(|| ApiError::invalid("Choose allow or block", "policy"))?;
        sqlx::query(
            "INSERT INTO fed_server_policies(service,kind,pattern,policy) VALUES($1,$2,$3,$4)
            ON CONFLICT(service,kind,pattern) DO UPDATE SET policy=excluded.policy",
        )
        .bind(&change.service)
        .bind(&change.kind)
        .bind(&pattern)
        .bind(value)
        .execute(&mut *tx)
        .await?;
    }
    api::instance_audit::record_in(&mut tx,&admin.user().username,"fed.server_policy",Some(&pattern),
        json!({"service":change.service,"kind":change.kind,"policy":change.policy,"removed":delete}),state.clock.unix()).await?;
    tx.commit().await?;
    Ok(api::ok())
}

/// Allow or block a host or registrable domain for a federation service
///
/// Sets the rule for the selected service, pattern type and address. A previous rule for the same
/// combination is replaced.
#[utoipa::path(put,path="/api/v1/admin/fed/policies/{pattern}",tag="Admin",
    params(("pattern"=String,Path,description="Host or domain")),request_body=ServerPolicyChange,
    responses((status=200,description="Rule saved",body=OkResp),(status=404,description="Not found",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn put_server_policy(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(pattern): Path<String>,
    Json(change): Json<ServerPolicyChange>,
) -> Result<Json<OkResp>, ApiError> {
    policy(state, user, pattern, change, false).await
}

/// Remove a federation rule for an instance or domain
///
/// Removes only the rule matching the service, pattern type and address. Other service rules
/// remain in effect.
#[utoipa::path(delete,path="/api/v1/admin/fed/policies/{pattern}",tag="Admin",
    params(("pattern"=String,Path,description="Host or domain")),request_body=ServerPolicyChange,
    responses((status=200,description="Rule removed",body=OkResp),(status=404,description="Not found",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn delete_server_policy(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(pattern): Path<String>,
    Json(change): Json<ServerPolicyChange>,
) -> Result<Json<OkResp>, ApiError> {
    policy(state, user, pattern, change, true).await
}
