//! The desktop installs this connector once, before starting any server.
//! A checked name reaches the forwarder unchanged. It is resolved only after
//! the forwarder selects a route, and only a direct route uses device DNS.
use hyper::{
    Request, Version,
    client::conn::{http1, http2},
    header::HOST,
};
use hyper_util::rt::{TokioExecutor, TokioIo};
use rchat_netguard::{Destination, Guard, OperatorServices, Outbound};
use reqwest::{Body, Response, ResponseBuilderExt};
use std::{
    future::Future,
    io,
    pin::Pin,
    sync::{Arc, OnceLock},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    time::{Instant, timeout, timeout_at},
};
use url::Url;

trait Socket: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Socket for T {}
type Dial = Pin<Box<dyn Future<Output = io::Result<Box<dyn Socket>>> + Send>>;
type Connector = Arc<dyn Fn(Outbound, bool, bool) -> Dial + Send + Sync>;
static CONNECTOR: OnceLock<Connector> = OnceLock::new();

/// The last two inputs select TLS and HTTP/2, respectively. The shell supplies
/// the same forwarder for each server restart in this process.
pub fn install_connector<F, Fut, S>(dial: F) -> io::Result<()>
where
    F: Fn(Outbound, bool, bool) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = io::Result<S>> + Send + 'static,
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    CONNECTOR
        .set(Arc::new(move |permit, tls, h2| {
            let socket = dial(permit, tls, h2);
            Box::pin(async move { Ok(Box::new(socket.await?) as Box<dyn Socket>) })
        }))
        .map_err(|_| io::Error::other("Server connector already installed"))
}

#[cfg(test)]
tokio::task_local!(static TEST_DIAL: Connector);

fn current() -> Option<Connector> {
    #[cfg(test)]
    if let Ok(dial) = TEST_DIAL.try_with(Arc::clone) {
        return Some(dial);
    }
    CONNECTOR.get().cloned()
}

pub(crate) fn installed() -> bool {
    current().is_some()
}

pub(crate) enum Permit {
    Single(Outbound),
    Services(OperatorServices),
}

impl Permit {
    fn for_url(&self, url: &Url) -> Result<Outbound, SendError> {
        let dest = Destination::from_url(url).ok_or(SendError::Denied)?;
        match self {
            Self::Single(value) if value.destination() == &dest => Ok(value.clone()),
            Self::Single(_) => Err(SendError::Denied),
            Self::Services(services) => {
                if let Some(value) = services.configured(&dest) {
                    return Ok(value);
                }
                // An identity provider can publish a separate endpoint. An
                // unlisted name never inherits the issuer's private-network access.
                if url.scheme() != "https" {
                    return Err(SendError::Denied);
                }
                Guard::default().public(dest).map_err(|_| SendError::Denied)
            }
        }
    }
}

pub(crate) struct Transport {
    dial: Connector,
    permit: Permit,
    total: Duration,
    connect: Duration,
    http2: bool,
}

#[derive(Debug)]
pub enum SendError {
    Request(reqwest::Error),
    Denied,
    Connect,
    Timeout,
    Protocol,
}

impl std::fmt::Display for SendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Request(_) => "request failed",
            Self::Denied => "destination unavailable",
            Self::Connect => "connection failed",
            Self::Timeout => "timed out",
            Self::Protocol => "invalid HTTP response",
        })
    }
}
impl std::error::Error for SendError {}

impl SendError {
    pub fn without_url(self) -> Self {
        match self {
            Self::Request(error) => Self::Request(error.without_url()),
            other => other,
        }
    }

    pub fn is_timeout(&self) -> bool {
        matches!(self, Self::Timeout) || matches!(self, Self::Request(e) if e.is_timeout())
    }
    pub fn is_connect(&self) -> bool {
        matches!(self, Self::Connect) || matches!(self, Self::Request(e) if e.is_connect())
    }
}

impl Transport {
    pub(crate) fn new(
        permit: Permit,
        total: Duration,
        connect: Duration,
        http2: bool,
    ) -> Option<Arc<Self>> {
        let dial = current()?;
        Some(Arc::new(Self {
            dial,
            permit,
            total,
            connect,
            http2,
        }))
    }

    pub(super) async fn send(&self, req: reqwest::Request) -> Result<Response, SendError> {
        self.send_stream(req, true).await
    }

    pub(super) async fn send_stream(
        &self,
        req: reqwest::Request,
        bound_body: bool,
    ) -> Result<Response, SendError> {
        let deadline = Instant::now() + req.timeout().copied().unwrap_or(self.total);
        timeout_at(deadline, self.request(req, bound_body.then_some(deadline)))
            .await
            .map_err(|_| SendError::Timeout)?
    }

