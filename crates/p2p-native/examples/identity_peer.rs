//! One disposable native identity, paired only with the browser contact supplied
//! by the integration test. The code on stdin and stdout contains public keys only.
#[path = "identity_peer/room.rs"]
mod room;
use rchat_p2p_native::{
    Holder, IdentityStorage,
    core::{
        host::{Channel, LinkInput, Links, Signal},
        node::{self, contacts::State, hello},
        proto::{
            bytes::b64u,
            canonical::canonical,
            card, event1,
            handshake::Me,
            keys::{self, KeyPair},
            limits,
            rng::{Rng, SystemRng},
            session::Role,
        },
    },
    peerjs::{Config, Peer},
    session::{Incoming, Session},
};
use rchat_route::{Platform, Policy, parse_settings};
use serde_json::{Value, json};
use std::{
    env,
    error::Error,
    io,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    task::LocalSet,
    time::{sleep_until, timeout},
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    LocalSet::new()
        .run_until(timeout(Duration::from_secs(110), exchange()))
        .await?
}

async fn exchange() -> Result<()> {
    let mut args = env::args().skip(1);
    let instance = url::Url::parse(&args.next().ok_or("expected instance")?)?;
    let interface = args.next().ok_or("expected interface")?.parse()?;
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    let browser = card::decode_card(&line).ok_or("invalid browser code")?;
    let expected = browser["ik"].as_str().ok_or("missing browser identity")?;
    let limits = limits::registry().local([]);
    let config = Config {
        instance,
        interface,
        owner: None,
        policy: Policy::new(parse_settings(None), Platform::Runtime),
        servers: vec![],
        allowed_relays: vec![],
        relay_only: false,
        limits: limits.clone(),
    };
    let ik = KeyPair::from_seed(SystemRng.bytes());
    let dk = KeyPair::from_seed(SystemRng.bytes());
    let dir = tempfile::tempdir()?;
    let storage = IdentityStorage::create(dir.path().join("identity")).await?;
    let file = storage
        .stage_file((0..3 * 1024 * 1024).map(|n| (n / 1024 + n) as u8).collect())
        .await?;
    let (peer, mut events) = Peer::connect(config, &dk).await?;
    peer.listen(&peer.id()).await?;
    let cert = keys::sign_cert(&ik, &dk.pk, now(), "native").ok_or("signing device")?;
    let profile = keys::sign_profile(&ik, "Native", now(), None).ok_or("signing profile")?;
    let card =
        json!({"v":1,"name":"Native","ik":ik.id(),"certs":[cert],"sig_host":browser["sig_host"]});
    let text = canonical(&card).ok_or("invalid card")?;
    println!(
        "{}{}",
        card::PREFIX,
        b64u(&card::store_raw(text.as_bytes()))
    );
    let me = Me {
        peer: peer.id(),
        dk: dk.clone(),
        cert: cert.clone(),
        hybrid: Some((keys::upgrade_statement(&ik.sk), keys::sign_hcert(&ik, &dk))),
    };
    let hello = hello::Peer {
        state: Some(State::Mutual),
        ..Default::default()
    }
    .hello(
        &json!({"profile":profile,"certs":[cert],"revs":[]}),
        limits.whole("node.helloCerts") as usize,
    );
    let room = node::room_id(&ik.id(), expected).ok_or("invalid room")?;
    let Some(LinkInput::Opened {
        link,
        peer: source,
        channel: Channel::Session,
    }) = events.recv().await
    else {
        return Err("no browser session".into());
    };
    let mut session = Session::start(peer.clone(), link, Role::Responder, me, &source, 2, limits)?;
    let mut reply = None;
    let mut acknowledged = false;
    let mut serving: Option<Holder<Peer>> = None;
    let mut server: Option<room::Room> = None;
    loop {
        let next = tokio::select! {
            _ = sleep_until(session.wake().ok_or("closed")?) => {session.tick()?;continue;}
            next = events.recv() => next.ok_or("signaling lost")?,
        };
        let allowed = |root: &str| (reply.is_some() && file.root() == root).then_some(&file);
        let frames = match next {
            LinkInput::Opened {
                link,
                peer,
                channel: Channel::Bulk,
            } if serving.is_none() && peer == source => {
                serving = Some(session.holder(link, &peer)?);
                continue;
            }
            LinkInput::Data { link, frames }
                if serving.as_ref().is_some_and(|s| s.link() == link) =>
            {
                for frame in frames {
                    serving
                        .as_mut()
                        .unwrap()
                        .receive(&session, &frame, &storage, allowed)
                        .await?;
                }
                continue;
            }
            LinkInput::Drained { link } if serving.as_ref().is_some_and(|s| s.link() == link) => {
                serving
                    .as_mut()
                    .unwrap()
                    .pump(&session, &storage, allowed)
                    .await?;
                continue;
            }
            LinkInput::Closed { link } if serving.as_ref().is_some_and(|s| s.link() == link) => {
                serving = None;
                continue;
            }
            LinkInput::Data { link: id, frames } if id == link => frames,
            LinkInput::Opened { link, .. } => {
                peer.close(link);
                continue;
            }
            LinkInput::Closed { link: id } if id == link => {
                return Err("browser session closed".into());
            }
            _ => continue,
        };
        for frame in frames {
            let next = session
                .receive(&frame, |remote, v| {
                    (v == 2
                        && remote.ik == expected
                        && browser["certs"]
                            .as_array()
                            .is_some_and(|certs| certs.contains(&remote.cert)))
                    .then(|| hello.clone())
                })
                .await?;
            let msg = match next {
                Some(Incoming::Hello { checked, .. }) if checked["asks"] == true => {
                    session.accept_hello()?;
                    eprintln!("Authenticated browser");
                    continue;
                }
                Some(Incoming::Message(msg)) => msg,
                None => continue,
                _ => return Err("peer declined contact".into()),
            };
            if let Some(server) = server.as_mut() {
                if let Some(reply) = server.message(&msg).await? {
                    session.send(&reply)?;
                }
                if server.done() {
                    return Ok(());
                }
            }
            if msg["room"] != room {
                continue;
            }
            match msg["t"].as_str() {
                Some("push") => {
                    let wire = &msg["ev"];
                    let auth = event1::RoomAuth {
                        room: &room,
                        members: Some(&[expected.to_string()]),
                        certs: browser["certs"].as_array().unwrap(),
                        revocations: &[],
                        known: true,
                    };
                    let checked = event1::validate(wire, &auth).map_err(|e| e.name())?;
                    if acknowledged
                        && wire["ev"]["type"] == "msg"
                        && wire["c"]["body"] == "verified file"
                    {
                        eprintln!("Browser verified the file");
                        session.send(&json!({"t":"ack","room":room,"ids":[checked.id]}))?;
                        let invitation = tokio::task::spawn_blocking(|| {
                            let mut line = String::new();
                            io::stdin().read_line(&mut line)?;
                            Ok::<String, io::Error>(line)
                        })
                        .await??;
                        let (state, request) =
                            room::Room::begin(&invitation, &source, &ik, &dk, &hello)?;
                        session.send(&request)?;
                        server = Some(state);
                        continue;
                    }
                    if wire["ev"]["type"] != "msg" || wire["c"]["body"] != "hello from browser" {
                        return Err("unexpected DM".into());
                    }
                    session.send(&json!({"t":"ack","room":room,"ids":[checked.id]}))?;
                    let depth = wire["ev"]["depth"]
                        .as_i64()
                        .ok_or("missing message depth")?
                        + 1;
                    let (id, wire) = event1::build_event(
                        &ik,
                        &dk,
                        &room,
                        "msg",
                        &json!({"body":"hello from native","att":[{"name":"native.bin","size":file.size(),
                            "blocks":3,"h":file.root(),"mime":"application/octet-stream"}]}),
                        &[checked.id],
                        depth,
                        now(),
                    )
                    .ok_or("could not sign DM")?;
                    session.send(&json!({"t":"push","room":room,"ev":wire}))?;
                    reply = Some(Value::String(id));
                }
                Some("ack")
                    if reply.as_ref().is_some_and(|id| {
                        msg["ids"].as_array().is_some_and(|ids| ids.contains(id))
                    }) =>
                {
                    eprintln!("Browser acknowledged signed DM");
                    acknowledged = true;
                }
                _ => (),
            }
        }
    }
}
