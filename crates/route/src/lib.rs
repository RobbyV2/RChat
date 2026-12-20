#![forbid(unsafe_code)]

mod admission;
pub mod rtc;
mod settings;

use std::num::NonZeroU16;

pub use admission::{Admitted, Denied, Entry, admit, admit_auto_direct};
pub use rchat_netguard as guard;
use rchat_netguard::{Destination, Host};
pub use settings::{
    CHAINS, Hop, Kind, MAX_FILE, MAX_RULES, Protocol, Stored, Tag, parse_settings, settings_bytes,
};
use settings::{Mode, Settings};
use url::Url;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Engine {
    Tor,
    I2p,
}

#[derive(Clone, Copy, Default)]
pub struct Engines {
    pub tor: bool,
    pub i2p: bool,
}

impl Engines {
    fn has(self, engine: Engine) -> bool {
        match engine {
            Engine::Tor => self.tor,
            Engine::I2p => self.i2p,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Held {
    Unreadable,
    Newer,
    Paused,
    Restart,
    Engine,
    Unsupported,
}

#[derive(Clone, PartialEq, Eq)]
pub enum TorLast {
    Off,
    All,
    Tags(Vec<Tag>),
}

impl TorLast {
    fn covers(&self, tag: Option<&Tag>) -> bool {
        match self {
            Self::Off => false,
            Self::All => true,
            Self::Tags(tags) => tag.is_some_and(|t| tags.contains(t)),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Windows { launch_proxied: bool },
    Runtime,
    SystemOnly,
}

#[derive(Clone)]
pub struct Policy {
    pub stored: Stored,
    pub tor_last: TorLast,
    pub platform: Platform,
    pub engines: Engines,
}

impl Policy {
    pub fn new(stored: Stored, platform: Platform) -> Self {
        Self {
            stored,
            platform,
            tor_last: TorLast::Off,
            engines: Engines::default(),
        }
    }

    pub fn proxy_set(&self) -> bool {
        self.tor_last != TorLast::Off
            || match &self.stored.0 {
                Err(_) => true,
                Ok(s) => {
                    s.paused
                        || s.mode != Mode::Direct
                        || s.rules.iter().any(|rule| rule.mode != Mode::Direct)
                }
            }
    }

    pub fn held(&self) -> Option<Held> {
        self.active().err()
    }

    fn active(&self) -> Result<&Settings, Held> {
        if self.platform
            == (Platform::Windows {
                launch_proxied: false,
            })
            && self.proxy_set()
        {
            return Err(Held::Restart);
        }
        let s = self.stored.0.as_ref().map_err(|reason| *reason)?;
        if s.paused {
            return Err(Held::Paused);
        }
        if self.platform == Platform::SystemOnly
            && self.proxy_set()
            && (self.tor_last != TorLast::Off
                || s.mode != Mode::System
                || s.rules.iter().any(|r| r.mode != Mode::System))
        {
            return Err(Held::Unsupported);
        }
        Ok(s)
    }

    pub fn webview(&self, port: NonZeroU16) -> Webview {
        if let Err(reason) = self.active() {
            return Webview::Hold(reason);
        }
        match self.platform {
            Platform::SystemOnly if self.proxy_set() => Webview::System,
            Platform::Windows {
                launch_proxied: true,
            } => Webview::Forward(port),
            _ if self.proxy_set() => Webview::Forward(port),
            _ => Webview::Unchanged,
        }
    }

    pub fn windows_launch_flags(&self, port: NonZeroU16) -> Vec<String> {
        if self.proxy_set() {
            vec![
                format!("--proxy-server=http://127.0.0.1:{port}"),
                "--force-webrtc-ip-handling-policy=disable_non_proxied_udp".into(),
            ]
        } else {
            vec![]
        }
    }
}

pub const WEBVIEW_BYPASS: &[&str] = &["localhost", "127.0.0.1", "::1"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Webview {
    Unchanged,
    Hold(Held),
    System,
    Forward(NonZeroU16),
}

#[derive(Clone, PartialEq, Eq)]
pub enum Path {
    Direct,
    System,
    Pac(Url),
    Hops(Vec<Hop>),
    TorViaSystem,
    TorViaPac(Url),
    Held(Held),
}

#[derive(Clone, PartialEq, Eq)]
pub struct Target {
    pub destination: Destination,
    pub tag: Option<Tag>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Made {
    Connection,
    Page,
    Hidden,
    Tor,
    Engine(Engine),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    Default,
    Host,
    Tag,
    TagHost,
    Loopback,
    Engine,
    Hidden,
    Tor,
}

#[derive(Clone, PartialEq, Eq)]
pub enum Isolation<'a> {
    Host(&'a Host),
    Tag(&'a Tag),
    Engine(Engine),
}

#[derive(Clone, PartialEq, Eq)]
pub struct Route {
    target: Target,
    made: Made,
    path: Path,
    why: Why,
    named: bool,
}

impl Route {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn why(&self) -> Why {
        self.why
    }

    pub fn held(&self) -> Option<Held> {
        match self.path {
            Path::Held(reason) => Some(reason),
            _ => None,
        }
    }

    pub fn udp(&self) -> bool {
        matches!(self.path, Path::Direct)
    }

    pub fn isolation(&self) -> Isolation<'_> {
        match self.made {
            Made::Engine(engine) => Isolation::Engine(engine),
            _ => match &self.target.tag {
                Some(tag) => Isolation::Tag(tag),
                None => Isolation::Host(self.target.destination.host()),
            },
        }
    }

    pub fn target(&self) -> &Target {
        &self.target
    }

    pub fn remake(&self, policy: &Policy) -> Self {
        make(policy, self.target.clone(), self.made)
    }
}

fn hidden(host: &Host) -> Option<Engine> {
    let name = host.as_str();
    if name == "onion" || name.ends_with(".onion") {
        Some(Engine::Tor)
    } else if name == "i2p" || name.ends_with(".i2p") {
        Some(Engine::I2p)
    } else {
        None
    }
}

fn before_engine(s: &Settings) -> Path {
    if s.uses_chain() {
        let hops: Vec<_> = s
            .chain
            .iter()
            .take_while(|h| matches!(h, Hop::External { .. }))
            .cloned()
            .collect();
        if !hops.is_empty() {
            return Path::Hops(hops);
        }
    }
    match &s.mode {
        Mode::System => Path::System,
        Mode::Pac(url) => Path::Pac(url.clone()),
        Mode::Direct | Mode::Chain => Path::Direct,
    }
}

fn engine_hop(engine: Engine) -> Hop {
    let id = match engine {
        Engine::Tor => "enginetorx",
        Engine::I2p => "enginei2px",
    };
    Hop::Engine {
        id: id.into(),
        engine,
    }
}

fn tor_last(s: &Settings, engines: Engines) -> Path {
    if !engines.tor {
        return Path::Held(Held::Engine);
    }
    let tor = engine_hop(Engine::Tor);
    match before_engine(s) {
        Path::System => Path::TorViaSystem,
        Path::Pac(url) => Path::TorViaPac(url),
        Path::Hops(mut hops) => {
            hops.push(tor);
            Path::Hops(hops)
        }
        Path::Direct => Path::Hops(vec![tor]),
        Path::Held(_) | Path::TorViaSystem | Path::TorViaPac(_) => Path::Held(Held::Engine),
    }
}

fn choose(s: &Settings, mode: &Mode, engines: Engines) -> Path {
    match mode {
        Mode::Direct => Path::Direct,
        Mode::System => Path::System,
        Mode::Pac(url) => Path::Pac(url.clone()),
        Mode::Chain
            if s.chain.iter().any(|h| match h {
                Hop::Engine { engine, .. } => !engines.has(*engine),
                Hop::External { .. } => false,
            }) =>
        {
            Path::Held(Held::Engine)
        }
        Mode::Chain => Path::Hops(s.chain.clone()),
    }
}

fn make(p: &Policy, target: Target, made: Made) -> Route {
    let host = target.destination.host();
    let tag = target.tag.as_ref();
    let mut named = false;
    let (path, why) = if host.loopback() {
        (Path::Direct, Why::Loopback)
    } else {
        match p.active() {
            Err(reason) => (Path::Held(reason), Why::Default),
            Ok(s) if matches!(made, Made::Engine(_)) => (before_engine(s), Why::Engine),
            Ok(s) => {
                let rule = s
                    .rules
                    .iter()
                    .rev()
                    .filter_map(|r| r.score(host, tag).map(|score| (score, r)))
                    .max_by_key(|(score, _)| *score)
                    .map(|(_, r)| r);
                named = rule.is_some_and(|r| r.host.as_ref() == Some(host));
                if let Some(engine) = hidden(host) {
                    let path = if p.engines.has(engine) {
                        Path::Hops(vec![engine_hop(engine)])
                    } else {
                        Path::Held(Held::Engine)
                    };
                    (path, Why::Hidden)
                } else if made == Made::Hidden {
                    (Path::Held(Held::Engine), Why::Hidden)
                } else if made == Made::Tor || p.tor_last.covers(tag) {
                    (tor_last(s, p.engines), Why::Tor)
                } else {
                    let (mode, why) = match rule {
                        Some(r) if r.tag.is_none() => (&r.mode, Why::Host),
                        Some(r) if r.host.is_none() => (&r.mode, Why::Tag),
                        Some(r) => (&r.mode, Why::TagHost),
                        None => (&s.mode, Why::Default),
                    };
                    (choose(s, mode, p.engines), why)
                }
            }
        }
    };
    Route {
        target,
        made,
        path,
        why,
        named,
    }
}

pub fn route_conn(policy: &Policy, target: Target) -> Route {
    make(policy, target, Made::Connection)
}

pub fn route_for(policy: &Policy, target: Target) -> Route {
    make(policy, target, Made::Page)
}

pub fn route_for_hidden(policy: &Policy, target: Target) -> Route {
    make(policy, target, Made::Hidden)
}

pub fn route_for_tor(policy: &Policy, target: Target) -> Route {
    make(policy, target, Made::Tor)
}

pub fn route_for_engine(policy: &Policy, engine: Engine, destination: Destination) -> Route {
    make(
        policy,
        Target {
            destination,
            tag: None,
        },
        Made::Engine(engine),
    )
}

pub struct Rerouted {
    pub close: Vec<u64>,
    pub close_page: bool,
    pub restart: bool,
    pub reload_webview: bool,
}

pub fn reroute(old: &Policy, next: &Policy, open: &[(u64, Route)]) -> Rerouted {
    let paused = next.stored.paused() && !old.stored.paused();
    let enabled = !old.proxy_set() && next.proxy_set();
    let changed = next.proxy_set() != old.proxy_set();
    let windows = matches!(next.platform, Platform::Windows { .. });
    let restart = windows && (enabled || paused || next.active().err() == Some(Held::Restart));
    let close = open
        .iter()
        .filter_map(|(id, route)| {
            let updated = route.remake(next);
            (paused
                || updated.held().is_some()
                || updated.path != route.path
                || (route.named && !updated.named && route.target.destination.host().blocked()))
            .then_some(*id)
        })
        .collect();
    Rerouted {
        close,
        close_page: enabled
            || paused
            || restart
            || next.active().is_err()
            || old.tor_last != next.tor_last,
        restart,
        reload_webview: changed && !windows,
    }
}