    async fn request(
        &self,
        mut req: reqwest::Request,
        deadline: Option<Instant>,
    ) -> Result<Response, SendError> {
        req.url_mut().set_fragment(None);
        let tls = match req.url().scheme() {
            "https" => true,
            "http" => false,
            _ => return Err(SendError::Denied),
        };
        let permit = self.permit.for_url(req.url())?;
        let url = req.url().clone();
        let mut request: Request<Body> = req.try_into().map_err(SendError::Request)?;
        let socket = timeout(self.connect, (self.dial)(permit, tls, self.http2))
            .await
            .map_err(|_| SendError::Timeout)?
            .map_err(|_| SendError::Connect)?;
        let io = TokioIo::new(socket);
        // Keep the same deadline through body streaming. Every redirect goes
        // back through the caller for a new policy decision and connection.
        let response = if self.http2 {
            *request.version_mut() = Version::HTTP_2;
            let (mut sender, connection) = http2::handshake(TokioExecutor::new(), io)
                .await
                .map_err(|_| SendError::Protocol)?;
            drive(connection, deadline);
            sender.send_request(request).await
        } else {
            let authority = request
                .uri()
                .authority()
                .ok_or(SendError::Denied)?
                .as_str()
                .parse()
                .map_err(|_| SendError::Denied)?;
            request.headers_mut().entry(HOST).or_insert(authority);
            *request.uri_mut() = request
                .uri()
                .path_and_query()
                .ok_or(SendError::Denied)?
                .as_str()
                .parse()
                .map_err(|_| SendError::Denied)?;
            let (mut sender, connection) = http1::handshake(io)
                .await
                .map_err(|_| SendError::Protocol)?;
            drive(connection, deadline);
            sender.send_request(request).await
        }
        .map_err(|_| SendError::Protocol)?;
        let (parts, body) = response.into_parts();
        let mut response = hyper::Response::builder()
            .status(parts.status)
            .version(parts.version)
            .url(url)
            .body(Body::wrap(body))
            .map_err(|_| SendError::Protocol)?;
        *response.headers_mut() = parts.headers;
        response.extensions_mut().extend(parts.extensions);
        Ok(Response::from(response))
    }
}

