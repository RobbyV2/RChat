//! Isolated execution, hook chains and access decisions for compiled-in plugins.

// Catching a plugin's panic needs unwinding. Whatever sets the profile (the manifest,
// `CARGO_PROFILE_RELEASE_PANIC`, `-C panic=abort` in RUSTFLAGS), this stops the build.
#[cfg(not(panic = "unwind"))]
compile_error!("server plugins need panic = \"unwind\": a plugin's panic would end the server");

pub mod access;
mod catch;
mod chain;
pub mod cursor;
pub mod engines;
mod events;
mod exec;
pub mod live;
pub mod ops;
pub mod rollout;

pub use catch::Clock;
pub use live::{Live, StartError};

use std::sync::OnceLock;

use rchat_server_api::{Refusal, Seal};

/// The host's seal, taken once per process before any plugin code runs and kept for every
/// start in the process (the desktop app restarts its own server in process; conformance
/// starts two).
pub(crate) fn host_seal() -> &'static Seal {
    static HOST: OnceLock<&'static Seal> = OnceLock::new();
    HOST.get_or_init(|| {
        #[allow(deprecated)]
        rchat_server_api::seal::take_seal().expect("the host takes the seal before any plugin")
    })
}

/// Held privately by the embedding server, across in-process restarts. Only
/// the first caller can claim it. Plugins receive a Ctx and no host authority.
pub struct Authority(&'static Seal);

impl Authority {
    pub fn claim() -> Option<Self> {
        static CLAIMED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if CLAIMED.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return None;
        }
        Some(Self(host_seal()))
    }

    pub fn seal(&self) -> &'static Seal {
        self.0
    }

    /// The operator's compiled set. A stock server has no call to this method.
    pub fn start(
        &self,
        plugins: &[(&'static str, &'static dyn rchat_server_api::Plugin)],
        host: std::sync::Arc<dyn rchat_server_api::Host>,
    ) -> Result<std::sync::Arc<Live>, StartError> {
        Live::start(plugins, host).map(std::sync::Arc::new)
    }

    /// The operator's allowlist comes from the build configuration. A
    /// manifest's own claim that its engine is local carries no authority.
    pub fn start_configured(
        &self,
        plugins: &[(&'static str, &'static dyn rchat_server_api::Plugin)],
        host: std::sync::Arc<dyn rchat_server_api::Host>,
        local_engines: &[&str],
        stored_ids: &[&str],
    ) -> Result<std::sync::Arc<Live>, StartError> {
        Live::start_set(
            plugins,
            host,
            live::Run::Pools { workers: 2 },
            local_engines,
            stored_ids,
        )
        .map(std::sync::Arc::new)
    }
}

/// An API answer as bytes on the wire: status and JSON body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApiError {
    pub status: u16,
    pub message: String,
    pub body: String,
}

impl ApiError {
    fn cannot_react() -> Self {
        let message = "No permission to react in this channel";
        Self {
            status: 403,
            message: message.into(),
            body: serde_json::json!({
                "error": message,
                "reason": { "kind": "perm", "control": "AddReactions" }
            })
            .to_string(),
        }
    }

    fn cannot_send() -> Self {
        let message = "No permission to send in this channel";
        Self {
            status: 403,
            message: message.into(),
            body: serde_json::json!({
                "error": message,
                "reason": { "kind": "perm", "control": "SendMessages" }
            })
            .to_string(),
        }
    }

    fn failed() -> Self {
        ApiError {
            status: 500,
            message: "The request could not be completed.".into(),
            body: r#"{"error":"The request could not be completed."}"#.into(),
        }
    }

    /// The gate's uniform denial. Only the host makes it.
    pub fn not_found() -> ApiError {
        ApiError {
            status: 404,
            message: "Not found".into(),
            body: r#"{"error":"Not found"}"#.into(),
        }
    }

    /// What an API path with no route answers (`route_builder.rs` `outside_api`): a bare
    /// 404. An off plugin's routes, and every denial on a plugin route, answer this.
    pub fn unknown_path() -> ApiError {
        ApiError {
            status: 404,
            message: String::new(),
            body: String::new(),
        }
    }

    pub fn bad(message: &str) -> ApiError {
        ApiError {
            status: 400,
            message: message.into(),
            body: serde_json::json!({ "error": message, "reason": { "kind": "invalid" } })
                .to_string(),
        }
    }

    /// A plugin's refusal: reason kind `rule`, control the plugin's switch.
    pub fn rule(plugin: &str, r: &Refusal) -> ApiError {
        ApiError {
            status: r.status(),
            message: r.message().into(),
            body: serde_json::json!({
                "error": r.message(),
                "reason": { "kind": "rule", "control": format!("plugin.{plugin}") }
            })
            .to_string(),
        }
    }

    /// A plugin route that didn't answer in time or failed: the host's own text.
    pub fn route_unavailable(plugin: &str) -> ApiError {
        let message = "This feature isn't answering. Try again later.";
        ApiError {
            status: 503,
            message: message.into(),
            body: serde_json::json!({
                "error": message,
                "reason": { "kind": "unavailable", "control": format!("plugin.{plugin}") }
            })
            .to_string(),
        }
    }

    /// A check that fails closed (`OnFail::Refuse`) failed: the host's own text.
    pub fn unavailable(plugin: &str) -> ApiError {
        let message = "A check this site added isn't answering. Try again later.";
        ApiError {
            status: 503,
            message: message.into(),
            body: serde_json::json!({
                "error": message,
                "reason": { "kind": "unavailable", "control": format!("plugin.{plugin}") }
            })
            .to_string(),
        }
    }
}

#[cfg(test)]
mod tests;
