//! One actor owns a bridge identity. Dialing is polled alongside incoming
//! frames, so a slow peer cannot hold up the instance or another room.
use super::{
    BridgeLink, Config, Event,
    member::{Member, invalid},
    replica::Replica,
};
use crate::{
    EvalPool, run_identity,
    session::{Incoming, Session},
};
use futures_util::{
    future::LocalBoxFuture,
    stream::{FuturesUnordered, StreamExt},
};
use rchat_p2p::{
    bridge::{Change, JOIN_MS, Join, Posts, Publications},
    host::{Channel, Eval, LinkId, LinkInput, Links, Local, Signal},
    node::hello,
    proto::{handshake::Me, keys, limits, session::Role},
    server::codes,
    store::Table,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    sync::{mpsc, oneshot},
    time::{self, Instant},
};

mod queries;
mod sync;
mod voice;

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

pub async fn run(config: Config, shutdown: impl Future<Output = ()>) -> Result<(), Local> {
    let (quit, stop) = oneshot::channel();
    let task = run_identity(move || async move {
        let mut node = Node::open(&config).await?;
        println!("bridge {} started", node.member.peer);
        tokio::pin!(stop);
        loop {
            let connected = tokio::select! {
                _=&mut stop=>return Ok(()),
                result=BridgeLink::connect(&config.instance,&config.secret,&node.me,&node.member.peer,&node.limits)=>result,
            };
            if let Ok((link, input)) = connected {
                link.listen(&node.member.peer).await?;
                let mut connection = Connection::new(&mut node, link);
                let exit = connection.drive(input, &mut stop).await?;
                connection.close().await?;
                if exit {
                    return Ok(());
                }
            }
            tokio::select! {
                _=&mut stop=>return Ok(()),
                _=time::sleep(Duration::from_secs(5))=>(),
            }
        }
    });
    tokio::pin!(task);
    tokio::select! {
        result=&mut task=>result,
        _=shutdown=>{let _=quit.send(());task.await}
    }
}

struct Node {
    member: Member,
    me: String,
    own: Me,
    hello: Value,
    eval: EvalPool,
    limits: limits::Local,
    published: Publications,
    rooms: BTreeMap<String, Replica>,
    posts: Posts,
}

impl Node {
    async fn open(config: &Config) -> Result<Self, Local> {
        let member = Member::open(&config.dir).await?;
        let me = member.ik.id();
        let limits = limits::registry().local([]);
        let eval = EvalPool::new(&limits)?;
        let own = Me {
            peer: member.peer.clone(),
            dk: member.dk.clone(),
            cert: member.hello["cert"].clone(),
            hybrid: Some((
                keys::upgrade_statement(&member.ik.sk),
                keys::sign_hcert(&member.ik, &member.dk),
            )),
        };
        let hello = hello::Peer {
            member: true,
            ..Default::default()
        }
        .hello(&member.hello, limits.whole("node.helloCerts") as usize);
        let kept = member
            .get(Table::Meta, "bridge_rooms")
            .await?
            .unwrap_or_else(|| json!([]));
        let published = Publications::restore(kept).ok_or_else(invalid)?;
        let mut rooms = BTreeMap::new();
        for room in published.rooms() {
            let mut replica = Replica::open(&member, &eval, room, limits.clone()).await?;
            if replica.view.is_none() {
                // Existing members provide the ACL anew after import. The old
                // summaries only decide which peer ids to try, never guest access.
                let mut members = member.hints(room).await?;
                if let Some(old) = member.get(Table::Rooms, room).await?
                    && let Some(rows) = old["server"]["sum"]["members"].as_object()
                {
                    members.extend(rows.values().filter(|m| m["m"] == "join").cloned());
                }
                for person in members {
                    for dk in person["devs"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|d| keys::key_bytes(d.as_str()?))
                    {
                        if dk != member.dk.pk {
                            replica.peers.insert(keys::peer_id(&dk));
                        }
                    }
                }
            }
            rooms.insert(room.into(), replica);
        }
        Ok(Self {
            member,
            me,
            own,
            hello,
            eval,
            limits,
            published,
            rooms,
            posts: Posts::default(),
        })
    }

