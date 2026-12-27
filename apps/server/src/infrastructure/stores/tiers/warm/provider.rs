//! Curio's classic store phase, isolated from every chain and payment API.
//! https://github.com/filecoin-project/curio/blob/main/pdp/README.md
//! https://docs.filecoin.cloud/core-concepts/retrieval/

use std::{net::SocketAddr, sync::Arc};

use axum::http::{HeaderMap, Method, StatusCode, header};
use serde::Deserialize;

use super::{piece::Piece, unavailable};
use crate::{api::ApiError, secret::Secret};

const MAX_REPLY: usize = 4096;

/// Neither a Filecoin network setting nor a wallet selects a destination.
#[derive(Clone, Default)]
pub(crate) struct Provider(Option<Arc<Endpoint>>);

struct Endpoint {
    origin: String,
    bearer: Secret,
    #[cfg(not(test))]
    http: crate::outbound::Outbound,
    // Unit tests cannot connect to any socket, even if the host has a
    // production endpoint in its environment.
    #[cfg(test)]
    emulator: Option<axum::Router>,
}

fn origin(raw: &str) -> anyhow::Result<String> {
    let text = raw.strip_suffix('/').unwrap_or(raw);
    let address = text
        .strip_prefix("http://")
        .and_then(|s| s.parse::<SocketAddr>().ok())
        .filter(|a| a.port() != 0 && text == format!("http://{a}"))
        .filter(|a| match a {
            SocketAddr::V4(v4) => v4.ip() == &std::net::Ipv4Addr::LOCALHOST,
            SocketAddr::V6(v6) => v6.ip().is_loopback() && v6.scope_id() == 0,
        })
        .ok_or_else(|| anyhow::anyhow!("Choose a literal IPv4 or IPv6 loopback HTTP origin with a port for FILECOIN_PDP_URL"))?;
    Ok(format!("http://{address}"))
}

impl Provider {
    pub(crate) fn configured(
        network: &str,
        url: Option<&str>,
        token: Option<&str>,
    ) -> anyhow::Result<Self> {
        let (url, token) = match (url, token) {
            (None, None) => return Ok(Self::default()),
            (Some(url), Some(token)) if network == "calibration" => (url, token),
            _ => anyhow::bail!(
                "Filecoin staging requires calibration, a local PDP provider and its service token"
            ),
        };
        let origin = origin(url)?;
        // This is a token issued for the provider. The receiving service
        // verifies its signature and claims. Never accept a user's token.
        anyhow::ensure!(
            token.len() <= MAX_REPLY
                && token.split('.').count() == 3
                && token.split('.').all(|part| !part.is_empty()
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
                && jsonwebtoken::decode_header(token).is_ok_and(|h| matches!(
                    h.alg,
                    jsonwebtoken::Algorithm::ES256 | jsonwebtoken::Algorithm::EdDSA
                )),
            "FILECOIN_PDP_TOKEN must be a Curio service JWT"
        );
        Ok(Self(Some(Arc::new(Endpoint {
            #[cfg(not(test))]
            http: crate::net_guard::operator_client(
                [origin.as_str()],
                std::time::Duration::from_secs(5),
                Some(std::time::Duration::from_secs(1)),
            )?,
            origin,
            bearer: Secret::new(format!("Bearer {token}")),
            #[cfg(test)]
            emulator: None,
        }))))
    }

    pub(in crate::infrastructure::stores) fn configured_locally(&self) -> bool {
        self.0.is_some()
    }

    #[cfg(test)]
    pub(super) fn isolated(emulator: axum::Router) -> Self {
        Self(Some(Arc::new(Endpoint {
            origin: "http://127.0.0.1:7777".into(),
            bearer: Secret::from("Bearer isolated-pdp-service"),
            emulator: Some(emulator),
        })))
    }

    /// A Location is an upload UUID, never an instruction to follow a URL.
    /// Recheck the live receipt and policy after the reservation and before
    /// handing even encrypted bytes to the provider.
    pub(super) async fn store(
        &self,
        piece: &Piece,
        recheck: impl Future<Output = Result<(), ApiError>> + Send,
    ) -> Result<(), ApiError> {
        let endpoint = self.0.as_deref().ok_or_else(unavailable)?;
        let init = serde_json::to_vec(&serde_json::json!({"pieceCid": piece.cid}))
            .map_err(ApiError::internal)?;
        let reply = endpoint
            .request(Method::POST, "/pdp/piece", init, MAX_REPLY)
            .await?;
        match reply.status {
            StatusCode::OK => reply.require_cid(&piece.cid)?,
            StatusCode::CREATED => {
                let path = endpoint.upload_path(&reply.headers)?;
                recheck.await?;
                let uploaded = endpoint
                    .request(Method::PUT, &path, piece.bytes.clone(), 0)
                    .await?;
                if uploaded.status != StatusCode::NO_CONTENT {
                    return Err(unavailable());
                }
            }
            _ => return Err(unavailable()),
        }
        let lookup = format!("/pdp/piece/?pieceCid={}", piece.cid);
        endpoint
            .request(Method::GET, &lookup, vec![], MAX_REPLY)
            .await?
            .require_cid(&piece.cid)?;
        let retrieval = format!("/public/{}", piece.cid);
        let read = endpoint
            .request(Method::GET, &retrieval, vec![], piece.bytes.len())
            .await?;
        if read.status != StatusCode::OK || read.bytes != piece.bytes {
            return Err(unavailable());
        }
        Ok(())
    }
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    bytes: Vec<u8>,
}

impl Reply {
    fn require_cid(&self, expected: &str) -> Result<(), ApiError> {
        #[derive(Deserialize)]
        struct Receipt {
            #[serde(rename = "pieceCid")]
            cid: String,
        }
        if self.status != StatusCode::OK
            || !serde_json::from_slice::<Receipt>(&self.bytes).is_ok_and(|r| r.cid == expected)
        {
            return Err(unavailable());
        }
        Ok(())
    }
}

impl Endpoint {
    fn upload_path(&self, headers: &HeaderMap) -> Result<String, ApiError> {
        const PREFIX: &str = "/pdp/piece/upload/";
        let locations = headers.get_all(header::LOCATION);
        let mut locations = locations.iter();
        let location = locations
            .next()
            .and_then(|v| v.to_str().ok())
            .ok_or_else(unavailable)?;
        let uuid = location
            .strip_prefix(&self.origin)
            .unwrap_or(location)
            .strip_prefix(PREFIX)
            .ok_or_else(unavailable)?;
        if locations.next().is_some()
            || uuid.len() != 36
            || !uuid.bytes().enumerate().all(|(i, b)| {
                if matches!(i, 8 | 13 | 18 | 23) {
                    b == b'-'
                } else {
                    b.is_ascii_hexdigit()
                }
            })
        {
            return Err(unavailable());
        }
        Ok(format!("{PREFIX}{uuid}"))
    }

