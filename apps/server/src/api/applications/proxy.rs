//! A proxy application belongs to the site. Its account rules are bound to
//! immutable account numbers and remain bound when a username is reused.
use std::{collections::BTreeSet, net::IpAddr};

use super::*;
use crate::api::{admin::SiteAdmin, instance_audit};
use crate::server::client_ip::Cidr;
use rchat_identity::forward::{self, HostRegistry, Preset, ProxyApplication};

#[derive(Clone, Debug, Default)]
pub(crate) struct Config {
    pub(crate) hosts: Vec<String>,
    peers: Vec<Cidr>,
}

fn valid_host(host: &str) -> bool {
    let (name, port) = host
        .split_once(':')
        .map_or((host, None), |(n, p)| (n, Some(p)));
    port.is_none_or(|s| s.parse::<u16>().is_ok_and(|v| v != 0))
        && name.len() <= 253
        && name.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

impl Config {
    pub(crate) fn parse(hosts: Option<&str>, peers: Option<&str>) -> anyhow::Result<Self> {
        let mut config = Config::default();
        for raw in hosts
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let host = forward::canonical_host(raw);
            let name = host.strip_prefix('.').unwrap_or(&host);
            anyhow::ensure!(
                valid_host(name)
                    && (!raw.starts_with('.') || (!raw.contains(':') && name.contains('.'))),
                "Invalid FORWARD_AUTH_HOSTS entry {raw}"
            );
            if !config.hosts.contains(&host) {
                config.hosts.push(host);
            }
        }
        for raw in peers
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let peer=Cidr::parse(raw).filter(|p| !p.every_address()).ok_or_else(||anyhow::anyhow!("FORWARD_AUTH_CHECK_PEERS requires specific IP addresses or networks, got {raw}"))?;
            config.peers.push(peer);
        }
        Ok(config)
    }
    pub(crate) fn ready(&self) -> bool {
        !self.hosts.is_empty() && !self.peers.is_empty()
    }
    pub(crate) fn accepts(&self, ip: IpAddr) -> bool {
        self.peers.iter().any(|peer| peer.contains(ip))
    }
    pub(crate) fn allows(&self, host: &str) -> bool {
        self.hosts.iter().any(|entry| {
            entry == host || entry.starts_with('.') && forward::host_allowed(host, &[entry])
        })
    }
    fn allows_domain(&self, domain: &str) -> bool {
        valid_host(domain)
            && !domain.contains(':')
            && domain.contains('.')
            && self
                .hosts
                .iter()
                .filter_map(|e| e.strip_prefix('.'))
                .any(|listed| forward::under_domain(domain, listed))
    }
}

/// Settings for one protected site, available only to site administrators.
#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ProxyDefinition {
    /// Name shown on the sign-in page.
    pub(crate) name: String,
    /// One to twenty exact protected hosts including any nonstandard ports.
    pub(crate) hosts: Vec<String>,
    /// Optional shared domain under an operator-listed domain.
    pub(crate) cookie_domain: Option<String>,
    /// Identity header format, one of rchat, authelia, authentik or oauth2-proxy.
    #[serde(default = "default_preset")]
    pub(crate) preset: String,
    /// Maximum lifetime in hours, from 1 to 720.
    #[serde(default = "default_hours")]
    pub(crate) session_hours: i64,
    /// Require a sign-in that proved two factors.
    #[serde(default)]
    pub(crate) needs_two_factor: bool,
    /// Temporarily refuse access and end the site's existing sessions.
    #[serde(default)]
    pub(crate) paused: bool,
    /// Admit every account. Turn this off to use server membership or listed accounts.
    #[serde(default = "default_everyone")]
    pub(crate) everyone: bool,
    /// Optional server whose members can use the site.
    pub(crate) server: Option<String>,
    /// Require one of these role identifiers for the server membership rule.
    #[serde(default)]
    pub(crate) roles: Vec<i64>,
    /// Up to 500 account identifiers, independent of the membership rule.
    #[serde(default)]
    pub(crate) accounts: Vec<i64>,
}

fn default_preset() -> String {
    "rchat".into()
}
fn default_hours() -> i64 {
    24
}
fn default_everyone() -> bool {
    true
}

