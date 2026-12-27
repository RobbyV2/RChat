use crate::secret::Secret;
use std::collections::BTreeMap;
use std::net::IpAddr;
use std::sync::Arc;

use axum::http::{HeaderMap, header};
use serde::Serialize;
use url::Url;
use utoipa::ToSchema;

use crate::crypt::secrets::{P2P_SECRET, RELAY_SECRET, SIGNING_KEY, secret_setting};
use crate::db::Db;
use crate::identity::{IssuerPorts, IssuerRules, JWKS_PATH, Keyring, Verifier, host_of};
use crate::relay::{IceConfig, IceServer};
use crate::server::client_ip::ProxyTrust;

pub const SOFTWARE: &str = "rchat";
pub const API_VERSION: &str = "1.1";
pub const DEFAULT_NAME: &str = rchat_settings::items::INSTANCE_NAME.default();

#[derive(Clone, Default)]
pub struct InstanceConfig {
    pub name: Option<String>,
    pub public_url: Option<String>,
    pub api_url: Option<String>,
    pub ws_url: Option<String>,
    pub peerjs_url: Option<String>,
    pub signing_key: Option<Secret>,
    pub allowed_hosts: Option<String>,
    pub other_instance_ports: Option<String>,
    pub peerjs_port: Option<u16>,
    pub proxy_trust: ProxyTrust,
    pub https: bool,
    pub ice: IceConfig,
    pub relay_secret: Option<Secret>,
    pub p2p_secret: Option<Secret>,
    pub fun_seasons: crate::seasons::Seasons,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AllowedHost {
    pub(crate) name: String,
    port: Option<u16>,
}

impl AllowedHost {
    fn matches(&self, url: &Url) -> bool {
        url.host_str() == Some(self.name.as_str())
            && self.port.is_none_or(|p| url.port() == Some(p))
    }

    fn label(&self) -> String {
        match self.port {
            Some(port) => format!("{}:{port}", self.name),
            None => self.name.clone(),
        }
    }
}

fn host_url(raw: &str) -> Option<Url> {
    let raw = raw.trim();
    if raw.is_empty() || raw.contains(['/', '?', '#', '@', '\\']) {
        return None;
    }
    Url::parse(&format!("http://{raw}"))
        .ok()
        .filter(|u| u.path() == "/" && u.host().is_some())
}

pub fn parse_allowed_hosts(spec: &str) -> anyhow::Result<Vec<AllowedHost>> {
    spec.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|raw| match host_url(raw) {
            Some(url) => Ok(AllowedHost {
                name: url.host_str().unwrap_or_default().to_string(),
                port: url.port(),
            }),
            None => anyhow::bail!(
                "ALLOWED_HOSTS entry {raw:?} is not a host name (for example chat.example.com or chat.example.com:8443)"
            ),
        })
        .collect()
}

fn loopback(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(d)) => d == "localhost" || d.ends_with(".localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

pub struct Instance {
    pub(crate) domains: crate::infrastructure::domains::Domains,
    pub id: String,
    pub name: String,
    pub public_url: Option<Url>,
    pub api_url: Option<Url>,
    pub ws_url: Option<Url>,
    pub peerjs_url: Option<Url>,
    pub keys: Keyring,
    /// Checks the identities other instances sign, on the ports `OTHER_INSTANCE_PORTS` allows.
    pub verifier: Verifier,
    pub allowed_hosts: Vec<AllowedHost>,
    /// The port of a separate PeerJS server on this host (`PEERJS_PORT`).
    pub peerjs_port: Option<u16>,
    pub proxy_trust: ProxyTrust,
    pub https: bool,
    pub stun: Vec<String>,
    pub ice: IceConfig,
    pub relay_secret: Secret,
    pub p2p_secret: Secret,
    /// The celebrations whose seasonal effects may play (`FUN_SEASONS`).
    pub fun_seasons: crate::seasons::Seasons,
}

pub fn origin_url(raw: &str, what: &str, schemes: &[&str]) -> anyhow::Result<Url> {
    let url = Url::parse(raw.trim()).map_err(|e| anyhow::anyhow!("{what} is not a URL: {e}"))?;
    if !schemes.contains(&url.scheme()) || url.host().is_none() {
        anyhow::bail!("{what} must be a {} URL", schemes.join(" or "));
    }
    if url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        anyhow::bail!("{what} must not carry a query, fragment or credentials");
    }
    Ok(url)
}

fn trimmed(url: &Url) -> String {
    url.as_str().trim_end_matches('/').to_string()
}

async fn setting(db: &Db, key: &str) -> anyhow::Result<String> {
    match crate::db::instance::setting(db, key).await? {
        Some(value) => Ok(value),
        None => anyhow::bail!("settings.{key} is missing"),
    }
}

