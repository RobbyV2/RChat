use super::*;
use futures_util::{SinkExt, StreamExt};
use rchat_route::{Platform, Policy, Target, parse_settings, route_conn};
use tokio_tungstenite::{
    WebSocketStream, accept_hdr_async,
    tungstenite::{
        Message,
        handshake::server::{Request, Response},
        http::header::SEC_WEBSOCKET_PROTOCOL,
    },
};
use wire::{Frame, Ticket};

const OPAQUE: &str = "0123456789abcdef";

struct Empty;

impl crate::Secrets for Empty {
    fn read(&self, _: &rchat_route::Hop) -> Option<SecretString> {
        None
    }
}

fn grant(at: u64) -> Grant {
    let (ticket, expires) = Ticket::issue(b"fixture", OPAQUE, at).unwrap();
    Grant::new(
        &format!("{expires}:{OPAQUE}"),
        ticket.into(),
        expires,
        false,
    )
    .unwrap()
}

fn allocation(name: Option<&str>) -> Vec<u8> {
    let mut buf = vec![0; 20];
    buf[1] = 3;
    buf[4..8].copy_from_slice(&[0x21, 0x12, 0xa4, 0x42]);
    if let Some(name) = name {
        let size = name.len().next_multiple_of(4);
        buf[2..4].copy_from_slice(&((4 + size) as u16).to_be_bytes());
        buf.extend([0, 6, 0, name.len() as u8]);
        buf.extend(name.as_bytes());
        buf.resize(24 + size, 0);
    }
    buf
}

async fn fixture() -> (RelayPool, TcpListener, Route) {
    let sink = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let destination = Destination::new("127.0.0.1", sink.local_addr().unwrap().port()).unwrap();
    let policy = Policy::new(parse_settings(None), Platform::Runtime);
    let route = route_conn(
        &policy,
        Target {
            destination,
            tag: Some(Tag::Account("one".into())),
        },
    );
    let pool = RelayPool::new(Forwarder::new(policy, Arc::new(Empty)));
    (pool, sink, route)
}

fn bind(pool: &RelayPool, route: &Route, grant: Option<Grant>) -> u16 {
    let transport = if grant.is_some() {
        Transport::Stream
    } else {
        Transport::Tcp
    };
    let username = grant
        .as_ref()
        .map(|g| g.username.clone())
        .unwrap_or_else(|| "alice".into());
    let credentials = Credentials::new(username, "test".into()).unwrap();
    pool.plan(grant, &[route.target().destination.port()])
        .open(route, transport, &credentials)
        .unwrap()
        .get()
}

#[expect(
    clippy::result_large_err,
    reason = "Tungstenite requires a complete HTTP error response from this callback"
)]
async fn accept(sink: &TcpListener, grant: &Grant) -> WebSocketStream<TcpStream> {
    let socket = sink.accept().await.unwrap().0;
    accept_hdr_async(socket, |req: &Request, mut reply: Response| {
        assert_eq!(req.uri(), "/api/v1/relay/stream");
        assert_eq!(
            wire::select(req.headers()[SEC_WEBSOCKET_PROTOCOL].to_str().unwrap()),
            Some(grant.ticket.expose_secret())
        );
        reply
            .headers_mut()
            .insert(SEC_WEBSOCKET_PROTOCOL, wire::PROTOCOL.parse().unwrap());
        Ok(reply)
    })
    .await
    .unwrap()
}

async fn expect(socket: &mut WebSocketStream<TcpStream>, frame: Frame<'_>) {
    let bytes = socket.next().await.unwrap().unwrap().into_data();
    assert!(Frame::read(&bytes) == Some(frame));
}