impl ProxyDefinition {
    pub(crate) fn from_row(row: &AnyRow) -> Result<Self, ApiError> {
        let mut settings: Self = serde_json::from_str(&row.try_get::<String, _>("proxy")?)
            .map_err(ApiError::internal)?;
        settings.paused = row.try_get::<Option<i64>, _>("paused_at")?.is_some();
        Ok(settings)
    }
    pub(crate) fn model(&self, id: &str) -> ProxyApplication {
        ProxyApplication {
            id: id.into(),
            hosts: self.hosts.clone(),
            cookie_domain: self.cookie_domain.clone(),
            paused: self.paused,
            needs_two_factor: self.needs_two_factor,
            preset: match self.preset.as_str() {
                "authentik" => Preset::Authentik,
                "authelia" => Preset::Authelia,
                "oauth2-proxy" => Preset::Oauth2Proxy,
                _ => Preset::Rchat,
            },
        }
    }
    pub(crate) fn configured(&self, config: &Config) -> bool {
        config.ready()
            && self.hosts.iter().all(|host| config.allows(host))
            && self
                .cookie_domain
                .as_ref()
                .is_none_or(|d| config.allows_domain(d))
    }
    fn normalize(&mut self, id: &str, config: &Config) -> Result<(), ApiError> {
        if !config.ready() {
            return Err(ApiError::invalid(
                "Configure FORWARD_AUTH_HOSTS and FORWARD_AUTH_CHECK_PEERS first",
                "hosts",
            ));
        }
        if !(1..=20).contains(&self.hosts.len()) {
            return Err(ApiError::invalid("List one to twenty hosts", "hosts"));
        }
        let mut registry = HostRegistry::new();
        for (line, host) in self.hosts.iter_mut().enumerate() {
            *host = forward::canonical_host(host.trim());
            if !valid_host(host)
                || !config.allows(host)
                || registry.application_for(host).is_some()
                || registry.claim(id, host, &config.hosts) != forward::Claim::Ok
            {
                return Err(ApiError::invalid(
                    format!(
                        "Host on line {} is invalid, repeated or absent from FORWARD_AUTH_HOSTS",
                        line + 1
                    ),
                    "hosts",
                ));
            }
        }
        if let Some(domain) = self.cookie_domain.as_mut() {
            *domain = domain.trim().trim_start_matches('.').to_ascii_lowercase();
            if !config.allows_domain(domain)
                || !self.hosts.iter().all(|host| {
                    forward::under_domain(host.split(':').next().unwrap_or_default(), domain)
                })
            {
                return Err(ApiError::invalid(
                    "Use a listed domain shared by every host",
                    "cookie_domain",
                ));
            }
        }
        if !(1..=720).contains(&self.session_hours) {
            return Err(ApiError::invalid("Choose 1 to 720 hours", "session_hours"));
        }
        if !matches!(
            self.preset.as_str(),
            "rchat" | "authentik" | "authelia" | "oauth2-proxy"
        ) {
            return Err(ApiError::invalid(
                "Choose a supported header format",
                "preset",
            ));
        }
        self.roles.sort_unstable();
        self.roles.dedup();
        self.accounts.sort_unstable();
        self.accounts.dedup();
        if self.accounts.len() > 500 {
            return Err(ApiError::invalid("List at most 500 accounts", "accounts"));
        }
        if self.server.is_none() && !self.roles.is_empty() {
            return Err(ApiError::invalid("Choose a server first", "roles"));
        }
        if self.everyone && (self.server.is_some() || !self.accounts.is_empty()) {
            return Err(ApiError::invalid(
                "Turn off access for everyone before adding rules",
                "everyone",
            ));
        }
        if !self.everyone && self.server.is_none() && self.accounts.is_empty() {
            return Err(ApiError::invalid(
                "Choose a server or an account",
                "accounts",
            ));
        }
        Ok(())
    }
}

/// A listed account. A deleted account keeps its number and loses its name.
#[derive(Serialize, ToSchema)]
pub struct ProxyAccount {
    /// Stable account number.
    uid: i64,
    /// Current username, absent for a deleted account.
    username: Option<String>,
}

/// Settings and current account names for an administrator.
#[derive(Serialize, ToSchema)]
pub struct ProxySite {
    /// The application identifier used by the reverse proxy.
    id: String,
    /// The current configuration revision.
    rev: i64,
    /// Protected hosts, access rules and header format.
    settings: ProxyDefinition,
    /// Display names of the listed accounts.
    accounts: Vec<ProxyAccount>,
}

/// Site-owned applications and the operator's setup status.
#[derive(Serialize, ToSchema)]
pub struct ProxySites {
    /// Whether site admins can currently create proxy applications.
    may_create: bool,
    /// Hosts and domains configured by the operator.
    hosts: Vec<String>,
    /// Whether the operator selected reverse proxy addresses.
    has_check_peers: bool,
    /// Live and paused proxy applications.
    applications: Vec<ProxySite>,
}

