//! Only an operator-selected, literal loopback Kubo RPC origin is accepted.
//! The caller never chooses the endpoint, RPC command, query or headers.

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use serde::Deserialize;

use super::{Ciphertext, MAX_BLOCK, unavailable};
use crate::api::ApiError;

const RESPONSE_MAX: usize = 4096;
const TIMEOUT: Duration = Duration::from_secs(8);
static TRANSFERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(8);
const BOUNDARY: &str = "--------------------------5cb07bb498e6ca7ca58c2ed1";
const MULTIPART: &str =
    "multipart/form-data; boundary=--------------------------5cb07bb498e6ca7ca58c2ed1";

/// No configured node means no IPFS I/O, including background cleanup.
#[derive(Clone, Default)]
pub(crate) struct Kubo(Option<Arc<Node>>);

struct Node {
    /// Jobs can unpin only through the same operator-selected endpoint.
    target: String,
    #[cfg(not(test))]
    origin: String,
    #[cfg(not(test))]
    http: crate::outbound::Outbound,
    #[cfg(test)]
    mock: Option<super::tests::Node>,
}

/// Kubo accepts a large set of commands. Only these operations are reachable.
#[derive(Clone, Copy)]
pub(super) enum Command<'a> {
    Identity,
    Put,
    Get(&'a str),
    Unpin(&'a str),
}

impl Command<'_> {
    fn path(self) -> Result<String, ApiError> {
        match self {
            Self::Identity => Ok("/api/v0/id?offline=true".into()),
            Self::Put => {
                Ok("/api/v0/block/put?cid-codec=raw&mhtype=sha2-256&mhlen=32&pin=true".into())
            }
            Self::Get(cid) if valid_cid(cid) => {
                Ok(format!("/api/v0/block/get?arg={cid}&offline=true"))
            }
            Self::Unpin(cid) if valid_cid(cid) => {
                Ok(format!("/api/v0/pin/rm?arg={cid}&recursive=true"))
            }
            _ => Err(unavailable()),
        }
    }
}

/// CIDv1, raw codec, SHA-256 with its full digest, lowercase base32 only.
fn valid_cid(cid: &str) -> bool {
    cid.len() == 59
        && cid.starts_with("bafkrei")
        && cid
            .bytes()
            .all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b))
}

fn origin(raw: &str) -> anyhow::Result<String> {
    let raw = raw.strip_suffix('/').unwrap_or(raw);
    let address = raw
        .strip_prefix("http://")
        .and_then(|s| s.parse::<SocketAddr>().ok())
        .filter(|a| a.port() != 0 && format!("http://{a}") == raw)
        .filter(|a| match a {
            SocketAddr::V4(v4) => *v4.ip() == Ipv4Addr::LOCALHOST,
            SocketAddr::V6(v6) => *v6.ip() == Ipv6Addr::LOCALHOST && v6.scope_id() == 0,
        })
        .ok_or_else(|| {
            anyhow::anyhow!("IPFS_KUBO_API must be http://127.0.0.1:PORT or http://[::1]:PORT")
        })?;
    Ok(format!("http://{address}"))
}