    async fn save(&self, room: &str) -> Result<(), Local> {
        self.member
            .save(&[
                (Table::Meta, "bridge_rooms", &self.published.kept()),
                (Table::Rooms, room, &self.rooms[room].record()),
            ])
            .await
    }

    async fn forget(&mut self, room: &str) -> Result<(), Local> {
        self.published.forget(room);
        if let Some(replica) = self.rooms.remove(room) {
            self.member
                .forget(room, replica.count(), &self.published.kept())
                .await?;
            self.eval.run(json!({"op":"drop","room":room})).await?;
        }
        Ok(())
    }
}

struct Joining {
    n: u64,
    code: Value,
    deadline: Instant,
    requested: BTreeSet<String>,
    grant: Option<String>,
}

struct Pipe {
    peer: String,
    session: Session<BridgeLink>,
    ready: bool,
    rooms: BTreeMap<String, sync::Pull>,
    asks: usize,
    voice_budget: rchat_p2p::voice::Budget,
}

type Dial = LocalBoxFuture<'static, (String, Result<LinkId, Local>)>;
struct Connection<'a> {
    node: &'a mut Node,
    link: BridgeLink,
    on: bool,
    max: usize,
    dialing: BTreeSet<String>,
    dials: FuturesUnordered<Dial>,
    pipes: BTreeMap<LinkId, Pipe>,
    joins: BTreeMap<String, Joining>,
    redial: Instant,
    reports: BTreeMap<String, Value>,
    rid: u64,
    voice: voice::Voice,
}

impl<'a> Connection<'a> {
    fn new(node: &'a mut Node, link: BridgeLink) -> Self {
        Self {
            voice: voice::Voice::new(&node.limits),
            node,
            link,
            on: false,
            max: 0,
            dialing: BTreeSet::new(),
            dials: FuturesUnordered::new(),
            pipes: BTreeMap::new(),
            joins: BTreeMap::new(),
            redial: Instant::now(),
            reports: BTreeMap::new(),
            rid: 0,
        }
    }

