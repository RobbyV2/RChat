use super::{ProxyState as Error, Secrets, auto::Automatic};
use base64::{Engine, engine::general_purpose::STANDARD};
use rchat_route::{
    Entry, Hop, Path, Policy, Protocol, Route, admit, admit_auto_direct,
    guard::{Host, Lookups, Refusal},
};
use secrecy::{ExposeSecret, SecretString};
use shadowsocks::{
    ProxyClientStream, ServerConfig,
    config::ServerType,
    context::{Context, SharedContext},
    relay::socks5::Address,
};
use std::{
    io,
    net::{IpAddr, SocketAddr},
    sync::Arc,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::{TcpStream, lookup_host},
    sync::OnceCell,
    task::spawn_blocking,
};
use tokio_rustls::{
    TlsConnector,
    rustls::{ClientConfig, RootCertStore, crypto::aws_lc_rs, pki_types::ServerName},
};
use tokio_socks::{
    TargetAddr,
    tcp::{Socks4Stream, Socks5Stream},
};
use zeroize::Zeroizing;

pub trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<S: AsyncRead + AsyncWrite + Send + Unpin> Stream for S {}
type Socket = Box<dyn Stream>;

// Pre-resolve once, only for a direct route. A proxied server request never
// reaches the device resolver, even if the SOCKS hop asks for local DNS.
enum Answers {
    Pending,
    Requested,
    Resolved(Vec<IpAddr>),
}

impl Lookups for Answers {
    fn device(&mut self, _: &Host) -> Result<Vec<IpAddr>, Refusal> {
        match std::mem::replace(self, Self::Requested) {
            Self::Resolved(ips) => Ok(ips),
            _ => Err(Refusal::Lookup),
        }
    }

    fn hop(&mut self, _: &Host) -> Option<Result<Vec<IpAddr>, Refusal>> {
        None
    }
}

#[derive(Clone)]
pub(crate) struct Dialer {
    secrets: Arc<dyn Secrets>,
    auto: Arc<Automatic>,
    connector: Arc<OnceCell<TlsConnector>>,
    h2: Arc<OnceCell<TlsConnector>>,
    shadowsocks: Arc<OnceCell<SharedContext>>,
}

impl Dialer {
    pub fn new(secrets: Arc<dyn Secrets>) -> Self {
        Self {
            secrets,
            auto: Arc::default(),
            connector: Arc::default(),
            h2: Arc::default(),
            shadowsocks: Arc::default(),
        }
    }

    async fn password(&self, hop: &Hop) -> Result<SecretString, Error> {
        let store = self.secrets.clone();
        let hop = hop.clone();
        spawn_blocking(move || store.read(&hop))
            .await
            .ok()
            .flatten()
            .filter(|s| s.expose_secret().len() <= 1024)
            .ok_or(Error::Auth)
    }

    pub(crate) async fn tls(&self, host: &Host, socket: Socket, h2: bool) -> Result<Socket, Error> {
        let name = match host.literal() {
            Some(ip) => ServerName::IpAddress(ip.into()),
            None => ServerName::try_from(host.as_str().to_owned()).map_err(|_| Error::Refused)?,
        };
        let cache = if h2 { &self.h2 } else { &self.connector };
        let connector = cache
            .get_or_try_init(|| async {
                spawn_blocking(move || {
                    let mut roots = RootCertStore::empty();
                    roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
                    tls_connector(roots, h2)
                })
                .await
                .map_err(|_| Error::Unreachable)?
            })
            .await?;
        let tls = connector
            .connect(name, socket)
            .await
            .map_err(|_| Error::Refused)?;
        if h2 && tls.get_ref().1.alpn_protocol() != Some(b"h2".as_slice()) {
            return Err(Error::Refused);
        }
        Ok(Box::new(tls))
    }

    pub async fn open(
        &self,
        policy: &Policy,
        entry: Entry<'_>,
        route: &Route,
    ) -> Result<Socket, Error> {
        let dest = &route.target().destination;
        let host = dest.host();
        let port = dest.port();
        let opt_in;
        let entry = match entry {
            Entry::Server(outbound) if policy.stored.previews_through_proxy() => {
                opt_in = outbound.allow_proxy_names();
                Entry::Server(&opt_in)
            }
            entry => entry,
        };
        let server = matches!(entry, Entry::Server(_));
        let automatic;
        let path = match route.path() {
            Path::System | Path::Pac(_) => {
                automatic = self.auto.resolve(route.path(), dest).await?;
                &automatic
            }
            path => path,
        };
        let check = |answers: &mut Answers| {
            if matches!(path, Path::Direct) && !route.udp() {
                admit_auto_direct(policy, entry, route, answers)
            } else {
                admit(policy, entry, route, answers)
            }
        };
        let mut answers = Answers::Pending;
        let first = check(&mut answers);
        let admitted = if matches!(path, Path::Direct) && matches!(answers, Answers::Requested) {
            answers = Answers::Resolved(
                lookup_host((host.as_str(), port))
                    .await
                    .map_err(|_| Error::Unreachable)?
                    .take(65)
                    .map(|s| s.ip())
                    .collect(),
            );
            check(&mut answers)
        } else {
            first
        }
        .map_err(|reason| Error::denied(reason, dest))?;
        match path {
            Path::Direct => tcp(admitted.pins().ok_or(Error::Refused)?).await,
            Path::Hops(hops) => {
                let target = match admitted.pins().and_then(|p| p.first()) {
                    Some(ip) => TargetAddr::Ip(*ip),
                    None => address(host, port),
                };
                self.chain(hops, target, server).await
            }
            Path::Held(why) => Err(Error::Held(*why)),
            _ => Err(Error::Refused),
        }
    }