impl Instance {
    pub async fn load(db: &Db, config: &InstanceConfig) -> anyhow::Result<Arc<Instance>> {
        let InstanceConfig {
            name,
            public_url,
            api_url,
            ws_url,
            peerjs_url,
            signing_key,
            allowed_hosts,
            other_instance_ports,
            peerjs_port,
            proxy_trust,
            https,
            ice,
            relay_secret,
            p2p_secret,
            fun_seasons,
        } = config;
        let keys = match signing_key.as_ref().map(|k| k.expose().trim()) {
            Some(spec) if !spec.is_empty() => {
                Keyring::parse(spec).map_err(|e| anyhow::anyhow!("INSTANCE_SIGNING_KEY: {e}"))?
            }
            Some(_) | None => Keyring::parse(&secret_setting(db, SIGNING_KEY).await?)?,
        };
        let parse = |raw: &Option<String>, what: &str, schemes: &[&str]| {
            raw.as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| origin_url(s, what, schemes))
                .transpose()
        };
        let public_url = parse(public_url, "PUBLIC_URL", &["http", "https"])?;
        if let Some(url) = &public_url
            && !matches!(url.path(), "" | "/")
        {
            anyhow::bail!("PUBLIC_URL must be an origin without a path");
        }
        let id = setting(db, "instance_id").await?;
        Ok(Arc::new(Instance {
            domains: Default::default(),
            stun: crate::relay::pick_stun(&crate::relay::bundled_stun(), &id, ice.public_stun),
            ice: ice.clone(),
            relay_secret: match relay_secret {
                Some(secret) => secret.clone(),
                None => Secret::new(secret_setting(db, RELAY_SECRET).await?.to_string()),
            },
            p2p_secret: match p2p_secret {
                Some(secret) => secret.clone(),
                None => Secret::new(secret_setting(db, P2P_SECRET).await?.to_string()),
            },
            id,
            name: name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(DEFAULT_NAME)
                .to_string(),
            public_url,
            api_url: parse(api_url, "PUBLIC_API_URL", &["http", "https"])?,
            ws_url: parse(ws_url, "PUBLIC_WS_URL", &["ws", "wss", "http", "https"])?,
            peerjs_url: parse(peerjs_url, "PUBLIC_PEERJS_URL", &["http", "https"])?,
            keys,
            verifier: Verifier::new(
                crate::identity::JWKS_TTL,
                IssuerRules::new(IssuerPorts::parse(
                    other_instance_ports.as_deref().unwrap_or_default(),
                )?),
            ),
            allowed_hosts: parse_allowed_hosts(allowed_hosts.as_deref().unwrap_or_default())?,
            peerjs_port: *peerjs_port,
            proxy_trust: proxy_trust.clone(),
            https: *https,
            fun_seasons: fun_seasons.clone(),
        }))
    }

    #[cfg(test)]
    pub fn ephemeral() -> Arc<Instance> {
        Arc::new(Instance {
            domains: Default::default(),
            id: crate::identity::random_id(),
            name: DEFAULT_NAME.to_string(),
            public_url: None,
            api_url: None,
            ws_url: None,
            peerjs_url: None,
            keys: Keyring::parse(&crate::identity::new_seed()).expect("keyring"),
            verifier: Verifier::default(),
            allowed_hosts: Vec::new(),
            peerjs_port: None,
            proxy_trust: ProxyTrust::default(),
            https: false,
            stun: Vec::new(),
            ice: IceConfig::default(),
            relay_secret: Secret::new(crate::identity::random_id()),
            p2p_secret: Secret::new(crate::identity::random_id()),
            fun_seasons: crate::seasons::Seasons::default(),
        })
    }

    #[cfg(test)]
    pub fn ephemeral_at(origin: &str) -> Arc<Instance> {
        let instance = match Arc::try_unwrap(Self::ephemeral()) {
            Ok(instance) => instance,
            Err(_) => unreachable!("the ephemeral instance has one owner"),
        };
        let mut instance = instance;
        instance.public_url = Some(Url::parse(origin).expect("test origin"));
        Arc::new(instance)
    }

    #[cfg(test)]
    pub fn with_ice(ice: IceConfig) -> Arc<Instance> {
        let base = Instance::ephemeral();
        let mut instance = Arc::into_inner(base).expect("fresh instance");
        instance.stun =
            crate::relay::pick_stun(&crate::relay::bundled_stun(), &instance.id, ice.public_stun);
        instance.ice = ice;
        Arc::new(instance)
    }

    fn relay_host(&self, origin: &str) -> String {
        Url::parse(origin)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
            .map(|h| h.trim_start_matches('[').trim_end_matches(']').to_string())
            .unwrap_or_else(|| "localhost".to_string())
    }

    /// The STUN URLs anyone may use: the chosen public entries, the built-in relay's STUN
    /// and the STUN entries of `ICE_SERVERS`.
    pub fn stun_urls(&self, origin: &str) -> Vec<String> {
        let relay = self
            .ice
            .relay
            .as_ref()
            .map(|r| format!("stun:{}:{}", r.host_for(&self.relay_host(origin)), r.port));
        let extra = self
            .ice
            .extra
            .iter()
            .filter(|s| !s.is_turn() && s.username.is_none())
            .flat_map(|s| s.urls.iter().cloned());
        let mut urls: Vec<String> = Vec::new();
        for url in self.stun.iter().cloned().chain(relay).chain(extra) {
            if !urls.contains(&url) {
                urls.push(url);
            }
        }
        urls
    }

    pub fn ice_info(&self, origin: &str) -> Ice {
        let relay_turn = self.ice.relay.as_ref().is_some_and(|r| r.turn);
        Ice {
            stun: self.stun_urls(origin),
            turn: relay_turn || self.ice.extra.iter().any(IceServer::is_turn),
            relay: self.ice.relay.is_some(),
            stream: self
                .ice
                .relay
                .as_ref()
                .filter(|r| r.turn && r.stream)
                .map(|_| true),
            turns: self.ice.relay.as_ref().filter(|r| r.turn).and_then(|r| {
                let port = r.tls_port?;
                Some(vec![format!(
                    "turns:{}:{port}",
                    r.host_for(&self.relay_host(origin))
                )])
            }),
        }
    }

    /// ICE servers for a signed-in user: the public STUN entries plus TURN entries, with
    /// short-lived credentials for the built-in relay. Returns them with their expiry.
    pub fn ice_servers(&self, origin: &str, user: &str, now: i64) -> (Vec<IceServer>, i64) {
        let stun = self.stun_urls(origin);
        let mut servers = Vec::new();
        if !stun.is_empty() {
            servers.push(IceServer {
                urls: stun,
                username: None,
                credential: None,
            });
        }
        let cred = crate::relay::issue(self.relay_secret.expose(), user, now);
        if let Some(relay) = self.ice.relay.as_ref().filter(|r| r.turn) {
            servers.push(IceServer {
                urls: vec![format!(
                    "turn:{}:{}?transport=udp",
                    relay.host_for(&self.relay_host(origin)),
                    relay.port
                )],
                username: Some(cred.username.clone()),
                credential: Some(cred.password.clone()),
            });
        }
        servers.extend(
            self.ice
                .extra
                .iter()
                .filter(|s| s.is_turn() || s.username.is_some())
                .cloned(),
        );
        (servers, cred.expires_at)
    }

    /// The primary or an active alias, otherwise loopback or `ALLOWED_HOSTS`
    /// when the instance has no pinned public URL.
    pub fn serves(&self, url: &Url) -> bool {
        if self.domains.serves(url) {
            return true;
        }
        match &self.public_url {
            Some(own) => {
                own.host() == url.host()
                    && own.port_or_known_default() == url.port_or_known_default()
            }
            None => loopback(url) || self.allowed_hosts.iter().any(|a| a.matches(url)),
        }
    }

    pub fn pinned(&self) -> bool {
        self.public_url.is_some()
    }

    pub fn origin(&self, peer: Option<IpAddr>, headers: &HeaderMap) -> String {
        if let Some(url) = &self.public_url {
            return trimmed(url);
        }
        let forwarded = self.proxy_trust.origin_headers(peer, headers);
        let raw = forwarded
            .host
            .or_else(|| headers.get(header::HOST)?.to_str().ok());
        let host = raw
            .and_then(host_url)
            .and_then(|mut url| {
                if let Some(port) = forwarded.port {
                    url.set_port(Some(port)).ok()?;
                }
                Some(url)
            })
            .filter(|u| loopback(u) || self.allowed_hosts.iter().any(|a| a.matches(u)))
            .as_ref()
            .and_then(host_of)
            .or_else(|| self.allowed_hosts.first().map(AllowedHost::label))
            .unwrap_or_else(|| "localhost".to_string());
        let proto = if self.https || forwarded.https {
            "https"
        } else {
            "http"
        };
        format!("{proto}://{host}")
    }

    pub fn host(&self, origin: &str) -> String {
        Url::parse(origin)
            .ok()
            .as_ref()
            .and_then(host_of)
            .unwrap_or_else(|| origin.to_string())
    }

    pub fn discovery(
        &self,
        origin: &str,
        features: Features,
        auth: crate::sso::AuthInfo,
        limits: &crate::limits::Limits,
    ) -> InstanceInfo {
        let origin = origin.to_string();
        let site = Url::parse(&origin).ok();
        let secure = site.as_ref().is_some_and(|u| u.scheme() == "https");
        let host = self.host(&origin);
        let api_url = match &self.api_url {
            Some(url) => trimmed(url),
            None => format!("{origin}/api"),
        };
        let ws_url = match &self.ws_url {
            Some(url) => {
                let base = trimmed(url);
                let base = base
                    .replacen("https://", "wss://", 1)
                    .replacen("http://", "ws://", 1);
                match base.ends_with("/api/ws") {
                    true => base,
                    false => format!("{base}/api/ws"),
                }
            }
            None => {
                let api = Url::parse(&api_url).ok();
                let ws_host = api.as_ref().and_then(host_of).unwrap_or(host.clone());
                let scheme = match api.as_ref().map(|u| u.scheme()) {
                    Some("https") => "wss",
                    _ => "ws",
                };
                format!("{scheme}://{ws_host}/api/ws")
            }
        };
        let peerjs_url = match (&self.peerjs_url, self.peerjs_port) {
            (Some(url), _) => trimmed(url),
            (None, Some(port)) => {
                let hostname = site
                    .as_ref()
                    .and_then(|u| u.host_str().map(str::to_string))
                    .unwrap_or_else(|| "localhost".to_string());
                let scheme = if secure { "https" } else { "http" };
                format!("{scheme}://{hostname}:{port}/peerjs")
            }
            (None, None) => format!("{origin}/peerjs"),
        };
        InstanceInfo {
            site: None,
            plugins: crate::server_plugins::disclosure(),
            fed: crate::fed::api::discovery(self),
            auth,
            software: SOFTWARE.to_string(),
            id: self.id.clone(),
            name: self.name.clone(),
            mark_url: None,
            host,
            version: env!("CARGO_PKG_VERSION").to_string(),
            api_version: API_VERSION.to_string(),
            api_versions: crate::server::route_builder::VERSIONS
                .iter()
                .map(|v| v.to_string())
                .collect(),
            public_url: origin.clone(),
            api_url,
            ws_url,
            peerjs_url,
            instance_url: format!("{origin}/api/instance"),
            jwks_uri: format!("{origin}{JWKS_PATH}"),
            card_uri: None,
            oauth: None,
            ice: self.ice_info(&origin),
            features,
            limits: Limits::of(limits),
            e2ee: true,
            e2ee_ds_key: None,
            sfu: limits.sfu_enabled,
            widgets: true,
            fx: (&self.fun_seasons).into(),
            trust: TrustInfo::of_build(),
        }
    }
}

