//! Response fields use the same secrecy rule as arguments, including nested data.
//! Unclassified secrets cause the whole answer to be withheld. This also catches a
//! secret echoed as a second, apparently public field of the same response.

use std::collections::BTreeSet;
use std::fmt;

use serde_json::{Value, json};
use zeroize::{Zeroize, Zeroizing};

use crate::{Exit, clean, exit_for};

mod format;
mod sink;
pub use format::Format;
pub use sink::Sink;

const MAX_RESPONSE: usize = 8 * 1024 * 1024;
const WITHHELD: &str = r#"{"value":null,"withheld":true}"#;

/// The body of an error may contain a second-factor handle or echo a submitted secret.
/// Give scripts the typed reason and retry information without printing that body.
pub fn api_error(error: &rchat_client::Error) -> (Exit, String) {
    use rchat_client::{Error, ReasonKind};
    let mut reply = json!({"ok": false, "error": error.to_string()});
    let exit = match error {
        Error::Api(refusal) => {
            let status = refusal.api.status;
            reply["status"] = status.into();
            if status != 404 {
                let mut reason = Value::Null;
                if let Some(fields) = &refusal.api.body.reason {
                    reason = json!({"kind": fields.kind});
                    for (key, value) in [("field", &fields.field), ("control", &fields.control)] {
                        if let Some(value) = value
                            && public_identifier(value)
                        {
                            reason[key] = json!(value);
                        }
                    }
                    if let Some(delay) = fields.retry_after {
                        reason["retry_after"] = delay.into();
                    }
                    if let Some(until) = fields.until {
                        reason["until"] = until.into();
                    }
                } else if let Some(kind) = &refusal.kind {
                    match kind {
                        ReasonKind::Known(kind) => reason = json!({"kind": kind}),
                        ReasonKind::Other(name) if public_identifier(name) => {
                            reason = json!({"kind": name})
                        }
                        _ => {}
                    }
                }
                if !reason.is_null() {
                    reply["reason"] = reason;
                }
            }
            let kind = reply["reason"]["kind"].as_str();
            let message = match kind {
                Some("off_site") => Some("This site has turned this feature off."),
                Some("off_account") => Some("This feature is turned off for your account."),
                Some("off_server") => Some("This server has turned this feature off."),
                Some("limit") => Some("You have reached a limit."),
                Some("capacity") => Some("This site is at capacity. Try again later."),
                Some("invalid") => Some("Check the request values."),
                Some("rate") => Some("Too many requests. Try again later."),
                Some("sign_in") => Some("Sign in again."),
                Some("conflict") => Some("The selection changed. Review it and try again."),
                Some("unavailable") => Some("The service is unavailable. Try again later."),
                _ => None,
            };
            let exit = exit_for(status, kind);
            if let Some(text) = message {
                reply["error"] = text.into();
            }
            exit
        }
        Error::Origin | Error::Path | Error::Proxy | Error::Encode => Exit::Usage,
        Error::Transport => Exit::Unreachable,
        Error::Credential => Exit::SignIn,
        Error::Encrypted => Exit::Refused,
        Error::TooLarge => Exit::Limit,
        _ => Exit::Error,
    };
    reply["exit"] = (exit as u8).into();
    (exit, clean::json(&reply))
}

fn public_identifier(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(&b))
        && rchat_identity::codes::secret_kind_of(value).is_none()
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub enum Reveal {
    #[default]
    Withhold,
    AlternateScreen,
    Pipe,
    PrivateFile,
}

impl Reveal {
    pub fn choose(show_secret: bool, out: bool, terminal: bool) -> Self {
        match (out, show_secret, terminal) {
            (true, _, _) => Self::PrivateFile,
            (false, false, _) => Self::Withhold,
            (false, true, true) => Self::AlternateScreen,
            (false, true, false) => Self::Pipe,
        }
    }
}

/// Neither a Display impl nor a serialized form. Only the sink selected before dispatch
/// gets to read the answer.
pub struct Secret(Zeroizing<String>);

impl Secret {
    pub fn new(value: String) -> Self {
        Self(Zeroizing::new(value))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<secret>")
    }
}

#[derive(Debug)]
pub enum Output {
    Public(String),
    Withheld,
    AlternateScreen(Secret),
    Pipe(Secret),
    PrivateFile(Secret),
}

impl Output {
    pub fn public_json(&self) -> Option<&str> {
        match self {
            Self::Public(s) => Some(s),
            Self::Withheld => Some(WITHHELD),
            _ => None,
        }
    }
}

