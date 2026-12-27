//! The operator launcher supplies a fixed list of Rust plugins before it runs
//! the CLI. Only that list is process-wide. Each server start gets fresh worker
//! pools, event queues, switches, account keys and gate state.

#![forbid(unsafe_code)]

use std::sync::{Arc, OnceLock, Weak};

use anyhow::{Context, ensure};
use hmac::{Hmac, KeyInit, Mac};
use rchat_server_api::{
    About, AccountRef, BoxFut, Caller, DomainId, Host, MessageDto, PlaceRef, Plugin, PluginKind,
    Refused, Registrar, Setup,
};
#[cfg(feature = "server-plugins")]
use rchat_server_plugin_host::access::Views;
use rchat_server_plugin_host::{Authority, Live, cursor, live};
use rchat_settings::{Kind, Preset, Scope, Setting};
use serde::Serialize;
use sha2::Sha256;

use crate::state::AppState;

#[cfg(feature = "server-plugins")]
pub(crate) mod actions;
mod admin;
#[cfg(feature = "server-plugins")]
pub(crate) mod channels;
#[cfg(feature = "server-plugins")]
pub(crate) mod messages;
mod options;
#[cfg(all(test, feature = "server-plugins"))]
mod tests;

#[cfg(all(test, not(feature = "server-plugins")))]
#[test]
fn stock_build_rejects_installation_before_calling_plugin_code() {
    struct Unexpected;
    impl Plugin for Unexpected {
        fn about(&self) -> About {
            panic!("a stock server must not inspect plugin code")
        }

        fn register(&self, _: &mut Registrar) -> Result<(), Setup> {
            panic!("a stock server must not register plugin handlers")
        }
    }
    assert!(install(&[("unexpected", &Unexpected)]).is_err());
    assert!(disclosure().is_empty());
    assert_eq!(plugin_list(true), "[]");
    assert_eq!(plugin_list(false), "No server plugins compiled in.");
    assert!(switches().next().is_none());
    assert!(AUTHORITY.get().is_none());
}

pub(crate) use admin::{__path_admin_list, __path_admin_switch, admin_list, admin_switch};
pub use admin::{Status, Switch};

type Compiled = (&'static str, &'static dyn Plugin);
static AUTHORITY: OnceLock<Option<Authority>> = OnceLock::new();
static INSTALLED: OnceLock<Vec<Entry>> = OnceLock::new();

fn authority() -> anyhow::Result<&'static Authority> {
    AUTHORITY
        .get_or_init(Authority::claim)
        .as_ref()
        .context("The server plugin host authority was already taken")
}

/// Build facts supplied by the generated launcher, in registration order.
#[derive(Clone, Copy)]
pub struct BuildInfo {
    pub id: &'static str,
    pub version: &'static str,
    pub tier: &'static str,
    pub hash: &'static str,
    pub source: &'static str,
}

/// Everything about a plugin that can appear in the public instance document.
#[derive(Clone, Copy, Debug, Serialize, utoipa::ToSchema)]
#[schema(as = ServerPlugin)]
pub struct Disclosure {
    /// Stable plugin id from the build manifest.
    pub id: &'static str,
    /// Display name declared by the plugin.
    pub name: &'static str,
    /// Version compiled into this server.
    pub version: &'static str,
    /// Compatibility tier declared by the operator.
    pub tier: &'static str,
    /// Whether the plugin provides a feature or an engine.
    pub kind: &'static str,
    /// Build fingerprint of the pinned local source.
    pub hash: &'static str,
}

struct Entry {
    plugin: &'static dyn Plugin,
    about: About,
    build: BuildInfo,
    setting: Setting,
    options: Setting,
}

// Keep the one validated description for both the public listing and the
// host's checks, even if the plugin has mutable static state.
impl Plugin for Entry {
    fn about(&self) -> About {
        self.about.clone()
    }

    fn register(&self, registrar: &mut Registrar) -> Result<(), Setup> {
        self.plugin.register(registrar)
    }
}

impl Entry {
    fn disclosure(&self) -> Disclosure {
        Disclosure {
            id: self.build.id,
            name: self.about.name,
            version: self.build.version,
            tier: self.build.tier,
            kind: match self.about.kind {
                PluginKind::Feature => "feature",
                PluginKind::Engine => "engine",
            },
            hash: self.build.hash,
        }
    }

    fn key(&self) -> &'static str {
        self.setting.key.expect("a plugin switch is a live setting")
    }

    fn options_key(&self) -> &'static str {
        self.options.key.expect("plugin options are a live setting")
    }
}

fn entries() -> &'static [Entry] {
    INSTALLED.get().map_or(&[], Vec::as_slice)
}

pub fn disclosure() -> Vec<Disclosure> {
    entries().iter().map(Entry::disclosure).collect()
}