/// Optional features and whether they are on right now.
#[derive(Clone, Copy, Serialize, ToSchema)]
pub struct Features {
    /// The account can list its sessions, view sign-in notices and sign out other clients.
    #[serde(default)]
    pub sessions: bool,
    /// Supports account-owned Web Push registrations and notification rules.
    #[serde(default)]
    pub web_push: bool,
    /// Whether the site currently permits content-free peer wakes for opted-in notification devices.
    #[serde(default)]
    pub peer_wakes: bool,
    /// Guest access (reading servers without an account) is on.
    pub guests: bool,
    /// File uploads through `POST /api/v1/media` are on.
    pub uploads: bool,
    /// Peer-to-peer attachments are on. With `uploads` also off, messages are text only.
    pub p2p_attachments: bool,
    /// Link previews are on.
    pub previews: bool,
    /// `POST /api/v1/identity/assertion` is available.
    pub identity_assertions: bool,
    /// Backup phrases (`/api/v1/me/recovery` and `POST /api/v1/auth/recovery`) are supported.
    /// Whether new phrases can be set is the `backup_phrase` switch of `GET /api/v1/settings`.
    pub backup_phrase: bool,
    /// P2P backups (`/api/v1/me/p2p_backup`) are kept, up to `limits.p2p_backup_bytes` per version.
    /// Whether new ones can be uploaded is the `p2p_backup` switch of `GET /api/v1/settings`.
    pub p2p_backup: bool,
    /// `/api/v1/users/{username}/card`, `/api/v1/servers/{name}/mentions` and
    /// `/api/v1/users/search` are available.
    pub lookups: bool,
    /// `POST /api/v1/reports` is available. Whether reports can be sent to servers and to the
    /// instance are the `server_reports` and `instance_reports` switches of
    /// `GET /api/v1/settings`.
    pub reports: bool,
    /// Reports take a `form` and `answers` (`GET /api/v1/report_forms`).
    pub report_forms: bool,
    /// Hosted threads and posts support follows and coalesced inbox notices.
    #[serde(default)]
    pub thread_follows: bool,
    /// This instance supports scheduled room events.
    #[serde(default)]
    pub room_events: bool,
    /// Workspace routes exist. The site setting controls whether apps may be opened.
    #[serde(default)]
    pub workspace_apps: bool,
    /// Message forwards support omitting attachments and their metadata.
    #[serde(default)]
    pub forward_attachment_choice: bool,
    /// Signed-in users may download histories where the server allows it.
    #[serde(default)]
    pub bulk: bool,
}