    async fn drive(
        &mut self,
        mut input: mpsc::Receiver<Event>,
        stop: &mut oneshot::Receiver<()>,
    ) -> Result<bool, Local> {
        let mut tick = time::interval(Duration::from_millis(500));
        tick.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _=&mut *stop=>return Ok(true),
                Some((peer,result))=self.dials.next(),if !self.dials.is_empty()=>{
                    self.dialing.remove(&peer);
                    if let Ok(id)=result {self.open(id,peer,Role::Initiator)}
                }
                event=input.recv()=>match event{
                    Some(Event::Control(msg))=>self.control(msg).await?,
                    Some(Event::Link(event))=>self.input(event).await?,
                    None=>return Ok(false),
                },
                _=tick.tick()=>self.tick().await?,
            }
        }
    }

    async fn close(&mut self) -> Result<(), Local> {
        self.link.disconnect();
        for room in std::mem::take(&mut self.joins).into_keys() {
            self.node.forget(&room).await?;
        }
        for replica in self.node.rooms.values_mut() {
            replica.frames = None
        }
        Ok(())
    }

    fn dial(&mut self, peer: String) {
        if !self.on
            || self.pipes.len() + self.dials.len() >= 128
            || self.pipes.values().any(|p| p.peer == peer)
            || !self.dialing.insert(peer.clone())
        {
            return;
        }
        let pending = self
            .link
            .dial(&self.node.member.peer, &peer, Channel::Session);
        self.dials
            .push(Box::pin(async move { (peer, pending.await) }));
    }

    fn open(&mut self, id: LinkId, peer: String, role: Role) {
        if self.on
            && self.pipes.len() < 128
            && let Ok(session) = Session::start(
                self.link.clone(),
                id,
                role,
                self.node.own.clone(),
                &peer,
                2,
                self.node.limits.clone(),
            )
        {
            self.pipes.insert(
                id,
                Pipe {
                    peer,
                    session,
                    ready: false,
                    rooms: BTreeMap::new(),
                    asks: 0,
                    voice_budget: Default::default(),
                },
            );
        } else {
            self.link.close(id)
        }
    }

    fn send(&mut self, id: LinkId, msg: &Value) {
        if let Some(pipe) = self.pipes.get_mut(&id)
            && pipe.session.send(msg).is_err()
        {
            pipe.session.close()
        }
    }

    fn tell(&self, msg: Value) {
        if self.link.say(msg).is_err() {
            self.link.disconnect()
        }
    }

    fn report(&mut self, key: String, msg: Value) {
        if self.reports.get(&key) != Some(&msg) {
            self.tell(msg.clone());
            self.reports.insert(key, msg);
        }
    }

    fn report_rooms(&mut self) {
        let rooms: Vec<_> = self
            .node
            .published
            .rooms()
            .map(|room| {
                let r = &self.node.rooms[room];
                r.view.as_ref().map_or_else(
                    || json!({"room":room,"name":r.name,"read":false,"chat":false,"voice":false}),
                    |v| v.fact(room),
                )
            })
            .collect();
        self.report("rooms".into(), json!({"op":"rooms","rooms":rooms}));
        let mut reports = vec![];
        for room in self.node.published.rooms() {
            let Some(v) = &self.node.rooms[room].view else {
                continue;
            };
            reports.push((
                format!("frames/{room}"),
                json!({"op":"frames","room":room,"frames":v.frames()}),
            ));
            for (op, voice) in [("paused", false), ("voiced", true)] {
                reports.push((
                    format!("{op}/{room}"),
                    json!({"op":op,"room":room,"guests":v.moderated(voice,now())}),
                ));
            }
        }
        for (key, msg) in reports {
            self.report(key, msg)
        }
    }

    async fn input(&mut self, event: LinkInput) -> Result<(), Local> {
        match event {
            LinkInput::Opened {
                link,
                peer,
                channel: Channel::Session,
            } => self.open(link, peer, Role::Responder),
            LinkInput::Opened { link, .. } => self.link.close(link),
            LinkInput::Closed { link } => {
                self.pipes.remove(&link);
            }
            LinkInput::Data { link, frames } => {
                for frame in frames {
                    let Some(p) = self.pipes.get_mut(&link) else {
                        break;
                    };
                    let msg = p
                        .session
                        .receive(&frame, |_, v| {
                            if v != 2 {
                                return None;
                            }
                            let mut hello = self.node.hello.clone();
                            if let Some(room) = self
                                .joins
                                .keys()
                                .find(|room| self.node.rooms[*room].peers.contains(&p.peer))
                            {
                                hello["rci"] = json!(room);
                            }
                            Some(hello)
                        })
                        .await;
                    match msg {
                        Ok(Some(Incoming::Hello { .. })) if p.session.accept_hello().is_ok() => {
                            p.ready = true;
                            self.ready(link);
                        }
                        Ok(Some(Incoming::Message(m))) => self.message(link, m).await?,
                        Ok(None) => (),
                        _ => {
                            self.pipes.remove(&link);
                            break;
                        }
                    }
                }
            }
            _ => (),
        }
        Ok(())
    }

    fn ready(&mut self, id: LinkId) {
        let p = &self.pipes[&id];
        let Some(remote) = p.session.remote() else {
            return;
        };
        let mut messages = vec![];
        for (room, join) in &mut self.joins {
            if !self.node.rooms[room].peers.contains(&p.peer) {
                continue;
            }
            if join.grant.is_some() {
                if join.requested.contains(&p.peer) {
                    messages.push(json!({"t":"grlink","rooms":[room]}));
                }
                continue;
            }
            if !join.requested.insert(p.peer.clone()) {
                continue;
            }
            let mut m = json!({"t":"gredeem","room":room,"secret":join.code["secret"],"profile":self.node.member.hello["profile"]});
            if let Some(code) = join.code.get("code") {
                m["code"] = code.clone()
            }
            messages.push(m);
        }
        for room in self.node.published.rooms() {
            let r = &self.node.rooms[room];
            if r.member(&remote.ik, &remote.dk) || (r.view.is_none() && r.peers.contains(&p.peer)) {
                messages.push(json!({"t":"grlink","rooms":[room]}));
            }
        }
        for m in messages {
            self.send(id, &m)
        }
    }

    async fn join(&mut self, n: u64, text: &str) -> Result<(), Local> {
        let refused = json!({"op":"reply","n":n,"ok":false,"why":"refused"});
        let Some(code) = codes::parse(text, false) else {
            self.tell(refused);
            return Ok(());
        };
        let room = code["room"].as_str().ok_or_else(invalid)?.to_owned();
        match self.node.published.begin(&room, self.on, self.max, now()) {
            Join::Refused => self.tell(refused),
            Join::Full => self.tell(json!({"op":"reply","n":n,"ok":false,"why":"full"})),
            Join::Already => {
                let r = &self.node.rooms[&room];
                if r.view.as_ref().is_some_and(|v| v.joined()) {
                    self.tell(json!({"op":"reply","n":n,"ok":true,"room":room,"name":r.name}));
                } else {
                    self.tell(refused)
                }
            }
            Join::Started => {
                let mut r = Replica::open(
                    &self.node.member,
                    &self.node.eval,
                    &room,
                    self.node.limits.clone(),
                )
                .await?;
                r.name = code["name"].as_str().unwrap_or_default().into();
                let peers: BTreeSet<_> = code["peers"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect();
                r.peers = peers.clone();
                self.node.rooms.insert(room.clone(), r);
                self.joins.insert(
                    room,
                    Joining {
                        n,
                        code,
                        deadline: Instant::now() + Duration::from_millis(JOIN_MS as u64),
                        requested: BTreeSet::new(),
                        grant: None,
                    },
                );
                let ready: Vec<_> = self
                    .pipes
                    .iter()
                    .filter_map(|(&id, p)| (p.ready && peers.contains(&p.peer)).then_some(id))
                    .collect();
                for id in ready {
                    self.ready(id)
                }
                for peer in peers {
                    self.dial(peer)
                }
            }
        }
        Ok(())
    }

    async fn leave(&mut self, room: &str) -> Result<(), Local> {
        if let Some(join) = self.joins.remove(room) {
            self.tell(json!({"op":"reply","n":join.n,"ok":false,"why":"refused"}))
        }
        if let Some(r) = self.node.rooms.get_mut(room)
            && r.view.as_ref().is_some_and(|v| v.joined())
        {
            let ids = r
                .sign(
                    &self.node.member,
                    &self.node.eval,
                    "leave",
                    &json!({}),
                    now(),
                )
                .await?;
            for id in ids {
                self.push(room, &id).await?
            }
        }
        for pipe in self.pipes.values_mut() {
            pipe.rooms.remove(room);
        }
        self.voice.members.forget(room, None, true);
        self.node.forget(room).await?;
        self.reports
            .retain(|key, _| !key.ends_with(&format!("/{room}")));
        self.report_rooms();
        Ok(())
    }

    async fn check(&mut self, room: &str) -> Result<(), Local> {
        if let Some(view) = self.node.rooms.get(room).and_then(|r| r.view.as_ref()) {
            match self.node.published.check(room, view, now()) {
                Change::Leave => return self.leave(room).await,
                Change::Persist => self.node.save(room).await?,
                Change::Unchanged => (),
            }
        }
        Ok(())
    }

    async fn tick(&mut self) -> Result<(), Local> {
        let elapsed = Instant::now();
        self.pipes.retain(|_, p| {
            if p.rooms.values().any(|pull| pull.timed_out(elapsed)) {
                p.session.close();
                return false;
            }
            p.session
                .wake()
                .is_some_and(|at| at > elapsed || p.session.tick().is_ok())
        });
        for join in self.joins.values_mut().filter(|j| j.grant.is_none()) {
            join.requested
                .retain(|peer| self.pipes.values().any(|p| &p.peer == peer && p.ready));
        }
        let timeout: Vec<_> = self
            .joins
            .iter()
            .filter(|(_, j)| elapsed >= j.deadline)
            .map(|(r, _)| r.clone())
            .collect();
        for room in timeout {
            self.leave(&room).await?
        }
        if elapsed >= self.redial && self.on {
            self.redial = elapsed + Duration::from_secs(15);
            let mut peers = BTreeSet::new();
            for (room, r) in &self.node.rooms {
                if self.pipes.values().all(|p| !p.rooms.contains_key(room)) {
                    peers.extend(r.peers.iter().take(4).cloned())
                }
            }
            for peer in peers {
                self.dial(peer)
            }
            let rooms: Vec<_> = self.node.published.rooms().map(String::from).collect();
            for room in rooms {
                self.check(&room).await?
            }
            self.report_rooms();
        }
        if self.on {
            self.voice_tick().await?
        }
        Ok(())
    }
}
