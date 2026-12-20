use super::*;
use rchat_p2p::proto::limits;
use rchat_route::{Platform, Policy, parse_settings};
use serde_json::json;
use std::net::Ipv4Addr;
use tokio::{
    net::{TcpListener, TcpStream},
    task::LocalSet,
};
use tokio_tungstenite::{WebSocketStream, accept_async};

fn config() -> Config {
    Config {
        instance: "http://127.0.0.1:5666".parse().unwrap(),
        policy: Policy::new(parse_settings(None), Platform::Runtime),
        owner: None,
        interface: Ipv4Addr::LOCALHOST.into(),
        servers: vec![],
        relay_only: false,
        allowed_relays: vec!["known.example".into()],
        limits: limits::registry().local([("transport.lowMark", 16384.)]),
    }
}

#[test]
fn join_challenges_use_only_the_server_format() {
    let mac = "0123456789abcdef".repeat(2);
    assert!(register::valid(&format!("10.{mac}")));
    for invalid in [
        format!(".{mac}"),
        format!("1.{}", mac.to_uppercase()),
        format!("22.{mac}."),
        format!("1234567890123456.{mac}"),
        format!("0.{}", &mac[..31]),
    ] {
        assert!(!register::valid(&invalid));
    }
}

#[tokio::test]
async fn route_check_precedes_signaling_and_never_falls_back_to_direct() {
    for address in ["https://chat.invalid", "http://127.0.0.1:5555"] {
        let mut c = config();
        c.instance = address.parse().unwrap();
        c.policy = Policy::new(
            parse_settings(Some(br#"{"v":1,"mode":"system","chain":[]}"#)),
            Platform::Runtime,
        );
        assert!(c.prepare().await.is_err());
    }
    let mut c = config();
    c.policy = Policy::new(parse_settings(Some(b"bad settings")), Platform::Runtime);
    assert!(c.prepare().await.is_err());
    let mut c = config();
    c.relay_only = true;
    assert!(c.prepare().await.is_err());
}

#[tokio::test]
async fn offer_requires_known_relays_raw_serialization_and_reliable_channels() {
    let plan = config().prepare().await.unwrap();
    let payload = json!({"type":"data","label":"rcp1b","serialization":"raw","reliable":true,
        "metadata":{"relays":["KNOWN.EXAMPLE"]},"sdp":{"type":"offer","sdp":"s"}});
    assert_eq!(offer(&plan, &payload), Some((Channel::Bulk, "s".into())));
    for (k, v) in [
        ("label", json!("file")),
        ("serialization", json!("json")),
        ("reliable", json!(false)),
        ("metadata", json!({"relays":["unknown.example"]})),
        ("metadata", json!({"relays":[7]})),
    ] {
        let mut modified = payload.clone();
        modified[k] = v;
        assert!(offer(&plan, &modified).is_none());
    }
}

type Server = WebSocketStream<TcpStream>;
async fn pair(id: &str) -> (Peer, mpsc::Receiver<LinkInput>, Server) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server = async {
        accept_async(listener.accept().await.unwrap().0)
            .await
            .unwrap()
    };
    let url = format!("ws://{}/peerjs/peerjs", listener.local_addr().unwrap())
        .parse()
        .unwrap();
    let (client, server) = tokio::join!(
        crate::socket::connect(url, None, FRAME_MAX, Duration::from_secs(5)),
        server
    );
    let (peer, rx) = Peer::start(
        config().prepare().await.unwrap(),
        id.into(),
        client.unwrap(),
    );
    (peer, rx, server)
}

async fn receive_signal(socket: &mut Server) -> Incoming {
    loop {
        let text = socket.next().await.unwrap().unwrap().into_text().unwrap();
        let m: Incoming = serde_json::from_str(&text).unwrap();
        if m.kind != HEARTBEAT {
            return m;
        }
    }
}

async fn relay(frame: Incoming, src: &str, dst: &mut Server) {
    let packet = Relayed {
        kind: frame.kind,
        src: src.to_string(),
        dst: frame.dst.unwrap(),
        payload: frame.payload,
    };
    dst.send(Message::Text(
        serde_json::to_string(&packet).unwrap().into(),
    ))
    .await
    .unwrap();
}

#[tokio::test]
async fn two_native_peers_negotiate_transfer_apply_backpressure_and_disconnect() {
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(10), async {
            let (a, mut ax, mut sa) = pair("alice").await;
            let (b, mut bx, mut sb) = pair("bob").await;
            assert!(a.listen("bob").await.is_err());
            b.listen("bob").await.unwrap();
            let negotiate = async {
                let message = receive_signal(&mut sa).await;
                assert_eq!(message.kind, OFFER);
                relay(message, "alice", &mut sb).await;
                let answer = receive_signal(&mut sb).await;
                assert_eq!(answer.kind, ANSWER);
                let mut wrong: Incoming =
                    serde_json::from_value(serde_json::to_value(&answer).unwrap()).unwrap();
                wrong.payload.as_mut().unwrap()["sdp"]["sdp"] = json!("invalid");
                relay(wrong, "mallory", &mut sa).await;
                relay(answer, "bob", &mut sa).await;
            };
            let (dial, (), event) =
                tokio::join!(a.dial("alice", "bob", Channel::Bulk), negotiate, bx.recv());
            let al = dial.unwrap();
            let Some(LinkInput::Opened {
                link: bl,
                peer,
                channel,
            }) = event
            else {
                panic!("no pipe")
            };
            assert_eq!(peer, "alice");
            assert_eq!(channel, Channel::Bulk);
            assert!(a.send(al, vec![3; rtc::MAX_FRAME + 1]).is_err());
            for i in 0..16 {
                a.send(al, vec![i; 16384]).unwrap();
            }
            assert_eq!(a.buffered(al), 16 * 16384);
            for i in 0..16 {
                assert_eq!(
                    bx.recv().await,
                    Some(LinkInput::Data {
                        link: bl,
                        frames: vec![vec![i; 16384]]
                    })
                );
            }
            assert_eq!(ax.recv().await, Some(LinkInput::Drained { link: al }));
            assert!(a.buffered(al) <= 16384);
            b.send(bl, vec![7]).unwrap();
            assert_eq!(
                ax.recv().await,
                Some(LinkInput::Data {
                    link: al,
                    frames: vec![vec![7]]
                })
            );
            drop(sa);
            assert_eq!(ax.recv().await, Some(LinkInput::Closed { link: al }));
            assert!(ax.recv().await.is_none());
            assert!(a.listen("alice").await.is_err());
            b.close(bl);
            assert!(b.send(bl, vec![8]).is_err());
        }))
        .await
        .unwrap();
}

#[tokio::test]
async fn expired_and_cancelled_dials_do_not_leave_a_pending_link() {
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(10), async {
            let (peer, _rx, mut server) = pair("alice").await;
            let close = async {
                receive_signal(&mut server).await;
                relay(
                    Incoming {
                        kind: EXPIRE.into(),
                        dst: Some("alice".into()),
                        payload: None,
                    },
                    "bob",
                    &mut server,
                )
                .await;
            };
            let (reply, ()) = tokio::join!(peer.dial("alice", "bob", Channel::Session), close);
            assert!(reply.is_err());
            assert!(peer.state.borrow().links.is_empty());
            tokio::select! {
                _ = peer.dial("alice", "carol", Channel::Session) => panic!("expected pending"),
                _ = receive_signal(&mut server) => ()
            }
            tokio::task::yield_now().await;
            assert!(peer.state.borrow().links.is_empty());
        }))
        .await
        .unwrap();
}