    async fn chain(
        &self,
        hops: &[Hop],
        target: TargetAddr<'_>,
        server: bool,
    ) -> Result<Socket, Error> {
        let Some(Hop::External { host, port, .. }) = hops.first() else {
            return Err(Error::Refused);
        };
        // Only the first proxy's name is looked up here. Subsequent proxy names
        // travel over the preceding connection, just like the final destination.
        let mut stream = match host.literal() {
            Some(ip) => tcp(&[SocketAddr::new(ip, port.get())]).await?,
            None => {
                let addresses: Vec<_> = lookup_host((host.as_str(), port.get()))
                    .await
                    .map_err(|_| Error::Unreachable)?
                    .take(64)
                    .collect();
                tcp(&addresses).await?
            }
        };
        for (i, hop) in hops.iter().enumerate() {
            let Hop::External {
                protocol,
                host,
                user,
                port,
                ..
            } = hop
            else {
                return Err(Error::Refused);
            };
            let next = match hops.get(i + 1) {
                Some(Hop::External { host, port, .. }) => address(host, port.get()),
                Some(_) => return Err(Error::Refused),
                None => target.clone(),
            };
            let user = user.as_deref();
            stream = match protocol {
                Protocol::Http { tls } => {
                    if *tls {
                        stream = self.tls(host, stream, false).await?;
                    }
                    let auth = match user {
                        Some(name) => Some((name, self.password(hop).await?)),
                        None => None,
                    };
                    connect_http(stream, next, auth).await?
                }
                Protocol::Socks4a => {
                    let connected = if let Some(name) = user {
                        // tokio-socks uses a fixed 513-byte SOCKS4 request buffer.
                        if let TargetAddr::Domain(domain, _) = &next
                            && name.len() + domain.len() + 10 > 513
                        {
                            return Err(Error::Refused);
                        }
                        Socks4Stream::connect_with_userid_and_socket(stream, next, name).await
                    } else {
                        Socks4Stream::connect_with_socket(stream, next).await
                    };
                    connected.map_err(socks_error)?.into_inner()
                }
                Protocol::Socks5 { remote_dns } => {
                    let next = match next {
                        TargetAddr::Domain(name, port) if !*remote_dns && !server => {
                            let addrs: Vec<_> = lookup_host((name.as_ref(), port))
                                .await
                                .map_err(|_| Error::Unreachable)?
                                .take(65)
                                .collect();
                            if addrs.len() > 64
                                || addrs
                                    .iter()
                                    .any(|addr| rchat_route::guard::local(addr.ip()))
                            {
                                return Err(Error::Blocked {
                                    host: name.into_owned(),
                                    port,
                                });
                            }
                            TargetAddr::Ip(*addrs.first().ok_or(Error::Unreachable)?)
                        }
                        other => other,
                    };
                    let connected = if let Some(name) = user {
                        let pass = self.password(hop).await?;
                        Socks5Stream::connect_with_password_and_socket(
                            stream,
                            next,
                            name,
                            pass.expose_secret(),
                        )
                        .await
                    } else {
                        Socks5Stream::connect_with_socket(stream, next).await
                    };
                    connected.map_err(socks_error)?.into_inner()
                }
                Protocol::Shadowsocks { method } => {
                    let key = self.password(hop).await?;
                    if key.expose_secret().is_empty() {
                        return Err(Error::Auth);
                    }
                    let cipher = method.parse().map_err(|_| Error::Refused)?;
                    let config = ServerConfig::new(
                        ss_address(address(host, port.get())),
                        key.expose_secret(),
                        cipher,
                    )
                    .map_err(|_| Error::Auth)?;
                    let context = self
                        .shadowsocks
                        .get_or_init(|| async { Context::new_shared(ServerType::Local) })
                        .await;
                    Box::new(ProxyClientStream::from_stream(
                        context.clone(),
                        stream,
                        &config,
                        ss_address(next),
                    ))
                }
            };
        }
        Ok(stream)
    }
}

fn ss_address(target: TargetAddr<'_>) -> Address {
    match target {
        TargetAddr::Ip(ip) => Address::SocketAddress(ip),
        TargetAddr::Domain(name, port) => Address::DomainNameAddress(name.into_owned(), port),
    }
}

