//! Discovery on an explicitly selected origin. Only PeerJS can use a different port.

use rchat_netguard::Destination;
pub use rchat_netguard::client::Origin;
use serde::Deserialize;
use url::Url;

#[derive(Deserialize)]
struct Document {
    software: String,
    id: String,
    name: String,
    host: String,
    public_url: String,
    api_url: String,
    ws_url: String,
    peerjs_url: Option<String>,
    api_version: String,
    features: serde_json::Value,
}

pub struct Instance {
    origin: Origin,
    id: String,
    api: Url,
    socket: Url,
    peer: Url,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Malformed,
    Identity,
    Endpoints,
}

fn endpoint(raw: &str) -> Option<Url> {
    if raw.len() > 4096
        || raw.contains(['?', '#', '\\', '@', '%'])
        || raw.chars().any(|c| c.is_control() || c.is_whitespace())
        || !raw.contains("://")
        || raw.split('/').any(|part| matches!(part, "." | ".."))
    {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    Destination::from_url(&url)?;
    Some(url)
}

impl Instance {
    /// Accept only a direct discovery response. A previously saved account pins both
    /// origin and instance id. A fresh server on the old host must be added explicitly.
    pub fn discover(origin: &Origin, expected: Option<&str>, bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() > 1024 * 1024 {
            return Err(Error::Malformed);
        }
        let doc: Document = serde_json::from_slice(bytes).map_err(|_| Error::Malformed)?;
        if doc.software != "rchat"
            || doc.id.is_empty()
            || doc.id.len() > 256
            || doc.id.chars().any(char::is_control)
            || doc.name.len() > 4096
            || doc.api_version.len() > 128
            || !doc.features.is_object()
        {
            return Err(Error::Malformed);
        }
        let public = endpoint(&doc.public_url).ok_or(Error::Identity)?;
        let declared =
            Origin::parse(&format!("{}://{}", public.scheme(), doc.host)).ok_or(Error::Identity)?;
        if expected.is_some_and(|id| id != doc.id) || !origin.owns(&public) || origin != &declared {
            return Err(Error::Identity);
        }
        let api = endpoint(&doc.api_url).ok_or(Error::Endpoints)?;
        let socket = endpoint(&doc.ws_url).ok_or(Error::Endpoints)?;
        let peer = match doc.peerjs_url.as_deref() {
            None | Some("") => origin.path(["peerjs"]),
            Some(raw) => endpoint(raw),
        }
        .ok_or(Error::Endpoints)?;
        let ws = if origin.tls() { "wss" } else { "ws" };
        if !origin.owns(&api)
            || socket.scheme() != ws
            || Destination::from_url(&socket).as_ref() != Some(origin.destination())
            || socket.host_str() != api.host_str()
            || peer.host_str() != api.host_str()
            || peer.scheme() != api.scheme()
        {
            return Err(Error::Endpoints);
        }
        Ok(Self {
            origin: origin.clone(),
            id: doc.id,
            api,
            socket,
            peer,
        })
    }

    pub fn origin(&self) -> &Origin {
        &self.origin
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn socket(&self) -> &Url {
        &self.socket
    }

    pub fn peer(&self) -> &Url {
        &self.peer
    }

    /// Restrict relative operations to the advertised API prefix. The scope checker
    /// and HTTP adapter see the same encoded path.
    pub fn api(&self, parts: &[&str]) -> Option<Endpoint<'_>> {
        let path = self.origin.path(parts.iter().copied())?;
        let mut url = self.api.clone();
        url.set_path(&format!(
            "{}{}",
            self.api.path().trim_end_matches('/'),
            path.path()
        ));
        self.origin.owns(&url).then(|| Endpoint {
            instance: self,
            url,
            path: path.path().to_owned(),
        })
    }
}

pub struct Endpoint<'a> {
    pub(crate) instance: &'a Instance,
    pub(crate) path: String,
    pub(crate) url: Url,
}

impl Endpoint<'_> {
    pub fn url(&self) -> &Url {
        &self.url
    }
}
