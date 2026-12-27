//! Requests to other parties (webhook URLs, link targets, other instances, IdPs, the key
//! service): one client type whose requests take only typed header values, so a name or a
//! token of this instance's people cannot be put into a header by mistake.

pub(crate) mod app;
pub(crate) mod storage;
use app::Transport;
pub use app::{SendError, install_connector};
use reqwest::header::HeaderName;
use serde::Serialize;
use std::sync::Arc;

use crate::secret::Secret;

/// A client for requests leaving the instance. Its `reqwest` client is never handed out, and
/// only `net_guard` makes one: pinned to checked addresses, or for an endpoint the operator set.
#[derive(Clone)]
pub struct Outbound(reqwest::Client, Option<Arc<Transport>>);

/// A header value that may leave the instance.
pub enum Value<'a> {
    /// A text fixed in the code: a user agent, a content type, an event name.
    Fixed(&'static str),
    Number(i64),
    /// A digest, written as `<prefix>` and lowercase hex.
    Digest(&'static str, &'a [u8]),
    /// A secret the receiving party holds already (its token, its key).
    Secret(&'a Secret),
}

impl Value<'_> {
    fn text(&self) -> String {
        match self {
            Value::Fixed(text) => text.to_string(),
            Value::Number(n) => n.to_string(),
            Value::Digest(prefix, bytes) => format!("{prefix}{}", hex::encode(bytes)),
            Value::Secret(secret) => secret.expose().clone(),
        }
    }
}

impl Outbound {
    /// The client `builder` makes, for the address guard: only it holds a `Vetted`.
    pub fn build(
        builder: reqwest::ClientBuilder,
        vetted: crate::net_guard::Vetted,
    ) -> reqwest::Result<Outbound> {
        builder
            .build()
            .map(|client| Outbound(client, vetted.transport()))
    }

    pub fn get(&self, url: impl reqwest::IntoUrl) -> Request {
        Request(self.0.get(url), self.1.clone())
    }

    pub fn post(&self, url: impl reqwest::IntoUrl) -> Request {
        Request(self.0.post(url), self.1.clone())
    }

    #[cfg(not(test))]
    pub(crate) fn put(&self, url: impl reqwest::IntoUrl) -> Request {
        Request(self.0.put(url), self.1.clone())
    }

    pub(crate) fn delete(&self, url: impl reqwest::IntoUrl) -> Request {
        Request(self.0.delete(url), self.1.clone())
    }
}

/// A request being built for another party.
pub struct Request(reqwest::RequestBuilder, Option<Arc<Transport>>);

impl Request {
    pub fn header(self, name: impl TryInto<HeaderName>, value: Value<'_>) -> Request {
        let Ok(name) = name.try_into() else {
            return self;
        };
        Request(self.0.header(name, value.text()), self.1)
    }

    /// HTTP basic authentication with the client id this instance was configured with.
    pub fn basic_auth(self, client_id: &str, secret: &Secret) -> Request {
        Request(self.0.basic_auth(client_id, Some(secret.expose())), self.1)
    }

    /// The body as bytes: a payload the receiving party was set up to get.
    pub fn body(self, body: Vec<u8>) -> Request {
        Request(self.0.body(body), self.1)
    }

    pub fn form<T: Serialize + ?Sized>(self, form: &T) -> Request {
        Request(self.0.form(form), self.1)
    }

    pub fn timeout(self, timeout: std::time::Duration) -> Request {
        Request(self.0.timeout(timeout), self.1)
    }

    pub async fn send(self) -> Result<reqwest::Response, SendError> {
        match self.1 {
            Some(transport) => {
                transport
                    .send(self.0.build().map_err(SendError::Request)?)
                    .await
            }
            None => self.0.send().await.map_err(SendError::Request),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Value;
    use crate::secret::Secret;

    #[test]
    fn header_values_are_written_as_their_kind() {
        assert_eq!(Value::Fixed("rchat-embed/1.0").text(), "rchat-embed/1.0");
        assert_eq!(Value::Number(-7).text(), "-7");
        assert_eq!(
            Value::Digest("sha256=", &[0xab, 0x01]).text(),
            "sha256=ab01"
        );
        assert_eq!(Value::Secret(&Secret::new("t".to_string())).text(), "t");
    }

    #[test]
    fn outgoing_tls_offers_the_hybrid_key_exchange_first() {
        let provider = rustls::crypto::aws_lc_rs::default_provider();
        let groups: Vec<_> = provider.kx_groups.iter().map(|g| g.name()).collect();
        assert_eq!(
            groups.first(),
            Some(&rustls::NamedGroup::X25519MLKEM768),
            "{groups:?}"
        );
    }
}
