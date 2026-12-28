use crate::call::Payload;
use crate::{
    storage::{self, Storage},
    trust::Trust,
};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rchat_netguard::client::Origin;
use rchat_pow::client::{clock_offset, clock_sample, keep_sample};
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, DATE, HeaderValue};
use reqwest::{Method, Proxy, Url};
use serde::de::DeserializeOwned;
use serde_json::Value;
use zeroize::Zeroizing;

use super::{Error, ReasonKind, Refusal, Result, Secret, wire};

mod protobuf;

const AGENT: &str = concat!("rchat-client/", env!("CARGO_PKG_VERSION"));
const JSON_LIMIT: usize = 32 * 1024 * 1024;
const ERROR_LIMIT: usize = 1024 * 1024;

type Clock = Arc<dyn Fn() -> SystemTime + Send + Sync>;

pub struct ClientBuilder {
    origin: String,
    session_label: Option<&'static str>,
    token: Option<Secret<String>>,
    proxy: Option<Secret<String>>,
    data: Option<PathBuf>,
    vault: storage::Protection,
    clock: Clock,
}

impl ClientBuilder {
    /// A display hint for the account's signed-in devices list. Only requests
    /// that create sessions include it. It supplies no proof of identity.
    pub fn session_label(mut self, label: &'static str) -> Self {
        self.session_label = Some(label);
        self
    }

    pub fn token(mut self, token: Secret<String>) -> Self {
        self.token = Some(token);
        self
    }

    pub fn data_dir(mut self, data: impl Into<PathBuf>) -> Self {
        self.data = Some(data.into());
        self
    }

    /// Protect this client's private installation and device keys using the
    /// supplied local vault. Existing private keys migrate on first use.
    pub fn storage_vault(mut self, vault: Arc<dyn storage::StorageVault>) -> Self {
        self.vault = Some(vault);
        self
    }

    /// An explicit HTTP, HTTPS or SOCKS5 proxy. Loopback always connects directly.
    pub fn proxy(mut self, url: Secret<String>) -> Self {
        self.proxy = Some(url);
        self
    }

    pub fn clock(mut self, now: impl Fn() -> SystemTime + Send + Sync + 'static) -> Self {
        self.clock = Arc::new(now);
        self
    }

    pub fn build(self) -> Result<Client> {
        let origin = Origin::parse(&self.origin).ok_or(Error::Origin)?;
        let transport = || -> Result<reqwest::ClientBuilder> {
            let mut builder = reqwest::Client::builder()
                .user_agent(AGENT)
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(10))
                .timeout(Duration::from_secs(60));
            if let Some(addrs) = origin.local_only() {
                builder = builder.resolve_to_addrs(origin.destination().host().as_str(), &addrs);
            } else if let Some(raw) = self.proxy.as_ref() {
                let url = Url::parse(raw.expose()).map_err(|_| Error::Proxy)?;
                if !matches!(url.scheme(), "http" | "https" | "socks5" | "socks5h")
                    || url.host().is_none()
                    || !matches!(url.path(), "" | "/")
                    || url.query().is_some()
                    || url.fragment().is_some()
                {
                    return Err(Error::Proxy);
                }
                builder = builder.proxy(Proxy::all(url).map_err(|_| Error::Proxy)?);
            }
            Ok(builder)
        };
        let gateway = transport()?
            .http1_only()
            .build()
            .map_err(|_| Error::Transport)?;
        let builder = transport()?;
        let http = builder.build().map_err(|_| Error::Transport)?;
        let authorization = self.token.as_ref().map(bearer).transpose()?;
        let storage = self
            .data
            .as_ref()
            .map(|path| Storage::open(path, origin.as_str())?.protect_instance(self.vault.clone()))
            .transpose()
            .map_err(|_| Error::Storage)?;
        let id = storage::client_id(storage.as_ref()).map_err(|_| Error::Storage)?;
        Ok(Client(Arc::new(Instance {
            trust: Trust::new(id),
            protobuf: Default::default(),
            http,
            gateway,
            authorization: RwLock::new(authorization),
            ended: tokio::sync::watch::Sender::new(false),
            pace: Default::default(),
            places: Default::default(),
            managed: false,
            session_label: self.session_label,
            via_proxy: self.proxy.is_some(),
            origin,
            data: self.data,
            vault: self.vault,
            clock: self.clock,
            offsets: Mutex::default(),
        })))
    }
}