/// Download pacing and size limits.
#[derive(Clone, Serialize, ToSchema)]
pub struct BulkLimits {
    /// Milliseconds between requests per account after the burst.
    pub gap_ms: u32,
    /// Requests allowed at once.
    pub burst: u32,
    /// Maximum messages in one page.
    pub page_messages: i64,
    /// Target page size before compression, in KiB.
    pub page_kib: usize,
}

/// Limits of this instance.
#[derive(Clone, Serialize, ToSchema)]
pub struct Limits {
    /// History download limits. Older sites omit this field.
    #[serde(default)]
    pub bulk: BulkLimits,
    /// Maximum people per voice channel. Zero means the site sets no room limit.
    #[serde(default)]
    #[schema(example = 25)]
    pub voice_room_max: usize,
    /// What a screen share in a call may send at most. Older servers send none.
    #[serde(default)]
    pub screen_share: ScreenShareLimits,
    /// Most followed channels per text channel. Zero sets no site limit.
    #[serde(default = "crate::api::default_follows_per_channel")]
    pub follows_per_channel: i64,
    /// How many sources one server can follow. Zero sets no limit.
    #[serde(default = "crate::api::default_follows_per_server")]
    pub follows_per_server: i64,
    /// How many channels may follow one announcement channel. Zero sets no limit.
    #[serde(default = "crate::api::default_followers_per_channel")]
    pub followers_per_channel: i64,
    /// How many copies and edits arrive in one channel each minute. Zero sets no limit.
    #[serde(default = "crate::api::default_follow_deliveries_per_minute")]
    pub follow_deliveries_per_minute: i64,
    /// Longest message text, in characters: by default 4000 (`MESSAGE_MAX_CHARS`).
    #[schema(example = 4000)]
    pub message_chars: usize,
    /// Messages an account can send at once. Zero disables the message bucket.
    #[serde(default)]
    pub message_rate_burst: u32,
    /// Messages replenished each minute. Zero disables the message bucket.
    #[serde(default)]
    pub message_rate_per_minute: u32,
    /// Longest username, server, channel or role name, in characters.
    #[schema(example = 100)]
    pub name_chars: usize,
    /// Largest upload, in bytes: by default 25 MiB (`UPLOAD_MAX_MIB`).
    #[schema(example = 26214400)]
    pub upload_bytes: usize,
    /// Largest profile picture upload, in bytes: by default 8 MiB (`AVATAR_UPLOAD_MAX_MIB`).
    #[schema(example = 8388608)]
    pub avatar_upload_bytes: usize,
    /// Seconds an uploaded file is kept before it is deleted, unless its server chose otherwise
    /// (`upload_expiry` of the server). Files in DMs always use this.
    #[schema(example = 86400)]
    pub media_retention_secs: i64,
    /// Whether the instance limits how much a server and one account keep longer than
    /// `media_retention_secs` (`UPLOAD_SERVER_KEPT_MIB`, `UPLOAD_OWNER_KEPT_MIB`). While it
    /// does, a file that does not fit is still posted and stays for `media_retention_secs`.
    pub upload_kept_limited: bool,
    /// Default page size of list endpoints.
    #[schema(example = 50)]
    pub page_size: i64,
    /// Seconds an identity assertion stays valid.
    #[schema(example = 300)]
    pub assertion_ttl_secs: i64,
    /// Largest P2P backup version, in bytes: by default 64 MiB (`P2P_BACKUP_MAX_MIB`, at most
    /// `UPLOAD_BUFFER_MIB`); 0 when the instance keeps no P2P backups.
    #[schema(example = 67108864)]
    pub p2p_backup_bytes: u64,
    /// Most bytes of P2P backup versions one account keeps over all its identities: by default
    /// 256 MiB (`P2P_BACKUP_TOTAL_MIB`); 0 for no total.
    #[schema(example = 268435456)]
    pub p2p_backup_total_bytes: u64,
    /// The P2P device limits this instance sets (`P2P_LIMITS`), by name (`local.` and a name of
    /// the P2P limits registry), each inside its range. P2P devices start with them in place of
    /// the defaults. Empty when it sets none.
    #[schema(example = json!({"local.gossip.perRoom": 16}))]
    pub p2p: BTreeMap<String, f64>,
    /// Milliseconds before the first realtime reconnect, doubling with each try: by default
    /// 1000 (`RECONNECT_BASE_MS`). Clients wait a random time up to it.
    #[schema(example = 1000)]
    pub reconnect_base_ms: u64,
    /// Most milliseconds between realtime reconnects: by default 30000 (`RECONNECT_CAP_MS`).
    #[schema(example = 30000)]
    pub reconnect_cap_ms: u64,
    /// Fewest milliseconds before a realtime reconnect: by default 250 (`RECONNECT_FLOOR_MS`).
    #[schema(example = 250)]
    pub reconnect_floor_ms: u64,
    /// Most milliseconds a client waits at random before it reloads what it shows after the
    /// server asked all clients to: by default 10000 (`RESYNC_JITTER_MS`).
    #[schema(example = 10000)]
    pub resync_jitter_ms: u64,
    /// Most milliseconds a client waits at random before it reloads the open view after a
    /// reconnect: by default 5000 (`CATCH_UP_DELAY_MS`).
    #[schema(example = 5000)]
    pub catch_up_delay_ms: u64,
    /// Most servers one account can be in, creating included: by default 1000
    /// (`SERVERS_PER_ACCOUNT`); 0 for no cap.
    #[schema(example = 1000)]
    pub servers_per_account: i64,
    /// Most scheduled messages one account can have waiting: by default 100
    /// (`SCHEDULED_PER_ACCOUNT`); 0 for no cap.
    #[schema(example = 100)]
    pub scheduled_per_account: i64,
    /// Seconds a session lasts after sign-in: by default no limit, 0 (`SESSION_MAX_AGE_SECS`).
    #[schema(example = 0)]
    pub session_max_age_secs: i64,
    /// Seconds a session lasts without a request the user made: by default no limit, 0
    /// (`SESSION_IDLE_SECS`). Requests with an `X-Background: 1` header don't count.
    #[schema(example = 0)]
    pub session_idle_secs: i64,
    /// Limits of end-to-end encryption. Older servers send none.
    #[serde(default)]
    pub e2ee: E2eeLimits,
}

