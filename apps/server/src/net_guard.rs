use crate::outbound::app::{self, Permit, Transport};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use reqwest::redirect::Policy as Redirects;
use url::{Host, Url};

pub use rchat_netguard::blocked;
pub(crate) use rchat_netguard::embedded_v4;
use rchat_netguard::{Destination, Guard, OperatorServices};

/// Which URL schemes a request may use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Http {
    /// `http` and `https` for any host.
    Always,
    /// `https` for any host, `http` only for an allowlisted host.
    AllowedHostsOnly,
    /// `https` only.
    Never,
}

/// A host the operator lets through the address check, optionally only on one port.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AllowedHost {
    host: String,
    port: Option<u16>,
}

impl AllowedHost {
    /// `host`, `host:port`, `ip`, `ip:port` or `[v6]:port`.
    pub fn parse(spec: &str) -> Option<AllowedHost> {
        let spec = spec.trim().to_lowercase();
        if spec.is_empty() || spec.contains(['/', '@', '?', '#', ' ']) {
            return None;
        }
        if let Ok(ip) = spec.parse::<IpAddr>() {
            return Some(AllowedHost {
                host: ip.to_string(),
                port: None,
            });
        }
        let (host, port) = match spec.strip_prefix('[') {
            Some(rest) => {
                let (inside, after) = rest.split_once(']')?;
                let port = match after {
                    "" => None,
                    p => Some(p.strip_prefix(':')?),
                };
                (format!("[{inside}]"), port)
            }
            None => match spec.split_once(':') {
                Some((h, p)) => (h.to_string(), Some(p)),
                None => (spec.clone(), None),
            },
        };
        let port = match port {
            Some(p) => Some(p.parse::<u16>().ok().filter(|p| *p != 0)?),
            None => None,
        };
        let host = match Host::parse(&host).ok()? {
            Host::Domain(d) => d.trim_end_matches('.').to_string(),
            Host::Ipv4(ip) => ip.to_string(),
            Host::Ipv6(ip) => ip.to_string(),
        };
        Some(AllowedHost { host, port })
    }

    /// Whether the entry lets every port of the host through.
    pub fn any_port(&self) -> bool {
        self.port.is_none()
    }

    fn matches(&self, host: &str, port: u16) -> bool {
        self.host == host && self.port.is_none_or(|p| p == port)
    }
}

impl std::fmt::Display for AllowedHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.port {
            Some(p) => write!(f, "{}:{p}", self.host),
            None => f.write_str(&self.host),
        }
    }
}

/// What outbound requests of one kind may reach.
#[derive(Clone, Debug)]
pub struct Policy {
    pub http: Http,
    /// Only ports 80 and 443.
    pub web_ports_only: bool,
    /// Hosts that skip the address check (and may use `http` under `AllowedHostsOnly`).
    pub allowed: Vec<AllowedHost>,
    /// The instance's own public addresses, refused like private ones.
    pub own: Vec<IpAddr>,
    /// The instance's own host names (lowercase, no trailing dot), refused like its addresses.
    pub own_hosts: Vec<String>,
}

impl Policy {
    /// Link previews: http or https on the web ports, public addresses only.
    pub fn previews() -> Policy {
        Policy {
            http: Http::Always,
            web_ports_only: true,
            allowed: Vec::new(),
            own: Vec::new(),
            own_hosts: Vec::new(),
        }
    }

    /// Key sets of other instances: https on any port, public addresses only.
    pub fn issuers() -> Policy {
        Policy {
            http: Http::Never,
            web_ports_only: false,
            allowed: Vec::new(),
            own: Vec::new(),
            own_hosts: Vec::new(),
        }
    }

    fn allowed_host(&self, host: &str, port: u16) -> bool {
        self.allowed.iter().any(|a| a.matches(host, port))
    }
}

/// Why a URL was refused. The texts are plain ASCII and safe to show to whoever entered the URL.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Scheme,
    Port,
    Address,
    Lookup,
}