fn bearer(token: &Secret<String>) -> Result<HeaderValue> {
    let token = token.expose();
    if token.is_empty() || !token.bytes().all(|c| c.is_ascii_graphic()) {
        return Err(Error::Credential);
    }
    let value = Zeroizing::new(format!("Bearer {token}"));
    let mut header = HeaderValue::from_str(&value).map_err(|_| Error::Credential)?;
    header.set_sensitive(true);
    Ok(header)
}

struct Instance {
    origin: Origin,
    session_label: Option<&'static str>,
    http: reqwest::Client,
    gateway: reqwest::Client,
    protobuf: protobuf::Negotiation,
    authorization: RwLock<Option<HeaderValue>>,
    ended: tokio::sync::watch::Sender<bool>,
    managed: bool,
    via_proxy: bool,
    pace: crate::pace::Pace,
    places: crate::places::Cache,
    data: Option<PathBuf>,
    vault: storage::Protection,
    clock: Clock,
    offsets: Mutex<Vec<i64>>,
    trust: Trust,
}

#[derive(Clone)]
pub struct Client(Arc<Instance>);

pub struct Response<T> {
    pub value: T,
    pub next_cursor: Option<String>,
}

impl Client {
    pub fn builder(origin: impl Into<String>) -> ClientBuilder {
        ClientBuilder {
            origin: origin.into(),
            session_label: None,
            token: None,
            data: None,
            vault: None,
            proxy: None,
            clock: Arc::new(SystemTime::now),
        }
    }

    pub(crate) fn places(&self) -> &crate::places::Cache {
        &self.0.places
    }

    pub(crate) async fn validate(&self, content: &str) -> Result<()> {
        self.0.pace.validate(self, content).await
    }

    pub fn origin(&self) -> &str {
        self.0.origin.as_str()
    }

    pub(crate) fn signed(&self, token: &Secret<String>) -> Result<Self> {
        let offsets = self
            .0
            .offsets
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        Ok(Self(Arc::new(Instance {
            origin: self.0.origin.clone(),
            http: self.0.http.clone(),
            gateway: self.0.gateway.clone(),
            protobuf: self.0.protobuf.clone(),
            trust: self.0.trust.new_session(),
            authorization: RwLock::new(Some(bearer(token)?)),
            ended: tokio::sync::watch::Sender::new(false),
            pace: Default::default(),
            places: Default::default(),
            managed: true,
            session_label: self.0.session_label,
            via_proxy: self.0.via_proxy,
            clock: self.0.clock.clone(),
            data: self.0.data.clone(),
            vault: self.0.vault.clone(),
            offsets: Mutex::new(offsets),
        })))
    }

    #[cfg(feature = "p2p")]
    pub(crate) fn peer_origin(&self) -> Result<Url> {
        if self.0.via_proxy {
            return Err(Error::Proxy);
        }
        Url::parse(self.origin()).map_err(|_| Error::Origin)
    }