#[tokio::test]
async fn one_socket_carries_two_streams_and_renews_without_changing_the_port() {
    timeout(Duration::from_secs(6), async {
        let (pool, sink, route) = fixture().await;
        let first = grant(now());
        let renewed = grant(now() + 120);
        let port = bind(&pool, &route, Some(first.clone()));
        let mut other = route.target().clone();
        other.tag = Some(Tag::Identity("two".into()));
        let other = route_conn(&pool.forwarder.policy(), other);
        assert_ne!(bind(&pool, &other, Some(first.clone())), port);
        let mut a = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap();
        let mut socket = accept(&sink, &first).await;
        expect(&mut socket, Frame::Open(1)).await;
        let mut b = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap();
        expect(&mut socket, Frame::Open(2)).await;
        assert_eq!(bind(&pool, &route, Some(renewed.clone())), port);
        expect(&mut socket, Frame::Renew(renewed.ticket.expose_secret())).await;
        let initial = allocation(None);
        a.write_all(&initial).await.unwrap();
        expect(&mut socket, Frame::Data(1, &initial)).await;
        let auth = allocation(Some(&first.username));
        a.write_all(&auth).await.unwrap();
        expect(&mut socket, Frame::Data(1, &auth)).await;
        b.write_all(&auth).await.unwrap();
        expect(&mut socket, Frame::Data(2, &auth)).await;
        let packet = [0x40, 1, 0, 1, 4];
        b.write_all(&wire::padded(&packet)).await.unwrap();
        expect(&mut socket, Frame::Data(2, &packet)).await;
        socket
            .send(Message::Binary(Frame::Data(2, &packet).encode().into()))
            .await
            .unwrap();
        assert_eq!(read_packet(&mut b).await.unwrap(), packet);
        let wrong = allocation(Some(&format!("{}:ffffffffffffffff", now() + 60)));
        a.write_all(&wrong).await.unwrap();
        expect(&mut socket, Frame::Close(1)).await;
        drop(b);
        expect(&mut socket, Frame::Close(2)).await;
        assert!(
            timeout(Duration::from_millis(25), sink.accept())
                .await
                .is_err()
        );
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_missing_ticket_gets_one_fresh_grant_and_retries() {
    timeout(Duration::from_secs(6), async {
        let (pool, sink, route) = fixture().await;
        let mut renew = pool.subscribe();
        let first = grant(now());
        let renewed = grant(now() + 60);
        let port = bind(&pool, &route, Some(first));
        let _local = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap();
        let mut peer = sink.accept().await.unwrap().0;
        let _ = peer.read(&mut [0; 2048]).await.unwrap();
        peer.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
            .await
            .unwrap();
        drop(peer);
        let request = renew.recv().await.unwrap();
        assert!(pool.renew(&request.owner, &request.instance, renewed.clone()));
        let mut socket = accept(&sink, &renewed).await;
        expect(&mut socket, Frame::Open(1)).await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn tcp_rejects_a_different_username_before_dial_and_forwards_a_valid_stream() {
    timeout(Duration::from_secs(5), async {
        let (pool, sink, route) = fixture().await;
        let port = bind(&pool, &route, None);
        let mut stranger = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap();
        stranger.write_all(&allocation(Some("bob"))).await.unwrap();
        assert_eq!(stranger.read(&mut [0]).await.unwrap(), 0);
        assert!(
            timeout(Duration::from_millis(20), sink.accept())
                .await
                .is_err()
        );
        let mut local = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap();
        let packet = allocation(Some("alice"));
        local.write_all(&packet).await.unwrap();
        let mut remote = sink.accept().await.unwrap().0;
        assert_eq!(read_packet(&mut remote).await.unwrap(), packet);
        remote.write_all(&packet).await.unwrap();
        assert_eq!(read_packet(&mut local).await.unwrap(), packet);
    })
    .await
    .unwrap();
}

#[tokio::test(start_paused = true)]
async fn ten_idle_minutes_close_the_listener() {
    let (pool, _sink, route) = fixture().await;
    let port = bind(&pool, &route, None);
    tokio::task::yield_now().await;
    tokio::time::advance(IDLE - Duration::from_secs(1)).await;
    tokio::task::yield_now().await;
    assert!(!pool.listeners.lock().unwrap()[0].task.is_finished());
    tokio::time::advance(Duration::from_secs(2)).await;
    tokio::task::yield_now().await;
    assert!(pool.listeners.lock().unwrap()[0].task.is_finished());
    assert!(
        TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn lapsed_grant_refuses_new_sessions_without_opening_a_socket() {
    let (pool, sink, route) = fixture().await;
    let mut events = pool.forwarder.subscribe();
    let mut first = grant(now());
    let port = bind(&pool, &route, Some(first.clone()));
    first.expires_at = now().saturating_sub(1);
    pool.listeners.lock().unwrap()[0]
        .access
        .send_replace(Access::Stream(first));
    let mut local = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
        .await
        .unwrap();
    assert_eq!(
        timeout(Duration::from_secs(2), events.recv())
            .await
            .unwrap()
            .unwrap(),
        ProxyState::Refused
    );
    assert_eq!(local.read(&mut [0]).await.unwrap(), 0);
    assert!(
        timeout(Duration::from_millis(20), sink.accept())
            .await
            .is_err()
    );
}
