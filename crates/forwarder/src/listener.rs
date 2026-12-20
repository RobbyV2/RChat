//! Loopback entries are private to their caller. Each account and engine gets
//! separate credentials and a port, so an input can never supply its own tag.
use super::{
    Forwarder,
    dial::{basic, headers},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use rchat_route::{Engine, Entry, Tag, guard::Destination};
use secrecy::{ExposeSecret, SecretString};
use std::{
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    num::NonZeroU16,
    sync::Arc,
    time::Duration,
};
use subtle::ConstantTimeEq;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, BufReader, copy_bidirectional},
    net::{TcpListener, TcpStream},
    task::{JoinHandle, JoinSet},
    time::timeout,
};
use zeroize::Zeroizing;

pub enum Principal {
    #[cfg(windows)]
    WebView2 {
        admit: fn(std::net::SocketAddr, std::net::SocketAddr) -> bool,
    },
    Webview {
        own_ports: Vec<u16>,
    },
    Shell {
        own_ports: Vec<u16>,
    },
    Account {
        tag: Tag,
        own_ports: Vec<u16>,
    },
    Engine(Engine),
}

impl Principal {
    fn entry(&self) -> Entry<'_> {
        match self {
            #[cfg(windows)]
            Self::WebView2 { .. } => Entry::Webview { own_ports: &[] },
            Self::Webview { own_ports } | Self::Shell { own_ports } => Entry::Webview { own_ports },
            Self::Account { tag, own_ports } => Entry::Account { tag, own_ports },
            Self::Engine(engine) => Entry::Engine(*engine),
        }
    }
}

const USER: &str = "rchat";
pub struct Endpoint {
    port: NonZeroU16,
    token: Arc<SecretString>,
    task: JoinHandle<()>,
}

impl Endpoint {
    pub fn port(&self) -> NonZeroU16 {
        self.port
    }

    /// Only for configuring the host webview or shell client. Never send this to a page.
    pub fn authentication(&self) -> (&'static str, &str) {
        (USER, self.token.expose_secret())
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Forwarder {
    pub async fn listen(&self, principal: Principal) -> io::Result<Endpoint> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let port =
            NonZeroU16::new(listener.local_addr()?.port()).ok_or(io::ErrorKind::InvalidInput)?;
        let mut key = Zeroizing::new([0u8; 32]);
        getrandom::fill(&mut *key).map_err(|_| io::ErrorKind::Other)?;
        let token = Arc::new(SecretString::from(URL_SAFE_NO_PAD.encode(*key)));
        let local = Arc::new(Local {
            principal,
            forwarder: self.clone(),
            token: token.clone(),
        });
        let task = tokio::spawn(async move {
            let mut tasks = JoinSet::new();
            loop {
                tokio::select! {
                    result = listener.accept() => {
                        let Ok((socket, peer)) = result else { break };
                        if !peer.ip().is_loopback() || tasks.len() >= 1024 {
                            continue;
                        }
                        let local = local.clone();
                        tasks.spawn(async move { local.serve(socket).await });
                    }
                    _ = tasks.join_next(), if !tasks.is_empty() => {}
                }
            }
        });
        Ok(Endpoint { port, token, task })
    }
}

struct Local {
    principal: Principal,
    forwarder: Forwarder,
    token: Arc<SecretString>,
}

type Input = BufReader<TcpStream>;

impl Local {
    async fn serve(&self, socket: TcpStream) {
        let _ = socket.set_nodelay(true);
        let mut input = BufReader::new(socket);
        let handshake = async {
            match self.principal {
                Principal::Webview { .. } => self.http(&mut input, true).await,
                #[cfg(windows)]
                Principal::WebView2 { admit } => {
                    let client = input.get_ref().peer_addr()?;
                    let proxy = input.get_ref().local_addr()?;
                    if !tokio::task::spawn_blocking(move || admit(client, proxy))
                        .await
                        .unwrap_or(false)
                    {
                        return Err(io::ErrorKind::PermissionDenied.into());
                    }
                    self.http(&mut input, false).await
                }
                _ => self.socks(&mut input).await,
            }
        };
        if let Ok(Ok(mut conn)) = timeout(Duration::from_secs(30), handshake).await {
            let _ = copy_bidirectional(&mut input, &mut conn).await;
        }
    }