    #[cfg(feature = "e2ee")]
    pub(crate) fn same_session(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub(crate) fn managed(&self) -> bool {
        self.0.managed && !*self.0.ended.borrow()
    }

    pub(crate) fn end(&self) {
        self.0.ended.send_replace(true);
        self.0
            .authorization
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .take();
    }

    pub(crate) async fn ended(&self) {
        let _ = self.0.ended.subscribe().wait_for(|ended| *ended).await;
    }

    pub(crate) fn trust(&self) -> &Trust {
        &self.0.trust
    }

    pub(crate) fn upgrade(&self) -> Result<reqwest::RequestBuilder> {
        let url = self.0.origin.path(["api", "v1", "ws"]).ok_or(Error::Path)?;
        Ok(self
            .0
            .gateway
            .get(url)
            .header("x-trust-client", self.trust().id()))
    }

    pub(crate) fn session(&self) -> Option<Secret<String>> {
        self.0
            .authorization
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .and_then(|header| header.to_str().ok()?.strip_prefix("Bearer "))
            .map(|token| Secret::new(token.to_owned()))
    }

    pub(crate) fn storage_vault(&self) -> storage::Protection {
        self.0.vault.clone()
    }

    pub fn data_dir(&self) -> Option<&Path> {
        self.0.data.as_deref()
    }

    pub(crate) fn now_ms(&self) -> i64 {
        let elapsed = (self.0.clock)()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
    }

    pub fn server_time_ms(&self) -> i64 {
        let offsets = self.0.offsets.lock().unwrap_or_else(|e| e.into_inner());
        self.now_ms().saturating_add(clock_offset(&offsets))
    }

    /// A JSON operation relative to /api/v1. Each path part is encoded separately.
    pub async fn request<T: DeserializeOwned>(
        &self,
        method: Method,
        parts: &[&str],
        query: &[(&str, &str)],
        body: Option<&Value>,
    ) -> Result<Response<T>> {
        let body = body
            .map(Payload::json)
            .transpose()?
            .unwrap_or(Payload::Empty);
        let reply = self
            .send(
                method,
                parts,
                query,
                reqwest::header::HeaderMap::new(),
                body,
            )
            .await?;
        Ok(Response {
            value: crate::call::json(reply.value)?,
            next_cursor: reply.next_cursor,
        })
    }

    pub(crate) async fn send(
        &self,
        method: Method,
        parts: &[&str],
        query: &[(&str, &str)],
        headers: reqwest::header::HeaderMap,
        body: Payload,
    ) -> Result<Response<Vec<u8>>> {
        let request = self.prepare(method, parts, query, headers, body)?;
        self.0.pace.request(self, parts, request).await
    }

    pub(crate) fn is_ended(&self) -> bool {
        *self.0.ended.borrow()
    }

    pub(crate) fn prepare(
        &self,
        method: Method,
        parts: &[&str],
        query: &[(&str, &str)],
        headers: reqwest::header::HeaderMap,
        body: Payload,
    ) -> Result<reqwest::Request> {
        if *self.0.ended.borrow() {
            return Err(Error::Credential);
        }
        if parts.is_empty() {
            return Err(Error::Path);
        }
        let mut url = self
            .0
            .origin
            .path(["api", "v1"].into_iter().chain(parts.iter().copied()))
            .ok_or(Error::Path)?;
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query.iter().copied());
        }
        // Discovery is public. It refuses scoped credentials, including personal
        // tokens used by the gateway and by message pacing to load these limits.
        let discovery = method == Method::GET && matches!(parts, ["instance"] | ["settings"]);
        let creates_session = method == Method::POST
            && matches!(
                parts,
                ["auth", "login" | "register" | "recovery" | "second_factor"]
                    | ["auth", "oidc" | "forward", "exchange"]
            );
        let mut request = self
            .0
            .http
            .request(method, url)
            .header("x-trust-client", self.trust().id());
        if creates_session && let Some(label) = self.0.session_label {
            request = request.header("x-rchat-client", label);
        }
        if !discovery
            && let Some(header) = self
                .0
                .authorization
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        {
            request = request.header(AUTHORIZATION, header);
        }
        request = match body {
            Payload::Empty => request,
            Payload::Bytes(content_type, bytes) => {
                request.header(CONTENT_TYPE, content_type).body(bytes)
            }
            Payload::Form(form) => request.multipart(form),
        }
        .headers(headers);
        request.build().map_err(|_| Error::Encode)
    }

    pub(crate) async fn exchange(
        &self,
        parts: &[&str],
        mut request: reqwest::Request,
    ) -> Result<reqwest::Response> {
        // Trust has already read the sign-in username from the original JSON.
        let asked = self.0.protobuf.prepare(parts, &mut request);
        let mut response = self
            .0
            .http
            .execute(request)
            .await
            .map_err(|_| Error::Transport)?;
        self.0.protobuf.received(asked, &mut response);
        let headers = response.headers();
        if let Some(sample) = headers
            .get(DATE)
            .and_then(|h| h.to_str().ok())
            .and_then(|date| clock_sample(date, self.now_ms()))
        {
            let mut kept = self.0.offsets.lock().unwrap_or_else(|e| e.into_inner());
            *kept = keep_sample(&kept, sample);
        }
        Ok(response)
    }

    pub(crate) async fn response(mut response: reqwest::Response) -> Result<Response<Vec<u8>>> {
        let protobuf = response.extensions_mut().remove::<protobuf::Negotiation>();
        let headers = response.headers();
        let next_cursor = headers
            .get("x-next-cursor")
            .map(|h| h.to_str().map(str::to_owned).map_err(|_| Error::Decode))
            .transpose()?;
        let status = response.status();
        let limit = if !status.is_success() {
            ERROR_LIMIT
        } else if protobuf.is_some() {
            rchat_fed::pb::api::MAX_BYTES
        } else {
            JSON_LIMIT
        };
        if response.content_length().is_some_and(|n| n > limit as u64) {
            return Err(Error::TooLarge);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| Error::Transport)? {
            if chunk.len() > limit - bytes.len() {
                return Err(Error::TooLarge);
            }
            bytes.extend_from_slice(&chunk);
        }
        if let Some(negotiated) = protobuf {
            bytes = negotiated.decode(status, &bytes, limit)?;
        }
        if !status.is_success() {
            return Err(refusal(status.as_u16(), &bytes));
        }
        Ok(Response {
            value: bytes,
            next_cursor,
        })
    }
}

