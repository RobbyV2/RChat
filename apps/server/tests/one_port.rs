//! One address: the server binary with default settings listens on one TCP port and holds no UDP
//! socket. The relay's own switch is what opens more.
// This test waits for another process, on the machine's clock.
#![allow(clippy::disallowed_methods)]
#![cfg(target_os = "linux")]

use std::collections::HashSet;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpStream, UdpSocket};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const LISTEN: &str = "0A";

struct Server {
    child: Child,
    dir: PathBuf,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[derive(Debug)]
struct Open {
    listeners: Vec<u16>,
    udp: Vec<u16>,
}

/// The local ports of the sockets in a `/proc/<pid>/net` table that `pid` holds, in `state` when
/// one is given.
fn ports(pid: u32, table: &str, held: &HashSet<u64>, state: Option<&str>) -> Vec<u16> {
    let rows = fs::read_to_string(format!("/proc/{pid}/net/{table}")).unwrap_or_default();
    rows.lines()
        .skip(1)
        .filter_map(|row| {
            let cols: Vec<&str> = row.split_whitespace().collect();
            let inode: u64 = cols.get(9)?.parse().ok()?;
            let wanted = match state {
                Some(state) => cols.get(3) == Some(&state),
                None => true,
            };
            let (_, port) = cols.get(1)?.rsplit_once(':')?;
            match held.contains(&inode) && wanted {
                true => u16::from_str_radix(port, 16).ok(),
                false => None,
            }
        })
        .collect()
}

fn open(server: &Server) -> Open {
    inspect(server).expect("the server's descriptors")
}

fn inspect(server: &Server) -> std::io::Result<Open> {
    let pid = server.child.id();
    let held: HashSet<u64> = fs::read_dir(format!("/proc/{pid}/fd"))?
        .filter_map(|entry| fs::read_link(entry.ok()?.path()).ok())
        .filter_map(|link| {
            link.to_str()?
                .strip_prefix("socket:[")?
                .strip_suffix(']')?
                .parse()
                .ok()
        })
        .collect();
    let mut listeners = ports(pid, "tcp", &held, Some(LISTEN));
    listeners.extend(ports(pid, "tcp6", &held, Some(LISTEN)));
    let mut udp = ports(pid, "udp", &held, None);
    udp.extend(ports(pid, "udp6", &held, None));
    listeners.sort_unstable();
    udp.sort_unstable();
    Ok(Open { listeners, udp })
}

fn healthy(port: u16) -> bool {
    let Ok(mut stream) = TcpStream::connect(("127.0.0.1", port)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let asked = stream
        .write_all(b"GET /api/health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
    let mut answer = String::new();
    let _ = stream.read_to_string(&mut answer);
    asked.is_ok() && answer.starts_with("HTTP/1.1 200")
}

/// The server binary with only a database path, a free port and `settings`, once it answers.
fn start(name: &str, settings: &[(&str, &str)]) -> Server {
    let dir = std::env::temp_dir().join(format!("rchat-one-port-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("a scratch directory");
    listen(dir, "0", settings)
}

fn listen(dir: PathBuf, port: &str, settings: &[(&str, &str)]) -> Server {
    let log = fs::File::create(dir.join("log")).expect("a log file");
    let child = Command::new(env!("CARGO_BIN_EXE_server"))
        .current_dir(&dir)
        .env_clear()
        .env("DATABASE_URL", dir.join("one.db"))
        .env("SERVER_PORT", port)
        .envs(settings.iter().copied())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log)
        .spawn()
        .expect("the server binary starts");
    let mut server = Server { child, dir };
    let deadline = Instant::now() + Duration::from_secs(120);
    loop {
        let said = || fs::read_to_string(server.dir.join("log")).unwrap_or_default();
        match server.child.try_wait().expect("the server's state") {
            Some(status) => panic!("the server ended with {status}: {}", said()),
            None if Instant::now() > deadline => panic!("the server never answered: {}", said()),
            None => {}
        }
        // During exec, Linux can briefly refuse access to the child's descriptors.
        match inspect(&server) {
            Ok(open) if open.listeners.iter().any(|port| healthy(*port)) => return server,
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {}
            Err(err) => panic!("could not inspect the server: {err}"),
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn free_udp_port() -> u16 {
    loop {
        let socket = UdpSocket::bind("0.0.0.0:0").expect("udp");
        let port = socket.local_addr().expect("addr").port();
        if !(rchat_server::relay::DEFAULT_MIN_PORT..=rchat_server::relay::DEFAULT_MAX_PORT)
            .contains(&port)
        {
            return port;
        }
    }
}

#[test]
fn a_default_server_listens_on_one_tcp_port_and_only_the_relay_and_media_server_open_more() {
    let server = start("default", &[]);
    let Open { listeners, udp } = open(&server);
    assert_eq!(listeners.len(), 1, "TCP listeners: {listeners:?}");
    assert_eq!(udp, Vec::<u16>::new(), "UDP sockets");
    drop(server);

    // The other switches of an instance open nothing: only the relay's own does.
    let server = start(
        "switches",
        &[
            ("PUBLIC_URL", "https://chat.example.com"),
            ("PUBLIC_STUN", "true"),
            ("PEERJS_PORT", "9001"),
            ("RELAY_PUBLIC_IP", "203.0.113.10"),
        ],
    );
    let Open { listeners, udp } = open(&server);
    assert_eq!(listeners.len(), 1, "TCP listeners: {listeners:?}");
    assert_eq!(udp, Vec::<u16>::new(), "UDP sockets");
    drop(server);

    let relay = free_udp_port();
    let server = start(
        "relay",
        &[
            ("RELAY_ENABLED", "true"),
            ("RELAY_PUBLIC_IP", "203.0.113.10"),
            ("RELAY_PORT", &relay.to_string()),
        ],
    );
    let Open { listeners, udp } = open(&server);
    assert_eq!(listeners.len(), 1, "TCP listeners: {listeners:?}");
    assert_eq!(udp, [relay], "the relay's UDP port");
    drop(server);

    let sfu = free_udp_port();
    let server = start(
        "sfu",
        &[
            ("SFU_ENABLED", "true"),
            ("SFU_PUBLIC_IP", "203.0.113.10"),
            ("SFU_PORT", &sfu.to_string()),
        ],
    );
    let Open { listeners, udp } = open(&server);
    assert_eq!(listeners.len(), 1, "TCP listeners: {listeners:?}");
    assert_eq!(udp, [sfu], "the media server's UDP port");
}

#[tokio::test]
async fn rust_client_reads_the_instance_and_understands_a_refusal() {
    use rchat_client::{Client, Error, Method, ReasonKind, wire};
    use serde_json::Value;

    let server = start("client", &[("FEATURE_POW", "off")]);
    let port = open(&server).listeners[0];
    let client = Client::builder(format!("http://127.0.0.1:{port}"))
        .build()
        .expect("client");
    let health = client
        .request::<Value>(Method::GET, &["health"], &[], None)
        .await
        .expect("health");
    assert_eq!(health.value["ok"], true);
    client
        .request::<wire::PublicSettings>(Method::GET, &["settings"], &[], None)
        .await
        .expect("typed public settings");
    let answer = client
        .request::<Value>(Method::GET, &["me"], &[], None)
        .await;
    let Err(Error::Api(e)) = answer else {
        panic!("expected an API refusal")
    };
    assert_eq!(e.api.status, 401);
    assert_eq!(e.kind, None, "a plain denial stays opaque");
    let invalid = serde_json::json!({"username": "bad@name", "password": "local-test", "avatar_kind":"identicon"});
    let answer = client
        .request::<Value>(Method::POST, &["auth", "register"], &[], Some(&invalid))
        .await;
    let Err(Error::Api(e)) = answer else {
        panic!("expected an invalid field")
    };
    assert_eq!(e.api.status, 400);
    assert_eq!(e.kind, Some(ReasonKind::Known(wire::ReasonKind::Invalid)));
    assert_eq!(
        e.api.body.reason.unwrap().field.as_deref(),
        Some("username")
    );
}

#[tokio::test]
async fn rust_client_follows_member_cursors_to_the_last_page() {
    use futures_util::TryStreamExt;
    use rchat_client::{
        Client, Secret,
        api::{ListMembersParams, RegisterReq},
    };
    use serde_json::json;

    let server = start(
        "client-paging",
        &[
            ("FEATURE_POW", "off"),
            ("FEATURE_ONBOARDING", "off"),
            ("AUTH_REGISTRATION", "open"),
        ],
    );
    let port = open(&server).listeners[0];
    let origin = format!("http://127.0.0.1:{port}");
    let client = Client::builder(&origin).build().expect("client");
    let mut first = None;
    for name in ["linus", "martin", "polly"] {
        let body: RegisterReq = serde_json::from_value(
            json!({"username":name,"password":"client-test-example","avatar_kind":"identicon"}),
        )
        .expect("registration");
        let signed = client
            .api()
            .register(&body)
            .send()
            .await
            .expect("registered")
            .value;
        if first.is_none() {
            first = Some(Secret::new(signed.token));
        }
    }
    let signed = Client::builder(&origin)
        .token(first.unwrap())
        .build()
        .expect("signed in");
    let query = ListMembersParams {
        limit: Some(1),
        ..Default::default()
    };
    let pages: Vec<_> = signed
        .api()
        .list_members("rchat", &query)
        .pages()
        .try_collect()
        .await
        .expect("read pages");
    assert!(pages.len() >= 3);
    let mut users = HashSet::new();
    for page in pages {
        assert_eq!(page.len(), 1);
        assert!(users.insert(page[0].user.username.clone()));
    }
    assert!(
        ["linus", "martin", "polly"]
            .iter()
            .all(|name| users.contains(*name))
    );
}

#[tokio::test]
async fn rust_client_receives_events_and_recovers_after_a_restart() {
    use futures_util::StreamExt;
    use rchat_client::{Client, Error, GatewayEvent, Secret, Subscriptions, wire::WsEvent};
    use serde_json::json;
    use tokio::time::timeout;

    let settings = [
        ("FEATURE_POW", "off"),
        ("FEATURE_ONBOARDING", "off"),
        ("AUTH_REGISTRATION", "open"),
        ("WS_DRAIN_SECS", "0"),
    ];
    let mut server = start("client-gateway", &settings);
    let port = open(&server).listeners[0];
    let origin = format!("http://127.0.0.1:{port}");
    let anonymous = Client::builder(&origin).build().unwrap();
    let register = |name: &str| {
        serde_json::from_value(json!({
            "username":name, "password":"client-test-example","avatar_kind":"identicon"
        }))
        .unwrap()
    };
    let signed = anonymous
        .api()
        .register(&register("robot"))
        .send()
        .await
        .unwrap()
        .value;
    let client = Client::builder(&origin)
        .token(Secret::new(signed.token))
        .build()
        .unwrap();
    let detail = client.api().get_server("rchat").send().await.unwrap().value;
    let channel = detail
        .channels
        .iter()
        .find(|c| c.name == "general")
        .expect("general")
        .id;
    let mut stream = client
        .gateway(
            Subscriptions::default()
                .viewing("rchat")
                .watch("rchat", channel, 0),
        )
        .await
        .unwrap();
    let first = timeout(Duration::from_secs(10), stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(first, GatewayEvent::Connected));
    let visitor = anonymous
        .api()
        .register(&register("visitor"))
        .send()
        .await
        .unwrap();
    let body = |text: &str| serde_json::from_value(json!({"content":text})).unwrap();
    let sent = client
        .api()
        .send_channel_message(channel, &body("first post"))
        .send()
        .await
        .unwrap()
        .value;
    let change = serde_json::from_value(json!({"content":"edited post"})).unwrap();
    client
        .api()
        .edit_message(sent.id, &change)
        .send()
        .await
        .unwrap();
    client
        .api()
        .add_reaction(sent.id, "👍")
        .send()
        .await
        .unwrap();
    let mut seen = HashSet::new();
    let received = timeout(Duration::from_secs(12), async {
        while seen.len() < 4 {
            let next = stream.next().await.unwrap().unwrap();
            if let GatewayEvent::Event {
                event,
                catch_up: false,
            } = next
            {
                match *event {
                    WsEvent::MemberJoined { member, .. } if member.user.username == "visitor" => {
                        seen.insert("member");
                    }
                    WsEvent::Message { message, .. } if message.id == sent.id => {
                        seen.insert("message");
                    }
                    WsEvent::MessageUpdated { .. } => {
                        seen.insert("edit");
                    }
                    WsEvent::ReactionAdded { message_id, .. } if message_id == sent.id => {
                        seen.insert("reaction");
                    }
                    _ => {}
                }
            }
        }
    })
    .await;
    assert!(received.is_ok(), "received {seen:?}");
    assert!(
        Command::new("kill")
            .args(["-TERM", &server.child.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    assert!(server.child.wait().unwrap().success());
    let dir = std::mem::take(&mut server.dir);
    let _restarted = listen(dir, &port.to_string(), &settings);
    let other = Client::builder(&origin)
        .token(Secret::new(visitor.value.token))
        .build()
        .unwrap();
    let next = other
        .api()
        .send_channel_message(channel, &body("after restart"))
        .send()
        .await
        .unwrap()
        .value;
    let mut closed = false;
    let mut resumed = false;
    let mut delivered = false;
    timeout(Duration::from_secs(30), async {
        while !(resumed && delivered) {
            match stream.next().await.unwrap() {
                Ok(GatewayEvent::Disconnected { code: 1012 }) => closed = true,
                Ok(GatewayEvent::Resumed { .. }) => {
                    assert!(closed);
                    resumed = true;
                }
                Ok(GatewayEvent::Event { event, .. }) => {
                    if let WsEvent::Message { message, .. } = *event {
                        assert_ne!(message.id, sent.id);
                        if message.id == next.id {
                            assert!(!delivered);
                            delivered = true;
                        }
                    }
                }
                Ok(GatewayEvent::Disconnected { .. }) | Err(Error::Transport) => {}
                Ok(GatewayEvent::Connected) => panic!("expected a resume"),
                Err(e) => panic!("{e}"),
            }
        }
    })
    .await
    .expect("gateway resumed after restart");
}

#[tokio::test]
async fn rust_client_renews_guest_account_and_sign_in_trust() {
    use futures_util::StreamExt;
    use rchat_client::{Client, GatewayEvent, Secret, Subscriptions};
    use serde_json::json;
    let server = start(
        "client-trust",
        &[
            ("FEATURE_POW", "on"),
            ("POW_WHO", "both"),
            ("POW_SIGNIN", "on"),
            ("POW_EXEMPT_LOOPBACK", "off"),
            ("POW_WORK", "1024"),
            ("POW_WORK_SIGNIN", "1024"),
            ("POW_WORK_MAX", "4096"),
            ("POW_GUEST_BUDGET", "10"),
            ("POW_ACCOUNT_BUDGET", "10"),
            ("FEATURE_ONBOARDING", "off"),
            ("AUTH_REGISTRATION", "open"),
        ],
    );
    let port = open(&server).listeners[0];
    let origin = format!("http://127.0.0.1:{port}");
    let guest = Client::builder(&origin)
        .clock(|| std::time::UNIX_EPOCH + Duration::from_secs(60))
        .data_dir(server.dir.join("client"))
        .build()
        .unwrap();
    let status = guest.api().pow_status().send().await.unwrap().value;
    assert!(status.needs.general && status.needs.signin);
    for _ in 0..12 {
        guest
            .api()
            .get_server("rchat")
            .send()
            .await
            .expect("guest read");
    }
    let registration = serde_json::from_value(
        json!({"username":"guestbook","password":"client-test-example","avatar_kind":"identicon"}),
    )
    .unwrap();
    let signed = guest
        .api()
        .register(&registration)
        .send()
        .await
        .unwrap()
        .value;
    let client = Client::builder(&origin)
        .token(Secret::new(signed.token))
        .data_dir(server.dir.join("client"))
        .build()
        .unwrap();
    for _ in 0..6 {
        let (a, b) = tokio::join!(async { client.api().me().send().await }, async {
            client.api().me().send().await
        });
        a.expect("first account read");
        b.expect("second account read");
    }
    let mut stream = client
        .gateway(Subscriptions::default().viewing("rchat").subscribe("rchat"))
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(15), async {
        while let Some(event) = stream.next().await {
            if matches!(event.unwrap(), GatewayEvent::Connected) {
                return;
            }
        }
        panic!("socket closed without connecting")
    })
    .await
    .expect("account gateway");
}

#[tokio::test]
async fn rust_client_signs_in_keeps_one_session_and_signs_out() {
    use rchat_client::{Client, Error, Secret};
    use serde_json::json;
    let server = start(
        "client-login",
        &[
            ("FEATURE_POW", "off"),
            ("FEATURE_ONBOARDING", "off"),
            ("AUTH_REGISTRATION", "open"),
        ],
    );
    let origin = format!("http://127.0.0.1:{}", open(&server).listeners[0]);
    let build = || {
        Client::builder(&origin)
            .data_dir(server.dir.join("data"))
            .build()
            .unwrap()
    };
    let guest = build();
    assert!(guest.restore_session().await.unwrap().is_none());
    let username = "chloe";
    let password = "client-test-example";
    let body = serde_json::from_value(
        json!({"username":username,"password":password,"avatar_kind":"identicon"}),
    )
    .unwrap();
    guest.api().register(&body).send().await.unwrap();
    let no_second = |_| async { panic!("unexpected second factor") };
    let denied = guest
        .sign_in(username, Secret::new("incorrect".into()), no_second)
        .await;
    assert!(matches!(denied,Err(Error::Api(e)) if e.api.status==401));
    let signed = guest
        .sign_in(username, Secret::new(password.to_owned()), no_second)
        .await
        .unwrap();
    assert_eq!(signed.user.username, username);
    signed.client.save_session().await.unwrap();
    let restored = build().restore_session().await.unwrap().unwrap();
    let rchat_client::api::AccountView::Me(account) =
        restored.api().me().send().await.unwrap().value
    else {
        panic!("expected Me")
    };
    assert_eq!(account.username, username);
    let other = guest
        .sign_in(username, Secret::new(password.to_owned()), no_second)
        .await
        .unwrap()
        .client;
    other.save_session().await.unwrap();
    restored.sign_out().await.unwrap();
    assert!(matches!(
        restored.api().me().send().await,
        Err(Error::Credential)
    ));
    assert!(build().restore_session().await.unwrap().is_some());
    other.sign_out().await.unwrap();
    assert!(build().restore_session().await.unwrap().is_none());
    assert!(guest.api().me().send().await.is_err());
}

#[tokio::test]
async fn rust_client_sends_a_burst_through_a_one_message_bucket() {
    use rchat_client::{Client, Secret};
    use serde_json::json;
    let server = start(
        "client-bucket",
        &[
            ("FEATURE_POW", "off"),
            ("FEATURE_ONBOARDING", "off"),
            ("AUTH_REGISTRATION", "open"),
            ("MESSAGE_RATE_BURST", "1"),
            ("MESSAGE_RATE_PER_MINUTE", "120"),
        ],
    );
    let origin = format!("http://127.0.0.1:{}", open(&server).listeners[0]);
    let guest = Client::builder(&origin).build().unwrap();
    let body = serde_json::from_value(
        json!({"username":"mira","password":"client-test-example","avatar_kind":"identicon"}),
    )
    .unwrap();
    let signed = guest.api().register(&body).send().await.unwrap().value;
    let client = Client::builder(&origin)
        .token(Secret::new(signed.token))
        .build()
        .unwrap();
    let detail = client.api().get_server("rchat").send().await.unwrap().value;
    let id = detail
        .channels
        .iter()
        .find(|c| c.name == "general")
        .unwrap()
        .id;
    let first = Instant::now();
    let mut ids = HashSet::new();
    for count in 0..3 {
        let body = serde_json::from_value(json!({"content":format!("sent {count}")})).unwrap();
        let message = client
            .clone()
            .api()
            .send_channel_message(id, &body)
            .send()
            .await
            .unwrap()
            .value;
        assert!(ids.insert(message.id));
    }
    assert!(first.elapsed() >= Duration::from_secs(1));
}

#[tokio::test]
async fn rust_client_keeps_personal_tokens_separate_and_signs_in_with_a_second_factor() {
    use rchat_client::{Client, Error, SecondFactor, Secret};
    use rchat_identity::totp;
    use serde_json::json;
    use std::time::{SystemTime, UNIX_EPOCH};

    let server = start(
        "client-factors",
        &[
            ("FEATURE_POW", "off"),
            ("FEATURE_ONBOARDING", "off"),
            ("AUTH_REGISTRATION", "open"),
        ],
    );
    let origin = format!("http://127.0.0.1:{}", open(&server).listeners[0]);
    let root = server.dir.join("data");
    let guest = Client::builder(&origin).data_dir(&root).build().unwrap();
    let username = "alexis";
    let password = "client-test-example";
    let body = serde_json::from_value(json!({
        "username": username, "password": password, "avatar_kind":"identicon"
    }))
    .unwrap();
    let session = guest
        .api()
        .register(&body)
        .send()
        .await
        .unwrap()
        .value
        .token;
    let owner = Client::builder(&origin)
        .token(Secret::new(session))
        .build()
        .unwrap();
    let reauth = json!({"password":password});
    let issue = serde_json::from_value(json!({"name":"Reader", "reauth":reauth})).unwrap();
    let token = owner.api().create_token(&issue).send().await.unwrap().value;
    let reader = Client::builder(&origin)
        .data_dir(&root)
        .token(Secret::new(token.secret))
        .build()
        .unwrap();
    let rchat_client::api::AccountView::GrantProfile(account) =
        reader.api().me().send().await.unwrap().value
    else {
        panic!("expected GrantProfile")
    };
    assert_eq!(account.username, username);
    assert!(matches!(
        reader.save_session().await,
        Err(Error::Credential)
    ));
    assert!(guest.restore_session().await.unwrap().is_none());

    let begin = serde_json::from_value(json!({"reauth":reauth})).unwrap();
    let setup = owner
        .api()
        .two_factor_begin(&begin)
        .send()
        .await
        .unwrap()
        .value;
    let secret = totp::Secret::from_base32(&setup.key.replace(' ', "")).unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let code = totp::totp(secret.bytes(), now, totp::DIGITS, totp::Algo::Sha1).unwrap();
    let confirm = serde_json::from_value(json!({"enrolment":setup.enrolment,"code":code})).unwrap();
    let mut codes = owner
        .api()
        .two_factor_confirm(&confirm)
        .send()
        .await
        .unwrap()
        .value
        .recovery_codes;
    let recovery = codes.pop().unwrap();
    let signed = guest
        .sign_in(
            username,
            Secret::new(password.to_owned()),
            |methods| async move {
                assert!(!methods.is_empty());
                Some(SecondFactor::RecoveryCode(Secret::new(recovery)))
            },
        )
        .await
        .unwrap();
    assert_eq!(signed.user.username, username);
    signed.client.sign_out().await.unwrap();
}

#[tokio::test]
async fn rust_client_places_and_commands_follow_the_signed_in_account() {
    use rchat_client::{
        Client, Commands, Context, Error, Event, EventHandler, Message, PlaceKind, Result, Secret,
        Subscriptions, wire::WsEvent,
    };
    use serde_json::json;
    use tokio::time::timeout;

    #[derive(Default)]
    struct Observer {
        steps: Vec<&'static str>,
        command: Option<Context>,
    }

    impl EventHandler for Observer {
        async fn on_raw(&mut self, event: &WsEvent) -> Result<()> {
            if matches!(event, WsEvent::Message { .. }) {
                self.steps.push("raw");
            }
            Ok(())
        }

        async fn on_message(&mut self, message: &Message) -> Result<()> {
            assert_eq!(message.channel().name(), "general");
            self.steps.push("message");
            if message.author().username == "guestreader" {
                return Err(Error::Content);
            }
            Ok(())
        }

        async fn on_error(&mut self, error: Error) {
            assert!(matches!(error, Error::Content));
            self.steps.push("error");
        }

        async fn on_command(&mut self, ctx: Context) -> Result<()> {
            self.steps.push("command");
            assert!(self.command.replace(ctx).is_none());
            Ok(())
        }
    }

    let server = start(
        "client-places",
        &[
            ("FEATURE_POW", "off"),
            ("FEATURE_ONBOARDING", "off"),
            ("AUTH_REGISTRATION", "open"),
            ("MESSAGE_MAX_CHARS", "96"),
        ],
    );
    let origin = format!("http://127.0.0.1:{}", open(&server).listeners[0]);
    let guest = Client::builder(&origin).build().unwrap();
    let register = async |name: &str| {
        let request = serde_json::from_value(json!({
            "username": name, "password":"client-test-example","avatar_kind":"identicon"
        }))
        .unwrap();
        let session = guest.api().register(&request).send().await.unwrap().value;
        Client::builder(&origin)
            .token(Secret::new(session.token))
            .build()
            .unwrap()
    };
    let me = register("operator").await;
    let other = register("guestreader").await;
    let place = me.server("rchat").await.unwrap();
    assert_eq!(place.kind(), PlaceKind::Server);
    let page = place.members(None).await.unwrap();
    assert!(page.value.len() <= 50);
    assert!(
        page.value
            .iter()
            .any(|m| m.author.username == "guestreader")
    );
    let channel = place
        .channels()
        .into_iter()
        .find(|c| c.name() == "general")
        .unwrap();
    let theirs = other
        .server("rchat")
        .await
        .unwrap()
        .channels()
        .into_iter()
        .find(|c| c.id() == channel.id())
        .unwrap();
    assert!(matches!(
        channel.send(&"💡".repeat(97)).await,
        Err(Error::Content)
    ));
    assert!(matches!(channel.send("  ").await, Err(Error::Content)));
    let mut events = me
        .events(
            Subscriptions::default()
                .viewing(place.id())
                .subscribe(place.id()),
        )
        .await
        .unwrap();
    assert!(matches!(
        events.next().await.unwrap().unwrap(),
        Event::Ready
    ));
    let commands = Commands::new("!");
    let mut handler = Observer::default();
    let foreign = theirs.send("!echo untrusted").await.unwrap();
    let broken = channel.send("!echo 'unfinished").await.unwrap();
    let mine = channel
        .send(r#"!echo "two words" 'three' four\ five"#)
        .await
        .unwrap();
    assert!(commands.parse(&mine).is_none());
    let mut wanted = HashSet::from([foreign.id(), broken.id(), mine.id()]);
    timeout(Duration::from_secs(30), async {
        while !wanted.is_empty() {
            let event = events.next().await.unwrap().unwrap();
            if let Event::Message { message, .. } = &event
                && wanted.remove(message.id())
            {
                event.dispatch(&mut handler, &commands).await;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(
        handler.steps,
        [
            "raw", "message", "error", "raw", "message", "raw", "message", "command"
        ]
    );
    let command = handler.command.unwrap();
    assert_eq!(command.name, "echo");
    assert_eq!(command.args, ["two words", "three", "four five"]);
    let reply = command.reply("Hello @guestreader").await.unwrap();
    assert_eq!(
        reply.raw().unwrap().reply_to.as_ref().unwrap().id,
        mine.raw().unwrap().id
    );
    assert_eq!(reply.mentions(), ["guestreader"]);
    let sub = reply.thread("a thread").await.unwrap();
    assert_eq!(
        sub.raw().unwrap().thread_root_id,
        Some(reply.raw().unwrap().id)
    );
    let nested = sub.reply("inside").await.unwrap();
    assert_eq!(
        nested.raw().unwrap().thread_root_id,
        Some(reply.raw().unwrap().id)
    );
    assert!(
        reply
            .replies(None)
            .await
            .unwrap()
            .iter()
            .any(|msg| msg.id() == nested.id())
    );
    let edited = command.edit("done").await.unwrap();
    assert_eq!(edited.content(), "done");
    edited.react("👍").await.unwrap();
    let received = theirs.history(None).await.unwrap();
    let view = received.iter().find(|msg| msg.id() == mine.id()).unwrap();
    assert_eq!(view.raw().unwrap().reactions[0].count, 1);
    assert!(!view.raw().unwrap().reactions[0].me);
    assert!(matches!(
        view.edit("from a different account").await,
        Err(Error::Api(_))
    ));
    edited.unreact("👍").await.unwrap();
    command.delete().await.unwrap();
    assert!(
        !channel
            .history(None)
            .await
            .unwrap()
            .iter()
            .any(|msg| msg.id() == mine.id())
    );

    let dm = me.dm("guestreader").await.unwrap();
    assert_eq!(dm.kind(), PlaceKind::Dm);
    assert_eq!(dm.members(None).await.unwrap().value.len(), 2);
    let sent = dm.channels()[0].send("private").await.unwrap();
    let conversation = other.dm("operator").await.unwrap();
    assert_eq!(conversation.id(), dm.id());
    let messages = conversation.channels()[0].history(None).await.unwrap();
    let incoming = messages.iter().find(|msg| msg.id() == sent.id()).unwrap();
    assert_eq!(incoming.content(), "private");
    let answer = incoming.reply("received").await.unwrap();
    assert_eq!(
        answer.raw().unwrap().reply_to.as_ref().unwrap().id,
        sent.raw().unwrap().id
    );
    assert_eq!(answer.author().username, "guestreader");
}
