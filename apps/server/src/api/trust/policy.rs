//! The policy file (`POW_POLICY_FILE`): rules that let a request through, deny it, or weigh
//! on the work its caller is asked for. Read once at start; without a file the built-in rule
//! applies, which only touches pages.

use std::net::IpAddr;

use axum::http::{HeaderMap, Method};
use rchat_pow::policy::{Action, Gate, Policy, Request, Who};

/// A policy and where it came from.
pub struct Loaded {
    pub path: Option<String>,
    pub policy: Policy,
}

impl Loaded {
    /// The policy of `POW_POLICY_FILE`, read and checked: the error names the variable, the file
    /// and the line. `None` when the variable is unset.
    pub fn from_env(path: Option<String>) -> anyhow::Result<Option<Loaded>> {
        let Some(path) = path.map(|p| p.trim().to_string()).filter(|p| !p.is_empty()) else {
            return Ok(None);
        };
        let text = std::fs::read_to_string(&path)
            .map_err(|e| anyhow::anyhow!("POW_POLICY_FILE ({path}): {e}"))?;
        let policy =
            Policy::parse(&text).map_err(|e| anyhow::anyhow!("POW_POLICY_FILE ({path}): {e}"))?;
        Ok(Some(Loaded {
            path: Some(path),
            policy,
        }))
    }

    pub fn builtin() -> Loaded {
        Loaded {
            path: None,
            policy: Policy::builtin(),
        }
    }

    pub fn names(&self) -> Vec<String> {
        self.policy.names().map(str::to_string).collect()
    }
}

/// What the policy says about an API request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Said {
    /// No rule decided: the gate goes on. WEIGH rules act on the work a challenge asks for,
    /// with this weight.
    Weigh(i32),
    /// A CHALLENGE rule matched: the request needs a token whatever the settings say. The
    /// weight of the WEIGH rules before it still acts on the work.
    Challenge(i32),
    /// Let through without a token.
    Allow,
    /// Answer the uniform 404.
    Deny { cut: bool },
}

/// Judges an API request from `remote`, by a caller with or without an account.
pub fn judge(
    loaded: &Loaded,
    method: &Method,
    path: &str,
    headers: &HeaderMap,
    remote: IpAddr,
    account: bool,
) -> Said {
    let pairs: Vec<(&str, &str)> = headers
        .iter()
        .filter_map(|(name, value)| Some((name.as_str(), value.to_str().ok()?)))
        .collect();
    let user_agent = headers
        .get(axum::http::header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let verdict = loaded.policy.eval(&Request {
        gate: Gate::Api(match account {
            true => Who::Account,
            false => Who::Guest,
        }),
        method: method.as_str(),
        path,
        user_agent,
        headers: &pairs,
        remote,
    });
    match verdict.action {
        Some(Action::Allow) => Said::Allow,
        Some(Action::Deny) => Said::Deny { cut: verdict.cut },
        Some(Action::Challenge) => Said::Challenge(verdict.weight),
        Some(Action::Weigh) | None => Said::Weigh(verdict.weight),
    }
}

#[cfg(test)]
mod tests;