fn multipart(bytes: &[u8]) -> Result<Vec<u8>, ApiError> {
    if bytes.len() > MAX_BLOCK
        || bytes
            .windows(BOUNDARY.len())
            .any(|s| s == BOUNDARY.as_bytes())
    {
        return Err(unavailable());
    }
    let mut body = Vec::with_capacity(bytes.len() + 256);
    body.extend_from_slice(format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"block\"\r\nContent-Type: application/octet-stream\r\n\r\n").as_bytes());
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    Ok(body)
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Added {
    key: String,
    size: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Removed {
    pins: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Refused {
    message: String,
}

impl Kubo {
    /// Validate at startup without making even a health check. The normal
    /// operator client disables proxy environment variables and redirects.
    pub(crate) fn configured(api: Option<&str>) -> anyhow::Result<Self> {
        let Some(raw) = api else {
            return Ok(Self::default());
        };
        let origin = origin(raw)?;
        Ok(Self(Some(Arc::new(Node {
            target: hex::encode(rchat_crypto::hash::sha256(origin.as_bytes())),
            #[cfg(not(test))]
            http: crate::net_guard::operator_client(
                [origin.as_str()],
                TIMEOUT,
                Some(Duration::from_secs(2)),
            )?,
            #[cfg(not(test))]
            origin,
            #[cfg(test)]
            mock: None,
        }))))
    }

    #[cfg(test)]
    pub(super) fn isolated(mock: super::tests::Node) -> Self {
        Self(Some(Arc::new(Node {
            target: "isolated".into(),
            mock: Some(mock),
        })))
    }

    pub(super) fn target(&self) -> Option<&str> {
        self.0.as_ref().map(|n| n.target.as_str())
    }

    async fn request(
        &self,
        command: Command<'_>,
        body: Option<Vec<u8>>,
        limit: usize,
    ) -> Result<(StatusCode, Vec<u8>), ApiError> {
        let _permit = TRANSFERS.try_acquire().map_err(|_| unavailable())?;
        let node = self.0.as_ref().ok_or_else(unavailable)?;
        let path = command.path()?;
        // A test build cannot contact a real node, even if an operator URL
        // happens to be present in its environment.
        #[cfg(test)]
        let answer = {
            let _ = (MULTIPART, TIMEOUT, path);
            node.mock
                .as_ref()
                .ok_or_else(unavailable)?
                .request(command, body)?
        };
        #[cfg(not(test))]
        let answer = {
            let mut request = node.http.post(format!("{}{path}", node.origin));
            if let Some(body) = body {
                request = request
                    .header("content-type", crate::outbound::Value::Fixed(MULTIPART))
                    .body(body);
            }
            let mut response = request.send().await.map_err(|_| unavailable())?;
            if response
                .content_length()
                .is_some_and(|size| size > limit as u64)
            {
                return Err(unavailable());
            }
            let mut answer = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|_| unavailable())? {
                if chunk.len() > limit - answer.len() {
                    return Err(unavailable());
                }
                answer.extend_from_slice(&chunk);
            }
            (response.status(), answer)
        };
        if answer.1.len() > limit {
            return Err(unavailable());
        }
        Ok(answer)
    }

    /// Identical loopback URLs on separate server copies can point to
    /// different nodes. Bind reads and cleanup to the actual operator node.
    pub(super) async fn identity(&self) -> Result<String, ApiError> {
        #[derive(Deserialize)]
        struct Identity {
            #[serde(rename = "ID")]
            id: String,
        }
        let (code, body) = self.request(Command::Identity, None, 32 * 1024).await?;
        if code != StatusCode::OK {
            return Err(unavailable());
        }
        let node: Identity = serde_json::from_slice(&body).map_err(|_| unavailable())?;
        if !(32..=128).contains(&node.id.len())
            || !node.id.bytes().all(|b| b.is_ascii_alphanumeric())
        {
            return Err(unavailable());
        }
        Ok(hex::encode(rchat_crypto::hash::sha256(node.id.as_bytes())))
    }

    /// The public RPC receives only ciphertext produced by the store layer.
    pub(super) async fn put(&self, object: &Ciphertext) -> Result<(), ApiError> {
        let (status, bytes) = self
            .request(Command::Put, Some(multipart(&object.bytes)?), RESPONSE_MAX)
            .await?;
        if status != StatusCode::OK {
            return Err(unavailable());
        }
        let ack: Added = serde_json::from_slice(&bytes).map_err(|_| unavailable())?;
        if ack.key != object.cid || ack.size != object.bytes.len() {
            return Err(unavailable());
        }
        Ok(())
    }

    /// Never ask for more than the exact grant size. Recompute the whole CID
    /// including padding before any byte can reach a reader.
    pub(super) async fn get(&self, cid: &str, expected: usize) -> Result<Vec<u8>, ApiError> {
        if expected == 0 || expected > MAX_BLOCK {
            return Err(unavailable());
        }
        let (status, bytes) = self.request(Command::Get(cid), None, expected).await?;
        if status != StatusCode::OK
            || bytes.len() != expected
            || rchat_netcard::raw_cid(&bytes) != cid
        {
            return Err(unavailable());
        }
        Ok(bytes)
    }

    /// The request may have succeeded before a previous caller disconnected.
    /// Only a matching acknowledgement or a definite absence retires the job.
    pub(super) async fn unpin(&self, cid: &str) -> Result<(), ApiError> {
        let (status, bytes) = self
            .request(Command::Unpin(cid), None, RESPONSE_MAX)
            .await?;
        match status {
            StatusCode::OK
                if serde_json::from_slice::<Removed>(&bytes)
                    .is_ok_and(|r| r.pins.len() == 1 && r.pins[0] == cid) =>
            {
                Ok(())
            }
            StatusCode::INTERNAL_SERVER_ERROR
                if serde_json::from_slice::<Refused>(&bytes).is_ok_and(|r| {
                    r.message == "not pinned" || r.message == format!("{cid} is not pinned")
                }) =>
            {
                Ok(())
            }
            _ => Err(unavailable()),
        }
    }
}

#[cfg(test)]
mod checks {
    use super::*;

    #[test]
    fn only_deliberately_configured_loopback_rpc_is_accepted() {
        assert!(Kubo::configured(None).unwrap().target().is_none());
        for raw in ["http://127.0.0.1:5001", "http://[::1]:5050/"] {
            assert!(Kubo::configured(Some(raw)).unwrap().target().is_some());
        }
        for raw in [
            "",
            "http://localhost:5001",
            "http://127.1:5001",
            "http://127.0.0.2:5001",
            "http://[::ffff:127.0.0.1]:5001",
            "http://127.0.0.1:0",
            "http://127.0.0.1:5001/api",
            "http://127.0.0.1:5001?arg=stranger",
            "http://a:b@127.0.0.1:5001",
            "https://example.org",
        ] {
            assert!(Kubo::configured(Some(raw)).is_err(), "{raw}");
        }
        let cid = rchat_netcard::raw_cid(b"encrypted test block");
        assert!(
            Command::Get(&cid)
                .path()
                .unwrap()
                .ends_with("&offline=true")
        );
        assert!(Command::Unpin(&format!("{cid}&arg=other")).path().is_err());
    }
}
