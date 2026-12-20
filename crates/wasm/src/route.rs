//! Read-only route previews for the network settings and ICE selection for browsers.
//! The native connector always runs admission again, with its own ports and DNS.
use rchat_route::guard::{Destination, Guard, Host, Lookups, OperatorServices, Refusal};
use rchat_route::{
    Denied, Engine, Entry, Held, Path, Platform, Policy, Tag, Target, admit, parse_settings,
    route_conn, route_for, route_for_engine, rtc,
};
use serde::Deserialize;
use serde_json::{from_str, json};
use std::net::IpAddr;
use wasm_bindgen::prelude::*;

#[derive(Deserialize)]
#[serde(tag = "entry", rename_all = "lowercase")]
enum Request {
    Webview,
    Account { tag: Owner },
    Engine { engine: String },
    Preview,
    Federation,
    Configured { service: String },
}

#[derive(Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "lowercase")]
enum Owner {
    Account(String),
    Identity(String),
}

impl Owner {
    fn tag(&self) -> Option<Tag> {
        let (id, make): (&String, fn(String) -> Tag) = match self {
            Self::Account(id) => (id, Tag::Account),
            Self::Identity(id) => (id, Tag::Identity),
        };
        (!id.is_empty() && id.len() <= 256 && !id.chars().any(char::is_control))
            .then(|| make(id.clone()))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Query {
    host: String,
    port: u16,
    #[serde(default)]
    own_ports: Vec<u16>,
    #[serde(flatten)]
    request: Request,
}

// A preview never performs a lookup. A direct name still needs the connector to check DNS.
struct Pending;
impl Lookups for Pending {
    fn device(&mut self, _: &Host) -> Result<Vec<IpAddr>, Refusal> {
        Err(Refusal::Lookup)
    }

    fn hop(&mut self, _: &Host) -> Option<Result<Vec<IpAddr>, Refusal>> {
        None
    }
}

#[wasm_bindgen]
pub fn route_preview(query: &str, settings: Option<String>) -> Option<String> {
    if query.len() > rchat_route::MAX_FILE {
        return None;
    }
    let Query {
        host,
        port,
        own_ports,
        request,
    } = from_str(query).ok()?;
    let dest = Destination::new(&host, port)?;
    let policy = Policy::new(
        parse_settings(settings.as_deref().map(str::as_bytes)),
        Platform::Runtime,
    );
    let guard = Guard::default();
    let tag;
    let outbound;
    let entry = match request {
        Request::Account { tag: owner } => Entry::Account {
            tag: {
                tag = owner.tag()?;
                &tag
            },
            own_ports: &own_ports,
        },
        Request::Webview => Entry::Webview {
            own_ports: &own_ports,
        },
        Request::Engine { engine } => Entry::Engine(match engine.as_str() {
            "tor" => Engine::Tor,
            "i2p" => Engine::I2p,
            _ => return None,
        }),
        request => {
            outbound = match request {
                Request::Preview => guard.guarded(dest.clone()).ok(),
                Request::Federation => guard.federation(dest.clone()).ok(),
                Request::Configured { service } => {
                    let url = service.parse().ok()?;
                    OperatorServices::parse(Some(&url), None, &[])?.configured(&dest)
                }
                _ => return None,
            }?;
            Entry::Server(&outbound)
        }
    };
    let route = match entry {
        Entry::Engine(engine) => route_for_engine(&policy, engine, dest),
        Entry::Account { tag, .. } => route_conn(
            &policy,
            Target {
                destination: dest,
                tag: Some(tag.clone()),
            },
        ),
        _ => route_conn(
            &policy,
            Target {
                destination: dest,
                tag: None,
            },
        ),
    };
    let status = match admit(&policy, entry, &route, &mut Pending) {
        Ok(_) => "allowed",
        Err(Denied::Lookup) => "lookup",
        Err(Denied::Held(_)) => "held",
        Err(_) => "refused",
    };
    let path = match route.path() {
        Path::Direct => "direct",
        Path::System => "system",
        Path::Pac(_) => "pac",
        Path::Hops(_) | Path::TorViaSystem | Path::TorViaPac(_) => "chain",
        Path::Held(reason) => match reason {
            Held::Newer => "newer",
            Held::Unreadable => "unreadable",
            Held::Paused => "paused",
            Held::Engine => "engine",
            Held::Restart => "restart",
            Held::Unsupported => "unsupported",
        },
    };
    Some(json!({"status":status, "path":path, "proxy":policy.proxy_set()}).to_string())
}

/// Return indices only. Credentials stay with the browser's original ICE servers.
#[wasm_bindgen]
pub fn route_browser_ice(host: &str, port: u16, urls: &str, proxy_on: bool) -> Option<String> {
    if urls.len() > rchat_route::MAX_FILE {
        return None;
    }
    let urls: Vec<&str> = from_str(urls).ok()?;
    let policy = Policy::new(parse_settings(None), Platform::Runtime);
    let route = route_for(
        &policy,
        Target {
            destination: Destination::new(host, port)?,
            tag: None,
        },
    );
    let servers: Vec<_> = urls
        .iter()
        .map(|url| rtc::Server::parse(url, None))
        .collect::<Option<_>>()?;
    let selected = rtc::rtc_for(
        &policy,
        &route,
        &servers,
        rtc::Context::Browser { proxy_on },
        0,
    )
    .ok()?;
    let indices = if selected.relay_only() {
        selected
            .servers()
            .iter()
            .map(|ice| {
                urls.iter()
                    .position(|url| url.eq_ignore_ascii_case(&ice.url))
            })
            .collect::<Option<Vec<_>>>()?
    } else {
        (0..urls.len()).collect()
    };
    Some(json!({"relayOnly":selected.relay_only(), "indices":indices}).to_string())
}