async fn site(conn: &mut AnyConnection, row: &AnyRow) -> Result<ProxySite, ApiError> {
    let id: String = row.try_get("id")?;
    let accounts=sqlx::query_as::<_,(i64,Option<String>)>("SELECT a.uid,u.username FROM proxy_rule_accounts a LEFT JOIN users u ON u.uid=a.uid WHERE a.app_id=$1 ORDER BY a.uid")
        .bind(&id).fetch_all(conn).await?.into_iter().map(|(uid,username)|ProxyAccount{uid,username}).collect();
    Ok(ProxySite {
        id,
        rev: row.try_get("rev")?,
        settings: ProxyDefinition::from_row(row)?,
        accounts,
    })
}

fn may_create(settings: &Settings) -> bool {
    let control = match settings.proxy_apps {
        policy::ProxyApps::Admins => forward::ProxyControl::Admins,
        policy::ProxyApps::Off => forward::ProxyControl::Off,
    };
    forward::may_create_proxy(control, true)
}

/// List protected sites
///
/// Only site administrators can read the operator's host list and account rules.
#[utoipa::path(get,path="/api/v1/admin/proxy_applications",tag="Admin",responses(
    (status=200,body=ProxySites,description="Site-owned proxy applications"),
    (status=403,body=ApiErrorBody,description="Site administrator required")
),security(("bearer"=[])))]
pub(crate) async fn admin_proxy_applications(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
) -> Result<Private<ProxySites>, ApiError> {
    SiteAdmin::of(session.user)?;
    let settings = enabled(&state).await?;
    let mut conn = state.db.acquire().await?;
    let rows=sqlx::query("SELECT id,rev,proxy,paused_at FROM applications WHERE kind='proxy' AND deleted_at IS NULL ORDER BY name,id").fetch_all(&mut *conn).await?;
    let mut applications = Vec::new();
    for row in rows {
        applications.push(site(&mut conn, &row).await?);
    }
    Ok(private(ProxySites {
        may_create: may_create(&settings),
        hosts: state.proxy.hosts.clone(),
        has_check_peers: !state.proxy.peers.is_empty(),
        applications,
    }))
}

