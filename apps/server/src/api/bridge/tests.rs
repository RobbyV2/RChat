use crate::api::guest_switch::GuestSwitch as _;
use std::net::SocketAddr;
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message as T;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use super::*;
use crate::api::test_util::{done, mem_user, site_sets, temp_state};
use crate::config::Roles;
use crate::peerjs::Peers;
use crate::secret::Secret;
use crate::server::client_ip::ProxyTrust;

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

const CEILING: Duration = Duration::from_secs(30);
const SECRET: &str = "the-bridge-secret";
const IK: &str = "11qYAYKxCrfVS_7TyWQHOg7hcvPapiMlrwIaaPcHURo";
const BRIDGE: &str = "rcp-bridge";
const ROOM: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

struct Served {
    addr: SocketAddr,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Served {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// The API behind a proxy on 127.0.0.1 (`x-forwarded-for` names the client), with built-in
/// signaling beside it.
async fn serve(state: &AppState, peers: Option<&Peers>) -> Served {
    let trusted = ProxyTrust::from_config(false, Some("127.0.0.1")).expect("trust");
    let key = ClientIp(trusted);
    let mut app =
        crate::api::routes(state.clone(), &Roles::ALL, key.clone(), None).with_state(state.clone());
    if let Some(peers) = peers {
        app = app.merge(peers.routes(key));
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let task = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });
    Served { addr, task }
}

async fn dial(
    addr: SocketAddr,
    path: &str,
    headers: &[(&'static str, &str)],
) -> Result<Ws, tokio_tungstenite::tungstenite::Error> {
    let mut req = format!("ws://{addr}{path}")
        .into_client_request()
        .expect("request");
    for (name, value) in headers {
        req.headers_mut()
            .insert(*name, value.parse().expect("header"));
    }
    tokio_tungstenite::connect_async(req)
        .await
        .map(|(ws, _)| ws)
}

fn status(dialed: Result<Ws, tokio_tungstenite::tungstenite::Error>) -> u16 {
    match dialed {
        Err(tokio_tungstenite::tungstenite::Error::Http(res)) => res.status().as_u16(),
        Err(other) => panic!("no HTTP answer: {other}"),
        Ok(_) => 101,
    }
}

/// The next text frame as JSON, or `None` once the socket closed.
async fn next(ws: &mut Ws) -> Option<Value> {
    loop {
        match tokio::time::timeout(CEILING, ws.next())
            .await
            .expect("a frame or a close in time")
        {
            Some(Ok(T::Text(text))) => {
                return Some(serde_json::from_str(text.as_str()).expect("json"));
            }
            Some(Ok(T::Close(_)) | Err(_)) | None => return None,
            Some(Ok(_)) => {}
        }
    }
}

/// The next binary frame, or `None` once the socket closed.
async fn bytes(ws: &mut Ws) -> Option<Vec<u8>> {
    loop {
        match tokio::time::timeout(CEILING, ws.next())
            .await
            .expect("a frame or a close in time")
        {
            Some(Ok(T::Binary(data))) => return Some(data.to_vec()),
            Some(Ok(T::Close(_)) | Err(_)) | None => return None,
            Some(Ok(_)) => {}
        }
    }
}

async fn say(ws: &mut Ws, value: Value) {
    ws.send(T::Text(value.to_string().into()))
        .await
        .expect("sent");
}

async fn until(what: &str, done: impl Fn() -> bool) {
    let end = tokio::time::Instant::now() + CEILING;
    while !done() {
        assert!(tokio::time::Instant::now() < end, "{what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// A state whose bridge is on and has a secret, served, with a bridge linked that said hello.
async fn linked(tag: &str, peers: Option<Peers>) -> (AppState, std::path::PathBuf, Served, Ws) {
    let (state, path) = temp_state(tag).await;
    site_sets(&state, json!({"widget_bridge": true})).await;
    state
        .bridge
        .configure(Some(Secret::new(SECRET.to_string())), peers.clone());
    let served = serve(&state, peers.as_ref()).await;
    let auth = format!("Bearer {SECRET}");
    let mut link = dial(
        served.addr,
        "/internal/bridge/link",
        &[("authorization", &auth)],
    )
    .await
    .expect("linked");
    let config = next(&mut link).await.expect("config");
    assert_eq!(config["op"], "config");
    assert_eq!(config["on"], true);
    assert_eq!(config["servers_max"], 50);
    say(&mut link, json!({"op": "hello", "ik": IK, "peer": BRIDGE})).await;
    let runtime = state.bridge.clone();
    until("the bridge is known", move || runtime.hello().is_some()).await;
    (state, path, served, link)
}

async fn published(state: &AppState) -> Vec<String> {
    use sqlx::Row;
    sqlx::query("SELECT room, name, read, chat, voice FROM room_publications ORDER BY room")
        .fetch_all(&state.db)
        .await
        .expect("rows")
        .iter()
        .map(|r| {
            format!(
                "{} {} {}{}{}",
                r.get::<String, _>(0),
                r.get::<String, _>(1),
                r.get::<i64, _>(2),
                r.get::<i64, _>(3),
                r.get::<i64, _>(4)
            )
        })
        .collect()
}

fn refused<T>(answer: Result<T, ApiError>) -> (StatusCode, String) {
    match answer {
        Ok(_) => panic!("answered"),
        Err(ApiError(code, text, _)) => (code, text),
    }
}

async fn ask_join(state: &AppState, code: &str) -> Result<BridgePublication, ApiError> {
    bridge_join(
        State(state.clone()),
        Authed(mem_user("alice", false)),
        Json(BridgeJoin {
            code: code.to_string(),
        }),
    )
    .await
    .map(|r| r.0)
}

#[tokio::test]
async fn the_link_opens_only_to_the_secret() {
    let (state, path) = temp_state("bridge_secret").await;
    site_sets(&state, json!({"widget_bridge": true})).await;
    let served = serve(&state, None).await;
    let link = "/internal/bridge/link";
    let right = format!("Bearer {SECRET}");
    assert_eq!(
        status(dial(served.addr, link, &[("authorization", &right)]).await),
        404,
        "no secret is set, so no request opens the link"
    );
    drop(served);
    state
        .bridge
        .configure(Some(Secret::new(SECRET.to_string())), None);
    let served = serve(&state, None).await;
    assert_eq!(status(dial(served.addr, link, &[]).await), 404);
    for wrong in ["Bearer nope", "Bearer ", SECRET, "Basic the-bridge-secret"] {
        assert_eq!(
            status(dial(served.addr, link, &[("authorization", wrong)]).await),
            404,
            "{wrong}"
        );
    }
    assert_eq!(
        status(dial(served.addr, link, &[("authorization", &right)]).await),
        101
    );
    let client = reqwest::Client::new();
    let url = format!("http://{}{link}", served.addr);
    for auth in [None, Some(right.as_str())] {
        let mut req = client.get(&url);
        if let Some(auth) = auth {
            req = req.header("authorization", auth);
        }
        let res = req.send().await.expect("answer");
        assert_eq!(
            (res.status().as_u16(), res.text().await.expect("body")),
            (404, r#"{"error":"Not found"}"#.to_string()),
            "a request that is no upgrade gets the same answer"
        );
    }
    drop(served);
    done(state, path).await;
}

#[tokio::test]
async fn an_empty_secret_opens_nothing() {
    let (state, path) = temp_state("bridge_empty_secret").await;
    state
        .bridge
        .configure(Some(Secret::new(String::new())), None);
    let mut headers = HeaderMap::new();
    headers.insert("authorization", "Bearer ".parse().expect("header"));
    assert!(state.bridge.admit(&headers).is_none());
    done(state, path).await;
}

#[tokio::test]
async fn a_room_is_published_when_the_bridge_joins_it() {
    let (state, path, served, mut link) = linked("bridge_join", None).await;
    let asking = {
        let state = state.clone();
        tokio::spawn(async move { ask_join(&state, " the-code ").await })
    };
    let asked = next(&mut link).await.expect("join");
    assert_eq!(asked["op"], "join");
    assert_eq!(asked["code"], "the-code", "the code goes on as it is");
    say(
        &mut link,
        json!({"op": "reply", "n": asked["n"], "ok": true, "room": ROOM, "name": "Book club", "later": 1}),
    )
    .await;
    let joined = asking.await.expect("task").expect("published");
    assert_eq!(joined.room, ROOM);
    assert_eq!(joined.id.len(), 32);
    assert!(!joined.read && !joined.chat && !joined.voice);
    assert_eq!(
        published(&state).await,
        vec![format!("{ROOM} Book club 000")]
    );
    let found = bridge_publication(
        State(state.clone()),
        Authed(mem_user("bob", false)),
        Path(ROOM.to_string()),
    )
    .await
    .expect("found")
    .0;
    assert_eq!(found.id, joined.id);
    assert_eq!(
        refused(
            bridge_publication(
                State(state.clone()),
                Authed(mem_user("bob", false)),
                Path("other".to_string()),
            )
            .await
        )
        .0,
        StatusCode::NOT_FOUND
    );

    for (why, code, text) in [
        ("refused", StatusCode::BAD_REQUEST, BAD_INVITE),
        ("full", StatusCode::BAD_REQUEST, FULL),
        ("something new", StatusCode::BAD_REQUEST, BAD_INVITE),
    ] {
        let asking = {
            let state = state.clone();
            tokio::spawn(async move { ask_join(&state, "another").await })
        };
        let asked = next(&mut link).await.expect("join");
        say(
            &mut link,
            json!({"op": "reply", "n": asked["n"], "ok": false, "why": why}),
        )
        .await;
        assert_eq!(
            refused(asking.await.expect("task")),
            (code, text.to_string()),
            "{why}"
        );
    }
    assert_eq!(published(&state).await.len(), 1);
    assert_eq!(
        refused(ask_join(&state, "").await),
        (StatusCode::BAD_REQUEST, BAD_INVITE.to_string())
    );

    site_sets(&state, json!({"widget_bridge": false})).await;
    let off = next(&mut link).await.expect("config");
    assert_eq!((&off["op"], &off["on"]), (&json!("config"), &json!(false)));
    assert_eq!(
        refused(ask_join(&state, "code").await).0,
        StatusCode::NOT_FOUND,
        "off is the uniform 404"
    );
    drop(served);
    done(state, path).await;
}

#[tokio::test]
async fn joining_needs_a_bridge_and_room_for_one_more() {
    let (state, path) = temp_state("bridge_down").await;
    site_sets(&state, json!({"widget_bridge": true})).await;
    assert_eq!(
        refused(ask_join(&state, "code").await),
        (StatusCode::SERVICE_UNAVAILABLE, DOWN.to_string())
    );
    assert_eq!(
        refused(
            bridge_card(
                State(state.clone()),
                Authed(mem_user("alice", false)),
                Peer(None),
                HeaderMap::new()
            )
            .await
        )
        .0,
        StatusCode::NOT_FOUND
    );
    done(state, path).await;

    let (state, path, served, mut link) = linked("bridge_full", None).await;
    let state = state.with_limits(std::sync::Arc::new(crate::limits::Limits {
        widget_bridge_servers_max: 1,
        ..crate::limits::Limits::default()
    }));
    let t = state.clock.unix();
    assert!(
        publish(&state.db, IK, "first", "First", 1, t)
            .await
            .expect("publish")
            .is_some()
    );
    assert!(
        publish(&state.db, IK, "first", "Renamed", 1, t)
            .await
            .expect("again")
            .is_some(),
        "the same room again is no new one"
    );
    assert!(
        publish(&state.db, IK, ROOM, "Second", 1, t)
            .await
            .expect("publish")
            .is_none()
    );
    drop(link.close(None).await);
    drop(served);
    done(state, path).await;
}

#[tokio::test]
async fn publications_follow_the_rooms_the_bridge_is_in() {
    let (state, path, served, mut link) = linked("bridge_rooms", None).await;
    let t = state.clock.unix();
    for (room, name) in [(ROOM, "Book club"), ("gone", "Left"), ("banned", "Banned")] {
        publish(&state.db, IK, room, name, 50, t)
            .await
            .expect("publish");
    }
    say(
        &mut link,
        json!({"op": "rooms", "rooms": [
            {"room": ROOM, "name": "Readers", "read": true, "voice": true, "members": false},
            {"room": "stray", "name": "Never published"},
        ]}),
    )
    .await;
    let told = next(&mut link).await.expect("leave");
    assert_eq!(
        told,
        json!({"op": "leave", "room": "stray"}),
        "a room without a publication is left"
    );
    assert_eq!(
        published(&state).await,
        vec![format!("{ROOM} Readers 101")],
        "a room the bridge was banned from or left has no publication"
    );
    say(&mut link, json!({"op": "rooms", "rooms": []})).await;
    say(&mut link, json!({"op": "from a later version", "x": 1})).await;
    say(&mut link, json!({"op": "rooms"})).await;
    let db = state.db.clone();
    let end = tokio::time::Instant::now() + CEILING;
    while !published(&state).await.is_empty() {
        assert!(tokio::time::Instant::now() < end, "unpublished");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    drop(db);
    drop(served);
    done(state, path).await;
}

#[tokio::test]
async fn protobuf_link_keeps_controls_separate_from_member_bytes() {
    let (state, path) = temp_state("bridge_protobuf").await;
    site_sets(&state, json!({"widget_bridge": true})).await;
    state
        .bridge
        .configure(Some(Secret::new(SECRET.into())), None);
    let served = serve(&state, None).await;
    let mut request = format!("ws://{}/internal/bridge/link", served.addr)
        .into_client_request()
        .expect("request");
    let headers = request.headers_mut();
    headers.insert(
        "authorization",
        format!("Bearer {SECRET}").parse().expect("auth"),
    );
    headers.insert(wire::HEADER, wire::PROTOCOL.parse().expect("offer"));
    let (mut link, response) = tokio_tungstenite::connect_async(request)
        .await
        .expect("link");
    assert_eq!(response.headers()[wire::HEADER], wire::PROTOCOL);
    let receive = async |ws: &mut Ws| {
        let frame = bytes(ws).await.expect("binary control");
        wire::decode_server(&frame).expect("server control")
    };
    assert_eq!(
        receive(&mut link).await,
        json!({"op":"config","on":true,"servers_max":50})
    );
    link.send(T::binary(wire::PREFIX.to_vec()))
        .await
        .expect("empty control");
    let hello = wire::encode_client(&json!({"op":"hello","ik":IK,"peer":BRIDGE})).expect("hello");
    link.send(T::binary(hello)).await.expect("identify");
    until("the bridge is known", || state.bridge.hello().is_some()).await;

    let runtime = state.bridge.clone();
    let asking = tokio::spawn(async move { runtime.ask(ROOM, Question::View).await });
    let ask = receive(&mut link).await;
    assert_eq!(ask, json!({"op":"ask","n":1,"room":ROOM,"what":"view"}));
    let data = json!({"name":"Library","channels":[],"future":{"n":u64::MAX,"next":null}});
    let answer = wire::encode_client(&json!({"op":"answer","n":ask["n"],"ok":true,"data":data}))
        .expect("answer");
    link.send(T::binary(answer)).await.expect("answer sent");
    assert_eq!(asking.await.expect("task").expect("answer"), data);

    let mut member = dial(
        served.addr,
        "/p2p/pipe?id=rcp-ann&to=rcp-bridge&kind=bulk",
        &[],
    )
    .await
    .expect("pipe");
    let open = receive(&mut link).await;
    assert_eq!(
        open,
        json!({"op":"open","pipe":0,"src":"rcp-ann","kind":"bulk"})
    );
    // Even a byte-for-byte control inside a member's frame is opaque.
    let close = wire::encode_client(&json!({"op":"close","pipe":0})).expect("close");
    member
        .send(T::binary(close.clone()))
        .await
        .expect("member data");
    let up = bytes(&mut link).await.expect("member frame");
    assert_eq!(up, [&0u32.to_be_bytes()[..], &close].concat());
    link.send(T::binary(up)).await.expect("return member data");
    assert_eq!(bytes(&mut member).await, Some(close.clone()));
    link.send(T::binary(close)).await.expect("close pipe");
    assert!(bytes(&mut member).await.is_none());
    site_sets(&state, json!({"widget_bridge": false})).await;
    assert_eq!(receive(&mut link).await["on"], false);
    drop(link);
    drop(served);
    done(state, path).await;
}

#[tokio::test]
async fn pipes_carry_frames_both_ways_within_their_caps() {
    let (state, path, _, link) = linked("bridge_pipes", None).await;
    drop(link);
    let state = state.with_limits(std::sync::Arc::new(crate::limits::Limits {
        peerjs_peers_per_ip: 2,
        peerjs_concurrent_limit: 3,
        ..crate::limits::Limits::default()
    }));
    let served = serve(&state, None).await;
    let auth = format!("Bearer {SECRET}");
    let mut link = dial(
        served.addr,
        "/internal/bridge/link",
        &[("authorization", &auth)],
    )
    .await
    .expect("linked");
    assert_eq!(next(&mut link).await.expect("config")["op"], "config");
    let pipe = |query: &'static str, from: &'static str| {
        let addr = served.addr;
        async move {
            dial(
                addr,
                &format!("/p2p/pipe?{query}"),
                &[("x-forwarded-for", from)],
            )
            .await
        }
    };
    assert_eq!(
        status(pipe("id=rcp-ann&to=rcp-bridge", "10.0.0.1").await),
        404,
        "the bridge has not said who it is"
    );
    say(&mut link, json!({"op": "hello", "ik": IK, "peer": BRIDGE})).await;
    let runtime = state.bridge.clone();
    until("the bridge is known", move || runtime.hello().is_some()).await;
    assert_eq!(
        status(pipe("id=rcp-ann&to=rcp-other", "10.0.0.1").await),
        404,
        "only the bridge is reached through a pipe"
    );
    assert_eq!(status(pipe("id=&to=rcp-bridge", "10.0.0.1").await), 404);

    let mut ann = pipe("id=rcp-ann&to=rcp-bridge&answer=7", "10.0.0.1")
        .await
        .expect("pipe");
    let open = next(&mut link).await.expect("open");
    assert_eq!(
        open,
        json!({"op": "open", "pipe": open["pipe"], "src": "rcp-ann", "answer": 7})
    );
    let id = u32::try_from(open["pipe"].as_u64().expect("id")).expect("u32");
    ann.send(T::Binary(vec![1, 2, 3].into())).await.expect("up");
    let up = bytes(&mut link).await.expect("frame");
    assert_eq!(up, [&id.to_be_bytes()[..], &[1, 2, 3]].concat());
    link.send(T::Binary([&id.to_be_bytes()[..], &[9, 8]].concat().into()))
        .await
        .expect("down");
    assert_eq!(bytes(&mut ann).await.expect("frame"), vec![9, 8]);
    link.send(T::Binary(
        [&(id + 40).to_be_bytes()[..], &[5]].concat().into(),
    ))
    .await
    .expect("a frame for no pipe is dropped");

    let mut bulk = pipe("id=rcp-ann&to=rcp-bridge&kind=bulk", "10.0.0.1")
        .await
        .expect("second pipe");
    let second = next(&mut link).await.expect("open");
    assert_eq!(second["kind"], "bulk");
    assert_eq!(
        status(pipe("id=rcp-ann&to=rcp-bridge", "10.0.0.1").await),
        429,
        "one address holds two pipes"
    );
    let bob = pipe("id=rcp-bob&to=rcp-bridge", "10.0.0.2")
        .await
        .expect("another address");
    assert_eq!(next(&mut link).await.expect("open")["src"], "rcp-bob");
    assert_eq!(
        status(pipe("id=rcp-cy&to=rcp-bridge", "10.0.0.3").await),
        429,
        "three pipes in all"
    );
    assert_eq!(state.bridge.pipes(), 3);

    drop(bob);
    let closed = next(&mut link).await.expect("close");
    assert_eq!(closed["op"], "close");
    let runtime = state.bridge.clone();
    until("the place is free", move || runtime.pipes() == 2).await;
    drop(
        pipe("id=rcp-cy&to=rcp-bridge", "10.0.0.3")
            .await
            .expect("a free place is taken"),
    );
    assert_eq!(next(&mut link).await.expect("open")["src"], "rcp-cy");

    say(&mut link, json!({"op": "close", "pipe": second["pipe"]})).await;
    assert!(
        bytes(&mut bulk).await.is_none(),
        "a pipe the bridge closed ends for the member"
    );

    for _ in 0..1100 {
        if ann.send(T::Binary(vec![0].into())).await.is_err() {
            break;
        }
    }
    assert!(
        bytes(&mut ann).await.is_none(),
        "a pipe past its pace is closed"
    );

    site_sets(&state, json!({"widget_bridge": false})).await;
    assert_eq!(
        status(pipe("id=rcp-ann&to=rcp-bridge", "10.0.0.9").await),
        404,
        "off is the uniform 404"
    );
    drop(link);
    let runtime = state.bridge.clone();
    until("the link is gone", move || runtime.hello().is_none()).await;
    drop(served);
    done(state, path).await;
}

#[tokio::test]
async fn the_bridge_reaches_a_member_through_signaling() {
    let peers = Peers::new(crate::peerjs::Settings::default());
    let (state, path, served, mut link) = linked("bridge_dial", Some(peers.clone())).await;
    let mut ann = dial(
        served.addr,
        "/peerjs/peerjs?key=peerjs&id=rcp-ann&token=t1",
        &[("x-forwarded-for", "10.0.0.1")],
    )
    .await
    .expect("signaling");
    assert_eq!(next(&mut ann).await.expect("open")["type"], "OPEN");
    say(
        &mut link,
        json!({"op": "dial", "n": 4, "to": "rcp-ann", "kind": "bulk"}),
    )
    .await;
    assert_eq!(
        next(&mut ann).await.expect("pipe"),
        json!({"type": "PIPE", "src": BRIDGE, "dst": "rcp-ann", "payload": {"n": 4, "kind": "bulk"}})
    );
    say(&mut link, json!({"op": "dial", "n": 5, "to": "rcp-nobody"})).await;
    assert_eq!(
        next(&mut link).await.expect("dialed"),
        json!({"op": "dialed", "n": 5, "ok": false}),
        "nothing waits for a member that is not connected"
    );
    drop(served);
    done(state, path).await;
}

#[tokio::test]
async fn the_card_is_signed_by_the_instance() {
    let (state, path, served, link) = linked("bridge_card", None).await;
    let got = bridge_card(
        State(state.clone()),
        Authed(mem_user("alice", false)),
        Peer(None),
        HeaderMap::new(),
    )
    .await
    .expect("card")
    .0;
    assert_eq!((got.ik.as_str(), got.peer.as_str()), (IK, BRIDGE));
    assert_eq!((got.servers, got.full), (0, false));
    let claims: BridgeClaims = state.instance.keys.signed(&got.proof).expect("signed");
    assert_eq!(claims.aud, BRIDGE_AUD);
    assert_eq!((claims.ik.as_str(), claims.peer.as_str()), (IK, BRIDGE));
    assert_eq!(claims.sub, format!("bridge@{}", got.host));
    assert_eq!(claims.exp - claims.iat, BINDING_TTL_SECS);
    drop(link);
    let runtime = state.bridge.clone();
    until("the link is gone", move || runtime.hello().is_none()).await;
    assert_eq!(
        refused(
            bridge_card(
                State(state.clone()),
                Authed(mem_user("alice", false)),
                Peer(None),
                HeaderMap::new()
            )
            .await
        )
        .0,
        StatusCode::NOT_FOUND
    );
    drop(served);
    done(state, path).await;
}

#[tokio::test]
async fn the_site_admin_lists_and_removes_publications_on_the_record() {
    let (state, path, served, mut link) = linked("bridge_admin", None).await;
    crate::db::NewUser::plain("root").add(&state.db).await;
    let t = state.clock.unix();
    let mut ids = Vec::new();
    for n in 0..52 {
        let id = publish(
            &state.db,
            IK,
            &format!("room{n:02}"),
            &format!("Room {n}"),
            100,
            t + n,
        )
        .await
        .expect("publish")
        .expect("id");
        ids.push(id);
    }
    let list = |who: &'static str, admin: bool, cursor: Option<String>| {
        let state = state.clone();
        async move {
            list_publications(
                State(state),
                Authed(mem_user(who, admin)),
                Query(PublicationsQuery { cursor }),
            )
            .await
        }
    };
    assert_eq!(
        refused(list("alice", false, None).await).0,
        StatusCode::NOT_FOUND
    );
    let Paged(first, more) = list("root", true, None).await.expect("page");
    assert_eq!(first.len(), 50);
    assert_eq!(first[0].name, "Room 51");
    let Paged(rest, end) = list("root", true, more).await.expect("page");
    assert_eq!(
        rest.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
        vec!["Room 1", "Room 0"]
    );
    assert!(end.is_none());
    assert_eq!(
        refused(
            remove_publication(
                State(state.clone()),
                Authed(mem_user("alice", false)),
                Path(ids[3].clone()),
            )
            .await
        )
        .0,
        StatusCode::NOT_FOUND
    );
    let _ = remove_publication(
        State(state.clone()),
        Authed(mem_user("root", true)),
        Path(ids[3].clone()),
    )
    .await
    .expect("removed");
    assert_eq!(
        next(&mut link).await.expect("leave"),
        json!({"op": "leave", "room": "room03"}),
        "the bridge leaves the room"
    );
    assert_eq!(published(&state).await.len(), 51);
    assert_eq!(
        refused(
            remove_publication(
                State(state.clone()),
                Authed(mem_user("root", true)),
                Path(ids[3].clone()),
            )
            .await
        )
        .0,
        StatusCode::NOT_FOUND
    );
    use sqlx::Row;
    let entries: Vec<String> = sqlx::query(
        "SELECT detail FROM instance_audit WHERE action = 'staff.p2p_data' AND actor = 'root' ORDER BY id",
    )
    .fetch_all(&state.db)
    .await
    .expect("audit")
    .iter()
    .map(|r| r.get::<String, _>(0))
    .collect();
    assert_eq!(
        entries,
        vec![
            r#"{"op":"publications"}"#.to_string(),
            r#"{"op":"publications"}"#.to_string(),
            format!(r#"{{"op":"unpublish","publication":"{}"}}"#, ids[3]),
        ]
    );
    drop(served);
    done(state, path).await;
}

use crate::api::MaybeAuthed;
use crate::api::rooms::{RoomPageQuery, room_messages, room_view};
use crate::ws::WsEvent;

/// What `GET /api/v1/rooms/{id}` answers `viewer`: the body, or the status and error text.
async fn view_as(
    state: &AppState,
    viewer: Option<&str>,
    id: &str,
) -> Result<Value, (StatusCode, String)> {
    let viewer = viewer.map(|name| mem_user(name, false));
    match room_view(
        State(state.clone()),
        MaybeAuthed(viewer),
        Path(id.to_string()),
    )
    .await
    {
        Ok(Json(view)) => Ok(serde_json::to_value(view).expect("json")),
        Err(e) => Err((e.status(), e.error().to_string())),
    }
}

/// Answers the instance's next question over the link with `data` (`None`: nothing to show),
/// and gives the question.
async fn answer(link: &mut Ws, data: Option<Value>) -> Value {
    loop {
        let frame = next(link).await.expect("a question");
        if frame["op"] != "ask" {
            continue;
        }
        let reply = match data {
            Some(data) => json!({"op": "answer", "n": frame["n"], "ok": true, "data": data}),
            None => json!({"op": "answer", "n": frame["n"], "ok": false}),
        };
        say(link, reply).await;
        return frame;
    }
}

/// The room published with what its members let visitors do, as the bridge reports it.
async fn report(state: &AppState, link: &mut Ws, read: bool, want: &str) {
    say(
        link,
        json!({"op": "rooms", "rooms": [{"room": ROOM, "name": "Club", "read": read, "chat": false, "voice": false}]}),
    )
    .await;
    let end = tokio::time::Instant::now() + CEILING;
    while published(state).await != [want.to_string()] {
        assert!(tokio::time::Instant::now() < end, "the report is recorded");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn visitors_read_a_published_room_only_while_the_site_and_the_room_let_them() {
    let (state, path, _served, mut link) = linked("room_reading", None).await;
    let id = publish(&state.db, IK, ROOM, "Club", 50, 1)
        .await
        .expect("published")
        .expect("room for one");
    let gone = Err((StatusCode::NOT_FOUND, "Not found".to_string()));

    assert_eq!(
        view_as(&state, Some("ann"), &id).await,
        gone,
        "the room has not turned reading on"
    );
    report(&state, &mut link, true, &format!("{ROOM} Club 100")).await;
    site_sets(&state, json!({"guests_enabled": false})).await;
    assert_eq!(
        view_as(&state, None, &id).await,
        Err((
            StatusCode::UNAUTHORIZED,
            "Guest access is disabled".to_string()
        )),
        "a guest while the site has guests off"
    );

    let shown = json!({
        "name": "Club",
        "color": 255,
        "members": 3,
        "channels": [
            {"id": "c1", "name": "general", "topic": "Hello", "sensitive": false, "history": true},
            {"id": "c2", "name": "live", "sensitive": true, "history": false},
            {"id": "v1", "name": "stage", "kind": "voice", "connect": true, "speak": true},
            {"id": "", "name": "nameless"},
        ],
        "later": {"ignored": true},
    });
    let (seen, asked) = tokio::join!(
        view_as(&state, Some("ann"), &id),
        answer(&mut link, Some(shown.clone()))
    );
    assert_eq!(asked["what"], "view");
    assert_eq!(asked["room"], ROOM);
    let view = rchat_perms::masks::VIEW as i64;
    let history = rchat_perms::masks::HISTORY as i64;
    assert_eq!(
        seen,
        Ok(json!({
            "id": id,
            "name": "Club",
            "color": 255,
            "members": 3,
            "channels": [
                {"id": "c1", "name": "general", "kind": "text", "topic": "Hello", "sensitive": false, "my_perms": view | history},
                {"id": "c2", "name": "live", "kind": "text", "topic": "", "sensitive": true, "my_perms": view},
                {"id": "v1", "name": "stage", "kind": "voice", "topic": "", "sensitive": false, "my_perms": view},
            ],
        })),
        "an account outside only looks at a voice channel"
    );

    site_sets(&state, json!({"guests_enabled": true})).await;
    let (seen, _) = tokio::join!(
        view_as(&state, None, &id),
        answer(&mut link, Some(shown.clone()))
    );
    assert!(seen.is_ok(), "a guest reads once the site lets guests in");

    let (seen, _) = tokio::join!(view_as(&state, Some("ann"), &id), answer(&mut link, None));
    assert_eq!(seen, gone, "the bridge shows nothing of it");
    assert_eq!(view_as(&state, Some("ann"), "nope").await, gone);

    for off in ["public_reading", "widget_bridge", "p2p"] {
        site_sets(&state, json!({off: false})).await;
        assert_eq!(view_as(&state, Some("ann"), &id).await, gone, "{off} off");
        site_sets(&state, json!({off: true})).await;
    }

    report(&state, &mut link, false, &format!("{ROOM} Club 000")).await;
    assert_eq!(view_as(&state, Some("ann"), &id).await, gone);
    report(&state, &mut link, true, &format!("{ROOM} Club 100")).await;

    drop(link);
    let runtime = state.bridge.clone();
    until("the link is gone", move || runtime.hello().is_none()).await;
    assert_eq!(
        view_as(&state, Some("ann"), &id).await,
        Err((
            StatusCode::SERVICE_UNAVAILABLE,
            "Try again later".to_string()
        ))
    );
    done(state, path).await;
}

#[tokio::test]
async fn a_room_page_passes_on_what_the_bridge_shows_unfiltered() {
    let (state, path, _served, mut link) = linked("room_pages", None).await;
    site_sets(&state, json!({"profanity_filter": true})).await;
    let id = publish(&state.db, IK, ROOM, "Club", 50, 1)
        .await
        .expect("published")
        .expect("room for one");
    report(&state, &mut link, true, &format!("{ROOM} Club 100")).await;
    let ann = mem_user("ann", false);
    let page = |before: Option<&str>| {
        room_messages(
            State(state.clone()),
            MaybeAuthed(Some(ann.clone())),
            Path((id.clone(), "c1".to_string())),
            Query(RoomPageQuery {
                before: before.map(str::to_string),
            }),
        )
    };
    let shown = json!({
        "messages": [
            {"id": "m1", "author": {"id": IK, "name": "Fuck Shit"}, "content": "fuck this", "created_at": 5},
            {"id": "m2", "author": {"id": "hook:7", "name": "Feed", "hook": true}, "content": "x".repeat(20_000), "created_at": 6, "edited_at": 7,
             "reply_to": {"id": "m1", "author": "Fuck Shit", "content": "fuck this"}},
            {"id": "m3", "content": "no author"},
            "not a message",
        ],
        "next": "k5",
    });
    let (got, asked) = tokio::join!(page(Some("k9")), answer(&mut link, Some(shown)));
    assert_eq!(
        (&asked["what"], &asked["ch"], &asked["before"]),
        (&json!("page"), &json!("c1"), &json!("k9"))
    );
    let Json(got) = got.expect("a page");
    assert_eq!(got.next.as_deref(), Some("k5"));
    assert_eq!(got.messages.len(), 2, "malformed rows are left out");
    assert_eq!(got.messages[0].content, "fuck this");
    assert_eq!(got.messages[0].author.name, "Fuck Shit");
    assert!(!got.messages[0].author.hook);
    assert_eq!(got.messages[1].content.chars().count(), 16 * 1024);
    assert_eq!(
        got.messages[1].reply_to.as_ref().map(|q| q.id.as_str()),
        Some("m1")
    );

    let (got, _) = tokio::join!(page(None), answer(&mut link, None));
    assert_eq!(
        got.err().map(|e| e.status()),
        Some(StatusCode::NOT_FOUND),
        "a channel visitors do not see"
    );
    let long = "k".repeat(300);
    assert_eq!(
        page(Some(&long)).await.err().map(|e| e.status()),
        Some(StatusCode::NOT_FOUND)
    );
    done(state, path).await;
}

#[tokio::test]
async fn what_arrives_in_a_room_reaches_its_followers_only_while_it_is_read() {
    let (state, path, _served, mut link) = linked("room_pushes", None).await;
    let id = publish(&state.db, IK, ROOM, "Club", 50, 1)
        .await
        .expect("published")
        .expect("room for one");
    let mut rx = state.hub.subscribe();
    let message =
        json!({"id": "m1", "author": {"id": IK, "name": "Ann"}, "content": "hi", "created_at": 5});
    let arrived =
        json!({"op": "content", "room": ROOM, "ch": "c1", "kind": "message", "message": message});
    async fn heard(rx: &mut tokio::sync::broadcast::Receiver<WsEvent>) -> Vec<String> {
        let mut out = Vec::new();
        let end = tokio::time::Instant::now() + CEILING;
        loop {
            match rx.try_recv() {
                Ok(WsEvent::RoomContent {
                    publication,
                    channel,
                    message,
                }) => out.push(format!(
                    "content {publication} {channel} {}",
                    message.map(|m| m.content).unwrap_or_default()
                )),
                Ok(WsEvent::RoomUpdated { publication }) => {
                    out.push(format!("updated {publication}"))
                }
                Ok(_) => {}
                Err(_) if out.is_empty() && tokio::time::Instant::now() < end => {
                    tokio::time::sleep(Duration::from_millis(5)).await
                }
                Err(_) => return out,
            }
        }
    }

    say(&mut link, arrived.clone()).await;
    report(&state, &mut link, true, &format!("{ROOM} Club 100")).await;
    assert_eq!(
        heard(&mut rx).await,
        [format!("updated {id}")],
        "nothing of a room that is not read yet; the room opening is told"
    );

    say(&mut link, arrived.clone()).await;
    assert_eq!(heard(&mut rx).await, [format!("content {id} c1 hi")]);
    say(
        &mut link,
        json!({"op": "content", "room": ROOM, "ch": "c1", "kind": "changed"}),
    )
    .await;
    assert_eq!(heard(&mut rx).await, [format!("content {id} c1 ")]);
    say(
        &mut link,
        json!({"op": "content", "room": ROOM, "kind": "updated"}),
    )
    .await;
    assert_eq!(heard(&mut rx).await, [format!("updated {id}")]);
    say(
        &mut link,
        json!({"op": "content", "room": "another", "ch": "c1", "kind": "message", "message": message}),
    )
    .await;
    say(
        &mut link,
        json!({"op": "content", "room": ROOM, "ch": "c1", "kind": "later"}),
    )
    .await;

    site_sets(&state, json!({"public_reading": false})).await;
    say(&mut link, arrived).await;
    report(&state, &mut link, false, &format!("{ROOM} Club 000")).await;
    assert_eq!(
        heard(&mut rx).await,
        [format!("updated {id}")],
        "an unknown room, an unknown kind and a room the site keeps closed tell nothing"
    );
    done(state, path).await;
}

mod frames {
    use super::*;
    use crate::api::widgets::{self, WidgetViewer};

    const SITE: &str = "https://site.example";
    const OTHER: &str = "https://other.example";

    /// A published room on a site with widgets and read links on.
    async fn world(tag: &str) -> (AppState, std::path::PathBuf, Served, Ws, String) {
        let (state, path, served, link) = linked(tag, None).await;
        site_sets(
            &state,
            json!({"widgets": true, "widget_read_links": true, "guests_enabled": true}),
        )
        .await;
        let id = publish(&state.db, IK, ROOM, "Club", 50, 1)
            .await
            .expect("published")
            .expect("room for one");
        (state, path, served, link, id)
    }

    fn frame(id: &str, ch: &str, mode: &str, origins: &[&str], rev: i64) -> Value {
        json!({"id": id, "ch": ch, "mode": mode, "on": true, "composer": true, "origins": origins, "rev": rev, "later": 1})
    }

    /// Reports the room's frames and gives what the instance keeps for them, by frame.
    async fn framed(link: &mut Ws, frames: Value) -> Value {
        say(
            link,
            json!({"op": "frames", "room": ROOM, "frames": frames}),
        )
        .await;
        loop {
            let got = next(link).await.expect("the kept frames");
            if got["op"] == "framed" {
                assert_eq!(got["room"], ROOM);
                let mut by = serde_json::Map::new();
                for kept in got["frames"].as_array().expect("a list") {
                    by.insert(kept["frame"].as_str().expect("frame").into(), kept.clone());
                }
                return Value::Object(by);
            }
        }
    }

    fn fail(e: ApiError) -> (StatusCode, String) {
        (e.status(), e.error().to_string())
    }

    async fn session(
        state: &AppState,
        id: &str,
        parent: &str,
        key: Option<&str>,
    ) -> Result<String, (StatusCode, String)> {
        let open =
            serde_json::from_value(json!({"parent": parent, "read_key": key})).expect("open");
        match widgets::open(
            State(state.clone()),
            Path(id.to_string()),
            HeaderMap::new(),
            Json(open),
        )
        .await
        {
            Ok(Json(session)) => Ok(serde_json::to_value(session).expect("json")["ticket"]
                .as_str()
                .expect("ticket")
                .to_string()),
            Err(e) => Err(fail(e)),
        }
    }

    fn scope(ticket: &str, parent: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("x-widget-session", ticket.parse().expect("ticket"));
        headers.insert("x-widget-parent", parent.parse().expect("parent"));
        headers
    }

    async fn metadata(
        state: &AppState,
        id: &str,
        ticket: &str,
        parent: &str,
        viewer: Option<&str>,
    ) -> Result<Value, (StatusCode, String)> {
        match widgets::metadata(
            State(state.clone()),
            WidgetViewer(viewer.map(|name| mem_user(name, false))),
            Path(id.to_string()),
            scope(ticket, parent),
        )
        .await
        {
            Ok(Json(room)) => Ok(serde_json::to_value(room).expect("json")),
            Err(e) => Err(fail(e)),
        }
    }

    async fn view(
        state: &AppState,
        id: &str,
        ticket: &str,
        parent: &str,
    ) -> Result<Value, (StatusCode, String)> {
        match widgets::view(
            State(state.clone()),
            WidgetViewer(None),
            Path(id.to_string()),
            scope(ticket, parent),
        )
        .await
        {
            Ok(Json(view)) => Ok(serde_json::to_value(view).expect("json")),
            Err(e) => Err(fail(e)),
        }
    }

    fn gone<T>() -> Result<T, (StatusCode, String)> {
        Err((StatusCode::NOT_FOUND, "Not found".to_string()))
    }

    #[tokio::test]
    async fn the_instance_keeps_the_frames_a_bridge_reports() {
        let (state, path, _served, mut link, publication) = world("room_frames_kept").await;
        let kept = framed(
            &mut link,
            json!([
                frame("f1", "c1", "public_read", &[], 0),
                frame("f2", "c2", "read_link", &[SITE, "https://SITE.example/"], 0),
                frame("f3", "c1", "members", &[SITE], 0),
                frame("f4", "c1", "read_link", &[], 0),
                frame("f5", "c1", "public_chat", &["not an origin"], 0),
                frame("f6", "c1", "later", &[], 0),
                frame("f1", "c9", "voice", &[], 0),
                {"id": "", "ch": "c1", "mode": "public_read"},
            ]),
        )
        .await;
        let ids: Vec<&String> = kept.as_object().expect("frames").keys().collect();
        assert_eq!(
            ids,
            ["f1", "f2"],
            "a members frame, a read link without origins, a bad origin and an unknown mode are not kept"
        );
        let id = |kept: &Value, f: &str| kept[f]["id"].as_str().expect("id").to_string();
        let key = |kept: &Value, f: &str| kept[f]["key"].as_str().map(str::to_string);
        assert!(id(&kept, "f1").starts_with('r') && id(&kept, "f1").len() == 33);
        assert_eq!(key(&kept, "f1"), None, "only a read link has a key");
        let first = key(&kept, "f2").expect("a read key");
        let row: (String, String, String) =
            sqlx::query_as("SELECT publication, ch, origins FROM room_widgets WHERE frame = 'f2'")
                .fetch_one(&state.db)
                .await
                .expect("row");
        assert_eq!(
            row,
            (publication.clone(), "c2".into(), format!("[\"{SITE}\"]"))
        );

        let again = framed(
            &mut link,
            json!([
                frame("f1", "c1", "public_read", &[], 0),
                frame("f2", "c2", "read_link", &[SITE, OTHER], 0),
            ]),
        )
        .await;
        assert_eq!(id(&again, "f2"), id(&kept, "f2"));
        assert_eq!(
            key(&again, "f2"),
            Some(first.clone()),
            "one more origin keeps the key"
        );
        let fewer = framed(
            &mut link,
            json!([frame("f2", "c2", "read_link", &[OTHER], 0)]),
        )
        .await;
        let second = key(&fewer, "f2").expect("a read key");
        assert_ne!(second, first, "an origin taken away ends the key");
        assert!(fewer.get("f1").is_none());
        let renewed = framed(
            &mut link,
            json!([frame("f2", "c2", "read_link", &[OTHER], 1)]),
        )
        .await;
        assert_ne!(
            key(&renewed, "f2").expect("a read key"),
            second,
            "a new rev ends the key"
        );
        assert_eq!(id(&renewed, "f2"), id(&kept, "f2"));
        let moved = framed(
            &mut link,
            json!([frame("f2", "c1", "read_link", &[OTHER], 1)]),
        )
        .await;
        assert_eq!(id(&moved, "f2"), id(&renewed, "f2"));
        assert_ne!(
            key(&moved, "f2"),
            key(&renewed, "f2"),
            "a new channel ends the key"
        );

        say(
            &mut link,
            json!({"op": "frames", "room": "another", "frames": [frame("f1", "c1", "public_read", &[], 0)]}),
        )
        .await;
        report(&state, &mut link, false, &format!("{ROOM} Club 000")).await;
        let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM room_widgets")
            .fetch_one(&state.db)
            .await
            .expect("count");
        assert_eq!(rows, 1, "a room that is not published keeps no frames");

        say(&mut link, json!({"op": "rooms", "rooms": []})).await;
        let end = tokio::time::Instant::now() + CEILING;
        while !published(&state).await.is_empty() {
            assert!(tokio::time::Instant::now() < end, "the publication ends");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM room_widgets")
            .fetch_one(&state.db)
            .await
            .expect("count");
        assert_eq!(rows, 0, "its frames go with the publication");
        done(state, path).await;
    }

    #[tokio::test]
    async fn a_room_frame_opens_for_its_origins_and_its_key_only() {
        let (state, path, _served, mut link, _publication) = world("room_frames_open").await;
        report(&state, &mut link, true, &format!("{ROOM} Club 100")).await;
        let kept = framed(
            &mut link,
            json!([
                frame("pub", "c1", "public_read", &[SITE], 0),
                frame("link", "c2", "read_link", &[SITE], 0),
            ]),
        )
        .await;
        let public = kept["pub"]["id"].as_str().expect("id").to_string();
        let private = kept["link"]["id"].as_str().expect("id").to_string();
        let key = kept["link"]["key"].as_str().expect("key").to_string();
        let shown = |ch: &str, mode: &str| json!({"ch": ch, "name": "general", "kind": "text", "sensitive": false, "mode": mode, "composer": true});

        assert_eq!(session(&state, &public, OTHER, None).await, gone());
        assert_eq!(session(&state, "r00", SITE, None).await, gone());
        let ticket = session(&state, &public, SITE, None)
            .await
            .expect("a session");
        let (room, asked) = tokio::join!(
            metadata(&state, &public, &ticket, SITE, None),
            answer(&mut link, Some(shown("c1", "public_read")))
        );
        assert_eq!(asked["what"], "frame");
        assert_eq!(asked["frame"], "pub");
        assert_eq!(
            room.expect("the room")["room_channel"],
            "c1",
            "the frame names its channel in the P2P server"
        );
        assert_eq!(
            metadata(&state, &public, &ticket, OTHER, None).await,
            gone(),
            "a session belongs to the parent it was opened under"
        );
        assert_eq!(
            metadata(&state, &private, &ticket, SITE, None).await,
            gone(),
            "and to its frame"
        );

        assert_eq!(session(&state, &private, SITE, None).await, gone());
        assert_eq!(
            session(&state, &private, SITE, Some(&"0".repeat(64))).await,
            gone()
        );
        let linked = session(&state, &private, SITE, Some(&key))
            .await
            .expect("a session with the key");
        let (room, _) = tokio::join!(
            metadata(&state, &private, &linked, SITE, None),
            answer(&mut link, Some(shown("c2", "read_link")))
        );
        assert!(room.is_ok());

        let renewed = framed(
            &mut link,
            json!([
                frame("pub", "c1", "public_read", &[SITE], 0),
                frame("link", "c2", "read_link", &[SITE], 1),
            ]),
        )
        .await;
        assert_eq!(
            metadata(&state, &private, &linked, SITE, None).await,
            gone(),
            "a new rev ends the sessions of the frame"
        );
        assert_eq!(
            session(&state, &private, SITE, Some(&key)).await,
            gone(),
            "and its key"
        );
        let key = renewed["link"]["key"].as_str().expect("key");
        assert!(session(&state, &private, SITE, Some(key)).await.is_ok());
        let (room, _) = tokio::join!(
            metadata(&state, &public, &ticket, SITE, None),
            answer(&mut link, Some(shown("c1", "public_read")))
        );
        assert!(room.is_ok(), "the other frame keeps its sessions");

        framed(
            &mut link,
            json!([{"id": "pub", "ch": "c1", "mode": "public_read", "on": false, "origins": [SITE], "rev": 0}]),
        )
        .await;
        assert_eq!(
            metadata(&state, &public, &ticket, SITE, None).await,
            gone(),
            "a frame that is off opens nothing"
        );
        assert_eq!(session(&state, &public, SITE, None).await, gone());
        done(state, path).await;
    }

    #[tokio::test]
    async fn a_room_frame_shows_what_the_room_opens_and_a_read_link_its_channel() {
        let (state, path, _served, mut link, publication) = world("room_frames_shown").await;
        site_sets(&state, json!({"profanity_filter": true})).await;
        let kept = framed(
            &mut link,
            json!([
                frame("pub", "c1", "public_read", &[SITE], 0),
                frame("link", "c2", "read_link", &[SITE], 0),
            ]),
        )
        .await;
        let public = kept["pub"]["id"].as_str().expect("id").to_string();
        let private = kept["link"]["id"].as_str().expect("id").to_string();
        let key = kept["link"]["key"].as_str().expect("key").to_string();
        let shown = |ch: &str, mode: &str| json!({"ch": ch, "name": "staff", "kind": "text", "sensitive": true, "mode": mode});
        let ticket = session(&state, &public, SITE, None)
            .await
            .expect("a session");
        let linked = session(&state, &private, SITE, Some(&key))
            .await
            .expect("a session");

        assert_eq!(
            metadata(&state, &public, &ticket, SITE, None).await,
            gone(),
            "a public frame shows nothing of a room that visitors do not read"
        );
        let (room, _) = tokio::join!(
            metadata(&state, &private, &linked, SITE, Some("ann")),
            answer(&mut link, Some(shown("c2", "read_link")))
        );
        assert_eq!(
            room,
            Ok(json!({
                "server": publication,
                "channel_id": 0,
                "kind": "text",
                "sensitive": true,
                "room_channel": "c2",
            })),
            "a read link shows its channel whatever the room opens to everyone"
        );

        let page = json!({"messages": [
            {"id": "m1", "author": {"id": "ik1", "name": "damn ann"}, "content": "damn it", "created_at": 5},
            {"id": "", "author": {"id": "ik1", "name": "ann"}, "content": "nameless", "created_at": 6},
        ], "next": "k"});
        let answers = async {
            let first = answer(&mut link, Some(shown("c2", "read_link"))).await;
            let second = answer(&mut link, Some(page.clone())).await;
            (first, second)
        };
        let (seen, (_, asked)) = tokio::join!(view(&state, &private, &linked, SITE), answers);
        assert_eq!(asked["what"], "frame_page");
        assert_eq!(asked["frame"], "link");
        let seen = seen.expect("the view");
        assert_eq!(seen["name"], "staff");
        assert_eq!(seen["participate"], false);
        assert_eq!(seen["messages"], json!([]));
        assert_eq!(
            seen["room_messages"],
            json!([{
                "id": "m1",
                "author": {"id": "ik1", "name": "damn ann", "hook": false, "guest": false},
                "content": "damn it",
                "created_at": 5,
                "edited_at": null,
                "reply_to": null,
            }]),
            "what the bridge shows, unfiltered"
        );

        for (what, wrong) in [
            ("another channel", Some(shown("c9", "read_link"))),
            ("another mode", Some(shown("c2", "public_read"))),
            ("nothing", None),
        ] {
            let (room, _) = tokio::join!(
                metadata(&state, &private, &linked, SITE, None),
                answer(&mut link, wrong)
            );
            assert_eq!(room, gone(), "the bridge shows {what}");
        }

        report(&state, &mut link, true, &format!("{ROOM} Club 100")).await;
        let (room, _) = tokio::join!(
            metadata(&state, &public, &ticket, SITE, None),
            answer(&mut link, Some(shown("c1", "public_read")))
        );
        assert!(room.is_ok(), "the room lets visitors read");
        for off in [
            "public_reading",
            "widgets",
            "widget_bridge",
            "p2p",
            "guests_enabled",
        ] {
            site_sets(&state, json!({off: false})).await;
            assert_eq!(
                metadata(&state, &public, &ticket, SITE, None).await,
                gone(),
                "{off} off"
            );
            site_sets(&state, json!({off: true})).await;
        }
        site_sets(&state, json!({"public_reading": false})).await;
        let (room, _) = tokio::join!(
            metadata(&state, &private, &linked, SITE, None),
            answer(&mut link, Some(shown("c2", "read_link")))
        );
        assert!(room.is_ok(), "a read link does not need public reading");
        site_sets(&state, json!({"widget_read_links": false})).await;
        assert_eq!(
            metadata(&state, &private, &linked, SITE, None).await,
            gone()
        );
        site_sets(&state, json!({"widget_read_links": true})).await;

        let text = serde_json::from_value(json!({"content": "hi"})).expect("text");
        let posted = widgets::post(
            State(state.clone()),
            WidgetViewer(None),
            Path(private.clone()),
            scope(&linked, SITE),
            Json(text),
        );
        let (posted, _) = tokio::join!(posted, answer(&mut link, Some(shown("c2", "read_link"))));
        assert_eq!(posted.map(|_| ()).map_err(fail), gone());

        drop(link);
        let runtime = state.bridge.clone();
        until("the link is gone", move || runtime.hello().is_none()).await;
        assert_eq!(
            metadata(&state, &private, &linked, SITE, None).await,
            Err((
                StatusCode::SERVICE_UNAVAILABLE,
                "Try again later".to_string()
            ))
        );
        done(state, path).await;
    }
}

mod guests {
    use std::net::{IpAddr, Ipv4Addr};

    use super::*;
    use crate::api::budget::as_client;
    use crate::api::room_guests::{self, RoomGuestText};
    use crate::api::widgets::{self, WidgetViewer};

    const SITE: &str = "https://site.example";
    const ADDRESS: IpAddr = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7));
    const OTHER: IpAddr = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 9));

    /// A published room on a site with guest chat on, which lets visitors read and guests send.
    async fn world(tag: &str) -> (AppState, std::path::PathBuf, Served, Ws, String) {
        let (state, path, served, mut link) = linked(tag, None).await;
        site_sets(
            &state,
            json!({"guests_enabled": true, "guest_chat_enabled": true, "widgets": true}),
        )
        .await;
        let id = publish(&state.db, IK, ROOM, "Club", 50, 1)
            .await
            .expect("published")
            .expect("room for one");
        chat(&state, &mut link, true).await;
        (state, path, served, link, id)
    }

    async fn chat(state: &AppState, link: &mut Ws, on: bool) {
        say(
            link,
            json!({"op": "rooms", "rooms": [{"room": ROOM, "name": "Club", "read": true, "chat": on, "voice": false}]}),
        )
        .await;
        let want = format!("{ROOM} Club 1{}0", u8::from(on));
        let end = tokio::time::Instant::now() + CEILING;
        while published(state).await != [want.clone()] {
            assert!(tokio::time::Instant::now() < end, "the report is recorded");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    fn fail(e: ApiError) -> (StatusCode, String) {
        (e.status(), e.error().to_string())
    }

    fn with_session(session: Option<&str>) -> HeaderMap {
        let mut headers = HeaderMap::new();
        if let Some(session) = session {
            headers.insert("x-guest-session", session.parse().expect("session"));
        }
        headers
    }

    async fn post(
        state: &AppState,
        id: &str,
        content: &str,
        session: Option<&str>,
        from: IpAddr,
    ) -> Result<Value, (StatusCode, String)> {
        let text: RoomGuestText =
            serde_json::from_value(json!({"content": content})).expect("text");
        as_client(
            from,
            room_guests::post(
                State(state.clone()),
                Path((id.to_string(), "c1".to_string())),
                with_session(session),
                Json(text),
            ),
        )
        .await
        .map(|Json(posted)| serde_json::to_value(posted).expect("json"))
        .map_err(fail)
    }

    fn shown(content: &str, g: &str) -> Value {
        json!({"message": {"id": "m1", "author": {"id": format!("guest:{g}"), "name": format!("Guest {}", &g[..4]), "hook": false, "guest": true}, "content": content, "created_at": 5}})
    }

    #[tokio::test]
    async fn room_guest_text_skips_the_instance_filter() {
        let (state, path, _served, mut link, id) = world("room_guest_text").await;
        site_sets(&state, json!({"profanity_filter": true})).await;
        let (sent, asked) = tokio::join!(post(&state, &id, "damn it", None, ADDRESS), async {
            let frame = loop {
                let frame = next(&mut link).await.expect("a question");
                if frame["op"] == "ask" {
                    break frame;
                }
            };
            let g = frame["g"].as_str().expect("guest id").to_string();
            say(
                &mut link,
                json!({"op": "answer", "n": frame["n"], "ok": true, "data": shown("damn it", &g)}),
            )
            .await;
            frame
        });
        assert_eq!(asked["what"], "post");
        assert_eq!(asked["ch"], "c1");
        assert_eq!(
            asked["body"], "damn it",
            "the bridge gets the text as written"
        );
        let g = asked["g"].as_str().expect("g").to_string();
        assert!(g.len() == 16 && g.bytes().all(|b| b.is_ascii_hexdigit()));
        let sent = sent.expect("posted");
        assert_eq!(sent["message"]["content"], "damn it");
        assert_eq!(sent["message"]["author"]["guest"], true);
        let session = sent["session"].as_str().expect("session").to_string();

        let (again, asked) = tokio::join!(
            post(&state, &id, "again", Some(&session), ADDRESS),
            answer(&mut link, Some(shown("again", &g)))
        );
        assert!(again.is_ok());
        assert_eq!(asked["g"], g.as_str(), "the session keeps the guest's id");
        done(state, path).await;
    }

    #[tokio::test]
    async fn guests_send_only_while_the_site_and_the_room_let_them() {
        let (state, path, _served, mut link, id) = world("room_guest_switches").await;
        let gone = Err((StatusCode::NOT_FOUND, "Not found".to_string()));
        for off in [
            "guest_chat_enabled",
            "widget_bridge",
            "p2p",
            "public_reading",
        ] {
            site_sets(&state, json!({off: false})).await;
            assert_eq!(
                post(&state, &id, "hi", None, ADDRESS).await,
                gone,
                "{off} off"
            );
            site_sets(&state, json!({off: true})).await;
        }
        site_sets(&state, json!({"guests_enabled": false})).await;
        assert_eq!(
            post(&state, &id, "hi", None, ADDRESS)
                .await
                .map_err(|e| e.0),
            Err(StatusCode::UNAUTHORIZED)
        );
        site_sets(&state, json!({"guests_enabled": true})).await;
        chat(&state, &mut link, false).await;
        assert_eq!(
            post(&state, &id, "hi", None, ADDRESS).await,
            gone,
            "room chat off"
        );
        chat(&state, &mut link, true).await;

        let mut signed = HeaderMap::new();
        signed.insert("authorization", "Bearer x".parse().expect("header"));
        let text: RoomGuestText = serde_json::from_value(json!({"content": "hi"})).expect("text");
        let account = room_guests::post(
            State(state.clone()),
            Path((id.clone(), "c1".to_string())),
            signed,
            Json(text),
        )
        .await;
        assert_eq!(
            account.map(|_| ()).map_err(fail).map_err(|e| e.0),
            Err(StatusCode::BAD_REQUEST)
        );

        let (refused, _) = tokio::join!(
            post(&state, &id, "hi", None, ADDRESS),
            answer(&mut link, None)
        );
        assert_eq!(refused, gone, "the bridge takes no text in that channel");
        done(state, path).await;
    }

    #[tokio::test]
    async fn a_paused_guest_and_their_address_wait_and_slow_mode_answers_429() {
        let (state, path, _served, mut link, id) = world("room_guest_pause").await;
        let until = state.clock.unix() + 600;
        let (first, asked) = tokio::join!(
            post(&state, &id, "one", None, ADDRESS),
            answer(
                &mut link,
                Some(json!({"refused": "slow", "until": state.clock.unix() + 30}))
            )
        );
        assert_eq!(first.map_err(|e| e.0), Err(StatusCode::TOO_MANY_REQUESTS));
        let g = asked["g"].as_str().expect("g").to_string();

        say(
            &mut link,
            json!({"op": "paused", "room": ROOM, "guests": [{"g": g, "until": until}, {"g": "not a guest", "until": until}]}),
        )
        .await;
        let place = crate::api::visitors::GuestPlace::Room(&id);
        let end = tokio::time::Instant::now() + CEILING;
        loop {
            let paused = as_client(
                OTHER,
                crate::api::visitors::paused_until(
                    &state.db,
                    &place,
                    &HeaderMap::new(),
                    state.clock.unix(),
                ),
            )
            .await
            .expect("status");
            let mine = as_client(
                ADDRESS,
                crate::api::visitors::paused_until(
                    &state.db,
                    &place,
                    &HeaderMap::new(),
                    state.clock.unix(),
                ),
            )
            .await
            .expect("status");
            if mine == Some(until) {
                assert_eq!(paused, None, "another address is not paused");
                break;
            }
            assert!(tokio::time::Instant::now() < end, "the pause is recorded");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(
            post(&state, &id, "new session", None, ADDRESS)
                .await
                .map_err(|e| e.0),
            Err(StatusCode::FORBIDDEN),
            "a new session from the paused address waits too"
        );
        let status = as_client(
            ADDRESS,
            room_guests::status(
                State(state.clone()),
                Path((id.clone(), "c1".to_string())),
                HeaderMap::new(),
            ),
        )
        .await
        .map(|Json(until)| until)
        .map_err(fail);
        assert_eq!(status, Ok(Some(until)));

        let (other, asked) = tokio::join!(
            post(&state, &id, "elsewhere", None, OTHER),
            answer(
                &mut link,
                Some(json!({"refused": "paused", "until": until}))
            )
        );
        assert_eq!(other.map_err(|e| e.0), Err(StatusCode::FORBIDDEN));
        let h = asked["g"].as_str().expect("g").to_string();
        let blocked: i64 = sqlx::query_scalar(
            "SELECT blocked_until FROM room_guest_sessions WHERE publication = $1 AND author = $2",
        )
        .bind(&id)
        .bind(&h)
        .fetch_one(&state.db)
        .await
        .expect("session");
        assert_eq!(blocked, until, "a pause the bridge answers is recorded");
        done(state, path).await;
    }

    #[tokio::test]
    async fn a_chat_frame_posts_as_the_rooms_guest_text() {
        let (state, path, _served, mut link, _id) = world("room_guest_frame").await;
        say(
            &mut link,
            json!({"op": "frames", "room": ROOM, "frames": [
                {"id": "chat", "ch": "c1", "mode": "public_chat", "on": true, "composer": true, "origins": [SITE], "rev": 0},
                {"id": "read", "ch": "c1", "mode": "public_read", "on": true, "composer": true, "origins": [SITE], "rev": 0},
            ]}),
        )
        .await;
        let kept = loop {
            let got = next(&mut link).await.expect("kept frames");
            if got["op"] == "framed" {
                break got;
            }
        };
        let id_of = |f: &str| {
            kept["frames"]
                .as_array()
                .expect("list")
                .iter()
                .find(|k| k["frame"] == f)
                .expect("kept")["id"]
                .as_str()
                .expect("id")
                .to_string()
        };
        let (chat, read) = (id_of("chat"), id_of("read"));
        let shown = |mode: &str| json!({"ch": "c1", "name": "general", "kind": "text", "sensitive": false, "mode": mode, "composer": true, "send": true});
        let ticket = |id: String| {
            let state = state.clone();
            async move {
                let open = serde_json::from_value(json!({"parent": SITE})).expect("open");
                let Json(session) =
                    widgets::open(State(state), Path(id), HeaderMap::new(), Json(open))
                        .await
                        .expect("session");
                serde_json::to_value(session).expect("json")["ticket"]
                    .as_str()
                    .expect("ticket")
                    .to_string()
            }
        };
        let scope = |ticket: &str| {
            let mut headers = HeaderMap::new();
            headers.insert("x-widget-session", ticket.parse().expect("ticket"));
            headers.insert("x-widget-parent", SITE.parse().expect("parent"));
            headers
        };
        let chat_ticket = ticket(chat.clone()).await;
        let text = || serde_json::from_value(json!({"content": "from the frame"})).expect("text");
        let (posted, asked) = tokio::join!(
            async {
                as_client(
                    ADDRESS,
                    widgets::post(
                        State(state.clone()),
                        WidgetViewer(None),
                        Path(chat.clone()),
                        scope(&chat_ticket),
                        Json(text()),
                    ),
                )
                .await
            },
            async {
                answer(&mut link, Some(shown("public_chat"))).await;
                let frame = loop {
                    let frame = next(&mut link).await.expect("a question");
                    if frame["op"] == "ask" {
                        break frame;
                    }
                };
                let g = frame["g"].as_str().expect("g").to_string();
                say(
                    &mut link,
                    json!({"op": "answer", "n": frame["n"], "ok": true, "data": shown_post(&g)}),
                )
                .await;
                frame
            }
        );
        let posted = serde_json::to_value(posted.map(|Json(p)| p).expect("posted")).expect("json");
        assert!(posted["session"].is_string());
        assert!(posted["message"].is_null());
        assert_eq!(asked["what"], "post");
        assert_eq!(asked["ch"], "c1", "the frame posts in its own channel");

        let read_ticket = ticket(read.clone()).await;
        let (refused, _) = tokio::join!(
            widgets::post(
                State(state.clone()),
                WidgetViewer(None),
                Path(read.clone()),
                scope(&read_ticket),
                Json(text()),
            ),
            answer(&mut link, Some(shown("public_read")))
        );
        assert_eq!(
            refused.map(|_| ()).map_err(fail).map_err(|e| e.0),
            Err(StatusCode::NOT_FOUND),
            "a read-only frame takes no text"
        );
        done(state, path).await;
    }

    fn shown_post(g: &str) -> Value {
        shown("from the frame", g)
    }
}

mod voice {
    use std::net::{IpAddr, Ipv4Addr};

    use super::*;
    use crate::api::access::rooms::follow_room;
    use crate::api::bridge::voice::{GUESTS_NO_VOICE, Guest, SeatHeld};
    use crate::api::widgets::{self, WidgetViewer};

    const SITE: &str = "https://site.example";
    const HERE: IpAddr = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7));
    const THERE: IpAddr = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 9));
    const A: &str = "@guest:00000000000000aa";
    const B: &str = "@guest:00000000000000bb";
    const C: &str = "@guest:00000000000000cc";
    const D: &str = "@guest:00000000000000dd";

    async fn rooms(state: &AppState, link: &mut Ws, voice: bool) {
        say(
            link,
            json!({"op": "rooms", "rooms": [{"room": ROOM, "name": "Club", "read": true, "chat": false, "voice": voice}]}),
        )
        .await;
        let want = format!("{ROOM} Club 10{}", u8::from(voice));
        let end = tokio::time::Instant::now() + CEILING;
        while published(state).await != [want.clone()] {
            assert!(tokio::time::Instant::now() < end, "the report is recorded");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// A published room on a site with guest voice on, which lets visitors read and guests into
    /// voice.
    async fn world(tag: &str) -> (AppState, std::path::PathBuf, Served, Ws, String) {
        let (state, path, served, mut link) = linked(tag, None).await;
        site_sets(
            &state,
            json!({"guests_enabled": true, "guest_voice_enabled": true, "widgets": true}),
        )
        .await;
        let id = publish(&state.db, IK, ROOM, "Club", 50, 1)
            .await
            .expect("published")
            .expect("room for one");
        rooms(&state, &mut link, true).await;
        (state, path, served, link, id)
    }

    /// Seats guest `name` from `addr` in channel `ch`, the bridge answering with `agree`; gives
    /// the question the bridge was asked too.
    async fn seat(
        state: &AppState,
        link: &mut Ws,
        id: &str,
        name: &str,
        addr: IpAddr,
        agree: bool,
    ) -> (Result<SeatHeld, String>, Value) {
        let settings = crate::api::Settings::cached(&state.db).await;
        let on = settings.guest_voice().expect("guest voice is on");
        let room = follow_room(&state.db, id, false)
            .await
            .expect("read")
            .expect("readable");
        let right = room.guest_seat(&on).expect("a seat");
        let guest = Guest {
            name,
            addr: Some(addr),
        };
        let runtime = state.bridge.clone();
        let (held, asked) = tokio::join!(
            runtime.seat_guest(state, right, guest, "c1"),
            answer(link, agree.then(|| json!({})))
        );
        (held, asked)
    }

    /// The `room_voice` and `room_rtc` events heard, as `to op detail`.
    async fn heard(rx: &mut tokio::sync::broadcast::Receiver<WsEvent>, want: usize) -> Vec<String> {
        let mut out = Vec::new();
        let end = tokio::time::Instant::now() + CEILING;
        while out.len() < want {
            match rx.try_recv() {
                Ok(WsEvent::RoomVoice {
                    to,
                    publication: _,
                    channel,
                    users,
                    hushed,
                    ended,
                }) => out.push(format!(
                    "{to} voice {channel} {} {hushed} {}",
                    users
                        .iter()
                        .map(|u| u.id.as_str())
                        .collect::<Vec<_>>()
                        .join(","),
                    ended.unwrap_or_default()
                )),
                Ok(WsEvent::RoomRtc {
                    to,
                    from,
                    publication: _,
                    channel,
                    payload,
                }) => out.push(format!("{to} rtc {channel} {from} {payload}")),
                Ok(_) => {}
                Err(_) => {
                    assert!(tokio::time::Instant::now() < end, "heard {out:?}");
                    tokio::time::sleep(Duration::from_millis(5)).await
                }
            }
        }
        out.sort();
        out
    }

    /// The next frame of the link with op `op`.
    async fn told(link: &mut Ws, op: &str) -> Value {
        loop {
            let frame = next(link).await.expect("a frame");
            if frame["op"] == op {
                return frame;
            }
        }
    }

    #[tokio::test]
    async fn a_guest_sits_in_room_voice_while_the_room_and_the_bridge_let_it() {
        let (state, path, _served, mut link, id) = world("room_voice_seat").await;
        let mut rx = state.hub.subscribe();
        let channels = json!({"name": "Club", "channels": [
            {"id": "v1", "name": "stage", "kind": "voice", "connect": true, "speak": false},
            {"id": "v2", "name": "talk", "kind": "voice", "connect": true, "speak": true},
            {"id": "v3", "name": "closed", "kind": "voice"},
        ]});
        let (seen, _) = tokio::join!(
            view_as(&state, None, &id),
            answer(&mut link, Some(channels))
        );
        let perms: Vec<i64> = seen.expect("the view")["channels"]
            .as_array()
            .expect("channels")
            .iter()
            .map(|c| c["my_perms"].as_i64().expect("perms"))
            .collect();
        let value = |name| rchat_perms::registry::value(name) as i64;
        let view = rchat_perms::masks::VIEW as i64;
        assert_eq!(
            perms,
            [
                view | value("Connect"),
                view | value("Connect") | value("Speak"),
                view
            ],
            "a guest holds what the bridge says of each voice channel"
        );

        let (refused, asked) = seat(&state, &mut link, &id, A, HERE, false).await;
        assert_eq!(asked["what"], "voice");
        assert_eq!(asked["g"], "00000000000000aa");
        assert_eq!(asked["ch"], "c1");
        assert_eq!(asked.get("hushed"), None);
        assert_eq!(refused.err().as_deref(), Some(GUESTS_NO_VOICE));
        assert_eq!(state.bridge.seated(), 0);

        let (a, _) = seat(&state, &mut link, &id, A, HERE, true).await;
        let a = a.expect("seated");
        let (b, _) = seat(&state, &mut link, &id, B, THERE, true).await;
        let b = b.expect("seated");
        assert_eq!((a.publication(), a.channel()), (id.as_str(), "c1"));
        assert_eq!(state.bridge.seated(), 2);

        say(
            &mut link,
            json!({"op": "vstate", "room": ROOM, "ch": "c1", "users": [
                {"id": IK, "name": "Ann", "muted": true},
                {"id": A, "name": "Guest 0000", "guest": true},
                {"id": "", "name": "nobody"},
            ]}),
        )
        .await;
        assert_eq!(
            heard(&mut rx, 2).await,
            [
                format!("{A} voice c1 {IK},{A} false "),
                format!("{B} voice c1 {IK},{A} false "),
            ]
        );
        say(
            &mut link,
            json!({"op": "vrtc", "room": ROOM, "g": "00000000000000aa", "from": IK, "payload": {"sid": "1"}}),
        )
        .await;
        say(
            &mut link,
            json!({"op": "vrtc", "room": "another", "g": "00000000000000aa", "from": IK, "payload": {}}),
        )
        .await;
        assert_eq!(
            heard(&mut rx, 1).await,
            [format!(r#"{A} rtc c1 {IK} {{"sid":"1"}}"#)]
        );

        assert!(
            state
                .bridge
                .guest_signal(&state, &a, IK, json!({"sid": "2"}))
        );
        let sent = told(&mut link, "vrtc").await;
        assert_eq!(
            sent,
            json!({"op": "vrtc", "room": ROOM, "g": "00000000000000aa", "to": IK, "payload": {"sid": "2"}})
        );
        assert!(
            state
                .bridge
                .guest_signal(&state, &a, B, json!({"sid": "3"}))
        );
        assert_eq!(
            heard(&mut rx, 1).await,
            [format!(r#"{B} rtc c1 {A} {{"sid":"3"}}"#)],
            "another guest in the channel gets it from the instance"
        );
        assert!(
            !state
                .bridge
                .guest_signal(&state, &a, IK, json!({"pad": "x".repeat(20_000)}))
        );

        drop(a);
        assert_eq!(
            told(&mut link, "vleave").await,
            json!({"op": "vleave", "room": ROOM, "g": "00000000000000aa"})
        );
        assert_eq!(state.bridge.seated(), 1);

        say(
            &mut link,
            json!({"op": "vout", "room": ROOM, "g": "00000000000000bb"}),
        )
        .await;
        assert_eq!(
            heard(&mut rx, 1).await,
            [format!("{B} voice c1  false {GUESTS_NO_VOICE}")]
        );
        assert_eq!(state.bridge.seated(), 0);
        drop(b);

        rooms(&state, &mut link, false).await;
        let settings = crate::api::Settings::cached(&state.db).await;
        let room = follow_room(&state.db, &id, false)
            .await
            .expect("read")
            .expect("still readable");
        assert!(
            room.guest_seat(&settings.guest_voice().expect("on"))
                .is_err(),
            "a room that keeps guests out of voice gives no seat"
        );
        rooms(&state, &mut link, true).await;
        site_sets(&state, json!({"guest_voice_enabled": false})).await;
        assert!(
            crate::api::Settings::cached(&state.db)
                .await
                .guest_voice()
                .is_none()
        );
        site_sets(
            &state,
            json!({"guest_voice_enabled": true, "guests_enabled": false}),
        )
        .await;
        assert!(
            crate::api::Settings::cached(&state.db)
                .await
                .guest_voice()
                .is_none()
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn moderators_keep_a_guest_and_its_address_out_of_voice_or_muted() {
        let (state, path, _served, mut link, id) = world("room_voice_moderated").await;
        let mut rx = state.hub.subscribe();
        let (a, _) = seat(&state, &mut link, &id, A, HERE, true).await;
        let (b, _) = seat(&state, &mut link, &id, B, HERE, true).await;
        let (c, _) = seat(&state, &mut link, &id, C, THERE, true).await;
        let held = [a.expect("a"), b.expect("b"), c.expect("c")];
        let now = state.clock.unix();

        say(
            &mut link,
            json!({"op": "voiced", "room": ROOM, "guests": [{"g": "00000000000000aa", "muted": now + 3600}]}),
        )
        .await;
        assert_eq!(
            heard(&mut rx, 2).await,
            [
                format!("{A} voice c1  true "),
                format!("{B} voice c1  true ")
            ],
            "the guest's address is muted, also its other guest"
        );
        let mut hushes = vec![
            told(&mut link, "vhush").await,
            told(&mut link, "vhush").await,
        ];
        hushes.sort_by_key(|h| h["g"].as_str().map(str::to_string));
        assert_eq!(
            hushes,
            [
                json!({"op": "vhush", "room": ROOM, "g": "00000000000000aa", "on": true}),
                json!({"op": "vhush", "room": ROOM, "g": "00000000000000bb", "on": true}),
            ]
        );
        let (d, asked) = seat(&state, &mut link, &id, D, HERE, true).await;
        assert_eq!(
            asked["hushed"], true,
            "a new guest from that address joins muted"
        );
        drop(d);

        say(
            &mut link,
            json!({"op": "voiced", "room": ROOM, "guests": []}),
        )
        .await;
        assert_eq!(
            heard(&mut rx, 2).await,
            [
                format!("{A} voice c1  false "),
                format!("{B} voice c1  false ")
            ],
            "the mute ended"
        );

        say(
            &mut link,
            json!({"op": "voiced", "room": ROOM, "guests": [{"g": "00000000000000aa", "out": now + 600}]}),
        )
        .await;
        assert_eq!(
            heard(&mut rx, 2).await,
            [
                format!("{A} voice c1  false Removed from voice by staff"),
                format!("{B} voice c1  false Removed from voice by staff"),
            ]
        );
        assert_eq!(
            state.bridge.seated(),
            1,
            "a guest from another address stays"
        );
        let (again, _) = {
            let settings = crate::api::Settings::cached(&state.db).await;
            let on = settings.guest_voice().expect("on");
            let room = follow_room(&state.db, &id, false)
                .await
                .expect("read")
                .expect("readable");
            let right = room.guest_seat(&on).expect("a seat");
            let guest = Guest {
                name: D,
                addr: Some(HERE),
            };
            (
                state.bridge.seat_guest(&state, right, guest, "c1").await,
                (),
            )
        };
        assert_eq!(
            again.err().as_deref(),
            Some("Removed from voice by staff. Try again in 10 minutes")
        );
        let (elsewhere, _) = seat(&state, &mut link, &id, D, THERE, true).await;
        assert!(elsewhere.is_ok(), "another address joins");
        drop(held);
        done(state, path).await;
    }

    #[tokio::test]
    async fn seats_end_when_the_bridge_goes() {
        let (state, path, _served, mut link, id) = world("room_voice_down").await;
        let mut rx = state.hub.subscribe();
        let (a, _) = seat(&state, &mut link, &id, A, HERE, true).await;
        let a = a.expect("seated");
        link.close(None).await.expect("closed");
        assert_eq!(
            heard(&mut rx, 1).await,
            [format!("{A} voice c1  false Voice disconnected")]
        );
        assert_eq!(state.bridge.seated(), 0);
        drop(a);
        done(state, path).await;
    }

    #[tokio::test]
    async fn a_voice_frame_lets_a_guest_join_only_while_guest_voice_is_on() {
        let (state, path, _served, mut link, publication) = world("room_voice_frame").await;
        say(
            &mut link,
            json!({"op": "frames", "room": ROOM, "frames": [
                {"id": "talk", "ch": "c1", "mode": "voice", "on": true, "composer": true, "origins": [SITE], "rev": 0}
            ]}),
        )
        .await;
        let kept = told(&mut link, "framed").await;
        let frame = kept["frames"][0]["id"].as_str().expect("id").to_string();
        let open = serde_json::from_value(json!({"parent": SITE, "read_key": null})).expect("open");
        let Json(session) = widgets::open(
            State(state.clone()),
            Path(frame.clone()),
            HeaderMap::new(),
            Json(open),
        )
        .await
        .expect("a session");
        let ticket = serde_json::to_value(session).expect("json")["ticket"]
            .as_str()
            .expect("ticket")
            .to_string();
        let shown = |send: bool| json!({"ch": "c1", "name": "Stage", "kind": "voice", "sensitive": false, "mode": "voice", "composer": true, "send": send});
        let view = |viewer: Option<&'static str>| {
            let mut headers = HeaderMap::new();
            headers.insert("x-widget-session", ticket.parse().expect("ticket"));
            headers.insert("x-widget-parent", SITE.parse().expect("parent"));
            widgets::view(
                State(state.clone()),
                WidgetViewer(viewer.map(|name| mem_user(name, false))),
                Path(frame.clone()),
                headers,
            )
        };
        let participates = |res: Result<Json<widgets::View>, ApiError>| {
            serde_json::to_value(res.expect("the view").0).expect("json")["participate"].clone()
        };
        let (seen, _) = tokio::join!(view(None), answer(&mut link, Some(shown(true))));
        assert_eq!(participates(seen), true);
        let (seen, _) = tokio::join!(view(None), answer(&mut link, Some(shown(false))));
        assert_eq!(
            participates(seen),
            false,
            "the bridge says guests may not join"
        );
        let (seen, _) = tokio::join!(view(Some("ann")), answer(&mut link, Some(shown(true))));
        assert_eq!(participates(seen), false, "an account only looks");
        site_sets(&state, json!({"guest_voice_enabled": false})).await;
        let (seen, _) = tokio::join!(view(None), answer(&mut link, Some(shown(true))));
        assert_eq!(
            participates(seen),
            false,
            "the site keeps guests out of voice"
        );
        let _ = publication;
        done(state, path).await;
    }
}