impl Refusal {
    pub fn as_str(self) -> &'static str {
        match self {
            Refusal::Scheme => "URL must use https",
            Refusal::Port => "Port not allowed",
            Refusal::Address => "Address not allowed",
            Refusal::Lookup => "Host could not be resolved",
        }
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::error::Error for Refusal {}

/// The addresses a checked URL may be fetched from. A domain is pinned to exactly these, so
/// a second DNS answer can never point the request somewhere else.
#[derive(Clone)]
pub struct Checked {
    app_permit: Option<rchat_netguard::Outbound>,
    domain: Option<String>,
    addrs: Vec<SocketAddr>,
}

fn host_key(url: &Url) -> Option<String> {
    match url.host()? {
        Host::Domain(d) => Some(d.trim_end_matches('.').to_lowercase()),
        Host::Ipv4(ip) => Some(ip.to_string()),
        Host::Ipv6(ip) => Some(ip.to_string()),
    }
}

/// Checks `url` against `policy` and resolves it once. Every resolved address must pass (an
/// allowlisted host skips the address check).
pub async fn check(url: &Url, policy: &Policy) -> Result<Checked, Refusal> {
    checked(url, policy, false).await
}

/// A verified remote card can name an unlisted instance. Its key lookup
/// follows the federation route, independently of the preview opt-in.
pub(crate) async fn federation(url: &Url) -> Result<Checked, Refusal> {
    checked(url, &Policy::issuers(), true).await
}

async fn checked(url: &Url, policy: &Policy, federation: bool) -> Result<Checked, Refusal> {
    let host = host_key(url).ok_or(Refusal::Address)?;
    let port = url.port_or_known_default().ok_or(Refusal::Port)?;
    let allowed = policy.allowed_host(&host, port);
    match (url.scheme(), policy.http, allowed) {
        ("https", _, _) => {}
        ("http", Http::Always, _) | ("http", Http::AllowedHostsOnly, true) => {}
        (_, _, _) => return Err(Refusal::Scheme),
    }
    if policy.web_ports_only && port != 80 && port != 443 {
        return Err(Refusal::Port);
    }
    if port == 0 {
        return Err(Refusal::Port);
    }
    let dest = Destination::from_url(url).ok_or(Refusal::Address)?;
    if allowed {
        if app::installed() && !dest.host().loopback() {
            let guard = Guard {
                exceptions: vec![dest.clone()],
                ..Guard::default()
            };
            return Ok(Checked::in_app(guard.guarded(dest)?));
        }
        // Explicit operator choices can include a local webhook receiver.
        return pin_local(url).await;
    }
    let guard = Guard {
        own_hosts: policy
            .own_hosts
            .iter()
            .filter_map(|h| rchat_netguard::Host::parse(h))
            .collect(),
        own_addresses: policy.own.clone(),
        ..Guard::default()
    };
    let request = if federation {
        guard.federation(dest)
    } else if policy.web_ports_only {
        guard.guarded(dest)
    } else {
        guard.public(dest)
    }
    .map_err(Refusal::from)?;
    if app::installed() {
        return Ok(Checked::in_app(request));
    }
    let pinned = request
        .resolve_direct(lookup)
        .await
        .map_err(Refusal::from)?;
    Ok(Checked {
        app_permit: None,
        domain: url.domain().map(str::to_owned),
        addrs: pinned.pins().ok_or(Refusal::Lookup)?.to_vec(),
    })
}

impl From<rchat_netguard::Refusal> for Refusal {
    fn from(reason: rchat_netguard::Refusal) -> Self {
        use rchat_netguard::Refusal as Shared;
        match reason {
            Shared::Address | Shared::PreviewsOff => Self::Address,
            Shared::Port => Self::Port,
            Shared::Lookup => Self::Lookup,
        }
    }
}

async fn lookup(domain: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
    #[cfg(test)]
    if let Some(secs) = domain
        .strip_suffix(".stall.test")
        .and_then(|s| s.parse::<u64>().ok())
    {
        tokio::time::sleep(std::time::Duration::from_secs(secs)).await;
        return Ok(vec![SocketAddr::from(([127, 0, 0, 1], port))]);
    }
    Ok(tokio::net::lookup_host((domain, port)).await?.collect())
}

/// The guard's decision that a client reaches only what it may. Only this module makes one.
pub struct Vetted(Option<Arc<Transport>>);

impl Vetted {
    pub(crate) fn transport(self) -> Option<Arc<Transport>> {
        self.0
    }
}

/// A client for an endpoint the operator configured (the key service, an identity provider),
/// which may sit on a private address. Never follow redirects or use an
/// ambient proxy. In the app, pass only configured origins to the connector.
pub(crate) fn operator_client<'a>(
    services: impl IntoIterator<Item = &'a str>,
    timeout: Duration,
    connect: Option<Duration>,
) -> reqwest::Result<crate::outbound::Outbound> {
    let builder = reqwest::Client::builder()
        .redirect(Redirects::none())
        .no_proxy()
        .timeout(timeout);
    let builder = match connect {
        Some(connect) => builder.connect_timeout(connect),
        None => builder,
    };
    let transport = if app::installed() {
        let urls: Vec<_> = services
            .into_iter()
            .filter_map(|s| Url::parse(s).ok())
            .collect();
        let configured = OperatorServices::parse(None, None, &urls)
            .unwrap_or_else(|| OperatorServices::parse(None, None, &[]).unwrap());
        Transport::new(
            Permit::Services(configured),
            timeout,
            connect.unwrap_or(timeout),
            false,
        )
    } else {
        None
    };
    crate::outbound::Outbound::build(builder, Vetted(transport))
}