fn drive(future: impl Future + Send + 'static, deadline: Option<Instant>) {
    tokio::spawn(async move {
        match deadline {
            Some(at) => {
                let _ = timeout_at(at, future).await;
            }
            None => {
                let _ = future.await;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{net_guard, outbound::Value};
    use tokio::io::{AsyncReadExt, AsyncWriteExt, duplex};

    const LIMIT: Duration = Duration::from_secs(3);

    #[tokio::test]
    async fn the_apps_own_server_sends_previews_through_the_route() {
        let dial: Connector = Arc::new(|permit, tls, h2| {
            assert_eq!(permit.destination().host().as_str(), "story.invalid");
            assert_eq!(permit.destination().port(), 443);
            assert!(!permit.is_configured());
            assert!(tls && !h2);
            Box::pin(async {
                let (stream, mut peer) = duplex(1024);
                tokio::spawn(async move {
                    let mut bytes = [0; 1024];
                    let n = peer.read(&mut bytes).await.unwrap();
                    let request = String::from_utf8_lossy(&bytes[..n]).to_lowercase();
                    assert!(request.starts_with("get /link?q=1 http/1.1\r\n"));
                    assert!(request.contains("\r\nhost: story.invalid\r\n"));
                    assert!(request.contains("\r\nuser-agent: rchat-embed/1.0\r\n"));
                    peer.write_all(b"HTTP/1.1 302 Found\r\nLocation: http://localhost/\r\nContent-Length: 4\r\n\r\nnext").await.unwrap();
                });
                Ok(Box::new(stream) as Box<dyn Socket>)
            })
        });
        TEST_DIAL
            .scope(dial, async {
                let url: Url = "https://story.invalid/link?q=1#ignore".parse().unwrap();
                let policy = net_guard::Policy::previews();
                let checked = net_guard::check(&url, &policy).await.unwrap();
                let client = checked.client(LIMIT, LIMIT).unwrap();
                let response = client
                    .get(url)
                    .header("user-agent", Value::Fixed("rchat-embed/1.0"))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(response.status(), 302);
                assert_eq!(response.text().await.unwrap(), "next");
                assert!(matches!(
                    client.get("https://other.invalid/").send().await,
                    Err(SendError::Denied)
                ));
                assert!(
                    net_guard::check(&"http://localhost/".parse().unwrap(), &policy)
                        .await
                        .is_err()
                );
            })
            .await;
    }

    #[tokio::test]
    async fn configured_origins_keep_their_ports_and_a_stalled_connector_times_out() {
        let dial: Connector = Arc::new(|permit, tls, h2| {
            assert!(permit.is_configured() && !tls && !h2);
            assert_eq!(permit.destination().port(), 9000);
            Box::pin(std::future::pending())
        });
        TEST_DIAL
            .scope(dial, async {
                let url = "http://127.0.0.1:9000/hook";
                let client =
                    net_guard::operator_client([url], LIMIT, Some(Duration::from_millis(20)))
                        .unwrap();
                assert!(
                    client
                        .post(url)
                        .body(b"ok".to_vec())
                        .send()
                        .await
                        .unwrap_err()
                        .is_timeout()
                );
                assert!(matches!(
                    client.get("http://127.0.0.1:9001/").send().await,
                    Err(SendError::Denied)
                ));
            })
            .await;
    }

    #[tokio::test]
    async fn an_app_http2_request_keeps_the_origin_and_body() {
        let dial: Connector = Arc::new(|permit, tls, h2| {
            assert!(tls && h2 && !permit.is_configured());
            Box::pin(async {
                let (stream, peer) = duplex(4096);
                tokio::spawn(async move {
                    let service = hyper::service::service_fn(
                        async |request: Request<hyper::body::Incoming>| {
                            assert_eq!(request.version(), Version::HTTP_2);
                            assert_eq!(request.uri(), "https://notify.invalid/api/send");
                            let body = axum::body::to_bytes(
                                axum::body::Body::new(request.into_body()),
                                100,
                            )
                            .await
                            .unwrap();
                            assert_eq!(&body[..], b"message");
                            Ok::<_, std::convert::Infallible>(hyper::Response::new(Body::from(
                                "sent",
                            )))
                        },
                    );
                    let _ = hyper::server::conn::http2::Builder::new(TokioExecutor::new())
                        .serve_connection(TokioIo::new(peer), service)
                        .await;
                });
                Ok(Box::new(stream) as Box<dyn Socket>)
            })
        });
        TEST_DIAL
            .scope(dial, async {
                let url: Url = "https://notify.invalid/api/send".parse().unwrap();
                let checked = net_guard::check(&url, &net_guard::Policy::issuers())
                    .await
                    .unwrap();
                let client = checked.http2_client(LIMIT, LIMIT).unwrap();
                let response = client
                    .post(url)
                    .body(b"message".to_vec())
                    .send()
                    .await
                    .unwrap();
                assert_eq!(response.text().await.unwrap(), "sent");
            })
            .await;
    }

    #[tokio::test]
    async fn an_operator_bucket_signs_requests_to_its_own_origin_through_the_connector() {
        use crate::outbound::storage::Storage as _;
        use s3::{Bucket, Region, creds::Credentials};
        use std::sync::atomic::{AtomicUsize, Ordering};
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        let dial: Connector = Arc::new(move |permit, tls, h2| {
            assert!(permit.is_configured() && !tls && !h2);
            assert_eq!(permit.destination().host().as_str(), "minio.invalid");
            assert_eq!(permit.destination().port(), 9000);
            let n = seen.fetch_add(1, Ordering::Relaxed);
            Box::pin(async move {
                let (stream, mut peer) = duplex(8192);
                tokio::spawn(async move {
                    let mut bytes = [0; 8192];
                    let len = peer.read(&mut bytes).await.unwrap();
                    let request = String::from_utf8_lossy(&bytes[..len]).to_lowercase();
                    let method = ["put", "get", "get", "delete"][n];
                    assert!(request.starts_with(&format!("{method} /media/one http/1.1\r\n")));
                    assert!(request.contains("\r\nhost: minio.invalid:9000\r\n"));
                    assert!(request.contains("\r\nauthorization: aws4-hmac-sha256 "));
                    let response: &[u8] = match n {
                        0 => {
                            assert!(request.ends_with("abc"));
                            b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n"
                        }
                        1 => b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nabc",
                        2 => {
                            assert!(request.contains("\r\nrange: bytes=1-2\r\n"));
                            b"HTTP/1.1 206 Partial Content\r\nContent-Length: 2\r\n\r\nbc"
                        }
                        _ => b"HTTP/1.1 204 No Content\r\n\r\n",
                    };
                    peer.write_all(response).await.unwrap();
                });
                Ok(Box::new(stream) as Box<dyn Socket>)
            })
        });
        TEST_DIAL
            .scope(dial, async {
                let region = Region::Custom {
                    region: "us-east-1".into(),
                    endpoint: "http://minio.invalid:9000".into(),
                };
                let credentials =
                    Credentials::new(Some("fixture"), Some("test-only"), None, None, None).unwrap();
                let bucket = Bucket::new("media", region, credentials)
                    .unwrap()
                    .with_path_style();
                bucket
                    .upload_object("one".into(), b"abc", "text/plain")
                    .await
                    .unwrap();
                assert_eq!(bucket.read_object("one".into()).await.unwrap(), b"abc");
                let mut writer = Vec::new();
                assert_eq!(
                    bucket
                        .stream_range("one".into(), 1, 2, &mut writer)
                        .await
                        .unwrap(),
                    206
                );
                assert_eq!(writer, b"bc");
                bucket.remove_object("one").await.unwrap();
            })
            .await;
        assert_eq!(calls.load(Ordering::Relaxed), 4);
    }
}