fn refusal(status: u16, bytes: &[u8]) -> Error {
    let mut raw: Value = serde_json::from_slice(bytes).unwrap_or(Value::Null);
    let kind = raw
        .pointer("/reason/kind")
        .and_then(Value::as_str)
        .map(|word| {
            serde_json::from_value(Value::String(word.to_owned()))
                .map(ReasonKind::Known)
                .unwrap_or_else(|_| ReasonKind::Other(word.to_owned()))
        });
    if matches!(kind, Some(ReasonKind::Other(_))) {
        raw["reason"] = Value::Null;
    }
    let body = serde_json::from_value(raw).unwrap_or_else(|_| wire::ApiErrorBody {
        error: format!("HTTP {status}"),
        reason: None,
        rule_message: None,
        second_factor: None,
        setup: None,
    });
    Error::Api(Box::new(Refusal {
        api: wire::ApiError { status, body },
        kind,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::HeaderMap;

    #[test]
    fn session_label_is_opt_in_and_only_sent_on_session_creation() {
        let make = || Client::builder("https://chat.example");
        let cli = make().session_label("cli").build().unwrap();
        let sdk = make().build().unwrap();
        let label = |client: &Client, parts: &[&str]| {
            let req = client
                .prepare(Method::POST, parts, &[], HeaderMap::new(), Payload::Empty)
                .unwrap();
            req.headers().get("x-rchat-client").cloned()
        };
        for path in [
            &["auth", "login"][..],
            &["auth", "register"],
            &["auth", "recovery"],
            &["auth", "second_factor"],
            &["auth", "oidc", "exchange"],
            &["auth", "forward", "exchange"],
        ] {
            assert_eq!(label(&cli, path).unwrap(), "cli");
            assert!(label(&sdk, path).is_none());
        }
        for path in [
            &["auth", "logout"][..],
            &["pow", "token"],
            &["auth", "recovery", "challenge"],
        ] {
            assert!(label(&cli, path).is_none());
        }
    }
}