fn address(host: &Host, port: u16) -> TargetAddr<'_> {
    match host.literal() {
        Some(ip) => TargetAddr::Ip(SocketAddr::new(ip, port)),
        None => TargetAddr::Domain(host.as_str().into(), port),
    }
}

fn tls_connector(roots: RootCertStore, h2: bool) -> Result<TlsConnector, Error> {
    let mut config = ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .map_err(|_| Error::Refused)?
        .with_root_certificates(roots)
        .with_no_client_auth();
    if h2 {
        config.alpn_protocols = vec![b"h2".to_vec()];
    }
    Ok(TlsConnector::from(Arc::new(config)))
}

async fn tcp(pins: &[SocketAddr]) -> Result<Socket, Error> {
    let tcp = TcpStream::connect(pins)
        .await
        .map_err(|_| Error::Unreachable)?;
    let _ = tcp.set_nodelay(true);
    Ok(Box::new(tcp))
}

fn socks_error(err: tokio_socks::Error) -> Error {
    use tokio_socks::Error::*;
    match err {
        InvalidAuthValues(_)
        | PasswordAuthFailure(_)
        | InvalidUserIdAuthFailure
        | IdentdAuthFailure
        | NoAcceptableAuthMethods
        | UnknownAuthMethod
        | AuthorizationRequired => Error::Auth,
        NetworkUnreachable | HostUnreachable | ProxyServerUnreachable | Io(_) => Error::Unreachable,
        _ => Error::Refused,
    }
}

pub(crate) async fn headers(
    reader: &mut (impl tokio::io::AsyncBufRead + Unpin),
) -> io::Result<Zeroizing<Vec<u8>>> {
    let mut bytes = Zeroizing::new(Vec::new());
    let mut limited = reader.take(16 * 1024);
    while limited.read_until(b'\n', &mut bytes).await? != 0 {
        if bytes.ends_with(b"\r\n\r\n") {
            return Ok(bytes);
        }
    }
    Err(io::ErrorKind::InvalidData.into())
}

pub(crate) fn basic(user: &str, password: &str) -> Zeroizing<String> {
    let pair = Zeroizing::new(format!("{user}:{password}"));
    Zeroizing::new(STANDARD.encode(pair.as_bytes()))
}

async fn connect_http(
    mut stream: Socket,
    target: TargetAddr<'_>,
    auth: Option<(&str, SecretString)>,
) -> Result<Socket, Error> {
    let mut request = Zeroizing::new(format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n"));
    if let Some((user, pass)) = auth {
        if user.contains(':') {
            return Err(Error::Auth);
        }
        request.push_str("Proxy-Authorization: Basic ");
        request.push_str(&basic(user, pass.expose_secret()));
        request.push_str("\r\n");
    }
    request.push_str("\r\n");
    stream
        .write_all(request.as_bytes())
        .await
        .map_err(|_| Error::Unreachable)?;
    stream.flush().await.map_err(|_| Error::Unreachable)?;
    let mut reader = BufReader::new(stream);
    let bytes = headers(&mut reader).await.map_err(|_| Error::Unreachable)?;
    let mut fields = [httparse::EMPTY_HEADER; 64];
    let mut response = httparse::Response::new(&mut fields);
    if !response
        .parse(&bytes)
        .is_ok_and(|status| status.is_complete())
    {
        return Err(Error::Refused);
    }
    match response.code {
        Some(200..=299) => Ok(Box::new(reader)),
        Some(407) => Err(Error::Auth),
        _ => Err(Error::Refused),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_rustls::{
        TlsAcceptor,
        rustls::{ServerConfig, pki_types::PrivatePkcs8KeyDer},
    };

    struct NoSecrets;

    impl Secrets for NoSecrets {
        fn read(&self, _: &rchat_route::Hop) -> Option<SecretString> {
            None
        }
    }

    #[tokio::test]
    async fn https_handshake_checks_the_proxy_certificate_name() {
        let cert = rcgen::generate_simple_self_signed(vec!["proxy.test".into()]).unwrap();
        let key = PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der());
        let mut roots = RootCertStore::empty();
        roots.add(cert.cert.der().clone()).unwrap();
        let config = ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert.cert.der().clone()], key.into())
            .unwrap();
        let server = TlsAcceptor::from(Arc::new(config));
        let client = Dialer::new(Arc::new(NoSecrets));
        assert!(
            client
                .connector
                .set(tls_connector(roots, false).unwrap())
                .is_ok()
        );
        for (name, valid) in [("proxy.test", true), ("other.test", false)] {
            let (a, b) = tokio::io::duplex(32768);
            let host = Host::parse(name).unwrap();
            let (result, _server) =
                tokio::join!(client.tls(&host, Box::new(a), false), server.accept(b));
            assert_eq!(result.is_ok(), valid);
        }
    }
}
