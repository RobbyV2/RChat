//! Loopback entries are private to their caller. Each account and engine gets
//! separate credentials and a port, so an input can never supply its own tag.
use super::Forwarder;
mod page;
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

/// Owns one hidden-service gateway. Dropping it also closes upgraded sockets.
pub struct Gateway(Endpoint);

impl Gateway {
    /// Treat the URL as a credential. The path is scoped to this account and host.
    pub fn url(&self) -> SecretString {
        SecretString::from(format!(
            "http://127.0.0.1:{}/g/{}/",
            self.0.port,
            self.0.token.expose_secret()
        ))
    }
}

struct Site {
    destination: Destination,
    #[cfg(windows)]
    admit: fn(std::net::SocketAddr, std::net::SocketAddr) -> bool,
}

pub enum Principal {
    // Android WebView cannot distinguish a proxy challenge from an origin
    // challenge. This random loopback port is never used by other platforms.
    #[cfg(target_os = "android")]
    Android,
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
            #[cfg(target_os = "android")]
            Self::Android => Entry::Webview { own_ports: &[] },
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
        self.bind(principal, None).await
    }

    pub async fn gateway(
        &self,
        account: String,
        destination: Destination,
        #[cfg(windows)] admit: fn(std::net::SocketAddr, std::net::SocketAddr) -> bool,
    ) -> io::Result<Gateway> {
        let name = destination.host().as_str();
        if account.is_empty()
            || account.len() > 256
            || account.chars().any(char::is_control)
            || !(name.ends_with(".onion") || name.ends_with(".i2p"))
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let site = Site {
            destination,
            #[cfg(windows)]
            admit,
        };
        let principal = Principal::Account {
            tag: Tag::Account(account),
            own_ports: Vec::new(),
        };
        self.bind(principal, Some(site)).await.map(Gateway)
    }

    async fn bind(&self, principal: Principal, site: Option<Site>) -> io::Result<Endpoint> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let port =
            NonZeroU16::new(listener.local_addr()?.port()).ok_or(io::ErrorKind::InvalidInput)?;
        let mut key = Zeroizing::new([0u8; 32]);
        getrandom::fill(&mut *key).map_err(|_| io::ErrorKind::Other)?;
        let token = Arc::new(SecretString::from(URL_SAFE_NO_PAD.encode(*key)));
        let local = Arc::new(Local {
            principal,
            site,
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
    site: Option<Site>,
    forwarder: Forwarder,
    token: Arc<SecretString>,
}

type Input = BufReader<TcpStream>;

impl Local {
    async fn serve(self: Arc<Self>, socket: TcpStream) {
        let _ = socket.set_nodelay(true);
        #[cfg(windows)]
        {
            let check = match self.principal {
                Principal::WebView2 { admit } => Some(admit),
                _ => self.site.as_ref().map(|s| s.admit),
            };
            if let Some(check) = check {
                let (Ok(client), Ok(proxy)) = (socket.peer_addr(), socket.local_addr()) else {
                    return;
                };
                if !tokio::task::spawn_blocking(move || check(client, proxy))
                    .await
                    .unwrap_or(false)
                {
                    return;
                }
                return self.http(socket, false).await;
            }
        }
        #[cfg(target_os = "android")]
        if matches!(self.principal, Principal::Android) {
            return self.http(socket, false).await;
        }
        if self.site.is_some() {
            return self.http(socket, false).await;
        }
        if matches!(self.principal, Principal::Webview { .. }) {
            return self.http(socket, true).await;
        }
        let mut input = BufReader::new(socket);
        if let Ok(Ok(mut conn)) = timeout(Duration::from_secs(30), self.socks(&mut input)).await {
            let _ = copy_bidirectional(&mut input, &mut conn).await;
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