async fn save(
    state: &AppState,
    session: &Session,
    prior: Option<(&str, i64)>,
    mut settings: ProxyDefinition,
) -> Result<Private<ProxySite>, ApiError> {
    SiteAdmin::of(session.user.clone())?;
    let policy = enabled(state).await?;
    if prior.is_none() && !may_create(&policy) {
        return Err(policy::refused(&registry::PROXY_APPS, not_found()));
    }
    let id = prior.map_or_else(|| identifier("app"), |(id, _)| id.to_owned());
    settings.name = names::check(state, &settings.name).await?;
    settings.normalize(&id, &state.proxy)?;
    let mut tx = transaction(state, session).await?;
    if !crate::api::oauth::admin_scope::is_admin(&mut tx, session.user.uid).await? {
        return Err(not_found());
    }
    let now = state.clock.unix();
    let action = if let Some((_, rev)) = prior {
        let changed=sqlx::query("UPDATE applications SET rev=rev+1,identity_rev=identity_rev+1,redirects_rev=redirects_rev+1 WHERE id=$1 AND rev=$2 AND kind='proxy' AND deleted_at IS NULL")
            .bind(&id).bind(rev).execute(&mut *tx).await?;
        if changed.rows_affected() != 1 {
            return Err(conflict("Reload this site before editing it again"));
        }
        for sql in [
            "DELETE FROM proxy_hosts WHERE app_id=$1",
            "DELETE FROM proxy_sessions WHERE app_id=$1",
        ] {
            sqlx::query(sql).bind(&id).execute(&mut *tx).await?;
        }
        "proxy.update"
    } else {
        sqlx::query("INSERT INTO applications(id,kind,name,subject_group,subject_key_v,client_type,grant_types,created_at,updated_at) VALUES($1,'proxy',$2,$1,COALESCE((SELECT MAX(version) FROM pairwise_keys),1),'public',$3,$4,$4)")
          .bind(&id).bind(&settings.name).bind(json!(["authorization_code"]).to_string()).bind(now).execute(&mut *tx).await?;
        "proxy.create"
    };
    names::reserve(&mut tx, &id, &settings.name, now).await?;
    if let Some(server) = &settings.server {
        let exists: Option<String> = sqlx::query_scalar("SELECT name FROM servers WHERE name=$1")
            .bind(server)
            .fetch_optional(&mut *tx)
            .await?;
        if exists.is_none() {
            return Err(ApiError::invalid("No server with that name", "server"));
        }
        let roles: BTreeSet<i64> = sqlx::query_scalar("SELECT id FROM roles WHERE server=$1")
            .bind(server)
            .fetch_all(&mut *tx)
            .await?
            .into_iter()
            .collect();
        if !settings.roles.iter().all(|id| roles.contains(id)) {
            return Err(ApiError::invalid(
                "Choose roles from the selected server",
                "roles",
            ));
        }
    }
    for (line, host) in settings.hosts.iter().enumerate() {
        if sqlx::query(
            "INSERT INTO proxy_hosts(host,app_id) VALUES($1,$2) ON CONFLICT(host) DO NOTHING",
        )
        .bind(host)
        .bind(&id)
        .execute(&mut *tx)
        .await?
        .rows_affected()
            == 0
        {
            return Err(conflict(&format!(
                "Another application already protects the host on line {}",
                line + 1
            )));
        }
    }
    let old: BTreeSet<i64> =
        sqlx::query_scalar("DELETE FROM proxy_rule_accounts WHERE app_id=$1 RETURNING uid")
            .bind(&id)
            .fetch_all(&mut *tx)
            .await?
            .into_iter()
            .collect();
    for uid in &settings.accounts {
        let inserted=sqlx::query("INSERT INTO proxy_rule_accounts(app_id,uid) SELECT $1,$2 WHERE $3=1 OR EXISTS (SELECT 1 FROM users WHERE uid=$2)")
            .bind(&id).bind(uid).bind(i64::from(old.contains(uid))).execute(&mut *tx).await?;
        if inserted.rows_affected() != 1 {
            return Err(ApiError::invalid(forward::NO_ACCOUNT, "accounts"));
        }
    }
    let redirects: Vec<_> = settings
        .hosts
        .iter()
        .map(|h| format!("https://{h}/_rchat/proxy/callback"))
        .collect();
    let row=sqlx::query("UPDATE applications SET name=$2,proxy=$3,redirect_uris=$4,paused_at=$5,updated_at=$6 WHERE id=$1 RETURNING id,rev,proxy,paused_at")
        .bind(&id).bind(&settings.name).bind(json!(&settings).to_string()).bind(json!(redirects).to_string()).bind(settings.paused.then_some(now)).bind(now)
        .fetch_one(&mut *tx).await?;
    instance_audit::record_in(&mut tx,&session.user.username,action,Some(&id),json!({"hosts":settings.hosts,"paused":settings.paused,"accounts":settings.accounts.len(),"server":settings.server,"roles":settings.roles,"preset":settings.preset,"needs_two_factor":settings.needs_two_factor}),now).await?;
    let result = site(&mut tx, &row).await?;
    tx.commit().await?;
    Ok(private(result))
}

/// Protect a new site
///
/// Reserve each exact host and bind account rules to existing account numbers.
#[utoipa::path(post,path="/api/v1/admin/proxy_applications",tag="Admin",request_body=ProxyDefinition,responses(
    (status=200,body=ProxySite,description="New site and reserved hosts"),
    (status=400,body=ApiErrorBody,description="Invalid hosts or rules"),
    (status=403,body=ApiErrorBody,description="Site administrator required"),
    (status=409,body=ApiErrorBody,description="Name or host already taken")
),security(("bearer"=[])))]
pub(crate) async fn admin_create_proxy_application(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Json(settings): Json<ProxyDefinition>,
) -> Result<Private<ProxySite>, ApiError> {
    save(&state, &session, None, settings).await
}

/// New settings for one revision of a protected site.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ProxyEdit {
    /// Revision shown when editing began.
    rev: i64,
    /// Full replacement settings.
    settings: ProxyDefinition,
}

/// Change a protected site
///
/// Editing a site ends existing proxy sessions. Changes to account rules preserve deleted accounts by number.
#[utoipa::path(put,path="/api/v1/admin/proxy_applications/{id}",tag="Admin",request_body=ProxyEdit,params(("id"=String,Path,description="Proxy application identifier")),responses(
    (status=200,body=ProxySite,description="Updated site"),
    (status=400,body=ApiErrorBody,description="Invalid hosts or rules"),
    (status=409,body=ApiErrorBody,description="Name, host or revision conflict")
),security(("bearer"=[])))]
pub(crate) async fn admin_update_proxy_application(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<String>,
    Json(edit): Json<ProxyEdit>,
) -> Result<Private<ProxySite>, ApiError> {
    save(&state, &session, Some((&id, edit.rev)), edit.settings).await
}