/// What a screen share in a call may send at most on this instance. Clients keep their quality
/// choices inside it, in hosted calls and in the P2P calls of the accounts signed in here.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct ScreenShareLimits {
    /// Tallest picture, in pixels: by default 1440 (`SCREEN_SHARE_MAX_HEIGHT`).
    #[schema(example = 1440)]
    pub max_height: u32,
    /// Most frames per second: by default 60 (`SCREEN_SHARE_MAX_FPS`).
    #[schema(example = 60)]
    pub max_fps: u32,
    /// Most kilobits per second sent to each viewer: by default 12000 (`SCREEN_SHARE_MAX_KBPS`).
    #[schema(example = 12000)]
    pub max_kbps: u32,
}

impl Default for ScreenShareLimits {
    fn default() -> ScreenShareLimits {
        ScreenShareLimits::of(&crate::limits::Limits::default())
    }
}

impl ScreenShareLimits {
    pub fn of(limits: &crate::limits::Limits) -> ScreenShareLimits {
        ScreenShareLimits {
            max_height: limits.screen_share_max_height,
            max_fps: limits.screen_share_max_fps,
            max_kbps: limits.screen_share_max_kbps,
        }
    }
}

/// Limits of end-to-end encryption on this instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct E2eeLimits {
    /// Most devices in one encrypted group: by default 5000 (`E2EE_MAX_GROUP_LEAVES`).
    #[schema(example = 5000)]
    pub max_group_leaves: u32,
    /// Most guest devices in one encrypted group: by default 500 (`E2EE_GUESTS_PER_GROUP`); 0
    /// for no guests.
    #[schema(example = 500)]
    pub guests_per_group: u32,
    /// Days group changes, welcomes and history are kept for devices that catch up: by default
    /// 30 (`E2EE_KEY_RETENTION_DAYS`).
    #[schema(example = 30)]
    pub key_retention_days: u32,
    /// Most live devices per account: by default 20 (`E2EE_DEVICES_PER_ACCOUNT`).
    #[schema(example = 20)]
    pub devices_per_account: u32,
    /// Single-use KeyPackages a device keeps on the server: by default 32
    /// (`E2EE_KEYPACKAGES_PER_DEVICE`).
    #[schema(example = 32)]
    pub keypackages_per_device: u32,
    /// Days a KeyPackage lasts: by default 56 (`E2EE_KEYPACKAGE_DAYS`).
    #[schema(example = 56)]
    pub keypackage_days: u32,
    /// MiB of key backup per account: by default 64 (`E2EE_BACKUP_MAX_MIB`); 0 when key backup
    /// is off.
    #[schema(example = 64)]
    pub backup_max_mib: u32,
    /// Devices up to which a group is small and every device renews its own keys: by default
    /// 50 (`E2EE_SMALL_GROUP_LEAVES`).
    #[schema(example = 50)]
    pub small_group_leaves: u32,
    /// MiB of group changes a returning device reads before it rejoins instead: by default 64
    /// (`E2EE_CATCHUP_MAX_MIB`).
    #[schema(example = 64)]
    pub catchup_max_mib: u32,
    /// Key updates a day each device may ask for in a group larger than `small_group_leaves`:
    /// by default 1 (`E2EE_ROTATIONS_PER_DAY`); 0 for none.
    #[schema(example = 1)]
    pub rotations_per_day: u32,
    /// Longest text of an encrypted message, in characters: `message_chars`, at most 12288.
    #[schema(example = 4000)]
    pub message_chars: usize,
}

