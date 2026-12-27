//! Private client for a locally operated Helios. No endpoint, method,
//! transaction or block parameter is supplied by the HTTP caller.

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use anyhow::Context;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};

use super::{ApiError, invalid, unavailable};

const TIMEOUT: Duration = Duration::from_secs(8);
const REPLY_MAX: usize = 2048;
// Even with full_tx=false the block contains an array of transaction hashes.
const BLOCK_MAX: usize = 512 * 1024;
// ENS DAO's canonical Universal Resolver proxy, https://docs.ens.domains/resolvers/universal/
const UNIVERSAL: &str = "0xeeeeeeee14d718c2b47d9923deab1335e144eeee";

#[cfg(test)]
type Fixture = std::sync::Arc<dyn Fn(Value) -> Vec<u8> + Send + Sync>;

#[derive(Clone)]
pub(crate) struct Helios {
    #[cfg(not(test))]
    origin: String,
    #[cfg(not(test))]
    http: crate::outbound::Outbound,
    // Tests never dial a configured node, even if an operator setting is present.
    #[cfg(test)]
    pub(super) fixture: Option<Fixture>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply<T> {
    jsonrpc: String,
    id: u8,
    result: T,
}

#[derive(Deserialize, PartialEq)]
struct Block {
    number: String,
    timestamp: String,
    hash: String,
}

fn quantity(input: &str) -> Option<u64> {
    let digits = input.strip_prefix("0x")?;
    if digits.len() > 16
        || (digits.len() > 1 && digits.starts_with('0'))
        || !digits
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return None;
    }
    u64::from_str_radix(digits, 16).ok()
}

fn data(input: &str) -> Result<Vec<u8>, ApiError> {
    let hex = input.strip_prefix("0x").ok_or_else(invalid)?;
    hex::decode(hex).map_err(|_| invalid())
}

impl Helios {
    pub(super) fn configured(raw: &str) -> anyhow::Result<Self> {
        let raw = raw.strip_suffix('/').unwrap_or(raw);
        let address = raw
            .strip_prefix("http://")
            .and_then(|s| s.parse::<SocketAddr>().ok())
            .filter(|addr| addr.port() != 0 && format!("http://{addr}") == raw)
            .filter(|addr| match addr {
                SocketAddr::V4(v4) => *v4.ip() == Ipv4Addr::LOCALHOST,
                SocketAddr::V6(v6) => *v6.ip() == Ipv6Addr::LOCALHOST && v6.scope_id() == 0,
            })
            .context("ENS_HELIOS_RPC must be http://127.0.0.1:PORT or http://[::1]:PORT")?;
        #[cfg(test)]
        let _ = (address, TIMEOUT);
        Ok(Self {
            #[cfg(not(test))]
            http: crate::net_guard::operator_client([raw], TIMEOUT, Some(Duration::from_secs(2)))?,
            #[cfg(not(test))]
            origin: format!("http://{address}/"),
            #[cfg(test)]
            fixture: None,
        })
    }

    #[cfg(not(test))]
    async fn post(&self, request: Value, max: usize) -> Result<Vec<u8>, ApiError> {
        use crate::outbound::Value::Fixed;
        use axum::http::StatusCode;

        let mut response = self
            .http
            .post(self.origin.as_str())
            .header("accept", Fixed("application/json"))
            .header("content-type", Fixed("application/json"))
            .body(serde_json::to_vec(&request).map_err(|_| invalid())?)
            .send()
            .await
            .map_err(|_| unavailable())?;
        if response.status() != StatusCode::OK
            || !response
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.split(';').next())
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("application/json"))
            || response.content_length().is_some_and(|n| n > max as u64)
        {
            return Err(invalid());
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| unavailable())? {
            if chunk.len() > max - bytes.len() {
                return Err(invalid());
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }

    async fn rpc<T: DeserializeOwned>(
        &self,
        id: u8,
        method: &str,
        params: Value,
        max: usize,
    ) -> Result<T, ApiError> {
        let request = json!({"jsonrpc":"2.0", "id":id, "method":method, "params":params});
        #[cfg(not(test))]
        let bytes = self.post(request, max).await?;
        #[cfg(test)]
        let bytes = self.fixture.as_ref().ok_or_else(unavailable)?(request);
        if bytes.len() > max {
            return Err(invalid());
        }
        // Unknown fields, duplicate ids, errors (including OffchainLookup)
        // and mismatched types fail without exposing details or following URLs.
        let reply: Reply<T> = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        if reply.jsonrpc != "2.0" || reply.id != id {
            return Err(invalid());
        }
        Ok(reply.result)
    }

    pub(super) async fn resolve(
        &self,
        calldata: &[u8],
        now: i64,
    ) -> Result<(u64, Vec<u8>), ApiError> {
        // Catch a locally misdirected RPC before sending the encoded name.
        // A version string cannot authenticate the daemon or its checkpoint.
        let version: String = self
            .rpc(0, "web3_clientVersion", json!([]), REPLY_MAX)
            .await?;
        if !version
            .split(['/', '-', ' '])
            .next()
            .is_some_and(|s| s.eq_ignore_ascii_case("helios"))
        {
            return Err(unavailable());
        }
        if self
            .rpc::<String>(1, "eth_chainId", json!([]), REPLY_MAX)
            .await?
            != "0x1"
            || self
                .rpc::<bool>(2, "eth_syncing", json!([]), REPLY_MAX)
                .await?
        {
            return Err(unavailable());
        }
        let head: Block = self
            .rpc(
                3,
                "eth_getBlockByNumber",
                json!(["latest", false]),
                BLOCK_MAX,
            )
            .await?;
        let number = quantity(&head.number)
            .filter(|n| *n > 0)
            .ok_or_else(invalid)?;
        let at = quantity(&head.timestamp)
            .and_then(|n| i64::try_from(n).ok())
            .ok_or_else(invalid)?;
        if head.hash.len() != 66 || data(&head.hash)? == [0; 32] {
            return Err(invalid());
        }
        if !(now.saturating_sub(120)..=now.saturating_add(15)).contains(&at) {
            return Err(unavailable());
        }
        // Helios executes eth_call locally. Pin the call to the observed height
        // and refuse a change of block while the resolver was being evaluated.
        let params =
            json!([{"to":UNIVERSAL, "input":format!("0x{}", hex::encode(calldata))}, head.number]);
        let result: String = self.rpc(4, "eth_call", params, REPLY_MAX).await?;
        let result = data(&result)?;
        let same: Block = self
            .rpc(
                5,
                "eth_getBlockByNumber",
                json!([head.number, false]),
                BLOCK_MAX,
            )
            .await?;
        if same != head {
            return Err(invalid());
        }
        Ok((number, result))
    }
}
