use super::*;
use std::net::Ipv4Addr;

const WAIT: Duration = Duration::from_secs(10);

async fn local_turn() -> (turn::server::Server, TurnServer) {
    use turn::{
        auth::{AuthHandler, generate_auth_key},
        relay::relay_static::RelayAddressGeneratorStatic,
        server::{
            Server,
            config::{ConnConfig, ServerConfig},
        },
    };
    use webrtc_util::vnet::net::Net;
    struct Auth;
    impl AuthHandler for Auth {
        fn auth_handle(
            &self,
            username: &str,
            realm: &str,
            _: SocketAddr,
        ) -> Result<Vec<u8>, turn::Error> {
            Ok(generate_auth_key(username, realm, "test-only"))
        }
    }
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let address = socket.local_addr().unwrap();
    let server = Server::new(ServerConfig {
        conn_configs: vec![ConnConfig {
            conn: Arc::new(socket),
            relay_addr_generator: Box::new(RelayAddressGeneratorStatic {
                relay_address: address.ip(),
                address: address.ip().to_string(),
                net: Arc::new(Net::new(None)),
            }),
        }],
        realm: "local".into(),
        auth_handler: Arc::new(Auth),
        channel_bind_timeout: Duration::ZERO,
        alloc_close_notify: None,
    })
    .await
    .unwrap();
    let config = TurnServer {
        address,
        username: "alice".into(),
        password: String::from("test-only").into(),
    };
    (server, config)
}

#[tokio::test]
async fn relay_only_exchanges_over_turn_without_a_direct_candidate_or_fallback() {
    let (server, config) = local_turn().await;
    let limits = limits::registry().local([("transport.dialMs", 3000.)]);
    let ip = config.address.ip();
    let mut a = DataPipe::relay_only(ip, &config, Channel::Session, &limits)
        .await
        .unwrap();
    assert!(a.gather_stun(config.address).await.is_err());
    let offer = a.offer().unwrap();
    assert!(offer.contains(" typ relay"));
    assert!(!offer.contains(" typ host") && !offer.contains(" typ srflx"));
    assert!(!offer.contains("test-only"));
    let mut b = pipe(Channel::Session).await;
    let answer = b.answer(&offer).unwrap();
    a.accept(&answer).unwrap();
    let (first, second) = tokio::join!(a.wait_open(WAIT), b.wait_open(WAIT));
    first.unwrap();
    second.unwrap();
    assert!(a.send(&[3, 5, 7]).unwrap());
    timeout(WAIT, async {
        loop {
            tokio::select! {
                reply = a.recv() => {
                    assert_eq!(reply.unwrap(),PipeEvent::Data(vec![9]));
                    break;
                }
                incoming = b.recv() => {
                    assert_eq!(incoming.unwrap(),PipeEvent::Data(vec![3,5,7]));
                    assert!(b.send(&[9]).unwrap());
                }
            }
        }
    })
    .await
    .unwrap();
    drop(a);
    let mut both = pipe(Channel::Bulk).await;
    both.gather_turn(&config, WAIT).await.unwrap();
    let sdp = both.offer().unwrap();
    assert!(sdp.contains(" typ host") && sdp.contains(" typ relay"));
    drop(both);
    let mut denied = config;
    denied.password = String::from("wrong-test-value").into();
    assert!(
        DataPipe::relay_only(ip, &denied, Channel::Bulk, &limits)
            .await
            .is_err()
    );
    server.close().await.unwrap();
}

async fn pipe(channel: Channel) -> DataPipe {
    DataPipe::bind(
        Ipv4Addr::LOCALHOST.into(),
        channel,
        &limits::registry().local([("transport.lowMark", 16384.)]),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn stun_uses_the_same_socket_and_ignores_unrelated_datagrams() {
    let mut peer = pipe(Channel::Session).await;
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let server = socket.local_addr().unwrap();
    let expected = peer.local;
    let public: SocketAddr = "192.0.2.7:3021".parse().unwrap();
    let serve = async {
        let mut buf = [0; 1024];
        let (n, addr) = socket.recv_from(&mut buf).await.unwrap();
        assert_eq!(addr, expected);
        let mut request = Message::new();
        request.unmarshal_binary(&buf[..n]).unwrap();
        assert_eq!(request.typ, BINDING_REQUEST);
        let mut reply = Message::new();
        let mut unrelated = request.clone();
        unrelated.transaction_id = TransactionId::new();
        for (transaction, port) in [(unrelated, 9999), (request, public.port())] {
            reply
                .build(&[
                    Box::new(transaction),
                    Box::new(BINDING_SUCCESS),
                    Box::new(XorMappedAddress {
                        ip: public.ip(),
                        port,
                    }),
                ])
                .unwrap();
            socket.send_to(&reply.raw, addr).await.unwrap();
        }
    };
    let (_, address) = tokio::join!(serve, peer.gather_stun(server));
    assert_eq!(address.unwrap(), public);
    let offer = peer.offer().unwrap();
    assert!(offer.contains("typ host") && offer.contains("192.0.2.7 3021 typ srflx"));
}

async fn connect(channel: Channel) -> (DataPipe, DataPipe) {
    let mut a = pipe(channel).await;
    let mut b = pipe(channel).await;
    let offer = a.offer().unwrap();
    let answer = b.answer(&offer).unwrap();
    a.accept(&answer).unwrap();
    let (left, right) = tokio::join!(a.wait_open(WAIT), b.wait_open(WAIT));
    left.unwrap();
    right.unwrap();
    (a, b)
}

#[tokio::test]
async fn both_data_channel_labels_open_and_exchange_ordered_frames_over_udp() {
    for channel in [Channel::Session, Channel::Bulk] {
        let (mut a, mut b) = connect(channel).await;
        assert!(a.send(&[5; MAX_FRAME]).unwrap());
        assert!(a.send(&[1, 2, 3]).unwrap());
        assert!(a.send(&[0; MAX_FRAME + 1]).is_err());
        let mut received = Vec::new();
        let mut acknowledged = false;
        let mut drained = false;
        timeout(WAIT, async {
            while !(acknowledged && drained) {
                tokio::select! {
                    event = b.recv()=>match event.unwrap(){
                        PipeEvent::Data(data) => {
                            received.push(data);
                            if received.len()==2 { assert!(b.send(&[8,9]).unwrap()); }
                        }
                        event=>panic!("unexpected receiver event {event:?}"),
                    },
                    event = a.recv()=>match event.unwrap(){
                        PipeEvent::Drained =>drained=true,
                        PipeEvent::Data(data)=> {assert_eq!(data,[8,9]);acknowledged=true;}
                        event=> panic!("unexpected send event {event:?}"),
                    },
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(received, [vec![5; MAX_FRAME], vec![1, 2, 3]]);
        assert!(a.buffered().unwrap() <= a.low);
    }
}