impl Default for E2eeLimits {
    fn default() -> E2eeLimits {
        E2eeLimits::of(&crate::limits::Limits::default())
    }
}

impl E2eeLimits {
    pub fn of(limits: &crate::limits::Limits) -> E2eeLimits {
        E2eeLimits {
            max_group_leaves: limits.e2ee_max_group_leaves,
            guests_per_group: limits.e2ee_guests_per_group,
            key_retention_days: limits.e2ee_key_retention_days,
            devices_per_account: limits.e2ee_devices_per_account,
            keypackages_per_device: limits.e2ee_keypackages_per_device,
            keypackage_days: limits.e2ee_keypackage_days,
            backup_max_mib: limits.e2ee_backup_max_mib,
            small_group_leaves: limits.e2ee_small_group_leaves,
            catchup_max_mib: limits.e2ee_catchup_max_mib,
            rotations_per_day: limits.e2ee_rotations_per_day,
            message_chars: limits.e2ee_message_chars(),
        }
    }
}

impl Limits {
    pub fn of(limits: &crate::limits::Limits) -> Limits {
        Limits {
            message_chars: limits.message_max_chars,
            message_rate_burst: limits.message_rate_burst,
            bulk: BulkLimits {
                gap_ms: limits.bulk_gap_ms,
                burst: limits.bulk_burst,
                page_messages: limits.bulk_page_messages,
                page_kib: limits.bulk_page_kib,
            },
            message_rate_per_minute: limits.message_rate_per_minute,
            voice_room_max: limits.voice_room_max,
            screen_share: ScreenShareLimits::of(limits),
            follows_per_channel: crate::api::default_follows_per_channel(),
            follows_per_server: crate::api::default_follows_per_server(),
            followers_per_channel: crate::api::default_followers_per_channel(),
            follow_deliveries_per_minute: crate::api::default_follow_deliveries_per_minute(),
            name_chars: crate::api::NAME_MAX,
            upload_bytes: limits.upload_bytes(),
            avatar_upload_bytes: limits.avatar_upload_bytes(),
            media_retention_secs: crate::api::media::MEDIA_TTL_SECS,
            upload_kept_limited: limits.upload_server_kept_bytes() > 0
                || limits.upload_owner_kept_bytes() > 0,
            page_size: crate::api::LIST_PAGE,
            assertion_ttl_secs: crate::identity::ASSERTION_TTL_SECS,
            p2p_backup_bytes: limits.p2p_backup_bytes(),
            p2p_backup_total_bytes: limits.p2p_backup_total_bytes(),
            p2p: limits.p2p.clone(),
            reconnect_base_ms: limits.reconnect_base_ms,
            reconnect_cap_ms: limits.reconnect_cap_ms,
            reconnect_floor_ms: limits.reconnect_floor_ms,
            resync_jitter_ms: limits.resync_jitter_ms,
            catch_up_delay_ms: limits.catch_up_delay_ms,
            servers_per_account: limits.servers_per_account,
            scheduled_per_account: limits.scheduled_per_account,
            session_max_age_secs: limits.session_max_age_secs,
            session_idle_secs: limits.session_idle_secs,
            e2ee: E2eeLimits::of(limits),
        }
    }
}

