use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use str0m::change::{SdpAnswer, SdpOffer};
use str0m::media::{Direction, MediaKind, MediaTime, Mid};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, Input, Output, Rtc};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message as T;

use super::{Admitted, Sfu, SfuConfig, SfuTarget, Sid, Signal};
use crate::api::test_util::{done, temp_state};
use crate::state::AppState;

fn config() -> SfuConfig {
    SfuConfig {
        bind: "127.0.0.1:0".parse().expect("addr"),
        public: "127.0.0.1:0".parse().expect("addr"),
        max_participants: 100,
        max_streams: 2000,
        user_bytes_per_sec: 4096.0 * 1024.0,
    }
}

fn p2p(n: u8) -> SfuTarget {
    SfuTarget::P2p { rid: [n; 32] }
}

/// What one test participant got: frames by the sender's id, and the signals it saw.
#[derive(Default)]
struct Got {
    frames: HashMap<Sid, Vec<Vec<u8>>>,
    errors: Vec<super::Refusal>,
    peers: Vec<(Sid, Option<String>)>,
    gone: Vec<Sid>,
}

/// A participant in the same process: a str0m peer with its own UDP socket, which publishes
/// one audio track.
struct Client {
    sid: Sid,
    got: Arc<Mutex<Got>>,
    send: mpsc::UnboundedSender<Vec<u8>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Client {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn client_rtc() -> Rtc {
    Rtc::builder()
        .set_crypto_provider(Arc::new(str0m::crypto::from_feature_flags()))
        .clear_codecs()
        .enable_opus(true, false)
        .build(Instant::now().into_std())
}

/// A client's peer connection with one sending audio m-line, and its offer.
async fn offerer() -> (Rtc, UdpSocket, str0m::change::SdpPendingOffer, String, Mid) {
    let socket = UdpSocket::bind("127.0.0.1:0").await.expect("udp");
    let mut rtc = client_rtc();
    rtc.add_local_candidate(
        Candidate::host(socket.local_addr().expect("addr"), "udp").expect("candidate"),
    );
    let mut change = rtc.sdp_api();
    let mid = change.add_media(MediaKind::Audio, Direction::SendOnly, None, None, None);
    let (offer, pending) = change.apply().expect("offer");
    (rtc, socket, pending, offer.to_sdp_string(), mid)
}

async fn join(sfu: &Arc<Sfu>, user: &str, target: SfuTarget) -> Client {
    let (mut rtc, socket, pending, offer, mid) = offerer().await;
    let (out, signals) = mpsc::channel(super::SIGNALS);
    let (sid, answer) = sfu
        .join(Admitted::fixture(user, target), offer, out)
        .await
        .expect("joined");
    let answer = SdpAnswer::from_sdp_string(&answer).expect("answer");
    rtc.sdp_api()
        .accept_answer(pending, answer)
        .expect("accepted");
    let got = Arc::new(Mutex::new(Got::default()));
    let (send, sends) = mpsc::unbounded_channel();
    let task = tokio::spawn(drive(
        rtc,
        socket,
        Arc::clone(sfu),
        (sid, mid),
        signals,
        sends,
        Arc::clone(&got),
    ));
    Client {
        sid,
        got,
        send,
        task,
    }
}

async fn drive(
    mut rtc: Rtc,
    socket: UdpSocket,
    sfu: Arc<Sfu>,
    (sid, sending): (Sid, Mid),
    mut signals: mpsc::Receiver<Signal>,
    mut sends: mpsc::UnboundedReceiver<Vec<u8>>,
    got: Arc<Mutex<Got>>,
) {
    let local = socket.local_addr().expect("addr");
    let mut buf = vec![0u8; 2048];
    let mut sent_at: u64 = 0;
    loop {
        let wake = loop {
            match rtc.poll_output() {
                Ok(Output::Timeout(t)) => break t,
                Ok(Output::Transmit(t)) => {
                    let _ = socket.try_send_to(&t.contents, t.destination);
                }
                Ok(Output::Event(Event::MediaData(d))) => {
                    let from = rtc
                        .media(d.mid)
                        .and_then(|m| m.stream_id().parse::<Sid>().ok())
                        .unwrap_or(0);
                    got.lock()
                        .expect("got")
                        .frames
                        .entry(from)
                        .or_default()
                        .push(d.data.to_vec());
                }
                Ok(Output::Event(_)) => {}
                Err(_) => return,
            }
        };
        let wake = Instant::from_std(wake).min(Instant::now() + Duration::from_millis(50));
        tokio::select! {
            r = socket.recv_from(&mut buf) => {
                let Ok((n, source)) = r else { return };
                if let Ok(receive) = Receive::new(Protocol::Udp, source, local, &buf[..n]) {
                    let _ = rtc.handle_input(Input::Receive(Instant::now().into_std(), receive));
                }
            }
            signal = signals.recv() => {
                let Some(signal) = signal else { return };
                match signal {
                    Signal::Offer(sdp) => {
                        let offer = SdpOffer::from_sdp_string(&sdp).expect("offer");
                        let answer = rtc.sdp_api().accept_offer(offer).expect("answer");
                        sfu.answer(sid, answer.to_sdp_string()).await;
                    }
                    Signal::Error(r) => got.lock().expect("got").errors.push(r),
                    Signal::Peer { sid, user } => got.lock().expect("got").peers.push((sid, user)),
                    Signal::Gone { sid } => got.lock().expect("got").gone.push(sid),
                    Signal::Answer(_) | Signal::Left => {}
                }
            }
            data = sends.recv() => {
                let Some(data) = data else { return };
                let pt = rtc
                    .writer(sending)
                    .and_then(|w| w.payload_params().next().map(|p| p.pt()));
                if let Some(pt) = pt
                    && let Some(writer) = rtc.writer(sending)
                {
                    sent_at += 960;
                    let _ = writer.write(
                        pt,
                        Instant::now().into_std(),
                        MediaTime::new(sent_at, str0m::media::Frequency::FORTY_EIGHT_KHZ),
                        data,
                    );
                }
            }
            () = tokio::time::sleep_until(wake) => {
                let _ = rtc.handle_input(Input::Timeout(Instant::now().into_std()));
            }
        }
    }
}

impl Client {
    fn frames_from(&self, sid: Sid) -> usize {
        self.got
            .lock()
            .expect("got")
            .frames
            .get(&sid)
            .map_or(0, Vec::len)
    }

    fn errors(&self) -> Vec<super::Refusal> {
        self.got.lock().expect("got").errors.clone()
    }
}

/// Sends a frame from `from` every 20 ms until `done` holds; the ceiling bounds only a failing
/// run.
async fn send_until(from: &Client, frame: &[u8], mut done: impl FnMut() -> bool) -> usize {
    let ceiling = Instant::now() + Duration::from_secs(20);
    let mut sent = 0;
    while !done() {
        assert!(Instant::now() < ceiling, "the frames never arrived");
        let _ = from.send.send(frame.to_vec());
        sent += 1;
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    sent
}

#[tokio::test]
async fn audio_reaches_others_not_the_sender() {
    let sfu = Arc::new(Sfu::start(&config()).await.expect("sfu"));
    let a = join(&sfu, "ann", p2p(1)).await;
    let b = join(&sfu, "bo", p2p(1)).await;
    let c = join(&sfu, "cy", p2p(1)).await;
    let elsewhere = join(&sfu, "di", p2p(2)).await;
    let frame = b"opaque frame from ann, never read";
    send_until(&a, frame, || {
        a.sid != 0 && b.frames_from(a.sid) > 0 && c.frames_from(a.sid) > 0
    })
    .await;
    for listener in [&b, &c] {
        let got = listener.got.lock().expect("got");
        assert!(
            got.frames[&a.sid].iter().all(|f| f == frame),
            "payloads go out unchanged"
        );
        assert_eq!(
            got.peers.iter().filter(|(_, user)| user.is_some()).count(),
            0,
            "P2P calls name nobody"
        );
    }
    assert_eq!(a.frames_from(a.sid), 0);
    assert_eq!(elsewhere.got.lock().expect("got").frames.len(), 0);
    sfu.leave(b.sid).await;
    let ceiling = Instant::now() + Duration::from_secs(10);
    while !a.got.lock().expect("got").gone.contains(&b.sid) {
        assert!(Instant::now() < ceiling, "the others hear that b left");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(sfu.counters().await.forwarded > 0);
}

#[tokio::test]
async fn user_bandwidth_cap_drops_excess() {
    let sfu = Arc::new(
        Sfu::start(&SfuConfig {
            user_bytes_per_sec: 1024.0,
            ..config()
        })
        .await
        .expect("sfu"),
    );
    let a = join(&sfu, "ann", p2p(1)).await;
    let b = join(&sfu, "bo", p2p(1)).await;
    let frame = vec![7u8; 600];
    send_until(&a, &frame, || b.frames_from(a.sid) > 0).await;
    for _ in 0..50 {
        let _ = a.send.send(frame.clone());
    }
    let ceiling = Instant::now() + Duration::from_secs(10);
    while sfu.counters().await.dropped == 0 {
        assert!(Instant::now() < ceiling, "nothing was dropped");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(b.frames_from(a.sid) < 20, "{} frames", b.frames_from(a.sid));
}

#[tokio::test]
async fn stream_cap_refuses_new_subscriptions() {
    let sfu = Arc::new(
        Sfu::start(&SfuConfig {
            max_streams: 2,
            ..config()
        })
        .await
        .expect("sfu"),
    );
    let a = join(&sfu, "ann", p2p(1)).await;
    let b = join(&sfu, "bo", p2p(1)).await;
    send_until(&a, b"x", || b.frames_from(a.sid) > 0).await;
    send_until(&b, b"y", || a.frames_from(b.sid) > 0).await;
    let c = join(&sfu, "cy", p2p(1)).await;
    let ceiling = Instant::now() + Duration::from_secs(10);
    while c.errors().len() < 2 {
        assert!(Instant::now() < ceiling, "c is told the server is full");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(c.errors(), [super::Refusal::Full, super::Refusal::Full]);
    while a.errors().is_empty() || b.errors().is_empty() {
        assert!(Instant::now() < ceiling, "a and b can't get c either");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let e = super::Refusal::Full.error();
    assert_eq!(
        e.reason().and_then(|r| r.control.as_deref()),
        Some("sfu_max_streams")
    );
    assert_eq!(sfu.counters().await.refused_streams, 4);
    assert_eq!(b.frames_from(c.sid), 0);
}

#[tokio::test]
async fn a_full_call_and_a_busy_account_are_refused() {
    let sfu = Arc::new(
        Sfu::start(&SfuConfig {
            max_participants: 2,
            ..config()
        })
        .await
        .expect("sfu"),
    );
    let _a = join(&sfu, "ann", p2p(1)).await;
    let _b = join(&sfu, "bo", p2p(1)).await;
    let (_, _, _, offer, _) = offerer().await;
    let (out, _signals) = mpsc::channel(super::SIGNALS);
    let refused = sfu
        .join(Admitted::fixture("cy", p2p(1)), offer, out)
        .await
        .expect_err("full");
    assert_eq!(refused, super::Refusal::CallFull);
    let mut held = Vec::new();
    for n in 2..1 + super::room::USER_SESSIONS as u8 {
        held.push(join(&sfu, "ann", p2p(n)).await);
    }
    let (_, _, _, offer, _) = offerer().await;
    let (out, _signals) = mpsc::channel(super::SIGNALS);
    let refused = sfu
        .join(Admitted::fixture("ann", p2p(99)), offer, out)
        .await
        .expect_err("busy");
    assert_eq!(refused, super::Refusal::TooMany);
    let (_, _, _, offer, _) = offerer().await;
    let (out, _signals) = mpsc::channel(super::SIGNALS);
    let refused = sfu
        .join(Admitted::fixture("ann", p2p(1)), "v=0".into(), out)
        .await
        .expect_err("unreadable");
    assert_eq!(refused, super::Refusal::BadOffer);
    drop(offer);
}

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn serve(state: &AppState) -> SocketAddr {
    let trusted =
        crate::server::client_ip::ProxyTrust::from_config(false, Some("127.0.0.1")).expect("trust");
    let app = crate::api::routes(
        state.clone(),
        &crate::config::Roles::ALL,
        crate::server::client_ip::ClientIp(trusted),
        None,
    )
    .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });
    addr
}

async fn exec(state: &AppState, sql: &'static str) {
    sqlx::query(sql).execute(&state.db).await.expect("sql");
}

async fn account(state: &AppState, name: &str) -> String {
    crate::db::NewUser::plain(name)
        .hash("x")
        .add(&state.db)
        .await;
    let token = format!("{name}-token");
    sqlx::query("INSERT INTO tokens(token, username, created_at) VALUES($1, $2, $3)")
        .bind(crate::db::secret_key(&token))
        .bind(name)
        .bind(crate::db::now())
        .execute(&state.db)
        .await
        .expect("token");
    token
}

async fn dial(addr: SocketAddr, token: Option<&str>) -> Ws {
    let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/sfu/ws"))
        .await
        .expect("ws");
    let auth = json!({ "type": "auth", "token": token }).to_string();
    ws.send(T::text(auth)).await.expect("auth");
    ws
}

async fn next_frame(ws: &mut Ws) -> Value {
    let ceiling = Instant::now() + Duration::from_secs(10);
    loop {
        match tokio::time::timeout_at(ceiling, ws.next())
            .await
            .expect("a frame in time")
        {
            Some(Ok(T::Text(text))) => return serde_json::from_str(&text).expect("json"),
            Some(Ok(_)) => {}
            other => panic!("socket ended: {other:?}"),
        }
    }
}

async fn join_frame(ws: &mut Ws, target: Value) -> Value {
    let (_, _, _, offer, _) = offerer().await;
    let frame = json!({ "type": "join", "target": target, "sdp": offer, "extra": 1 });
    ws.send(T::text(frame.to_string())).await.expect("join");
    next_frame(ws).await
}

async fn sfu_state(tag: &str) -> (AppState, std::path::PathBuf, SocketAddr) {
    let (state, path) = temp_state(tag).await;
    let sfu = Arc::new(Sfu::start(&config()).await.expect("sfu"));
    let state = state.with_sfu(Some(sfu));
    crate::api::test_util::site_sets(&state, json!({ "sfu": true })).await;
    let addr = serve(&state).await;
    (state, path, addr)
}

async fn voice_world(state: &AppState) -> (i64, i64) {
    exec(state, "INSERT INTO servers(name, display_name, creator, created_at) VALUES('hall', 'Hall', 'ann', 1)").await;
    for user in ["ann", "bo"] {
        sqlx::query("INSERT INTO members(server, username, joined_at) VALUES('hall', $1, 1)")
            .bind(user)
            .execute(&state.db)
            .await
            .expect("member");
    }
    let voice: i64 = sqlx::query_scalar(
        "INSERT INTO channels(server, name, kind, created_at) VALUES('hall', 'talk', 'voice', 1) RETURNING id",
    )
    .fetch_one(&state.db)
    .await
    .expect("voice");
    let dm: i64 =
        sqlx::query_scalar("INSERT INTO dms(user_a, user_b) VALUES('ann', 'bo') RETURNING id")
            .fetch_one(&state.db)
            .await
            .expect("dm");
    (voice, dm)
}

fn not_found(frame: &Value) -> bool {
    *frame == json!({ "type": "error", "message": "Not found" })
}

#[tokio::test]
async fn guest_and_no_access_get_the_same_refusal() {
    let (state, path, addr) = sfu_state("sfu_refusals").await;
    let ann = account(&state, "ann").await;
    let _bo = account(&state, "bo").await;
    let cy = account(&state, "cy").await;
    let (voice, dm) = voice_world(&state).await;
    state.hub.voice_join("ann", 1, "hall", voice).await;
    let targets = [
        json!({ "kind": "voice", "channel_id": voice }),
        json!({ "kind": "voice", "channel_id": 999_999 }),
        json!({ "kind": "dm", "dm_id": dm }),
        json!({ "kind": "p2p", "rid": "short" }),
        json!({ "kind": "later", "id": 1 }),
    ];
    for target in &targets {
        for token in [None, Some(cy.as_str()), Some("not-a-session")] {
            let mut ws = dial(addr, token).await;
            let frame = join_frame(&mut ws, target.clone()).await;
            assert!(not_found(&frame), "{target} with {token:?}: {frame}");
        }
    }
    let mut ws = dial(addr, Some(&ann)).await;
    let frame = join_frame(&mut ws, targets[0].clone()).await;
    assert_eq!(frame["type"], "joined", "{frame}");
    let p2p = json!({ "kind": "p2p", "rid": "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE" });
    let mut ws = dial(addr, None).await;
    assert!(not_found(&join_frame(&mut ws, p2p.clone()).await));
    let mut ws = dial(addr, Some(&cy)).await;
    assert_eq!(join_frame(&mut ws, p2p).await["type"], "joined");
    done(state, path).await;
}

#[tokio::test]
async fn not_in_voice_is_refused() {
    let (state, path, addr) = sfu_state("sfu_not_in_voice").await;
    let ann = account(&state, "ann").await;
    let bo = account(&state, "bo").await;
    let (voice, dm) = voice_world(&state).await;
    let target = json!({ "kind": "voice", "channel_id": voice });
    let mut ws = dial(addr, Some(&bo)).await;
    assert!(not_found(&join_frame(&mut ws, target.clone()).await));
    state.hub.voice_join("bo", 7, "hall", voice).await;
    let frame = join_frame(&mut ws, target.clone()).await;
    assert_eq!(frame["type"], "joined", "{frame}");
    let call = json!({ "kind": "dm", "dm_id": dm });
    let mut caller = dial(addr, Some(&ann)).await;
    assert!(not_found(&join_frame(&mut caller, call.clone()).await));
    state
        .hub
        .call_start(
            "ann",
            3,
            dm,
            vec!["ann".into(), "bo".into()],
            crate::ws::CallKind::Rtc,
            false,
            1,
            None,
        )
        .await
        .expect("ringing");
    assert!(
        not_found(&join_frame(&mut caller, call.clone()).await),
        "a ringing call doesn't count"
    );
    state
        .hub
        .call_accept("bo", 8, dm, None)
        .await
        .expect("answered");
    assert_eq!(join_frame(&mut caller, call).await["type"], "joined");
    state.hub.voice_leave("bo").await;
    let ceiling = Instant::now() + Duration::from_secs(20);
    loop {
        let frame = tokio::time::timeout_at(ceiling, ws.next())
            .await
            .expect("bo is taken out when they leave voice");
        if let Some(Ok(T::Text(text))) = frame
            && serde_json::from_str::<Value>(&text).expect("json")["type"] == "left"
        {
            break;
        }
    }
    done(state, path).await;
}

#[tokio::test]
async fn a_session_that_must_change_its_password_is_refused() {
    let (state, path, addr) = sfu_state("sfu_change_first").await;
    account(&state, "ann").await;
    crate::api::temp_passwords::reset(
        &state.db,
        "ann",
        crate::api::temp_passwords::Issuer::Cli,
        72,
        crate::db::now(),
    )
    .await
    .expect("reset");
    sqlx::query("INSERT INTO tokens(token, username, created_at) VALUES($1, 'ann', $2)")
        .bind(crate::db::secret_key("ann-after"))
        .bind(crate::db::now())
        .execute(&state.db)
        .await
        .expect("token");
    let mut ws = dial(addr, Some("ann-after")).await;
    let frame = next_frame(&mut ws).await;
    assert_eq!(frame["message"], crate::api::CHANGE_FIRST, "{frame}");
    done(state, path).await;
}

#[tokio::test]
async fn disabled_hides_it() {
    let (state, path) = temp_state("sfu_disabled").await;
    let addr = serve(&state).await;
    let res = reqwest::get(format!("http://{addr}/sfu/ws"))
        .await
        .expect("get");
    assert_eq!(res.status(), reqwest::StatusCode::NOT_FOUND);
    let info: Value = serde_json::from_str(
        &reqwest::get(format!("http://{addr}/instance"))
            .await
            .expect("instance")
            .text()
            .await
            .expect("body"),
    )
    .expect("json");
    assert_eq!(info["sfu"], false, "{info}");
    let (on, on_path, on_addr) = sfu_state("sfu_switch_off").await;
    crate::api::test_util::site_sets(&on, json!({ "sfu": false })).await;
    let bo = account(&on, "bo").await;
    let mut ws = dial(on_addr, Some(&bo)).await;
    let p2p = json!({ "kind": "p2p", "rid": "AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE" });
    assert!(not_found(&join_frame(&mut ws, p2p).await));
    done(on, on_path).await;
    done(state, path).await;
}

#[test]
fn config_rejects_bad_values() {
    use crate::config::AppConfig;
    let load = |pairs: &[(&str, &str)]| AppConfig::from_map(pairs);
    assert_eq!(load(&[]).expect("default").sfu().expect("off"), None);
    let on = load(&[("SFU_ENABLED", "true"), ("SFU_PUBLIC_IP", "203.0.113.7")])
        .expect("on")
        .sfu()
        .expect("valid")
        .expect("runs");
    assert_eq!(on.public, "203.0.113.7:10000".parse().expect("addr"));
    assert_eq!((on.max_participants, on.max_streams), (100, 2000));
    let relayed = load(&[("SFU_ENABLED", "true"), ("RELAY_PUBLIC_IP", "198.51.100.4")])
        .expect("on")
        .sfu()
        .expect("valid")
        .expect("runs");
    assert_eq!(relayed.public.ip().to_string(), "198.51.100.4");
    let bad: [&[(&str, &str)]; 7] = [
        &[("SFU_ENABLED", "true")],
        &[("SFU_ENABLED", "true"), ("SFU_PUBLIC_IP", "chat.example")],
        &[("SFU_ENABLED", "true"), ("SFU_PUBLIC_IP", "0.0.0.0")],
        &[
            ("SFU_ENABLED", "true"),
            ("SFU_PUBLIC_IP", "203.0.113.7"),
            ("SFU_PORT", "0"),
        ],
        &[
            ("SFU_ENABLED", "true"),
            ("SFU_PUBLIC_IP", "203.0.113.7"),
            ("SFU_MAX_STREAMS", "0"),
        ],
        &[
            ("SFU_ENABLED", "true"),
            ("SFU_PUBLIC_IP", "203.0.113.7"),
            ("SFU_USER_KIB_PER_SEC", "0"),
        ],
        &[
            ("SFU_ENABLED", "true"),
            ("SFU_PUBLIC_IP", "203.0.113.7"),
            ("RELAY_ENABLED", "true"),
            ("RELAY_TURN", "false"),
            ("SFU_PORT", "3478"),
        ],
    ];
    for pairs in bad {
        let err = load(pairs).expect_err("refused").to_string();
        assert!(err.contains("SFU_"), "{pairs:?}: {err}");
    }
    let api_only = load(&[
        ("SFU_ENABLED", "true"),
        ("SFU_PUBLIC_IP", "203.0.113.7"),
        ("RCHAT_ROLES", "api"),
        ("DATABASE_URL", "postgres://rchat@db.example/rchat"),
        ("REDIS_URL", "redis://cache.example"),
    ])
    .expect("api role");
    assert_eq!(api_only.sfu().expect("valid"), None);
}
