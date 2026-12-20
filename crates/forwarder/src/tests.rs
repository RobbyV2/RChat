use super::*;
use crate::dial::{basic, headers};
use rchat_route::{
    Engine, Platform, Tag,
    guard::{Guard, OperatorServices},
    parse_settings,
};
use serde_json::json;
use std::{io, net::Ipv4Addr};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
};
use tokio_socks::tcp::Socks5Stream;

struct Fixture;

impl Secrets for Fixture {
    fn read(&self, hop: &rchat_route::Hop) -> Option<SecretString> {
        (hop.id() == "testonly").then(|| SecretString::from("fixture"))
    }
}

fn policy(raw: &str) -> Policy {
    Policy::new(parse_settings(Some(raw.as_bytes())), Platform::Runtime)
}

fn direct() -> Policy {
    Policy::new(parse_settings(None), Platform::Runtime)
}

fn chain(port: u16) -> Policy {
    policy(
        &json!({"v":1,"mode":"chain","chain":[
           {"kind":"http","id":"testonly","host":"127.0.0.1","port":port,"tls":false,"user":"unit"}
        ]})
        .to_string(),
    )
}

fn forwarder(policy: Policy) -> Forwarder {
    Forwarder::new(policy, Arc::new(Fixture))
}

const PAGE: Entry<'_> = Entry::Webview { own_ports: &[] };
const PAUSE: &str = r#"{"v":1,"mode":"direct","chain":[],"paused":true}"#;

fn target() -> Destination {
    Destination::new("echo.invalid", 443).unwrap()
}

async fn local() -> (TcpListener, u16) {
    let tcp = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let port = tcp.local_addr().unwrap().port();
    (tcp, port)
}

