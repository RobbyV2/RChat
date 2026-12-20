use std::num::NonZeroU16;

use rchat_netguard::Host;
use serde::{Deserialize, Serialize};
use url::Url;

use super::{Engine, Held};

pub const MAX_FILE: usize = 64 * 1024;
pub const MAX_RULES: usize = 64;

#[derive(Clone, PartialEq, Eq, Hash)]
pub enum Tag {
    Account(String),
    Identity(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Http,
    Socks4a,
    Socks5,
    Shadowsocks,
    Tor,
    I2p,
}

pub const CHAINS: &[(Kind, Kind)] = &[
    (Kind::Http, Kind::Socks5),
    (Kind::Socks5, Kind::Http),
    (Kind::Http, Kind::Tor),
    (Kind::Socks5, Kind::Tor),
    (Kind::Shadowsocks, Kind::Tor),
    (Kind::Socks5, Kind::I2p),
    (Kind::Http, Kind::I2p),
];

#[derive(Clone, PartialEq, Eq)]
pub enum Protocol {
    Http { tls: bool },
    Socks4a,
    Socks5 { remote_dns: bool },
    Shadowsocks { method: String },
}

#[derive(Clone, PartialEq, Eq)]
pub enum Hop {
    External {
        id: String,
        protocol: Protocol,
        host: Host,
        port: NonZeroU16,
        user: Option<String>,
    },
    Engine {
        id: String,
        engine: Engine,
    },
}

impl Hop {
    pub fn kind(&self) -> Kind {
        match self {
            Self::Engine {
                engine: Engine::Tor,
                ..
            } => Kind::Tor,
            Self::Engine {
                engine: Engine::I2p,
                ..
            } => Kind::I2p,
            Self::External { protocol, .. } => match protocol {
                Protocol::Http { .. } => Kind::Http,
                Protocol::Socks4a => Kind::Socks4a,
                Protocol::Socks5 { .. } => Kind::Socks5,
                Protocol::Shadowsocks { .. } => Kind::Shadowsocks,
            },
        }
    }