/// Stop protecting a site
///
/// End the application's grants and release its hosts in one transaction.
#[utoipa::path(delete,path="/api/v1/admin/proxy_applications/{id}",tag="Admin",params(("id"=String,Path,description="Proxy application identifier")),responses(
    (status=200,body=OkResp,description="Application removed"),
    (status=404,body=ApiErrorBody,description="Unknown site")
),security(("bearer"=[])))]
pub(crate) async fn admin_delete_proxy_application(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<String>,
) -> Result<Json<OkResp>, ApiError> {
    SiteAdmin::of(session.user.clone())?;
    let mut tx = transaction(&state, &session).await?;
    if !crate::api::oauth::admin_scope::is_admin(&mut tx, session.user.uid).await? {
        return Err(not_found());
    }
    if sqlx::query(
        "UPDATE applications SET rev=rev+1 WHERE id=$1 AND kind='proxy' AND deleted_at IS NULL",
    )
    .bind(&id)
    .execute(&mut *tx)
    .await?
    .rows_affected()
        == 0
    {
        return Err(not_found());
    }
    let now = state.clock.unix();
    changes::delete(&mut tx, &id, now).await?;
    instance_audit::record_in(
        &mut tx,
        &session.user.username,
        "proxy.delete",
        Some(&id),
        json!({}),
        now,
    )
    .await?;
    tx.commit().await?;
    Ok(ok())
}