async fn no_socket(listener: TcpListener) {
    assert!(
        timeout(Duration::from_millis(20), listener.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn paused_corrupt_missing_engine_and_stale_plans_do_not_dial() {
    let (listener, port) = local().await;
    let f = forwarder(chain(port));
    let plan = route_conn(
        &f.policy(),
        Target {
            destination: target(),
            tag: None,
        },
    );
    let mut states = f.subscribe();
    for (settings, why) in [
        (PAUSE, Held::Paused),
        ("", Held::Unreadable),
        (r#"{"v":2}"#, Held::Newer),
        (
            r#"{"v":1,"mode":"chain","chain":[{"kind":"tor","id":"testonly"}]}"#,
            Held::Engine,
        ),
    ] {
        f.update(policy(settings));
        let expected = ProxyState::Held(why);
        assert_eq!(f.connect(PAGE, target()).await.unwrap_err(), expected);
        assert_eq!(states.recv().await.unwrap(), expected);
    }
    assert_eq!(
        f.connect_route(PAGE, &plan).await.unwrap_err(),
        ProxyState::Refused
    );
    no_socket(listener).await;
}

#[tokio::test]
async fn guarded_server_names_and_private_literals_are_refused_before_the_hop() {
    let (listener, port) = local().await;
    let f = forwarder(chain(port));
    let guard = Guard::default();
    let outbound = guard.guarded(target()).unwrap();
    assert_eq!(
        f.server(&outbound).await.unwrap_err(),
        ProxyState::PreviewsOff
    );
    let private = Destination::new("10.0.0.1", 443).unwrap();
    let blocked = ProxyState::Blocked {
        host: "10.0.0.1".into(),
        port: 443,
    };
    assert_eq!(f.connect(PAGE, private.clone()).await.unwrap_err(), blocked);
    let tag = Tag::Identity("user".into());
    let account = Entry::Account {
        tag: &tag,
        own_ports: &[],
    };
    assert_eq!(
        f.connect(account, private.clone()).await.unwrap_err(),
        blocked
    );
    assert_eq!(
        f.connect(Entry::Engine(Engine::Tor), private)
            .await
            .unwrap_err(),
        blocked
    );
    no_socket(listener).await;
}

#[tokio::test]
async fn device_opt_in_forwards_a_guarded_name_and_revocation_closes_the_stream() {
    let (listener, port) = local().await;
    let f = forwarder(chain(port));
    let outbound = Guard::default().guarded(target()).unwrap();
    assert_eq!(
        f.server(&outbound).await.unwrap_err(),
        ProxyState::PreviewsOff
    );
    f.update(policy(
        &json!({"v":1,"mode":"chain","previewsThroughProxy":true,"chain":[
            {"kind":"http","id":"testonly","host":"127.0.0.1","port":port,"tls":false,"user":"unit"}
        ]})
        .to_string(),
    ));
    let reply = async {
        let mut proxy = BufReader::new(listener.accept().await.unwrap().0);
        assert!(
            headers(&mut proxy)
                .await
                .unwrap()
                .starts_with(b"CONNECT echo.invalid:443 ")
        );
        proxy.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.unwrap();
        proxy
    };
    let (socket, mut proxy) = timeout(Duration::from_secs(3), async {
        tokio::join!(f.server_transport(&outbound, false, false), reply)
    })
    .await
    .unwrap();
    let mut socket = socket.unwrap();
    assert_eq!(f.update(chain(port)).close.len(), 1);
    assert_eq!(
        timeout(Duration::from_secs(2), proxy.read(&mut [0]))
            .await
            .unwrap()
            .unwrap(),
        0
    );
    assert_eq!(socket.read(&mut [0]).await.unwrap(), 0);
    assert_eq!(
        f.server(&outbound).await.unwrap_err(),
        ProxyState::PreviewsOff
    );
    no_socket(listener).await;
}

#[tokio::test]
async fn loopback_and_server_can_only_reach_their_own_configured_port() {
    let (listener, port) = local().await;
    let f = forwarder(direct());
    let dest = Destination::new("127.0.0.1", port).unwrap();
    assert!(matches!(
        f.connect(PAGE, dest.clone()).await,
        Err(ProxyState::Blocked { .. })
    ));
    let entry = Entry::Webview { own_ports: &[port] };
    let stream = f.connect(entry, dest.clone()).await.unwrap();
    let (mut got, _) = listener.accept().await.unwrap();
    drop(stream);
    assert_eq!(
        timeout(Duration::from_secs(2), got.read(&mut [0]))
            .await
            .unwrap()
            .unwrap(),
        0
    );
    let url = format!("http://localhost:{port}").parse().unwrap();
    let configured = OperatorServices::parse(Some(&url), None, &[]).unwrap();
    assert!(configured.configured(&dest).is_none());
    let permit = configured
        .configured(&Destination::from_url(&url).unwrap())
        .unwrap();
    let mut stream = f.server(&permit).await.unwrap();
    let (mut got, _) = listener.accept().await.unwrap();
    stream.write_all(&[17]).await.unwrap();
    assert_eq!(got.read_u8().await.unwrap(), 17);
}

#[tokio::test]
async fn proxy_carries_remote_name_and_does_not_consume_response_body() {
    let (listener, port) = local().await;
    let f = forwarder(chain(port));
    let req = f.connect(PAGE, target());
    let mock = async {
        let mut input = BufReader::new(listener.accept().await.unwrap().0);
        assert_eq!(&*headers(&mut input).await.unwrap(), b"CONNECT echo.invalid:443 HTTP/1.1\r\nHost: echo.invalid:443\r\nProxy-Authorization: Basic dW5pdDpmaXh0dXJl\r\n\r\n");
        input.write_all(b"HTTP/1.1 200 OK\r\n\r\nhi").await.unwrap();
        input
    };
    let (stream, mut peer) = tokio::join!(req, mock);
    let mut stream = stream.unwrap();
    assert_eq!(stream.read_u16().await.unwrap(), u16::from_be_bytes(*b"hi"));
    assert!(f.update(chain(port)).close.is_empty());
    stream.write_all(b"go").await.unwrap();
    assert_eq!(peer.read_u16().await.unwrap(), u16::from_be_bytes(*b"go"));
    assert_eq!(f.update(policy(PAUSE)).close.len(), 1);
    assert_eq!(
        timeout(Duration::from_secs(2), peer.read(&mut [0]))
            .await
            .unwrap()
            .unwrap(),
        0
    );
    assert_eq!(stream.read(&mut [0]).await.unwrap(), 0);
}

#[tokio::test]
async fn changed_route_interrupts_in_flight_handshake() {
    let (listener, port) = local().await;
    let f = forwarder(chain(port));
    let request = f.connect(PAGE, target());
    let mock = async {
        let mut input = BufReader::new(listener.accept().await.unwrap().0);
        headers(&mut input).await.unwrap();
        assert_eq!(f.update(direct()).close.len(), 1);
        assert_eq!(input.read(&mut [0]).await.unwrap(), 0);
    };
    let (result, _) = tokio::join!(request, mock);
    assert_eq!(result.unwrap_err(), ProxyState::Refused);
}

#[tokio::test]
async fn refused_upstream_authentication_never_retries_direct() {
    let (listener, port) = local().await;
    let f = forwarder(chain(port));
    let mut states = f.subscribe();
    let response = async {
        let mut input = BufReader::new(listener.accept().await.unwrap().0);
        headers(&mut input).await.unwrap();
        input
            .write_all(b"HTTP/1.1 407 Authenticate\r\n\r\n")
            .await
            .unwrap();
    };
    let (result, _) = tokio::join!(f.connect(PAGE, target()), response);
    assert_eq!(result.unwrap_err(), ProxyState::Auth);
    assert_eq!(states.recv().await.unwrap(), ProxyState::Auth);
    no_socket(listener).await;
}

async fn web_request(
    endpoint: &Endpoint,
    port: u16,
    auth: &str,
) -> io::Result<(Vec<u8>, BufReader<TcpStream>)> {
    let mut input =
        BufReader::new(TcpStream::connect((Ipv4Addr::LOCALHOST, endpoint.port().get())).await?);
    input
        .write_all(format!("CONNECT localhost:{port} HTTP/1.1\r\n{auth}\r\nhello").as_bytes())
        .await?;
    let header = headers(&mut input).await?;
    Ok((header.to_vec(), input))
}

#[tokio::test]
async fn webview_requires_its_own_token_and_preserves_pipelined_bytes() {
    let (listener, port) = local().await;
    let f = forwarder(direct());
    let endpoint = f
        .listen(Principal::Webview {
            own_ports: vec![port],
        })
        .await
        .unwrap();
    let (reply, _) = web_request(&endpoint, port, "").await.unwrap();
    assert!(reply.starts_with(b"HTTP/1.1 407 "));
    let (user, pass) = endpoint.authentication();
    let auth = format!("Proxy-Authorization: Basic {}\r\n", *basic(user, pass));
    let (reply, mut input) = web_request(&endpoint, port, &auth).await.unwrap();
    assert!(reply.starts_with(b"HTTP/1.1 200 "));
    let (mut socket, _) = listener.accept().await.unwrap();
    let mut body = [0; 5];
    socket.read_exact(&mut body).await.unwrap();
    assert_eq!(&body, b"hello");
    drop(endpoint);
    assert_eq!(
        timeout(Duration::from_secs(2), input.read(&mut [0]))
            .await
            .unwrap()
            .unwrap(),
        0
    );
    no_socket(listener).await;
}

#[tokio::test]
async fn socks_entry_authenticates_and_supplies_its_own_account_tag() {
    let (listener, port) = local().await;
    let f = forwarder(policy(&json!({"v":1,"mode":"direct","chain":[{"kind":"http","tls":false,"host":"127.0.0.1","port":port,"id":"testonly"}],
        "rules":[{"tag":{"kind":"account","id":"alice"},"use":"chain"}]}).to_string()));
    let alice = f
        .listen(Principal::Account {
            tag: Tag::Account("alice".into()),
            own_ports: vec![],
        })
        .await
        .unwrap();
    let bob = f
        .listen(Principal::Shell { own_ports: vec![] })
        .await
        .unwrap();
    let local = (Ipv4Addr::LOCALHOST, alice.port().get());
    let dest = ("echo.invalid", 443);
    assert!(Socks5Stream::connect(local, dest).await.is_err());
    let (user, other) = bob.authentication();
    assert!(
        Socks5Stream::connect_with_password(local, dest, user, other)
            .await
            .is_err()
    );
    let (_, pass) = alice.authentication();
    let client = Socks5Stream::connect_with_password(local, dest, user, pass);
    let mock = async {
        let mut reader = BufReader::new(listener.accept().await.unwrap().0);
        let header = headers(&mut reader).await.unwrap();
        assert!(header.starts_with(b"CONNECT echo.invalid:443 HTTP/1.1\r\n"));
        assert!(!header.windows(pass.len()).any(|x| x == pass.as_bytes()));
        reader
            .write_all(b"HTTP/1.1 200 OK\r\n\r\nok")
            .await
            .unwrap();
    };
    let (result, _) = tokio::join!(client, mock);
    assert_eq!(
        result.unwrap().read_u16().await.unwrap(),
        u16::from_be_bytes(*b"ok")
    );
    no_socket(listener).await;
}

#[tokio::test]
async fn one_pac_fetch_serves_two_handshakes_and_never_forwards_destination_urls() {
    let (pac, source) = local().await;
    let (proxy, port) = local().await;
    let f = forwarder(policy(&json!({"v":1,"mode":"pac","chain":[],"pac":format!("http://127.0.0.1:{source}/proxy.pac")}).to_string()));
    let fetch = async {
        let mut input = BufReader::new(pac.accept().await.unwrap().0);
        let request = headers(&mut input).await.unwrap();
        assert!(request.starts_with(b"GET /proxy.pac HTTP/1.1\r\n"));
        assert!(!String::from_utf8_lossy(&request).contains("echo.invalid"));
        let data = format!(
            "function FindProxyForURL(url,host) {{return 'PROXY 127.0.0.1:{port}; DIRECT'}}"
        );
        input
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{data}",
                    data.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
    };
    let requests = async {
        for _ in 0..2 {
            let reply = async {
                let mut input = BufReader::new(proxy.accept().await.unwrap().0);
                assert!(
                    headers(&mut input)
                        .await
                        .unwrap()
                        .starts_with(b"CONNECT echo.invalid:443 ")
                );
                input
                    .write_all(b"HTTP/1.1 502 Failure\r\n\r\n")
                    .await
                    .unwrap();
            };
            let (res, _) = tokio::join!(f.connect(PAGE, target()), reply);
            assert_eq!(res.unwrap_err(), ProxyState::Refused);
        }
    };
    timeout(Duration::from_secs(5), async {
        tokio::join!(requests, fetch);
    })
    .await
    .unwrap();
    no_socket(pac).await;
}

#[tokio::test]
async fn reqwest_uses_new_routes_for_the_whole_pool_and_never_resolves_the_target() {
    let (proxy, port) = local().await;
    let f = forwarder(direct());
    let routed = f.client(None, vec![]).await.unwrap();
    let client = routed
        .apply(reqwest::Client::builder())
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();
    f.update(chain(port));
    let request = || client.get("http://echo.invalid:8181/probe").send();
    let expected = async {
        let mut input = BufReader::new(proxy.accept().await.unwrap().0);
        assert!(
            headers(&mut input)
                .await
                .unwrap()
                .starts_with(b"CONNECT echo.invalid:8181 ")
        );
        input.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.unwrap();
        let request = headers(&mut input).await.unwrap();
        assert!(request.starts_with(b"GET /probe HTTP/1.1\r\n"));
        assert!(
            !String::from_utf8_lossy(&request)
                .to_lowercase()
                .contains("proxy-authorization")
        );
        input
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
            .await
            .unwrap();
        input
    };
    let (received, mut input) = timeout(Duration::from_secs(4), async {
        tokio::join!(request(), expected)
    })
    .await
    .unwrap();
    assert_eq!(received.unwrap().text().await.unwrap(), "ok");
    assert_eq!(f.update(policy(PAUSE)).close.len(), 1);
    assert_eq!(
        timeout(Duration::from_secs(2), input.read(&mut [0]))
            .await
            .unwrap()
            .unwrap(),
        0
    );
    assert!(request().await.is_err());
    no_socket(proxy).await;
}
#[tokio::test]
async fn http_entry_rewrites_authority_and_streams_bodies_without_proxy_credentials() {
    let (listener, port) = local().await;
    let f = forwarder(direct());
    let endpoint = f
        .listen(Principal::Webview {
            own_ports: vec![port],
        })
        .await
        .unwrap();
    let (user, password) = endpoint.authentication();
    let auth = basic(user, password);
    let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, endpoint.port().get()))
        .await
        .unwrap();
    let request = format!(
        "POST http://localhost:{port}/file?q=1 HTTP/1.1\r\nHost: ignored.invalid\r\nProxy-Authorization: Basic {}\r\nConnection: x-local\r\nX-Local: local\r\nCookie: browser=kept\r\nContent-Length: 4\r\n\r\ndata",
        *auth
    );
    client.write_all(request.as_bytes()).await.unwrap();
    timeout(Duration::from_secs(2), async {
        let mut peer = BufReader::new(listener.accept().await.unwrap().0);
        let header = String::from_utf8_lossy(&headers(&mut peer).await.unwrap()).to_lowercase();
        assert!(header.starts_with("post /file?q=1 http/1.1\r\n"));
        assert!(header.contains(&format!("host: localhost:{port}\r\n")));
        assert!(header.contains("cookie: browser=kept"));
        assert!(
            !header.contains("x-local")
                && !header.contains("proxy-authorization")
                && !header.contains("ignored.invalid")
        );
        let mut payload = [0; 4];
        peer.read_exact(&mut payload).await.unwrap();
        assert_eq!(&payload, b"data");
        peer.write_all(
            b"HTTP/1.1 200 OK\r\nSet-Cookie: browser=ok\r\nContent-Length: 4\r\n\r\ndone",
        )
        .await
        .unwrap();
        let mut received = String::new();
        client.read_to_string(&mut received).await.unwrap();
        assert!(received.to_lowercase().contains("set-cookie: browser=ok"));
        assert!(received.ends_with("\r\n\r\ndone"));
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn websocket_upgrade_preserves_early_frames_in_both_directions() {
    let (listener, port) = local().await;
    let f = forwarder(direct());
    let endpoint = f
        .listen(Principal::Webview {
            own_ports: vec![port],
        })
        .await
        .unwrap();
    let (user, password) = endpoint.authentication();
    let auth = basic(user, password);
    let mut client = BufReader::new(
        TcpStream::connect((Ipv4Addr::LOCALHOST, endpoint.port().get()))
            .await
            .unwrap(),
    );
    let request = format!(
        "GET ws://localhost:{port}/live HTTP/1.1\r\nHost: localhost\r\nProxy-Authorization: Basic {}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\nhi",
        *auth
    );
    client.write_all(request.as_bytes()).await.unwrap();
    timeout(Duration::from_secs(2),async {
        let mut peer=BufReader::new(listener.accept().await.unwrap().0);
        assert!(headers(&mut peer).await.unwrap().starts_with(b"GET /live HTTP/1.1\r\n"));
        peer.write_all(b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\r\nok").await.unwrap();
        assert!(headers(&mut client).await.unwrap().starts_with(b"HTTP/1.1 101"));
        assert_eq!(client.read_u16().await.unwrap(),u16::from_be_bytes(*b"ok"));
        assert_eq!(peer.read_u16().await.unwrap(),u16::from_be_bytes(*b"hi"));
        f.update(policy(PAUSE));
        assert_eq!(peer.read(&mut [0]).await.unwrap(),0);
    }).await.unwrap();
}

#[tokio::test]
async fn hidden_gateway_requires_its_own_path_and_never_falls_back_without_an_engine() {
    use secrecy::ExposeSecret;
    let (listener, port) = local().await;
    let f = forwarder(chain(port));
    let mut events = f.subscribe();
    let open = |name: &str, host: &str| {
        f.gateway(
            name.into(),
            Destination::new(host, 80).unwrap(),
            #[cfg(windows)]
            |_, _| true,
        )
    };
    assert!(open("alice", "public.invalid").await.is_err());
    let a = open("alice", "peer.onion").await.unwrap();
    let b = open("bob", "peer.onion").await.unwrap();
    let url = |g: &Gateway| url::Url::parse(g.url().expose_secret()).unwrap();
    let alice = url(&a);
    let bob = url(&b);
    assert_ne!(alice.port(), bob.port());
    assert!(alice.path() != bob.path());
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    for path in ["/", "/g/wrong/", bob.path()] {
        let mut address = alice.clone();
        address.set_path(path);
        assert_eq!(http.get(address).send().await.unwrap().status(), 404);
    }
    assert!(events.try_recv().is_err());
    assert_eq!(http.get(alice).send().await.unwrap().status(), 502);
    assert_eq!(events.recv().await.unwrap(), ProxyState::Held(Held::Engine));
    no_socket(listener).await;
}

#[tokio::test]
async fn engine_credentials_are_per_listener_and_refuse_private_targets() {
    let f = forwarder(direct());
    let tor = f.listen(Principal::Engine(Engine::Tor)).await.unwrap();
    let i2p = f.listen(Principal::Engine(Engine::I2p)).await.unwrap();
    let local = (Ipv4Addr::LOCALHOST, tor.port().get());
    let destination = ("10.0.0.1", 9001);
    let mut events = f.subscribe();
    let (user, other) = i2p.authentication();
    assert!(
        Socks5Stream::connect_with_password(local, destination, user, other)
            .await
            .is_err()
    );
    assert!(events.try_recv().is_err());
    let (_, password) = tor.authentication();
    assert!(
        Socks5Stream::connect_with_password(local, destination, user, password)
            .await
            .is_err()
    );
    assert!(matches!(
        events.recv().await.unwrap(),
        ProxyState::Blocked { port: 9001, .. }
    ));
}
