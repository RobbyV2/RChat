//! Read a load balancer's PROXY header before TLS or HTTP reads the stream.
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use axum::serve::Listener;
use futures_util::{StreamExt, future::BoxFuture, stream::FuturesUnordered};
use ppp::{v1, v2};
use tokio::io::AsyncReadExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{Instant, sleep, timeout};

use super::client_ip::Cidr;

const HEADER_MAX: usize = 536;
const WAIT: Duration = Duration::from_secs(5);
const V1: &[u8] = b"PROXY ";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Mode {
    #[default]
    Off,
    Required,
    Optional,
}

#[derive(Clone, Default, Debug)]
pub(crate) struct Config {
    mode: Mode,
    peers: Arc<[Cidr]>,
}

impl Config {
    pub(crate) fn new(mode: &str, peers: Option<&str>) -> anyhow::Result<Self> {
        let mode = match mode {
            "off" => Mode::Off,
            "required" => Mode::Required,
            "optional" => Mode::Optional,
            _ => anyhow::bail!("PROXY_PROTOCOL must be off, required or optional"),
        };
        let mut ranges = Vec::new();
        for item in peers
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let Some(cidr) = Cidr::parse(item).filter(|range| !range.every_address()) else {
                anyhow::bail!(
                    "PROXY_PROTOCOL_PEERS requires balancer addresses or restricted CIDR ranges"
                );
            };
            ranges.push(cidr);
        }
        if mode != Mode::Off && ranges.is_empty() {
            anyhow::bail!(
                "Set PROXY_PROTOCOL_PEERS to the addresses of the load balancers sending PROXY headers"
            );
        }
        Ok(Self {
            mode,
            peers: ranges.into(),
        })
    }

    pub(crate) fn mode(&self) -> Mode {
        self.mode
    }

    fn applies(&self, peer: SocketAddr) -> bool {
        self.mode != Mode::Off && self.peers.iter().any(|range| range.contains(peer.ip()))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProxySource {
    Required(IpAddr),
    Optional(IpAddr),
    Missing(IpAddr),
}

impl ProxySource {
    pub(crate) fn ip(self) -> IpAddr {
        match self {
            Self::Required(ip) | Self::Optional(ip) | Self::Missing(ip) => ip.to_canonical(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Connection {
    pub(crate) peer: SocketAddr,
    pub(crate) source: Option<ProxySource>,
}

impl Connection {
    fn direct(peer: SocketAddr) -> Self {
        Self { peer, source: None }
    }
}

// Peek without consuming a byte of the TLS handshake or HTTP request in optional mode.
// A partial signature stays readable. Back off until it grows or the deadline expires.
async fn header(socket: &mut TcpStream, peer: SocketAddr) -> io::Result<Option<IpAddr>> {
    let mut bytes = [0u8; HEADER_MAX];
    let mut pause = Duration::from_millis(1);
    loop {
        let read = socket.peek(&mut bytes[..v2::PROTOCOL_PREFIX.len()]).await?;
        let prefix = &bytes[..read];
        if read == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if prefix.starts_with(V1) {
            for i in 0..107 {
                bytes[i] = socket.read_u8().await?;
                if bytes[i] == b'\n' {
                    let value = v1::Header::try_from(&bytes[..=i])
                        .map_err(|_| io::ErrorKind::InvalidData)?;
                    return Ok(Some(match value.addresses {
                        v1::Addresses::Tcp4(ip) => ip.source_address.into(),
                        v1::Addresses::Tcp6(ip) => ip.source_address.into(),
                        v1::Addresses::Unknown => peer.ip(),
                    }));
                }
            }
            return Err(io::ErrorKind::InvalidData.into());
        }
        if prefix == v2::PROTOCOL_PREFIX {
            socket.read_exact(&mut bytes[..16]).await?;
            let length = 16 + usize::from(u16::from_be_bytes([bytes[14], bytes[15]]));
            if length > HEADER_MAX {
                return Err(io::ErrorKind::InvalidData.into());
            }
            socket.read_exact(&mut bytes[16..length]).await?;
            let value =
                v2::Header::try_from(&bytes[..length]).map_err(|_| io::ErrorKind::InvalidData)?;
            if value.command == v2::Command::Local {
                return Ok(Some(peer.ip()));
            }
            if value.protocol != v2::Protocol::Stream {
                return Err(io::ErrorKind::InvalidData.into());
            }
            return Ok(Some(match value.addresses {
                v2::Addresses::IPv4(ip) => ip.source_address.into(),
                v2::Addresses::IPv6(ip) => ip.source_address.into(),
                _ => return Err(io::ErrorKind::InvalidData.into()),
            }));
        }
        if !V1.starts_with(prefix) && !v2::PROTOCOL_PREFIX.starts_with(prefix) {
            return Ok(None);
        }
        sleep(pause).await;
        pause = (pause * 2).min(Duration::from_millis(16));
    }
}

type Pending = (TcpStream, SocketAddr, io::Result<Option<IpAddr>>);

pub(crate) struct ProxyListener {
    tcp: TcpListener,
    config: Config,
    pending: FuturesUnordered<BoxFuture<'static, Pending>>,
    deadline: Duration,
    next_note: Instant,
    missing: u64,
}

impl ProxyListener {
    pub(crate) fn new(tcp: TcpListener, config: Config) -> Self {
        Self {
            tcp,
            config,
            pending: FuturesUnordered::new(),
            deadline: WAIT,
            next_note: Instant::now(),
            missing: 0,
        }
    }

    fn missing_header(&mut self) {
        self.missing += 1;
        let now = Instant::now();
        if now >= self.next_note {
            self.next_note = now + Duration::from_secs(60);
            tracing::warn!(connections = self.missing, mode = ?self.config.mode, "missing PROXY header from a listed load balancer");
            self.missing = 0;
        }
    }
}

impl Listener for ProxyListener {
    type Io = TcpStream;
    type Addr = Connection;

    async fn accept(&mut self) -> (TcpStream, Connection) {
        if self.config.mode == Mode::Off {
            let (socket, addr) = Listener::accept(&mut self.tcp).await;
            return (socket, Connection::direct(addr));
        }
        loop {
            tokio::select! {
                Some((socket, peer, result)) = self.pending.next(), if !self.pending.is_empty() => {
                    let source = match result {
                        Ok(Some(ip)) if self.config.mode == Mode::Required => ProxySource::Required(ip),
                        Ok(Some(ip)) => ProxySource::Optional(ip),
                        Ok(None) if self.config.mode == Mode::Optional => {
                            self.missing_header();
                            ProxySource::Missing(peer.ip())
                        }
                        Ok(None) | Err(_) => {
                            self.missing_header();
                            continue;
                        }
                    };
                    return (socket, Connection { peer, source: Some(source) });
                }
                (mut socket, peer) = Listener::accept(&mut self.tcp), if self.pending.len() < 256 => {
                    if !self.config.applies(peer) {
                        return (socket, Connection::direct(peer));
                    }
                    let deadline = self.deadline;
                    self.pending.push(Box::pin(async move {
                        let result = timeout(deadline, header(&mut socket,peer)).await
                            .unwrap_or_else(|_| Err(io::ErrorKind::TimedOut.into()));
                        (socket, peer, result)
                    }));
                }
            }
        }
    }

    fn local_addr(&self) -> io::Result<Connection> {
        self.tcp.local_addr().map(Connection::direct)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::client_ip::{ClientIp, ProxyTrust};
    use axum::extract::ConnectInfo;
    use axum::http::{HeaderMap, Request};
    use tokio::io::AsyncWriteExt;

    const LOCAL: &str = "127.0.0.1";
    const GET: &[u8] = b"GET /api/ready HTTP/1.1\r\n\r\n";
    const V4: &[u8] = b"PROXY TCP4 192.0.2.7 10.0.0.9 54321 443\r\n";

    async fn listen(mode: &str, peers: &str) -> ProxyListener {
        let tcp = TcpListener::bind((LOCAL, 0)).await.unwrap();
        ProxyListener::new(tcp, Config::new(mode, Some(peers)).unwrap())
    }

    async fn connect(listener: &ProxyListener, bytes: &[u8]) -> TcpStream {
        let mut client = TcpStream::connect(listener.local_addr().unwrap().peer)
            .await
            .unwrap();
        client.write_all(bytes).await.unwrap();
        client
    }

    async fn accepted(listener: &mut ProxyListener, bytes: &[u8], want: &[u8]) -> Connection {
        let client = connect(listener, bytes).await;
        let (mut socket, connection) = timeout(Duration::from_secs(2), listener.accept())
            .await
            .unwrap();
        assert_eq!(connection.peer, client.local_addr().unwrap());
        let mut received = vec![0; want.len()];
        timeout(Duration::from_secs(2), socket.read_exact(&mut received))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(received, want);
        connection
    }

    #[test]
    fn explicit_balancer_ranges_only() {
        for bad in ["", " ", "0.0.0.0/0", "::/0", "garbage", "::ffff:0.0.0.0/96"] {
            assert!(Config::new("required", Some(bad)).is_err());
            assert!(Config::new("optional", Some(bad)).is_err());
        }
        assert!(Config::new("optional", None).is_err());
        assert!(Config::new("on", Some(LOCAL)).is_err());
        assert!(Config::new("off", None).is_ok());
        assert!(Config::new("required", Some("192.0.2.7, 2001:db8::/48")).is_ok());
    }

    #[tokio::test]
    async fn direct_connections_are_untouched() {
        for (mode, peers) in [
            ("required", "192.0.2.7"),
            ("optional", "192.0.2.7"),
            ("off", LOCAL),
        ] {
            let mut listener = listen(mode, peers).await;
            for bytes in [GET, V4] {
                assert_eq!(accepted(&mut listener, bytes, bytes).await.source, None);
            }
        }
    }

    #[tokio::test]
    async fn v1_and_v2_leave_http_and_tls_bytes_in_place() {
        let mut listener = listen("required", LOCAL).await;
        let quiet = connect(&listener, b"PRO").await;
        let binary = [
            v2::PROTOCOL_PREFIX,
            &[
                0x21, 0x11, 0, 15, 192, 0, 2, 9, 127, 0, 0, 1, 4, 0, 1, 187, 1, 0, 0,
            ],
        ]
        .concat();
        let local = [v2::PROTOCOL_PREFIX, &[0x20, 0, 0, 0]].concat();
        for (prefix, source) in [
            (V4, "192.0.2.7"),
            (b"PROXY TCP6 2001:db8::17 ::1 2000 8443\r\n", "2001:db8::17"),
            (binary.as_slice(), "192.0.2.9"),
            (local.as_slice(), LOCAL),
        ] {
            for rest in [GET, &[22, 3, 1, 0, 7]] {
                let info = accepted(&mut listener, &[prefix, rest].concat(), rest).await;
                assert_eq!(
                    info.source,
                    Some(ProxySource::Required(source.parse().unwrap()))
                );
            }
        }
        drop(quiet);
    }

    #[tokio::test]
    async fn optional_mode_preserves_plain_requests_and_never_trusts_the_declared_address() {
        let mut listener = listen("optional", LOCAL).await;
        let client_ip = ClientIp(ProxyTrust::from_config(true, None).unwrap());
        for (bytes, ip) in [
            (GET.to_vec(), LOCAL),
            ([V4, GET].concat(), "192.0.2.7"),
            (
                [b"PROXY TCP4 127.0.0.1 10.0.0.9 55 80\r\n".as_slice(), GET].concat(),
                LOCAL,
            ),
        ] {
            let info = accepted(&mut listener, &bytes, GET).await;
            assert_eq!(
                info.source,
                Some(if bytes == GET {
                    ProxySource::Missing(ip.parse().unwrap())
                } else {
                    ProxySource::Optional(ip.parse().unwrap())
                })
            );
            let mut req = Request::builder()
                .header("x-forwarded-for", "192.0.2.101")
                .body(())
                .unwrap();
            req.extensions_mut().insert(ConnectInfo(info));
            assert_eq!(client_ip.extract(&req), Some(ip.parse().unwrap()));
            assert_eq!(ClientIp::direct_peer(req.extensions()), None);
            assert_eq!(
                ClientIp::peer(req.extensions()),
                Some(LOCAL.parse().unwrap())
            );
            assert_eq!(
                client_ip.exact(req.extensions(), &HeaderMap::new()),
                Some(ip.parse().unwrap())
            );
        }
    }

    #[tokio::test]
    async fn malformed_missing_and_stalled_headers_are_closed() {
        let mut listener = listen("required", LOCAL).await;
        listener.deadline = Duration::from_millis(60);
        let long = [v2::PROTOCOL_PREFIX, &[0x21, 0x11, 2, 9]].concat();
        for bad in [
            GET,
            b"PROXY TCP4 x y 10 20\r\n",
            b"PROXY ",
            b"",
            long.as_slice(),
            &[b'P'; 600],
        ] {
            let mut client = connect(&listener, bad).await;
            let wait = async {
                tokio::select! {
                    _ = listener.accept() => panic!("invalid header accepted"),
                    result = client.read_u8() => assert!(result.is_err()),
                }
            };
            timeout(Duration::from_secs(2), wait).await.unwrap();
        }
        assert_eq!(listener.missing, 5);
    }
}