/// Test the first protected host
///
/// Run the access check without a cookie to confirm that this site can start a sign-in.
#[utoipa::path(post,path="/api/v1/admin/proxy_applications/{id}/test",tag="Admin",params(("id"=String,Path,description="Proxy application identifier")),responses(
    (status=200,body=OkResp,description="Sign-in can start"),
    (status=400,body=ApiErrorBody,description="Proxy setup incomplete"),
    (status=404,body=ApiErrorBody,description="Unknown site")
),security(("bearer"=[])))]
pub(crate) async fn admin_test_proxy_application(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<String>,
) -> Result<Json<OkResp>, ApiError> {
    SiteAdmin::of(session.user)?;
    enabled(&state).await?;
    if state.instance.public_url.is_none() {
        return Err(ApiError::invalid("Set PUBLIC_URL first", "hosts"));
    }
    let row=sqlx::query("SELECT proxy,paused_at FROM applications WHERE id=$1 AND kind='proxy' AND deleted_at IS NULL")
        .bind(&id).fetch_optional(&state.db).await?.ok_or_else(not_found)?;
    let settings = ProxyDefinition::from_row(&row)?;
    let host = settings.hosts.first().ok_or_else(not_found)?;
    let registered: Option<String> =
        sqlx::query_scalar("SELECT app_id FROM proxy_hosts WHERE host=$1")
            .bind(host)
            .fetch_optional(&state.db)
            .await?;
    let request = forward::CheckRequest {
        kind: forward::ProxyKind::Caddy,
        application_param: registered,
        host: host.clone(),
        uri: "/".into(),
        proto: forward::Proto::Https,
        wants_json: false,
        cookie: None,
        allowed: None,
    };
    if !settings.configured(&state.proxy)
        || !matches!(
            forward::check(&[settings.model(&id)], &request, || unreachable!(
                "no cookie"
            )),
            forward::CheckAnswer::Redirect { .. }
        )
    {
        return Err(ApiError::invalid(
            "Check the host list, proxy addresses and pause setting",
            "hosts",
        ));
    }
    Ok(ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::test_util::{
        each_db,
        identity::{app, call, ok_body, register},
        site_sets,
    };
    const LIST: &str = "/admin/proxy_applications";

    #[test]
    fn configure_forward_auth_hosts_and_peers() {
        for entry in [
            ".org",
            "..site.example",
            "bad host",
            "example.com:70000",
            "https://example.com",
            "*.example.com",
        ] {
            assert!(Config::parse(Some(entry), None).is_err(), "{entry}");
        }
        for entry in ["0.0.0.0/0", "::/0", "peer", "::ffff:0.0.0.0/96"] {
            assert!(Config::parse(None, Some(entry)).is_err(), "{entry}");
        }
        let config = Config::parse(
            Some("WIKI.Example.:443,.Sites.Example"),
            Some("192.0.2.10/32"),
        )
        .unwrap();
        assert!(config.ready());
        assert!(config.accepts("192.0.2.10".parse().unwrap()));
        assert!(!config.accepts("192.0.2.11".parse().unwrap()));
        assert!(config.allows("wiki.example"));
        assert!(!config.allows("wiki.example:8443"));
        assert!(config.allows("pages.sites.example:8443"));
        assert!(!config.allows_domain("wiki.example"));
        assert!(config.allows_domain("sites.example"));
        assert!(!config.allows_domain("example"));
    }

    #[tokio::test]
    async fn site_owns_the_hosts_and_rules_follow_account_numbers() {
        for (mut state, temp) in each_db("proxy_sites").await {
            state.proxy = std::sync::Arc::new(
                Config::parse(Some(".sites.example"), Some("192.0.2.1")).unwrap(),
            );
            let http = app(&state);
            let admin = register(&http, "alice").await;
            let other = register(&http, "bob").await;
            sqlx::query(
                "UPDATE users SET is_site_admin=CASE WHEN username='alice' THEN 1 ELSE 0 END",
            )
            .execute(&state.db)
            .await
            .unwrap();
            let uid: i64 = sqlx::query_scalar("SELECT uid FROM users WHERE username='bob'")
                .fetch_one(&state.db)
                .await
                .unwrap();
            let request = json!({"name":"Wiki","hosts":["Wiki.Sites.Example.:443"],"everyone":false,"accounts":[uid],"cookie_domain":"sites.example"});
            assert!(
                !call(&http, "POST", LIST, &other, request.clone())
                    .await
                    .0
                    .is_success()
            );
            for change in [
                json!({"hosts":["foreign.example"]}),
                json!({"cookie_domain":"foreign.example"}),
                json!({"accounts":[uid+300]}),
                json!({"session_hours":721}),
                json!({"roles":[1]}),
            ] {
                let mut data = request.clone();
                data.as_object_mut()
                    .unwrap()
                    .extend(change.as_object().unwrap().clone());
                assert_eq!(
                    call(&http, "POST", LIST, &admin, data).await.0,
                    StatusCode::BAD_REQUEST
                );
            }
            let made = ok_body(&http, "POST", LIST, &admin, request.clone()).await;
            assert_eq!(made["settings"]["hosts"][0], "wiki.sites.example");
            assert_eq!(made["accounts"][0]["username"], "bob");
            let id = made["id"].as_str().unwrap();
            let path = format!("{LIST}/{id}");
            let second = json!({"name":"Other wiki","hosts":["wiki.sites.example"]});
            assert_eq!(
                call(&http, "POST", LIST, &admin, second.clone()).await.0,
                StatusCode::CONFLICT
            );
            assert_eq!(
                ok_body(&http, "GET", "/applications", &admin, Value::Null).await,
                json!([])
            );
            ok_body(&http, "DELETE", "/admin/users/bob", &admin, Value::Null).await;
            // The admin API hides the account and finishes its purge in the background.
            tokio::time::timeout(std::time::Duration::from_secs(30), async {
                while sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM pending_purges")
                    .fetch_one(&state.db)
                    .await
                    .unwrap()
                    != 0
                {
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                }
            })
            .await
            .expect("account purge");
            register(&http, "bob").await;
            let replacement: i64 = sqlx::query_scalar("SELECT uid FROM users WHERE username='bob'")
                .fetch_one(&state.db)
                .await
                .unwrap();
            assert_ne!(replacement, uid);
            let listed = ok_body(&http, "GET", LIST, &admin, Value::Null).await;
            let label = &listed["applications"][0]["accounts"][0];
            assert_eq!(label["uid"], uid);
            assert!(label["username"].is_null());
            let edit = json!({"rev":made["rev"],"settings":made["settings"]});
            ok_body(&http, "PUT", &path, &admin, edit.clone()).await;
            assert_eq!(
                call(&http, "PUT", &path, &admin, edit).await.0,
                StatusCode::CONFLICT
            );
            ok_body(&http, "DELETE", &path, &admin, Value::Null).await;
            ok_body(&http, "POST", LIST, &admin, second).await;
            site_sets(&state, json!({"proxy_apps":"off"})).await;
            assert!(
                !call(
                    &http,
                    "POST",
                    LIST,
                    &admin,
                    json!({"name":"Unused","hosts":["home.sites.example"]})
                )
                .await
                .0
                .is_success()
            );
            drop(temp);
        }
    }
}