/// The local OpenID provider. Present while the site offers a pinned issuer.
#[derive(Clone, Serialize, ToSchema)]
pub struct OAuthInfo {
    /// The exact issuer that appears in signed ID tokens.
    pub issuer: String,
    /// Location of the OpenID provider metadata, including its own public keys.
    pub metadata_url: String,
}

/// Who this instance is and where its services live. URLs come from `PUBLIC_URL` and the
/// related settings when set, otherwise from the request's host (forwarded headers count only
/// from trusted proxies).
#[derive(Clone, Serialize, ToSchema)]
pub struct InstanceInfo {
    /// The client address of this request and the site's public addresses.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub site: Option<crate::infrastructure::domains::Site>,
    /// Operator-installed server plug-ins. No private source paths or settings are included.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub plugins: Vec<crate::server_plugins::Disclosure>,
    /// Supported federation majors and features at this instance's public address.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fed: Option<crate::fed::api::FedDiscovery>,
    /// Live sign-in policy and public labels for configured providers.
    pub auth: crate::sso::AuthInfo,
    /// Always `rchat`.
    #[schema(example = "rchat")]
    pub software: String,
    /// Random id generated once per instance and kept in its database.
    pub id: String,
    /// Display name of the instance (`instance_name` of `GET /api/v1/brand`, default `RChat`).
    #[schema(example = "RChat")]
    pub name: String,
    /// URL of the instance's mark, a 192 by 192 PNG, when it uploaded one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(example = "https://chat.example.com/brand/mark-192.png?v=3f2a9c1e5b7d0a46")]
    pub mark_url: Option<String>,
    /// Host (with port when not the default) users of this instance belong to, as in
    /// `user@host`.
    #[schema(example = "chat.example.com")]
    pub host: String,
    /// Server software version.
    #[schema(example = "0.2.0")]
    pub version: String,
    /// Version of this API.
    #[schema(example = "1.1")]
    pub api_version: String,
    /// API versions this instance serves, each under `/api/<version>`; `/api/...` without one uses
    /// the latest. Instances from before API versions leave this out and serve only `/api/...`.
    #[schema(example = json!(["v1"]))]
    pub api_versions: Vec<String>,
    /// Origin of the web app, without a trailing slash.
    #[schema(example = "https://chat.example.com")]
    pub public_url: String,
    /// Root URL of the REST API. `<api_url>/v1` is version 1; the root itself uses the latest
    /// version.
    #[schema(example = "https://chat.example.com/api")]
    pub api_url: String,
    /// WebSocket gateway URL on the latest version; `/api/v1/ws` in place of `/api/ws` is
    /// version 1.
    #[schema(example = "wss://chat.example.com/api/ws")]
    pub ws_url: String,
    /// PeerJS signalling server used for peer-to-peer file sharing and calls: `/peerjs` of this
    /// origin, unless the operator names another address (`PUBLIC_PEERJS_URL`) or the port of a
    /// separate PeerJS server on this host (`PEERJS_PORT`). Left out while the instance has
    /// both `p2p` and `p2p_attachments` off: it runs no signalling then.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    #[schema(example = "https://chat.example.com/peerjs")]
    pub peerjs_url: String,
    /// URL of this document on this instance (`GET /api/instance`, the latest version).
    #[schema(example = "https://chat.example.com/api/instance")]
    pub instance_url: String,
    /// URL of the instance's JSON Web Key Set.
    #[schema(example = "https://chat.example.com/.well-known/jwks.json")]
    pub jwks_uri: String,
    /// Signed address card at the pinned primary origin, when publication is enabled.
    /// Append `?anchor=1` to read the longer-lived anchor used in name records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card_uri: Option<String>,
    /// Where clients can discover this site's OpenID provider, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth: Option<OAuthInfo>,
    /// ICE servers for peer-to-peer connections. Empty and off unless the operator enables
    /// them.
    pub ice: Ice,
    /// Optional features and whether they are on.
    pub features: Features,
    /// Limits of this instance.
    pub limits: Limits,
    /// Whether this build supports end-to-end encryption. The `e2ee` switch of
    /// `GET /api/v1/settings` says whether it is on.
    pub e2ee: bool,
    /// The public key of this instance's encryption delivery service, with its suite id,
    /// base64url without padding: the external sender of every encrypted group. Null until
    /// encryption was first turned on. Older servers send nothing.
    #[serde(default)]
    #[schema(required = false)]
    pub e2ee_ds_key: Option<String>,
    /// The instance runs its media server for calls (`SFU_ENABLED`, off by default). The `sfu`
    /// switch of `GET /api/v1/settings` says whether calls use it.
    pub sfu: bool,
    /// Whether this build supports embeddable widgets. The `widgets` switch of
    /// `GET /api/v1/settings` says whether they are on.
    pub widgets: bool,
    /// What the instance allows of the app's fun effects. Older servers send none: every
    /// celebration is allowed.
    #[schema(required = false)]
    pub fx: crate::seasons::InstanceFx,
    /// What this build does for proof of work. The `pow` switch of `GET /api/v1/settings` says
    /// whether the API asks for trust tokens. Older servers send nothing and never ask.
    #[schema(required = false)]
    pub trust: TrustInfo,
}