pub fn secret_name(name: &str) -> bool {
    if name.len() > 256 || !name.is_ascii() {
        return true;
    }
    let lower = name.to_ascii_lowercase();
    let last = lower.rsplit(['_', '.', '-']).next().unwrap_or_default();
    matches!(
        last,
        "password"
            | "passwords"
            | "words"
            | "passphrase"
            | "phrase"
            | "credential"
            | "credentials"
            | "token"
            | "tokens"
            | "secret"
            | "secrets"
            | "sig"
            | "signature"
            | "nonce"
            | "code"
            | "codes"
            | "grant"
            | "key"
            | "ticket"
            | "otp"
            | "authorization"
            | "cookie"
            | "jwt"
            | "assertion"
            | "proof"
            | "verifier"
            | "pending"
            | "pin"
    ) || matches!(
        lower.as_str(),
        "webhook_url" | "share_link" | "x-trust-client"
    ) || [
        "password",
        "passphrase",
        "credential",
        "token",
        "secret",
        "privatekey",
        "recoverycodes",
        "webhookurl",
    ]
    .iter()
    .any(|suffix| lower.ends_with(*suffix))
}

#[derive(Default)]
pub struct Fields {
    private: BTreeSet<String>,
    whole: bool,
}

impl Fields {
    /// Also covers non-object responses and the copied text of secret actions.
    pub fn secret() -> Self {
        Self {
            whole: true,
            ..Self::default()
        }
    }

    /// A schema with format=password can only add a name to the protected set.
    pub fn mark(&mut self, name: &str) {
        self.private.insert(name.to_ascii_lowercase());
    }

    pub(crate) fn marked(&self) -> bool {
        self.whole || !self.private.is_empty()
    }

    fn private(&self, value: &Value) -> bool {
        match value {
            Value::Object(map) => map.iter().any(|(k, v)| {
                // A capability flag is public. A string in its place, or a schema mark, isn't.
                let flag = v.is_boolean()
                    && matches!(
                        k.as_str(),
                        "has_password"
                            | "backup_phrase"
                            | "needs_token"
                            | "database_key"
                            | "has_phrase"
                    );
                (!flag && secret_name(k))
                    || self.private.contains(&k.to_ascii_lowercase())
                    || self.private(v)
            }),
            Value::Array(array) => array.iter().any(|v| self.private(v)),
            Value::String(s) => rchat_identity::codes::secret_kind_of(s).is_some(),
            _ => false,
        }
    }

    /// Whole JSON arguments on the command line follow the same rule as individual flags.
    pub fn allow_argument(&self, name: &str, raw: &str) -> bool {
        !self.whole
            && !secret_name(name)
            && !self.private.contains(&name.to_ascii_lowercase())
            && !self.contains(raw).unwrap_or(true)
    }

    fn contains(&self, raw: &str) -> Result<bool, Exit> {
        let data = Body::parse(raw.as_bytes())?;
        Ok(self.whole || self.private(&data.0))
    }

    pub fn render(&self, bytes: &[u8], reveal: Reveal) -> Result<Output, Exit> {
        let data = Body::parse(bytes)?;
        if reveal != Reveal::PrivateFile && !self.whole && !self.private(&data.0) {
            return Ok(Output::Public(clean::json(&data.0)));
        }
        if reveal == Reveal::Withhold {
            return Ok(Output::Withheld);
        }
        let secret = Secret::new(clean::json(&data.0));
        Ok(match reveal {
            Reveal::PrivateFile => Output::PrivateFile(secret),
            Reveal::Pipe => Output::Pipe(secret),
            Reveal::AlternateScreen => Output::AlternateScreen(secret),
            Reveal::Withhold => Output::Withheld,
        })
    }
}

struct Body(Value);

impl Body {
    fn parse(bytes: &[u8]) -> Result<Self, Exit> {
        if bytes.len() > MAX_RESPONSE {
            return Err(Exit::Error);
        }
        serde_json::from_slice(bytes)
            .map(Self)
            .map_err(|_| Exit::Error)
    }
}

impl Drop for Body {
    fn drop(&mut self) {
        fn clear(value: &mut Value) {
            match value {
                Value::Object(map) => map.values_mut().for_each(clear),
                Value::Array(values) => values.iter_mut().for_each(clear),
                Value::String(s) => s.zeroize(),
                _ => {}
            }
        }
        clear(&mut self.0);
    }
}
