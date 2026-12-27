//! A configured MQTT endpoint is immutable. There is no redirect, discovery,
//! proxy fallback or connection to a name supplied by a publication.

use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use rustls::{ClientConfig, RootCertStore, pki_types::ServerName};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpStream,
};
use tokio_rustls::TlsConnector;
use url::{Host, Url};

use crate::net_guard;

pub(super) trait Socket: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Socket for T {}

#[derive(PartialEq, Eq)]
pub(super) enum Endpoint {
    Loopback(SocketAddr),
    /// An HTTPS authority for the site's existing public address guard.
    /// The actual wire protocol on the verified TLS stream is MQTT.
    Secure(Url),
}

fn unavailable() -> io::Error {
    io::Error::other("MQTT connection unavailable")
}

impl Endpoint {
    pub(super) fn parse(raw: &str) -> Option<Self> {
        let (scheme, authority) = raw.split_once("://")?;
        let authority = authority.strip_suffix('/').unwrap_or(authority);
        if !authority.is_ascii()
            || authority.len() > 260
            || authority.contains(['/', '@', '?', '#', '%', '\\'])
            || authority
                .chars()
                .any(|c| c.is_whitespace() || c.is_control())
        {
            return None;
        }
        let (host, port) = if let Some(bracketed) = authority.strip_prefix('[') {
            let (ip, rest) = bracketed.split_once(']')?;
            ip.parse::<std::net::Ipv6Addr>().ok()?;
            (
                ip,
                if rest.is_empty() {
                    None
                } else {
                    Some(rest.strip_prefix(':')?)
                },
            )
        } else {
            authority
                .split_once(':')
                .map_or((authority, None), |(h, p)| (h, Some(p)))
        };
        let port = match port {
            Some(p) if p.bytes().all(|b| b.is_ascii_digit()) => {
                p.parse::<std::num::NonZeroU16>().ok()?.get()
            }
            Some(_) => return None,
            None if scheme == "mqtt" => 1883,
            None => 8883,
        };
        match scheme {
            "mqtt" => {
                let ip = host.parse::<IpAddr>().ok()?;
                ip.is_loopback()
                    .then_some(Self::Loopback(SocketAddr::new(ip, port)))
            }
            "mqtts" => {
                let host = rchat_netguard::Host::parse(host)?;
                if host.blocked()
                    || [".onion", ".i2p", ".local"]
                        .iter()
                        .any(|&suffix| host.as_str().ends_with(suffix))
                {
                    return None;
                }
                let url = Url::parse(&format!("https://{}:{port}/", host.as_str())).ok()?;
                Some(Self::Secure(url))
            }
            _ => None,
        }
    }

    pub(super) async fn open(&self) -> io::Result<Box<dyn Socket>> {
        match self {
            Self::Loopback(addr) => Ok(Box::new(TcpStream::connect(*addr).await?)),
            Self::Secure(url) => {
                let checked = net_guard::check(url, &net_guard::Policy::issuers())
                    .await
                    .map_err(|_| unavailable())?;
                // A deployment with a mandatory application forwarder does
                // not supply direct pins. Never fall back to system DNS.
                let pins = checked.public_pins();
                if pins.is_empty() {
                    return Err(unavailable());
                }
                let name = match url.host().ok_or_else(unavailable)? {
                    Host::Domain(d) => {
                        ServerName::try_from(d.to_owned()).map_err(|_| unavailable())?
                    }
                    Host::Ipv4(ip) => ServerName::IpAddress(IpAddr::V4(ip).into()),
                    Host::Ipv6(ip) => ServerName::IpAddress(IpAddr::V6(ip).into()),
                };
                let roots =
                    RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
                let provider = rustls::crypto::aws_lc_rs::default_provider();
                let tls = ClientConfig::builder_with_provider(Arc::new(provider))
                    .with_safe_default_protocol_versions()
                    .map_err(|_| unavailable())?
                    .with_root_certificates(roots)
                    .with_no_client_auth();
                let stream = TcpStream::connect(pins).await?;
                let socket = TlsConnector::from(Arc::new(tls))
                    .connect(name, stream)
                    .await?;
                Ok(Box::new(socket))
            }
        }
    }
}