/// Resolves `url` once and pins it without an address check, for a setup whose other
/// instances are local by its operator's choice.
pub async fn pin_local(url: &Url) -> Result<Checked, Refusal> {
    let dest = Destination::from_url(url).ok_or(Refusal::Address)?;
    if app::installed() {
        let request = OperatorServices::parse(Some(url), None, &[])
            .and_then(|s| s.configured(&dest))
            .ok_or(Refusal::Address)?;
        return Ok(Checked::in_app(request));
    }
    let port = dest.port();
    match url.host() {
        Some(Host::Domain(domain)) => {
            let addrs = lookup(domain, port).await.map_err(|_| Refusal::Lookup)?;
            match addrs.is_empty() {
                true => Err(Refusal::Address),
                false => Ok(Checked {
                    app_permit: None,
                    domain: Some(domain.to_string()),
                    addrs,
                }),
            }
        }
        Some(Host::Ipv4(_)) | Some(Host::Ipv6(_)) => Ok(Checked {
            app_permit: None,
            domain: None,
            addrs: Vec::new(),
        }),
        None => Err(Refusal::Address),
    }
}

impl Checked {
    /// Public addresses validated for this exact destination. A proxied
    /// connection cannot supply proof of public address ownership.
    pub(crate) fn public_pins(&self) -> &[SocketAddr] {
        &self.addrs
    }

    fn in_app(permit: rchat_netguard::Outbound) -> Self {
        Self {
            app_permit: Some(permit),
            domain: None,
            addrs: Vec::new(),
        }
    }

    fn vetted(&self, timeout: Duration, connect: Duration, http2: bool) -> Vetted {
        Vetted(self.app_permit.clone().map(|permit| {
            Transport::new(Permit::Single(permit), timeout, connect, http2)
                .expect("the app connector stays installed for the lifetime of the process")
        }))
    }

