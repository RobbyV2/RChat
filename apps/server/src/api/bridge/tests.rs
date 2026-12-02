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
                {"id": "c1", "name": "general", "topic": "Hello", "sensitive": false, "my_perms": view | history},
                {"id": "c2", "name": "live", "topic": "", "sensitive": true, "my_perms": view},
            ],
        }))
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
