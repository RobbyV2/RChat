use super::*;
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{
    WebSocketStream, accept_hdr_async,
    tungstenite::handshake::server::{Request, Response},
};

type Server = WebSocketStream<TcpStream>;
const WAIT: Duration = Duration::from_secs(5);

async fn send(server: &mut Server, message: Value) {
    server
        .send(Message::Text(message.to_string().into()))
        .await
        .unwrap();
}

async fn receive(server: &mut Server) -> Message {
    timeout(WAIT, server.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap()
}

async fn control(server: &mut Server) -> Value {
    serde_json::from_str(receive(server).await.to_text().unwrap()).unwrap()
}

async fn event(input: &mut mpsc::Receiver<Event>) -> Event {
    timeout(WAIT, input.recv()).await.unwrap().unwrap()
}

#[expect(
    clippy::result_large_err,
    reason = "tungstenite requires an HTTP response as the handshake callback error"
)]
async fn connected(protobuf: bool) -> (Server, BridgeLink, mpsc::Receiver<Event>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let instance = Url::parse(&format!("http://{addr}/ignore?unused=true#fragment")).unwrap();
    let limits = limits::registry().local([("transport.lowMark", 16384.)]);
    let accept = async {
        let (tcp, _) = listener.accept().await.unwrap();
        tcp.set_nodelay(true).unwrap();
        accept_hdr_async(tcp, |request: &Request, mut response: Response| {
            assert_eq!(request.uri().to_string(), "/api/v1/internal/bridge/link");
            assert_eq!(request.headers()["authorization"], "Bearer local-test");
            assert_eq!(request.headers()[wire::HEADER], wire::PROTOCOL);
            if protobuf {
                response
                    .headers_mut()
                    .insert(wire::HEADER, wire::PROTOCOL.parse().unwrap());
            }
            Ok(response)
        })
        .await
        .unwrap()
    };
    let (ws, client) = tokio::join!(
        accept,
        BridgeLink::connect(&instance, "local-test", "ik", "bridge", &limits)
    );
    let (link, input) = client.unwrap();
    (ws, link, input)
}

async fn bridge() -> (Server, BridgeLink, mpsc::Receiver<Event>) {
    let (mut ws, link, mut input) = connected(false).await;
    assert_eq!(
        control(&mut ws).await,
        json!({"op":"hello","ik":"ik","peer":"bridge"})
    );
    link.listen("bridge").await.unwrap();
    assert!(link.dial("bridge", "a", Channel::Session).await.is_err());
    send(&mut ws, json!({"op":"unknown"})).await;
    let config = json!({"op":"config","on":true,"servers_max":5});
    send(&mut ws, config.clone()).await;
    assert_eq!(event(&mut input).await, Event::Control(config));
    (ws, link, input)
}

#[tokio::test]
async fn negotiated_hello_dial_and_controls_leave_pipe_payloads_opaque() {
    let (mut ws, link, mut input) = connected(true).await;
    let read = async |ws: &mut Server| {
        let Message::Binary(data) = receive(ws).await else {
            panic!("expected binary control")
        };
        wire::decode_client(&data).unwrap()
    };
    let write = async |ws: &mut Server, value: Value| {
        ws.send(Message::binary(wire::encode_server(&value).unwrap()))
            .await
            .unwrap();
    };
    assert_eq!(
        read(&mut ws).await,
        json!({"op":"hello","ik":"ik","peer":"bridge"})
    );
    link.listen("bridge").await.unwrap();
    ws.send(Message::binary(wire::PREFIX.to_vec()))
        .await
        .unwrap();
    let config = json!({"op":"config","on":true,"servers_max":5});
    write(&mut ws, config.clone()).await;
    assert_eq!(event(&mut input).await, Event::Control(config));
    write(
        &mut ws,
        json!({"op":"open","pipe":wire::CONTROL_PIPE,"src":"ignored"}),
    )
    .await;
    let pending = tokio::spawn(link.dial("bridge", "peer", Channel::Bulk));
    let dial = read(&mut ws).await;
    assert_eq!(dial, json!({"op":"dial","n":1,"to":"peer","kind":"bulk"}));
    write(
        &mut ws,
        json!({"op":"open","pipe":0,"answer":dial["n"],"src":"peer","kind":"bulk"}),
    )
    .await;
    let id = timeout(WAIT, pending).await.unwrap().unwrap().unwrap();
    assert_eq!(id, LinkId(0));
    let data = wire::encode_server(&json!({"op":"close","pipe":0})).unwrap();
    link.send(id, data.clone()).unwrap();
    let frame = receive(&mut ws).await;
    assert_eq!(
        frame,
        Message::binary([&0u32.to_be_bytes()[..], &data].concat())
    );
    ws.send(frame).await.unwrap();
    assert_eq!(
        event(&mut input).await,
        Event::Link(LinkInput::Data {
            link: id,
            frames: vec![data]
        })
    );
    link.close(id);
    assert_eq!(read(&mut ws).await, json!({"op":"close","pipe":0}));
    link.disconnect();
}