    pub fn id(&self) -> &str {
        match self {
            Self::Engine { id, .. } | Self::External { id, .. } => id,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) enum Mode {
    Direct,
    Chain,
    System,
    Pac(Url),
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Rule {
    pub host: Option<Host>,
    pub suffix: bool,
    pub tag: Option<Tag>,
    pub mode: Mode,
}

impl Rule {
    pub fn score(&self, target: &Host, tag: Option<&Tag>) -> Option<(bool, usize)> {
        if self.tag.is_some() && self.tag.as_ref() != tag {
            return None;
        }
        let score = match &self.host {
            None => 0,
            Some(h)
                if self.suffix
                    && target.literal().is_none()
                    && (target == h
                        || target
                            .as_str()
                            .strip_suffix(h.as_str())
                            .is_some_and(|prefix| prefix.ends_with('.'))) =>
            {
                h.as_str().len()
            }
            Some(h) if target == h => usize::MAX,
            Some(_) => return None,
        };
        Some((self.tag.is_some(), score))
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Settings {
    pub(crate) mode: Mode,
    pub(crate) chain: Vec<Hop>,
    pub(crate) rules: Vec<Rule>,
    pub(crate) paused: bool,
    pub(crate) previews: bool,
}

impl Settings {
    pub(crate) fn uses_chain(&self) -> bool {
        self.mode == Mode::Chain || self.rules.iter().any(|r| r.mode == Mode::Chain)
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Stored(pub(crate) Result<Settings, Held>);

impl Stored {
    pub fn error(&self) -> Option<Held> {
        self.0.as_ref().err().copied()
    }

    pub fn chain(&self) -> &[Hop] {
        self.0
            .as_ref()
            .map_or(&[], |settings| settings.chain.as_slice())
    }

    pub fn previews_through_proxy(&self) -> bool {
        self.0.as_ref().is_ok_and(|s| s.previews)
    }

    pub fn paused(&self) -> bool {
        self.0.as_ref().is_ok_and(|s| s.paused)
    }
}

#[derive(Deserialize, Serialize)]
struct Raw {
    v: u64,
    mode: String,
    chain: Vec<RawHop>,
    pac: Option<String>,
    #[serde(default)]
    rules: Vec<RawRule>,
    #[serde(default)]
    paused: bool,
    #[serde(default, rename = "previewsThroughProxy")]
    previews: bool,
}

#[derive(Deserialize, Serialize)]
struct RawHop {
    id: String,
    kind: String,
    host: Option<String>,
    port: Option<NonZeroU16>,
    user: Option<String>,
    tls: Option<bool>,
    #[serde(rename = "remoteDns", alias = "remote_dns")]
    remote_dns: Option<bool>,
    method: Option<String>,
}

fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[derive(Deserialize, Serialize)]
struct RawRule {
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    host: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    tag: Option<RawTag>,
    #[serde(rename = "use")]
    use_: String,
}

#[derive(Deserialize, Serialize)]
struct RawTag {
    kind: String,
    id: String,
}

impl RawHop {
    fn parse(self) -> Result<Hop, Held> {
        let Self {
            id,
            kind,
            host,
            port,
            user,
            tls,
            remote_dns,
            method,
        } = self;
        if !(8..=32).contains(&id.len())
            || !id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            || user
                .as_ref()
                .is_some_and(|u| u.len() > 255 || u.chars().any(char::is_control))
        {
            return Err(Held::Unreadable);
        }
        let protocol = match kind.as_str() {
            "tor" => {
                return Ok(Hop::Engine {
                    id,
                    engine: Engine::Tor,
                });
            }
            "i2p" => {
                return Ok(Hop::Engine {
                    id,
                    engine: Engine::I2p,
                });
            }
            "http" => Protocol::Http {
                tls: tls.ok_or(Held::Unreadable)?,
            },
            "socks4a" => Protocol::Socks4a,
            "socks5" => Protocol::Socks5 {
                remote_dns: remote_dns.unwrap_or(true),
            },
            "shadowsocks" => {
                let method = method.ok_or(Held::Unreadable)?;
                if !matches!(
                    method.as_str(),
                    "2022-blake3-aes-128-gcm"
                        | "2022-blake3-aes-256-gcm"
                        | "2022-blake3-chacha20-poly1305"
                        | "aes-256-gcm"
                        | "chacha20-ietf-poly1305"
                ) {
                    return Err(Held::Unreadable);
                }
                Protocol::Shadowsocks { method }
            }
            _ => return Err(Held::Newer),
        };
        let host = host
            .as_deref()
            .and_then(Host::parse)
            .ok_or(Held::Unreadable)?;
        if super::hidden(&host).is_some() {
            return Err(Held::Unreadable);
        }
        Ok(Hop::External {
            id,
            protocol,
            host,
            port: port.ok_or(Held::Unreadable)?,
            user,
        })
    }
}

fn mode(raw: &str, chain: &[Hop]) -> Result<Mode, Held> {
    match raw {
        "direct" => Ok(Mode::Direct),
        "system" => Ok(Mode::System),
        "chain" if chain.is_empty() => Err(Held::Unreadable),
        "chain" => Ok(Mode::Chain),
        _ => Err(Held::Newer),
    }
}

impl RawRule {
    fn parse(self, chain: &[Hop]) -> Result<Rule, Held> {
        let mode = mode(&self.use_, chain)?;
        let (host, suffix) = match self.host {
            Some(name) => {
                let suffix = name.starts_with('.');
                let host =
                    Host::parse(name.strip_prefix('.').unwrap_or(&name)).ok_or(Held::Unreadable)?;
                if suffix && host.literal().is_some() {
                    return Err(Held::Unreadable);
                }
                (Some(host), suffix)
            }
            None => (None, false),
        };
        let tag = match self.tag {
            Some(RawTag { kind, id }) => {
                if id.is_empty() || id.len() > 256 || id.chars().any(char::is_control) {
                    return Err(Held::Unreadable);
                }
                Some(match kind.as_str() {
                    "account" => Tag::Account(id),
                    "identity" => Tag::Identity(id),
                    _ => return Err(Held::Newer),
                })
            }
            None if host.is_none() => return Err(Held::Unreadable),
            None => None,
        };
        Ok(Rule {
            host,
            suffix,
            tag,
            mode,
        })
    }
}

fn parse(raw: &[u8]) -> Result<Settings, Held> {
    if raw.len() > MAX_FILE {
        return Err(Held::Unreadable);
    }
    let Raw {
        v,
        mode: choice,
        chain,
        pac,
        rules,
        paused,
        previews,
    } = serde_json::from_slice(raw).map_err(|_| {
        #[derive(Deserialize)]
        struct Version {
            v: u64,
        }
        if serde_json::from_slice::<Version>(raw).is_ok_and(|version| version.v > 1) {
            Held::Newer
        } else {
            Held::Unreadable
        }
    })?;
    if v > 1 {
        return Err(Held::Newer);
    }
    if v != 1 || chain.len() > 2 || rules.len() > MAX_RULES {
        return Err(Held::Unreadable);
    }
    let chain = chain
        .into_iter()
        .map(RawHop::parse)
        .collect::<Result<Vec<_>, _>>()?;
    if let [a, b] = chain.as_slice()
        && (a.id() == b.id() || !CHAINS.contains(&(a.kind(), b.kind())))
    {
        return Err(Held::Unreadable);
    }
    let mode = if choice == "pac" {
        let text = pac.ok_or(Held::Unreadable)?;
        let url = Url::parse(&text).map_err(|_| Held::Unreadable)?;
        if text.len() > 4096
            || text.chars().any(|c| c.is_control() || c.is_whitespace())
            || !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
            || url.port() == Some(0)
            || url.fragment().is_some()
            || url
                .host_str()
                .and_then(Host::parse)
                .is_none_or(|h| super::hidden(&h).is_some())
        {
            return Err(Held::Unreadable);
        }
        Mode::Pac(url)
    } else {
        mode(&choice, &chain)?
    };
    let rules = rules
        .into_iter()
        .map(|r| r.parse(&chain))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Settings {
        mode,
        chain,
        rules,
        paused,
        previews,
    })
}

/// Encode the fields understood by this version. Unknown fields provided by a
/// page (including credentials) never reach the settings file or a later page.
pub fn settings_bytes(raw: Option<&[u8]>, paused: Option<bool>) -> Result<Vec<u8>, Held> {
    let bytes = raw.unwrap_or(br#"{"v":1,"mode":"direct","chain":[]}"#);
    parse(bytes)?;
    let mut fields: Raw = serde_json::from_slice(bytes).map_err(|_| Held::Unreadable)?;
    if let Some(paused) = paused {
        fields.paused = paused;
    }
    let result = serde_json::to_vec(&fields).map_err(|_| Held::Unreadable)?;
    parse(&result)?;
    Ok(result)
}

pub fn parse_settings(raw: Option<&[u8]>) -> Stored {
    Stored(match raw {
        None => Ok(Settings {
            mode: Mode::Direct,
            chain: vec![],
            rules: vec![],
            paused: false,
            previews: false,
        }),
        Some(bytes) => parse(bytes),
    })
}
