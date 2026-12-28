//! WebSocket client shared by signaling and the two endpoints of a bridge pipe.
use crate::{blocking, local};
use rchat_p2p::{host::Local, proto::bridge};
use rustls::{ClientConfig, RootCertStore, crypto::aws_lc_rs};
use std::{sync::Arc, time::Duration};
use tokio::{net::TcpStream, sync::OnceCell, time::timeout};
use tokio_tungstenite::{
    Connector, MaybeTlsStream, WebSocketStream, connect_async_tls_with_config,
    tungstenite::{
        client::IntoClientRequest,
        http::header::{AUTHORIZATION, HeaderValue},
        protocol::WebSocketConfig,
    },
};
use url::Url;

pub(crate) type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

pub(crate) fn endpoint(instance: &Url, path: &str) -> Result<Url, Local> {
    let scheme = match instance.scheme() {
        "http" => "ws",
        "https" => "wss",
        _ => return Err(Local::new("invalid P2P instance scheme")),
    };
    if !instance.username().is_empty() || instance.password().is_some() {
        return Err(Local::new("credentials in P2P instance URL"));
    }
    let mut url = instance.clone();
    url.set_scheme(scheme)
        .map_err(|_| Local::new("invalid P2P instance URL"))?;
    url.set_path(path);
    url.set_query(None);
    url.set_fragment(None);
    Ok(url)
}

async fn tls() -> Result<Arc<ClientConfig>, Local> {
    // Pick the provider locally, even when another part of the process uses a different one.
    static CONFIG: OnceCell<Arc<ClientConfig>> = OnceCell::const_new();
    CONFIG
        .get_or_try_init(|| {
            blocking(|| {
                let mut roots = RootCertStore::empty();
                roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
                if roots.is_empty() {
                    return Err(Local::new("no system TLS roots"));
                }
                let config =
                    ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
                        .with_safe_default_protocol_versions()
                        .map_err(local)?
                        .with_root_certificates(roots)
                        .with_no_client_auth();
                Ok(Arc::new(config))
            })
        })
        .await
        .cloned()
}

pub(crate) async fn connect(
    url: Url,
    bearer: Option<&str>,
    max: usize,
    wait: Duration,
) -> Result<Socket, Local> {
    upgrade(url, bearer, max, wait)
        .await
        .map(|(socket, _)| socket)
}

/// The private bridge is the only caller with a bearer. A server that
/// ignores its protocol offer still completes a single, usable upgrade.
pub(crate) async fn upgrade(
    url: Url,
    bearer: Option<&str>,
    max: usize,
    wait: Duration,
) -> Result<(Socket, bool), Local> {
    let mut request = url
        .as_str()
        .into_client_request()
        .map_err(|_| Local::new("invalid WebSocket URL"))?;
    if let Some(secret) = bearer {
        if secret.is_empty() {
            return Err(Local::new("empty bridge secret"));
        }
        let mut header = HeaderValue::from_str(&format!("Bearer {secret}"))
            .map_err(|_| Local::new("invalid bridge secret"))?;
        header.set_sensitive(true);
        request.headers_mut().insert(AUTHORIZATION, header);
        request
            .headers_mut()
            .insert(bridge::HEADER, HeaderValue::from_static(bridge::PROTOCOL));
    }
    let connector = match url.scheme() {
        "wss" => Connector::Rustls(tls().await?),
        "ws" => Connector::Plain,
        _ => return Err(Local::new("invalid WebSocket scheme")),
    };
    let config = WebSocketConfig::default()
        .max_message_size(Some(max))
        .max_frame_size(Some(max))
        .write_buffer_size(0)
        .max_write_buffer_size(max + 1024);
    // A signal URL can contain the join proof. Keep it out of error messages.
    let result = timeout(
        wait,
        connect_async_tls_with_config(request, Some(config), true, Some(connector)),
    )
    .await
    .map_err(|_| Local::new("WebSocket connect timeout"))?;
    result
        .map(|(socket, response)| {
            let protobuf = bearer.is_some()
                && response
                    .headers()
                    .get(bridge::HEADER)
                    .is_some_and(|value| value == bridge::PROTOCOL);
            (socket, protobuf)
        })
        .map_err(|_| Local::new("WebSocket connection failed"))
}