#[tokio::test]
async fn member_pipe_multiplexes_binary_reports_drain_and_closes_when_disabled() {
    let (mut ws, link, mut input) = bridge().await;
    let pipe = 0x12345678_u32;
    let id = LinkId(pipe.into());
    send(
        &mut ws,
        json!({"op":"open","pipe":pipe,"src":"peer","kind":"bulk"}),
    )
    .await;
    assert_eq!(
        event(&mut input).await,
        Event::Link(LinkInput::Opened {
            link: id,
            peer: "peer".into(),
            channel: Channel::Bulk
        })
    );
    ws.send(Message::Binary(vec![0, 1, 2].into()))
        .await
        .unwrap();
    ws.send(Message::Binary(vec![0, 0, 0, 8, 9].into()))
        .await
        .unwrap();
    ws.send(Message::Binary(vec![0x12, 0x34, 0x56, 0x78, 4, 5].into()))
        .await
        .unwrap();
    assert_eq!(
        event(&mut input).await,
        Event::Link(LinkInput::Data {
            link: id,
            frames: vec![vec![4, 5]]
        })
    );
    assert!(link.send(id, vec![0; FRAME_MAX + 1]).is_err());
    link.send(id, vec![7; FRAME_MAX]).unwrap();
    assert_eq!(link.buffered(id), FRAME_MAX);
    let wire = receive(&mut ws).await.into_data();
    assert_eq!(wire[..4], pipe.to_be_bytes());
    assert_eq!(wire[4..], vec![7; FRAME_MAX]);
    assert_eq!(
        event(&mut input).await,
        Event::Link(LinkInput::Drained { link: id })
    );
    assert_eq!(link.buffered(id), 0);
    let config = json!({"op":"config","on":false,"servers_max":5});
    send(&mut ws, config.clone()).await;
    assert_eq!(
        event(&mut input).await,
        Event::Link(LinkInput::Closed { link: id })
    );
    assert_eq!(event(&mut input).await, Event::Control(config));
    assert_eq!(control(&mut ws).await, json!({"op":"close","pipe":pipe}));
    assert!(link.send(id, vec![]).is_err());
    send(&mut ws, json!({"op":"open","pipe":2,"src":"peer"})).await;
    assert_eq!(control(&mut ws).await, json!({"op":"close","pipe":2}));
}

#[tokio::test]
async fn only_the_matching_dial_and_channel_can_claim_an_answer() {
    let (mut ws, link, mut input) = bridge().await;
    let task = tokio::spawn(link.dial("bridge", "p", Channel::Bulk));
    let ask = control(&mut ws).await;
    assert_eq!(ask, json!({"op":"dial","to":"p","n":1,"kind":"bulk"}));
    for (pipe, src, kind) in [(1, "wrong", Some("bulk")), (2, "p", None)] {
        let mut reply = json!({"op":"open","pipe":pipe,"answer":1,"src":src});
        if let Some(kind) = kind {
            reply["kind"] = json!(kind);
        }
        send(&mut ws, reply).await;
        assert_eq!(control(&mut ws).await, json!({"op":"close","pipe":pipe}));
    }
    send(
        &mut ws,
        json!({"op":"open","pipe":3,"answer":1,"src":"p","kind":"bulk"}),
    )
    .await;
    assert_eq!(
        timeout(WAIT, task).await.unwrap().unwrap().unwrap(),
        LinkId(3)
    );
    let failed = tokio::spawn(link.dial("bridge", "p", Channel::Session));
    assert_eq!(control(&mut ws).await, json!({"op":"dial","to":"p","n":2}));
    send(&mut ws, json!({"op":"dialed","n":2,"ok":false})).await;
    assert_eq!(failed.await.unwrap().unwrap_err().0, "peer-unavailable");
    let waiting = tokio::spawn(link.dial("bridge", "q", Channel::Session));
    assert_eq!(control(&mut ws).await["n"], 3);
    drop(ws);
    assert!(waiting.await.unwrap().is_err());
    assert_eq!(
        event(&mut input).await,
        Event::Link(LinkInput::Closed { link: LinkId(3) })
    );
    assert!(timeout(WAIT, input.recv()).await.unwrap().is_none());
    assert!(link.dial("bridge", "p", Channel::Session).await.is_err());
}

#[tokio::test]
async fn cancellation_rejects_a_late_answer_and_leaves_other_pipes_usable() {
    let (mut ws, link, mut input) = bridge().await;
    let dial = tokio::spawn(link.dial("bridge", "p", Channel::Session));
    let ask = control(&mut ws).await;
    dial.abort();
    assert!(dial.await.unwrap_err().is_cancelled());
    send(
        &mut ws,
        json!({"op":"open","pipe":7,"src":"p","answer":ask["n"]}),
    )
    .await;
    assert_eq!(control(&mut ws).await, json!({"op":"close","pipe":7}));
    send(&mut ws, json!({"op":"open","pipe":8,"src":"p"})).await;
    assert_eq!(
        event(&mut input).await,
        Event::Link(LinkInput::Opened {
            link: LinkId(8),
            peer: "p".into(),
            channel: Channel::Session
        })
    );
    link.close(LinkId(8));
    assert_eq!(control(&mut ws).await, json!({"op":"close","pipe":8}));
    link.disconnect();
    assert!(timeout(WAIT, input.recv()).await.unwrap().is_none());
}