    async fn http(&self, input: &mut Input, challenge: bool) -> io::Result<super::Connection> {
        let data = headers(input).await?;
        let mut fields = [httparse::EMPTY_HEADER; 64];
        let mut request = httparse::Request::new(&mut fields);
        if !request
            .parse(&data)
            .is_ok_and(|result| result.is_complete())
            || request.method != Some("CONNECT")
        {
            input
                .write_all(
                    b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
                )
                .await?;
            return Err(io::ErrorKind::InvalidData.into());
        }
        if challenge {
            let mut auth = request
                .headers
                .iter()
                .filter(|h| h.name.eq_ignore_ascii_case("Proxy-Authorization"));
            let token = basic(USER, self.token.expose_secret());
            if !auth
                .next()
                .and_then(|h| h.value.strip_prefix(b"Basic "))
                .is_some_and(|v| bool::from(token.as_bytes().ct_eq(v)))
                || auth.next().is_some()
            {
                input.write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=\"RChat\"\r\nConnection: close\r\nContent-Length: 0\r\n\r\n").await?;
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            drop(token);
        }
        let dest = request
            .path
            .and_then(|s| s.rsplit_once(':'))
            .and_then(|(host, port)| Destination::new(host, port.parse().ok()?))
            .ok_or(io::ErrorKind::InvalidData)?;
        drop(data);
        match self.forwarder.connect(self.principal.entry(), dest).await {
            Ok(conn) => {
                input
                    .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                    .await?;
                Ok(conn)
            }
            Err(_) => {
                input.write_all(b"HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\nContent-Length: 0\r\n\r\n").await?;
                Err(io::ErrorKind::ConnectionRefused.into())
            }
        }
    }

    async fn socks(&self, input: &mut Input) -> io::Result<super::Connection> {
        if input.read_u8().await? != 5 || !sized(input).await?.contains(&2) {
            input.write_all(&[5, 255]).await?;
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        input.write_all(&[5, 2]).await?;
        if input.read_u8().await? != 1
            || *sized(input).await? != USER.as_bytes()
            || !bool::from(
                self.token
                    .expose_secret()
                    .as_bytes()
                    .ct_eq(&sized(input).await?),
            )
        {
            input.write_all(&[1, 1]).await?;
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        input.write_all(&[1, 0]).await?;
        let mut command = [0; 3];
        input.read_exact(&mut command).await?;
        if command != [5, 1, 0] {
            input.write_all(&[5, 7, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let host = match input.read_u8().await? {
            1 => IpAddr::V4(Ipv4Addr::from(input.read_u32().await?)).to_string(),
            3 => std::str::from_utf8(&sized(input).await?)
                .map_err(|_| io::ErrorKind::InvalidData)?
                .to_owned(),
            4 => IpAddr::V6(Ipv6Addr::from(input.read_u128().await?)).to_string(),
            _ => return Err(io::ErrorKind::InvalidData.into()),
        };
        let dest =
            Destination::new(&host, input.read_u16().await?).ok_or(io::ErrorKind::InvalidData)?;
        let result = self.forwarder.connect(self.principal.entry(), dest).await;
        input
            .write_all(&[
                5,
                if result.is_ok() { 0 } else { 5 },
                0,
                1,
                0,
                0,
                0,
                0,
                0,
                0,
            ])
            .await?;
        result.map_err(|_| io::ErrorKind::ConnectionRefused.into())
    }
}

async fn sized(input: &mut Input) -> io::Result<Zeroizing<Vec<u8>>> {
    let mut bytes = Zeroizing::new(vec![0; usize::from(input.read_u8().await?)]);
    input.read_exact(&mut bytes).await?;
    Ok(bytes)
}