/// Uses the same public build inventory as discovery. Reading it never opens
/// the database, starts workers or guesses whether a running copy is enabled.
pub(crate) fn plugin_list(json: bool) -> String {
    format_plugins(&disclosure(), json)
}

fn format_plugins(plugins: &[Disclosure], json: bool) -> String {
    if json {
        return serde_json::to_string(plugins).expect("plugin metadata contains only strings");
    }
    if plugins.is_empty() {
        return "No server plugins compiled in.".to_owned();
    }
    plugins
        .iter()
        .map(|p| {
            format!(
                "{}  {}  {}  {}  {}  {}",
                p.id, p.name, p.version, p.tier, p.kind, p.hash
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn switches() -> impl Iterator<Item = &'static Setting> {
    entries()
        .iter()
        .flat_map(|entry| [&entry.setting, &entry.options])
}

/// Register an embedded set. Hand-written launchers without a build manifest
/// leave the unavailable build facts empty. No hash is inferred from a name.
pub fn install(plugins: &[(&'static str, &'static dyn Plugin)]) -> anyhow::Result<()> {
    install_with_metadata(plugins, &[])
}

/// Called once, before configuration is read. There is no runtime discovery.
pub fn install_with_metadata(plugins: &[Compiled], metadata: &[BuildInfo]) -> anyhow::Result<()> {
    ensure!(
        cfg!(feature = "server-plugins"),
        "Build the server with the server-plugins feature"
    );
    ensure!(
        INSTALLED.get().is_none(),
        "Server plugins already installed"
    );
    let set = describe(plugins, metadata)?;
    INSTALLED
        .set(set)
        .map_err(|_| anyhow::anyhow!("Server plugins already installed"))
}

fn describe(plugins: &[Compiled], metadata: &[BuildInfo]) -> anyhow::Result<Vec<Entry>> {
    // Take the seal before invoking even About, including during CLI listing.
    authority()?;
    ensure!(plugins.len() <= 128, "Too many server plugins");
    ensure!(
        metadata.is_empty() || metadata.len() == plugins.len(),
        "Server plugin metadata does not match the compiled set"
    );
    let mut set = Vec::new();
    for (index, &(id, plugin)) in plugins.iter().enumerate() {
        ensure!(
            live::valid_id(id)
                && plugins[..index]
                    .iter()
                    .all(|&(other, _)| other != id && !live::overlaps(id, other)),
            "Invalid or conflicting server plugin id at position {}",
            index + 1
        );
        let build = match metadata.get(index) {
            Some(build) => {
                ensure!(
                    build.id == id
                        && matches!(build.tier, "stable" | "unstable" | "internal")
                        && !build.version.is_empty()
                        && build.version.len() <= 128
                        && build
                            .version
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b".-+".contains(&b))
                        && build.hash.len() == 64
                        && build.hash.bytes().all(|b| b.is_ascii_hexdigit()),
                    "Invalid build metadata for server plugin {id}"
                );
                *build
            }
            None => BuildInfo {
                id,
                version: "",
                tier: "",
                hash: "",
                source: "",
            },
        };
        let about = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| plugin.about()))
            .map_err(|_| anyhow::anyhow!("Server plugin {id} panicked while describing itself"))?;
        let plain = |s: &str, max| {
            !s.is_empty() && s.len() <= max && s.bytes().all(|b| (32..=126).contains(&b))
        };
        ensure!(
            plain(about.name, 80) && plain(about.description, 500),
            "Invalid description for server plugin {id}"
        );
        // Control names live for the process, just like the built-in settings.
        // They are made once for each validated, compiled id.
        let setting = Setting {
            env: format!("PLUGIN_{}", id.to_ascii_uppercase()).leak(),
            key: Some(format!("plugin.{id}").leak()),
            kind: Kind::Switch,
            default: Preset::On,
            scope: Scope::Live,
            public: false,
            security: true,
        };
        set.push(Entry {
            plugin,
            about,
            build,
            setting,
            options: options::control(id),
        });
    }
    Ok(set)
}

pub(crate) struct Runtime {
    entries: &'static [Entry],
    live: Arc<Live>,
    host: Arc<MessageHost>,
    #[cfg(feature = "server-plugins")]
    views: Arc<Views>,
    #[cfg(feature = "server-plugins")]
    pending: Arc<tokio::sync::Semaphore>,
    changes: tokio::sync::Mutex<()>,
}

pub(crate) async fn start(state: &AppState) -> anyhow::Result<Option<Arc<Runtime>>> {
    if entries().is_empty() {
        return Ok(None);
    }
    Runtime::start(state, entries()).await.map(Some)
}

pub(crate) fn started(state: &AppState) {
    if let Some(runtime) = &state.server_plugins {
        runtime.live.started();
    }
}