/// How a client gets and sends trust tokens.
#[derive(Clone, Serialize, ToSchema)]
pub struct TrustInfo {
    /// The version of the challenge and token format: 1.
    pub version: u32,
    /// The puzzle algorithms the instance hands out.
    #[schema(example = json!(["s256"]))]
    pub algs: Vec<String>,
    /// The request header that carries a token.
    #[schema(example = "X-Trust-Token")]
    pub header: String,
    /// The path of the solver module on the web app's origin: `memory`, `seed_ptr` and
    /// `pow_chunk`, no imports.
    #[schema(example = "/pow/rchat_pow.wasm")]
    pub wasm: String,
    /// Whether this build can ask browsers to solve before the site's pages load.
    pub page_gate: bool,
    /// Whether sign-in through the proxy in front of the instance is on.
    pub forward_auth: bool,
    /// Name shown on the hosted proxy sign-in button.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(required = false)]
    pub forward_name: Option<String>,
}

impl TrustInfo {
    pub const HEADER: &str = "X-Trust-Token";
    pub const WASM: &str = "/pow/rchat_pow.wasm";

    fn of_build() -> TrustInfo {
        TrustInfo {
            version: 1,
            algs: vec!["s256".to_string()],
            header: TrustInfo::HEADER.to_string(),
            wasm: TrustInfo::WASM.to_string(),
            page_gate: true,
            forward_auth: false,
            forward_name: None,
        }
    }
}

/// ICE servers for peer-to-peer connections (calls, P2P files). The instance never adds
/// servers on its own: public STUN, the built-in relay and extra servers are all opt-in.
#[derive(Clone, Serialize, ToSchema)]
pub struct Ice {
    /// STUN URLs anyone may use: the chosen public STUN servers, the built-in relay's STUN
    /// address and STUN entries the operator added.
    #[schema(example = json!(["stun:stun.example.org:3478", "stun:chat.example.com:3478"]))]
    pub stun: Vec<String>,
    /// TURN relaying is available: signed-in users get short-lived credentials from
    /// `GET /api/v1/p2p/ice`.
    pub turn: bool,
    /// The instance runs its own relay (STUN, and TURN when `turn` is on).
    pub relay: bool,
    /// The relay accepts TURN sessions over the instance WebSocket address.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = bool, required = false)]
    pub stream: Option<bool>,
    /// Browser TURN over TLS addresses for the built-in relay's credentials.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = Vec<String>, required = false)]
    pub turns: Option<Vec<String>>,
}