    async fn request(
        &self,
        method: Method,
        path: &str,
        body: Vec<u8>,
        limit: usize,
    ) -> Result<Reply, ApiError> {
        let bearer = path.starts_with("/pdp/").then_some(&self.bearer);
        let content_type = match method {
            Method::POST => Some("application/json"),
            Method::PUT => Some("application/octet-stream"),
            _ => None,
        };
        #[cfg(not(test))]
        {
            use crate::outbound::Value;
            let url = format!("{}{path}", self.origin);
            let mut request = match method {
                Method::POST => self.http.post(url),
                Method::PUT => self.http.put(url),
                Method::GET => self.http.get(url),
                _ => return Err(unavailable()),
            };
            if let Some(token) = bearer {
                request = request.header(header::AUTHORIZATION, Value::Secret(token));
            }
            if let Some(mime) = content_type {
                request = request
                    .header(header::CONTENT_TYPE, Value::Fixed(mime))
                    .body(body);
            }
            let mut response = request.send().await.map_err(|_| unavailable())?;
            if response
                .content_length()
                .is_some_and(|len| len > limit as u64)
            {
                return Err(unavailable());
            }
            let mut bytes = Vec::with_capacity(limit);
            while let Some(chunk) = response.chunk().await.map_err(|_| unavailable())? {
                if chunk.len() > limit - bytes.len() {
                    return Err(unavailable());
                }
                bytes.extend_from_slice(&chunk);
            }
            Ok(Reply {
                status: response.status(),
                headers: response.headers().clone(),
                bytes,
            })
        }
        #[cfg(test)]
        {
            use axum::{
                body::{Body, to_bytes},
                http::Request,
            };
            use tower::ServiceExt as _;
            let app = self.emulator.as_ref().ok_or_else(unavailable)?;
            let mut request = Request::builder().method(method).uri(path);
            if let Some(token) = bearer {
                request = request.header(header::AUTHORIZATION, token.expose().as_str());
            }
            if let Some(mime) = content_type {
                request = request
                    .header(header::CONTENT_TYPE, mime)
                    .header(header::CONTENT_LENGTH, body.len());
            }
            let response = app
                .clone()
                .oneshot(request.body(Body::from(body)).unwrap())
                .await
                .unwrap();
            let (parts, body) = response.into_parts();
            let bytes = to_bytes(body, limit)
                .await
                .map_err(|_| unavailable())?
                .to_vec();
            Ok(Reply {
                status: parts.status,
                headers: parts.headers,
                bytes,
            })
        }
    }
}