pub(crate) fn stopping(
    state: &AppState,
    grace: Option<std::time::Duration>,
) -> impl Future<Output = ()> + use<> {
    let pending = state
        .server_plugins
        .as_ref()
        .map(|p| p.live.stopping(grace));
    async move {
        if let Some(stop) = pending {
            stop.await;
        }
    }
}

/// A successful file apply and the supervisor use the same validated snapshot.
pub(crate) async fn reloaded(state: &AppState) {
    if let Some(runtime) = &state.server_plugins
        && let Err(error) = runtime.refresh(&state.db).await
    {
        tracing::warn!("Could not refresh plugin controls: {error}");
    }
}

/// Exercise the same registration and worker startup as a running server in
/// the generated launcher's test process. No accounts or requests exist here.
#[cfg(feature = "server-plugins")]
pub fn check_installed() -> anyhow::Result<()> {
    let entries = INSTALLED
        .get()
        .context("Install server plugins before checking them")?;
    register(entries, [0; 32])?;
    Ok(())
}

fn register(
    entries: &'static [Entry],
    account_key: [u8; 32],
) -> anyhow::Result<(Arc<Live>, Arc<MessageHost>)> {
    let authority = authority()?;
    let plugins: Vec<Compiled> = entries
        .iter()
        .map(|e| (e.build.id, e as &dyn Plugin))
        .collect();
    let host = Arc::new(MessageHost {
        seal: authority.seal(),
        account_key,
        live: OnceLock::new(),
        options: Default::default(),
    });
    let live = authority
        .start(&plugins, host.clone())
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    host.live.set(Arc::downgrade(&live)).expect("new host");
    Ok((live, host))
}

impl Runtime {
    async fn start(state: &AppState, entries: &'static [Entry]) -> anyhow::Result<Arc<Self>> {
        let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(
            state.instance.p2p_secret.expose().as_bytes(),
        )
        .expect("HMAC accepts keys of any length");
        mac.update(b"rchat-server-plugin-account-keys-v1");
        let (live, host) = register(entries, mac.finalize().into_bytes().into())?;
        let runtime = Arc::new(Self {
            // A write checks one authorized target. Never cache its partial view
            // as the complete set of channels the member can see.
            #[cfg(feature = "server-plugins")]
            views: Views::with_capacity(live.clone(), 0),
            #[cfg(feature = "server-plugins")]
            pending: Arc::new(tokio::sync::Semaphore::new(256)),
            live,
            host,
            entries,
            changes: tokio::sync::Mutex::new(()),
        });
        runtime.refresh(&state.db).await?;
        Ok(runtime)
    }
}

/// Only server-issued message DTOs and the plugin's own options are available
/// to these handlers. No database, general setting lookup, grant or raw key
/// crosses the boundary.
struct MessageHost {
    seal: &'static rchat_server_api::Seal,
    account_key: [u8; 32],
    live: OnceLock<Weak<Live>>,
    options: std::sync::RwLock<options::Options>,
}

impl MessageHost {
    fn live(&self) -> Option<Arc<Live>> {
        self.live.get().and_then(Weak::upgrade)
    }
}

impl Host for MessageHost {
    fn setting(&self, plugin: &str, key: &str) -> Option<String> {
        self.option(plugin, key, None, None)
    }

    fn domain_setting(&self, plugin: &str, domain: DomainId, key: &str) -> Option<String> {
        self.option(plugin, key, Some(domain.id()), None)
    }

    fn request_setting(&self, plugin: &str, viewer: &Caller, key: &str) -> Option<String> {
        let account = viewer.account().filter(|_| !viewer.guest());
        self.option(plugin, key, Some(viewer.domain().id()), account)
    }

    fn server_setting(&self, _: &str, _: &str, _: &str) -> Option<String> {
        None
    }

    fn recent_messages(
        &self,
        _: &'static str,
        _: Caller,
        _: PlaceRef,
        _: usize,
    ) -> BoxFut<Option<Vec<MessageDto>>> {
        Box::pin(async { None })
    }

    fn emit(
        &self,
        _: &'static str,
        _: Caller,
        _: PlaceRef,
        _: &str,
        _: &str,
    ) -> Result<(), Refused> {
        Err(Refused::Denied)
    }

    fn act_send(
        &self,
        _: &'static str,
        _: Caller,
        _: PlaceRef,
        _: String,
    ) -> BoxFut<Result<MessageDto, Refused>> {
        Box::pin(async { Err(Refused::Denied) })
    }

    fn access_changed(&self, _: &str, _: &str) {
        if let Some(live) = self.live() {
            live.bump();
        }
    }

    fn account_key(&self, plugin: &str, account: &AccountRef) -> String {
        cursor::account_key(&self.account_key, plugin, account.uid(self.seal))
    }

    fn misused(&self, plugin: &str, what: &str) {
        if let Some(live) = self.live() {
            live.strike_by(plugin, what);
        }
    }
}