    /// A client for this checked address, with redirects and ambient proxies disabled.
    pub fn client(
        &self,
        timeout: Duration,
        connect: Duration,
    ) -> reqwest::Result<crate::outbound::Outbound> {
        crate::outbound::Outbound::build(
            self.client_builder(timeout, connect),
            self.vetted(timeout, connect, false),
        )
    }
    /// A pinned HTTP/2 connection for services that require that protocol.
    pub fn http2_client(
        &self,
        timeout: Duration,
        connect: Duration,
    ) -> reqwest::Result<crate::outbound::Outbound> {
        crate::outbound::Outbound::build(
            self.client_builder(timeout, connect)
                .http2_prior_knowledge(),
            self.vetted(timeout, connect, true),
        )
    }
    fn client_builder(&self, timeout: Duration, connect: Duration) -> reqwest::ClientBuilder {
        let mut builder = reqwest::Client::builder()
            .redirect(Redirects::none())
            .no_proxy()
            .connect_timeout(connect)
            .timeout(timeout);
        if let Some(domain) = &self.domain {
            builder = builder.resolve_to_addrs(domain, &self.addrs);
        }
        builder
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn webhooks(allowed: &[&str], http: Http) -> Policy {
        Policy {
            http,
            web_ports_only: false,
            allowed: allowed
                .iter()
                .map(|a| AllowedHost::parse(a).expect("host"))
                .collect(),
            own: vec![
                "203.0.113.7".parse().expect("ip"),
                "93.184.216.40".parse().expect("ip"),
            ],
            own_hosts: vec!["chat.example.org".to_string()],
        }
    }

    async fn verdict(url: &str, policy: &Policy) -> Result<(), Refusal> {
        check(&Url::parse(url).expect("url"), policy)
            .await
            .map(|_| ())
    }

    #[tokio::test]
    async fn the_outbound_guard_table() {
        let strict = webhooks(&[], Http::Never);
        let cases: &[(&str, Result<(), Refusal>)] = &[
            ("https://93.184.216.34/hook", Ok(())),
            ("https://93.184.216.34:8443/hook", Ok(())),
            ("http://93.184.216.34/hook", Err(Refusal::Scheme)),
            ("ftp://93.184.216.34/hook", Err(Refusal::Scheme)),
            ("https://127.0.0.1/hook", Err(Refusal::Address)),
            ("https://10.0.0.1/hook", Err(Refusal::Address)),
            ("https://192.168.1.1/hook", Err(Refusal::Address)),
            ("https://172.16.0.1/hook", Err(Refusal::Address)),
            ("https://169.254.169.254/latest", Err(Refusal::Address)),
            ("https://100.64.0.1/", Err(Refusal::Address)),
            ("https://0.0.0.0/", Err(Refusal::Address)),
            ("https://[::1]/", Err(Refusal::Address)),
            ("https://[fe80::1]/", Err(Refusal::Address)),
            ("https://[fd00::1]/", Err(Refusal::Address)),
            ("https://[::ffff:127.0.0.1]/", Err(Refusal::Address)),
            ("https://[::ffff:0:7f00:1]/", Err(Refusal::Address)),
            ("https://[64:ff9b::a9fe:a9fe]/", Err(Refusal::Address)),
            ("https://[2002:7f00:1::1]/", Err(Refusal::Address)),
            ("https://203.0.113.7/", Err(Refusal::Address)),
            ("https://93.184.216.40/", Err(Refusal::Address)),
            ("https://[64:ff9b::5db8:d828]/", Err(Refusal::Address)),
            ("https://[2002:5db8:d828::1]/", Err(Refusal::Address)),
            ("https://[::ffff:93.184.216.40]/", Err(Refusal::Address)),
            (
                "https://chat.example.org/api/webhooks/1/x",
                Err(Refusal::Address),
            ),
            ("https://CHAT.example.org./x", Err(Refusal::Address)),
            ("https://[2606:4700::1111]/", Ok(())),
            ("https://localhost/hook", Err(Refusal::Address)),
            ("https://sub.localhost./hook", Err(Refusal::Address)),
            ("https://user@93.184.216.34/hook", Err(Refusal::Address)),
            ("https://0x7f.1/hook", Err(Refusal::Address)),
        ];
        for (url, want) in cases {
            assert_eq!(verdict(url, &strict).await, *want, "{url}");
        }
        let local = webhooks(&["127.0.0.1:3442"], Http::AllowedHostsOnly);
        assert_eq!(verdict("http://127.0.0.1:3442/in", &local).await, Ok(()));
        assert_eq!(verdict("https://127.0.0.1:3442/in", &local).await, Ok(()));
        assert_eq!(
            verdict("http://127.0.0.1:3443/in", &local).await,
            Err(Refusal::Scheme)
        );
        assert_eq!(
            verdict("https://127.0.0.1:3443/in", &local).await,
            Err(Refusal::Address)
        );
        assert_eq!(
            verdict("http://93.184.216.34/hook", &local).await,
            Err(Refusal::Scheme)
        );
        let https_only = webhooks(&["127.0.0.1"], Http::Never);
        assert_eq!(
            verdict("http://127.0.0.1:3442/in", &https_only).await,
            Err(Refusal::Scheme)
        );
        assert_eq!(verdict("https://127.0.0.1:9/in", &https_only).await, Ok(()));
        let previews = Policy::previews();
        assert_eq!(verdict("http://93.184.216.34/", &previews).await, Ok(()));
        assert_eq!(
            verdict("https://93.184.216.34:8443/", &previews).await,
            Err(Refusal::Port)
        );
    }

    #[tokio::test]
    async fn direct_pins_cover_the_whole_answer_and_keep_the_requested_port() {
        let guard = Guard {
            own_addresses: vec!["64:ff9b::5db8:d822".parse().unwrap()],
            ..Guard::default()
        };
        assert!(
            guard
                .public(Destination::new("93.184.216.34", 443).unwrap())
                .is_err()
        );
        let request = guard
            .public(Destination::new("service.example.", 8443).unwrap())
            .unwrap();
        let public = "93.184.216.35:80".parse::<SocketAddr>().unwrap();
        let checked = request
            .resolve_direct(async |host, port| {
                assert_eq!((host, port), ("service.example", 8443));
                Ok(vec![public])
            })
            .await
            .unwrap();
        assert_eq!(
            checked.pins().unwrap(),
            &[SocketAddr::new(public.ip(), 8443)]
        );
        let mixed = request
            .resolve_direct(async |_, _| Ok(vec![public, "127.0.0.1:8443".parse().unwrap()]))
            .await;
        assert_eq!(mixed.err(), Some(rchat_netguard::Refusal::Address));
        let literal = guard
            .public(Destination::new("93.184.216.35", 443).unwrap())
            .unwrap();
        assert!(
            literal
                .resolve_direct(async |_, _| panic!("literal used DNS"))
                .await
                .is_ok()
        );
    }

    #[test]
    fn allowlist_entries_parse() {
        let a = AllowedHost::parse("Hooks.Example.COM").expect("domain");
        assert!(a.matches("hooks.example.com", 443));
        assert!(a.matches("hooks.example.com", 8080));
        let b = AllowedHost::parse("127.0.0.1:3442").expect("ip port");
        assert!(b.matches("127.0.0.1", 3442));
        assert!(!b.matches("127.0.0.1", 3443));
        let c = AllowedHost::parse("[::1]:8080").expect("v6 port");
        assert!(c.matches("::1", 8080));
        let d = AllowedHost::parse("::1").expect("bare v6");
        assert!(d.matches("::1", 1));
        assert!(AllowedHost::parse("").is_none());
        assert!(AllowedHost::parse("a/b").is_none());
        assert!(AllowedHost::parse("user@host").is_none());
    }

    #[tokio::test]
    async fn key_sets_come_over_https_from_public_addresses_only() {
        let url = |text: &str| Url::parse(text).expect("url");
        let issuers = Policy::issuers();
        assert_eq!(
            check(&url("http://93.184.216.34/keys"), &issuers)
                .await
                .err(),
            Some(Refusal::Scheme)
        );
        assert_eq!(
            check(&url("https://127.0.0.1:8443/keys"), &issuers)
                .await
                .err(),
            Some(Refusal::Address)
        );
        assert!(
            check(&url("https://93.184.216.34:8443/keys"), &issuers)
                .await
                .is_ok()
        );
        let local = pin_local(&url("http://127.0.0.1:8443/keys"))
            .await
            .expect("a local instance");
        assert!(
            local
                .client(Duration::from_secs(1), Duration::from_secs(1))
                .is_ok()
        );
        assert!(operator_client([], Duration::from_secs(1), None).is_ok());
    }
}
