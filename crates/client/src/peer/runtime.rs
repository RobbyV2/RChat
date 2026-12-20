//! All mutation of an identity, including admission and durable writes, is
//! serialized here. Slow outbound connections run alongside the receive loop.
use super::{
    device::{Device, now},
    room::{Room, strings},
    *,
};
use futures_util::{
    future::LocalBoxFuture,
    stream::{FuturesUnordered, StreamExt},
};
use rchat_p2p_native::{
    EvalPool, Holder, Manifest,
    core::{
        host::{Channel as LinkKind, LinkId, LinkInput, Links, Local, Signal},
        node,
        proto::{content, event2, hashing::block_count, keys, session::Role},
    },
    peerjs::Peer,
    session::{Incoming, Session},
};
use std::{
    collections::{BTreeMap, HashMap},
    rc::Rc,
};
use tokio::time::{Instant, sleep_until};

type Dial = LocalBoxFuture<'static, (String, Intent, Result<LinkId>)>;
enum Intent {
    Incoming,
    Contact(Reply<()>),
    Invite(Value, Reply<Info>),
}
struct Pipe {
    source: String,
    dm: Option<String>,
    session: Session<Peer>,
    intent: Option<Intent>,
    bulk: Option<Holder<Peer>>,
}
struct Joining {
    link: LinkId,
    grant: Option<String>,
    confirming: Option<String>,
    rid: u64,
    answer: Reply<Info>,
}

struct Node {
    device: Device,
    peer: Peer,
    limits: limits::Local,
    eval: Rc<EvalPool>,
    rooms: BTreeMap<String, Room>,
    joins: HashMap<String, Joining>,
    pipes: HashMap<LinkId, Pipe>,
    dialing: FuturesUnordered<Dial>,
    files: HashMap<(String, String), Manifest>,
    notices: broadcast::Sender<Arc<Notice>>,
    length: u64,
    failed: bool,
}

pub(super) async fn run(
    config: Config,
    path: PathBuf,
    mode: Start,
    mut requests: mpsc::Receiver<Request>,
    ready: Reply<Public>,
    notices: broadcast::Sender<Arc<Notice>>,
) -> std::result::Result<(), Local> {
    let (mut node, mut events, public) = match Node::start(config, path, mode, notices).await {
        Ok(v) => v,
        Err(error) => {
            let _ = ready.send(Err(error));
            return Ok(());
        }
    };
    if ready.send(Ok(public)).is_err() {
        return Ok(());
    }
    while !node.failed {
        let wake = node
            .pipes
            .values()
            .filter_map(|p| p.session.wake())
            .min()
            .unwrap_or_else(|| Instant::now() + Duration::from_secs(60));
        tokio::select! {
            _=sleep_until(wake)=>node.tick(),
            request=requests.recv()=>match request{
                Some(Request::Close)|None=>break,
                Some(request)=>node.request(request).await,
            },
            event=events.recv()=>match event{
                Some(event)=>node.input(event).await,
                None=>break,
            },
            Some((source,intent,result))=node.dialing.next(),if !node.dialing.is_empty()=>{
                if let Ok(id)=result{node.open(id,source,intent);}
            },
        }
        node.joins.retain(|_, join| !join.answer.is_closed());
    }
    Ok(())
}

impl Node {
    async fn start(
        config: Config,
        path: PathBuf,
        mode: Start,
        notices: broadcast::Sender<Arc<Notice>>,
    ) -> Result<(Self, mpsc::Receiver<LinkInput>, Public)> {
        let limits = config.limits.clone();
        let device = Device::start(path, mode, limits.clone()).await?;
        // Browser contact codes use location.host, including a non-default
        // port. The client has already rejected credentials in the origin.
        let public = device.public(config.instance.authority())?;
        let (peer, events) = Peer::connect(config, &device.dk)
            .await
            .map_err(|_| Error::Transport)?;
        let eval = Rc::new(EvalPool::new(&limits).map_err(|_| Error::Peer)?);
        let mut node = Self {
            device,
            peer,
            limits,
            eval,
            rooms: BTreeMap::new(),
            pipes: HashMap::new(),
            joins: HashMap::new(),
            dialing: FuturesUnordered::new(),
            files: HashMap::new(),
            notices,
            length: 0,
            failed: false,
        };
        node.restore().await?;
        node.peer
            .listen(&node.peer.id())
            .await
            .map_err(|_| Error::Transport)?;
        Ok((node, events, public))
    }
    fn ensure(&mut self, id: &str) {
        self.rooms.entry(id.into()).or_insert_with(|| {
            Room::new(id, &self.device.ik.id(), &self.limits, self.eval.clone())
        });
    }

    async fn restore(&mut self) -> Result<()> {
        let mut events = vec![];
        for (table, row, _) in &self.device.rows {
            match table.as_str() {
                "contacts" if row["state"] == "mutual" && row["ignored"] != true => {
                    let certs: Vec<_> = row["certs"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|cert| {
                            !row["revocations"]
                                .as_array()
                                .is_some_and(|rs| rs.iter().any(|r| r["dk"] == cert["dk"]))
                        })
                        .take(card::CERTS_MAX)
                        .collect();
                    let card = json!({"v":1,"name":row["name"],"ik":row["ik"],"certs":certs,
                        "sig_host":row["host"].as_str().filter(|s|!s.is_empty()).unwrap_or("local")});
                    if let Some(mut card) = card::check_card(&card) {
                        let ik = card["ik"].as_str().ok_or(Error::Content)?;
                        card["revs"] = json!(node::contacts::merge_revocations(
                            Vec::new(),
                            row["revocations"].as_array().cloned().unwrap_or_default(),
                            ik,
                            self.limits.whole("node.helloCerts") as usize,
                        ));
                        let mut room = Room::new(
                            &node::room_id(
                                &self.device.ik.id(),
                                card["ik"].as_str().ok_or(Error::Content)?,
                            )
                            .ok_or(Error::Content)?,
                            &self.device.ik.id(),
                            &self.limits,
                            self.eval.clone(),
                        );
                        room.set_contact(card)?;
                        self.rooms.insert(room.info.id.clone(), room);
                    }
                }
                "events" => events.push(row),
                _ => (),
            }
        }
        events.sort_by_key(|row| row["seq"].as_u64());
        for row in events {
            let Some(id) = row["room"].as_str() else {
                continue;
            };
            let room = self.rooms.entry(id.into()).or_insert_with(|| {
                Room::new(id, &self.device.ik.id(), &self.limits, self.eval.clone())
            });
            // A portable archive can also carry purged headers or newer events.
            // Retain their original rows for a subsequent export.
            let _ = room
                .ingest(
                    &self.device,
                    &row["wire"],
                    row["receivedAt"].as_i64().unwrap_or_else(now),
                    false,
                    true,
                )
                .await;
        }
        self.length = self.device.length().await?;
        for n in 1..=self.length {
            let row: Value = self.device.entry(n).await?;
            let id = row["room"].as_str().ok_or(Error::Storage)?;
            self.ensure(id);
            let room = self.rooms.get_mut(id).ok_or(Error::Storage)?;
            if let Some(card) = row.get("card") {
                room.set_contact(card.clone())?;
            } else {
                room.ingest(
                    &self.device,
                    &row["wire"],
                    row["at"].as_i64().ok_or(Error::Storage)?,
                    row["own"] == true,
                    true,
                )
                .await?;
            }
        }
        Ok(())
    }

    async fn save(&mut self, record: Value) -> Result<()> {
        if self.device.append(self.length + 1, &record).await.is_err() {
            self.failed = true;
            return Err(Error::Storage);
        }
        self.length += 1;
        Ok(())
    }

    async fn contact(&mut self, card: Value) -> Result<Info> {
        let id = node::room_id(
            &self.device.ik.id(),
            card["ik"].as_str().ok_or(Error::Content)?,
        )
        .ok_or(Error::Content)?;
        self.ensure(&id);
        self.rooms
            .get_mut(&id)
            .ok_or(Error::Peer)?
            .set_contact(card.clone())?;
        self.save(json!({"room":id,"card":card})).await?;
        Ok(self.rooms[&id].info.clone())
    }

    async fn request(&mut self, request: Request) {
        match request {
            Request::Contact(card, tx) => {
                let _ = tx.send(self.contact(card).await);
            }
            Request::Place(room, tx) => {
                let _ = tx.send(
                    self.rooms
                        .get(&room)
                        .filter(|r| r.active())
                        .map(|r| r.info.clone())
                        .ok_or(Error::Peer),
                );
            }
            Request::Members(room, cursor, tx) => {
                let _ = tx.send(self.rooms.get(&room).ok_or(Error::Peer).and_then(|r| {
                    r.members(&self.device, cursor, |ik| {
                        self.pipes.values().any(|p| {
                            p.intent.is_none()
                                && p.session.remote().is_some_and(|remote| remote.ik == ik)
                        })
                    })
                }));
            }
            Request::History(room, channel, thread, before, tx) => {
                if let Some(r) = self.rooms.get(&room) {
                    let _ = tx.send(
                        r.history(&self.device, &channel, thread.as_deref(), before)
                            .await,
                    );
                }
            }
            Request::Export(pass, tx) => {
                let mut rows = vec![];
                for room in self.rooms.values().filter(|r| r.active()) {
                    room.export(&mut rows);
                }
                self.device.export(pass, rows, tx);
            }
            Request::Connect(id, tx) => {
                if self
                    .pipes
                    .values()
                    .any(|p| p.intent.is_none() && p.dm.as_ref() == Some(&id))
                {
                    let _ = tx.send(Ok(()));
                    return;
                }
                if let Some(card) = self.rooms.get(&id).and_then(|r| r.contact.as_ref()) {
                    self.dial(endpoints(card).collect(), Intent::Contact(tx));
                }
            }
            Request::Join(code, tx) => {
                let Some(id) = code["room"].as_str() else {
                    return;
                };
                if self.joins.contains_key(id) {
                    return;
                }
                if let Some(room) = self.rooms.get(id).filter(|r| r.active()) {
                    let _ = tx.send(Ok(room.info.clone()));
                    return;
                }
                let peers: Vec<_> = strings(&code["peers"]).map(String::from).collect();
                if let Some((&link, _)) = self
                    .pipes
                    .iter()
                    .find(|(_, p)| p.intent.is_none() && peers.contains(&p.source))
                {
                    self.redeem(link, code, tx);
                } else {
                    self.dial(peers, Intent::Invite(code, tx));
                }
            }
            Request::Send {
                room,
                channel,
                kind,
                body,
                file,
                answer,
            } => {
                let _ = answer.send(self.send(&room, &channel, kind, body, file).await);
            }
            Request::Close => (),
        }
    }

    fn dial(&mut self, sources: Vec<String>, intent: Intent) {
        if self.dialing.len() >= self.limits.whole("node.inFlight") as usize {
            return;
        }
        let peer = self.peer.clone();
        self.dialing.push(Box::pin(async move {
            for source in sources {
                if let Ok(link) = peer.dial(&peer.id(), &source, LinkKind::Session).await {
                    return (source, intent, Ok(link));
                }
            }
            (String::new(), intent, Err(Error::Transport))
        }));
    }

    fn open(&mut self, link: LinkId, source: String, intent: Intent) {
        let dm = self
            .rooms
            .iter()
            .find(|(_, room)| {
                room.contact
                    .as_ref()
                    .is_some_and(|card| endpoints(card).any(|id| id == source))
            })
            .map(|(id, _)| id.clone());
        // A moved contact dials from a fresh PeerJS address. The handshake
        // authenticates its identity before we disclose a contact hello.
        if (dm.is_none() && matches!(intent, Intent::Contact(_)))
            || self.pipes.len() >= self.limits.whole("node.sessions") as usize
        {
            self.peer.close(link);
            return;
        }
        let role = if matches!(intent, Intent::Incoming) {
            Role::Responder
        } else {
            Role::Initiator
        };
        match Session::start(
            self.peer.clone(),
            link,
            role,
            self.device.me(self.peer.id()),
            &source,
            2,
            self.limits.clone(),
        ) {
            Ok(session) => {
                self.pipes.insert(
                    link,
                    Pipe {
                        source,
                        dm,
                        session,
                        intent: Some(intent),
                        bulk: None,
                    },
                );
            }
            Err(_) => self.peer.close(link),
        }
    }

    fn close(&mut self, id: LinkId) {
        if let Some(mut pipe) = self.pipes.remove(&id) {
            pipe.session.close();
            self.joins.retain(|_, join| join.link != id);
        } else if let Some(p) = self
            .pipes
            .values_mut()
            .find(|p| p.bulk.as_ref().is_some_and(|b| b.link() == id))
        {
            p.bulk = None;
        }
        self.peer.close(id);
    }

    fn tick(&mut self) {
        let mut closed = Vec::new();
        for (&link, p) in &mut self.pipes {
            if p.session.tick().is_err() {
                closed.push(link);
            }
            if let Some(b) = &p.bulk
                && b.expires() <= Instant::now()
            {
                closed.push(b.link());
            }
        }
        for id in closed {
            self.close(id);
        }
    }

    async fn input(&mut self, event: LinkInput) {
        let (link, frames) = match event {
            LinkInput::Opened {
                link,
                peer,
                channel: LinkKind::Session,
            } => {
                self.open(link, peer, Intent::Incoming);
                return;
            }
            LinkInput::Opened {
                link,
                peer,
                channel: LinkKind::Bulk,
            } => {
                if let Some(pipe) = self.pipes.values_mut().find(|p| {
                    p.source == peer && p.dm.is_some() && p.intent.is_none() && p.bulk.is_none()
                }) && let Ok(holder) = pipe.session.holder(link, &peer)
                {
                    pipe.bulk = Some(holder);
                } else {
                    self.peer.close(link);
                }
                return;
            }
            LinkInput::Closed { link } => {
                self.close(link);
                return;
            }
            LinkInput::Data { link, frames } => (link, frames),
            LinkInput::Drained { link } => (link, vec![]),
        };
        if let Some(pipe) = self
            .pipes
            .values_mut()
            .find(|p| p.bulk.as_ref().is_some_and(|b| b.link() == link))
        {
            let Some(id) = pipe.dm.as_ref() else { return };
            let Some(holder) = &mut pipe.bulk else { return };
            let allowed = |root: &str| {
                self.files
                    .iter()
                    .find(|((room, msg), f)| {
                        room == id && f.root() == root && self.rooms[id].has_file(msg, root)
                    })
                    .map(|(_, f)| f)
            };
            if frames.is_empty()
                && holder
                    .pump(&pipe.session, &self.device.storage, allowed)
                    .await
                    .is_err()
            {
                self.close(link);
                return;
            }
            for frame in frames {
                if holder
                    .receive(&pipe.session, &frame, &self.device.storage, allowed)
                    .await
                    .is_err()
                {
                    self.close(link);
                    return;
                }
            }
            return;
        }
        for frame in frames {
            if self.frame(link, &frame).await.is_err() {
                self.close(link);
                return;
            }
        }
    }

    async fn frame(&mut self, link: LinkId, frame: &[u8]) -> Result<()> {
        let pipe = self.pipes.get_mut(&link).ok_or(Error::Peer)?;
        let incoming = matches!(pipe.intent, Some(Intent::Incoming));
        let card = pipe
            .dm
            .as_ref()
            .and_then(|id| self.rooms[id].contact.as_ref());
        let next = pipe
            .session
            .receive(frame, |remote, version| {
                if version != 2 {
                    return None;
                }
                let mut hello = self.device.hello.clone();
                if let Some(card) = card {
                    if remote.ik != card["ik"] || !card["certs"].as_array()?.contains(&remote.cert)
                    {
                        return None;
                    }
                } else if incoming {
                    let room = node::room_id(&self.device.ik.id(), &remote.ik)?;
                    let saved = self.rooms.get(&room)?.contact.as_ref()?;
                    if saved["ik"] != remote.ik
                        || saved["revs"]
                            .as_array()
                            .is_some_and(|revs| revs.iter().any(|r| r["dk"] == remote.dk))
                    {
                        return None;
                    }
                } else {
                    hello["rel"] = "none".into();
                }
                Some(hello)
            })
            .await
            .map_err(|_| Error::Peer)?;
        match next {
            Some(Incoming::Hello { checked, .. }) => {
                if (card.is_some() || incoming) && checked["asks"] != true {
                    return Err(Error::Peer);
                }
                if incoming && card.is_none() {
                    let remote = pipe.session.remote().ok_or(Error::Peer)?;
                    let id = node::room_id(&self.device.ik.id(), &remote.ik).ok_or(Error::Peer)?;
                    let saved = self
                        .rooms
                        .get(&id)
                        .and_then(|r| r.contact.as_ref())
                        .ok_or(Error::Peer)?;
                    let updated = moved_card(
                        saved,
                        &remote.cert,
                        &checked,
                        self.limits.whole("node.helloCerts") as usize,
                    )?;
                    self.contact(updated).await?;
                    let stale: Vec<_> = self
                        .pipes
                        .iter()
                        .filter(|(_, p)| p.dm.as_ref() == Some(&id))
                        .map(|(&other, _)| other)
                        .collect();
                    for other in stale {
                        self.close(other);
                    }
                    self.pipes.get_mut(&link).ok_or(Error::Peer)?.dm = Some(id);
                }
                let pipe = self.pipes.get_mut(&link).ok_or(Error::Peer)?;
                pipe.session.accept_hello().map_err(|_| Error::Peer)?;
                match pipe.intent.take() {
                    Some(Intent::Contact(tx)) => {
                        let _ = tx.send(Ok(()));
                    }
                    Some(Intent::Invite(code, answer)) => self.redeem(link, code, answer),
                    _ => (),
                }
            }
            Some(Incoming::Message(msg)) => {
                self.message(link, msg).await?;
            }
            Some(Incoming::Closed) => return Err(Error::Peer),
            None => (),
        }
        Ok(())
    }

    fn write(&mut self, link: LinkId, msg: Value) -> Result<()> {
        self.pipes
            .get_mut(&link)
            .ok_or(Error::Peer)?
            .session
            .send(&msg)
            .map_err(|_| Error::Transport)
    }

    async fn admit(
        &mut self,
        room: &str,
        wire: &Value,
        own: bool,
        live: bool,
    ) -> Result<(String, Option<PeerPost>)> {
        let at = now();
        let (id, new) = self
            .rooms
            .get_mut(room)
            .ok_or(Error::Peer)?
            .ingest(&self.device, wire, at, own, false)
            .await?;
        if !new {
            return Ok((id, None));
        }
        self.save(json!({"room":room,"wire":wire,"at":at,"own":own}))
            .await?;
        if !live {
            return Ok((id, None));
        }
        let state = &self.rooms[room];
        let post = state.post(&self.device, &id, own).await?;
        if state.contact.is_some()
            || wire["ev"]["L"] == "a"
            || post.is_some()
            || (wire["ev"]["t"] != "msg"
                && wire["c"]["ch"].as_str().is_some_and(|ch| state.channel(ch)))
        {
            let channel = wire["c"]["ch"].as_str().unwrap_or(room);
            let _ = self.notices.send(Arc::new(Notice {
                raw: wire.clone(),
                post: post
                    .clone()
                    .map(|post| (state.info.clone(), channel.to_owned(), post)),
            }));
        }
        Ok((id, post))
    }

    async fn send(
        &mut self,
        room: &str,
        channel: &str,
        kind: &str,
        mut body: Value,
        file: Option<Upload>,
    ) -> Result<Option<PeerPost>> {
        let state = self
            .rooms
            .get(room)
            .filter(|r| r.channel(channel))
            .ok_or(Error::Peer)?;
        let direct = state.contact.is_some();
        let mut links = vec![];
        for (&link, p) in self.pipes.iter().filter(|(_, p)| p.intent.is_none()) {
            if let Some(remote) = p.session.remote()
                && state.may_send(&remote.ik, &remote.dk, channel).await
            {
                links.push(link);
            }
        }
        if links.is_empty() {
            return Err(Error::Transport);
        }
        if !direct {
            body["ch"] = channel.into();
        }
        let mut staged = None;
        if let Some((name, bytes)) = file {
            if !direct {
                return Err(Error::Attachment);
            }
            let f = self
                .device
                .storage
                .stage_file(bytes)
                .await
                .map_err(|_| Error::Attachment)?;
            body["att"] = json!([{"name":name,"size":f.size(),"blocks":block_count(f.size()),"h":f.root(),"mime":"application/octet-stream"}]);
            staged = Some(f);
        }
        if !content::check_content(kind, &body) {
            return Err(Error::Content);
        }
        loop {
            let wire = self.rooms[room].sign(&self.device, kind, &body).await?;
            let (id, post) = self.admit(room, &wire, true, true).await?;
            let mut sent = false;
            let out = json!({"t":if direct{"push"}else{"spush"},"room":room,"ev":wire});
            for &link in &links {
                sent |= self.write(link, out.clone()).is_ok();
            }
            if !sent {
                return Err(Error::Transport);
            }
            if !direct && wire["ev"]["t"] == "mark" {
                continue;
            }
            if let Some(file) = staged {
                self.files.insert((room.into(), id), file);
            }
            if kind == "edit" {
                return self.rooms[room]
                    .post(
                        &self.device,
                        body["target"].as_str().ok_or(Error::Content)?,
                        false,
                    )
                    .await;
            }
            return Ok(post);
        }
    }
}

// A new certificate alone does not replace a contact's pin. Require a
// continuous, unambiguous signed move from one of their pinned devices.
pub(super) fn moved_card(
    saved: &Value,
    cert: &Value,
    checked: &Value,
    max: usize,
) -> Result<Value> {
    let ik = saved["ik"].as_str().ok_or(Error::Peer)?;
    let to = cert["dk"].as_str().ok_or(Error::Peer)?;
    let revs = node::contacts::merge_revocations(
        saved["revs"].as_array().cloned().unwrap_or_default(),
        checked["revs"].as_array().cloned().unwrap_or_default(),
        ik,
        max,
    );
    let linked = saved["certs"]
        .as_array()
        .ok_or(Error::Peer)?
        .iter()
        .any(|old| {
            let mut from = &old["dk"];
            for _ in 0..revs.len() {
                let mut moves = revs.iter().filter(|r| &r["dk"] == from);
                let Some(step) = moves.next() else {
                    return false;
                };
                if moves.next().is_some() || !step["successor"].is_string() {
                    return false;
                }
                from = &step["successor"];
                if from == to {
                    return true;
                }
            }
            false
        });
    if !linked || revs.iter().any(|r| r["dk"] == to) || !keys::verify_cert(cert, Some(ik)) {
        return Err(Error::Peer);
    }
    let mut moved = saved.clone();
    moved["certs"] = json!([cert]);
    moved["revs"] = Value::Array(revs);
    Ok(moved)
}

fn endpoints(card: &Value) -> impl Iterator<Item = String> + '_ {
    card["certs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|cert| keys::key_bytes(cert["dk"].as_str()?))
        .flat_map(|pk| keys::peer_ids(&pk))
}

impl Node {
    fn redeem(&mut self, link: LinkId, code: Value, answer: Reply<Info>) {
        let Some(room) = code["room"].as_str() else {
            return;
        };
        if self.joins.contains_key(room) {
            return;
        }
        self.ensure(room);
        let mut request = json!({"t":"gredeem","room":room,"secret":code["secret"],"profile":self.device.hello["profile"]});
        if let Some(value) = code.get("code") {
            request["code"] = value.clone();
        }
        if self.write(link, request).is_ok() {
            self.joins.insert(
                room.into(),
                Joining {
                    link,
                    grant: None,
                    confirming: None,
                    rid: 0,
                    answer,
                },
            );
        }
    }

    fn approved(&self, link: LinkId, room: &str) -> bool {
        self.rooms.get(room).is_some_and(|r| {
            r.active()
                && self.pipes[&link]
                    .session
                    .remote()
                    .is_some_and(|p| r.member(&p.ik, &p.dk))
        })
    }

    fn want(&mut self, room: &str) -> Result<()> {
        let state = &self.rooms[room];
        let have: Vec<_> = strings(&state.summary["heads"]).take(20).collect();
        let join = self.joins.get_mut(room).ok_or(Error::Peer)?;
        join.rid += 1;
        let request = json!({"t":"swant","room":room,"rid":join.rid,"state":true,"from":[join.grant],"have":have,"limit":64});
        let link = join.link;
        self.write(link, request)
    }

    async fn message(&mut self, link: LinkId, msg: Value) -> Result<()> {
        let kind = msg["t"].as_str().unwrap_or_default();
        if matches!(kind, "grlink" | "grlink_ok") {
            let rooms: Vec<_> = strings(&msg["rooms"])
                .take(64)
                .filter(|room| {
                    self.approved(link, room)
                        || self
                            .joins
                            .get(*room)
                            .is_some_and(|j| j.link == link && j.grant.is_some())
                })
                .collect();
            if kind == "grlink" {
                self.write(link, json!({"t":"grlink_ok","rooms":rooms,"busy":[]}))?;
            } else {
                for room in rooms {
                    if self
                        .joins
                        .get(room)
                        .is_some_and(|j| j.link == link && j.rid == 0)
                    {
                        self.want(room)?;
                    }
                }
            }
            return Ok(());
        }
        let Some(room) = msg["room"].as_str() else {
            return Ok(());
        };
        if self.pipes[&link].dm.as_deref() == Some(room) {
            match kind {
                "call" if msg["op"] == "ring" => self.write(
                    link,
                    json!({"t":"call","id":msg["id"],"room":room,"op":"decline"}),
                )?,
                "push" => {
                    let (id, _) = self.admit(room, &msg["ev"], false, true).await?;
                    self.write(link, json!({"t":"ack","room":room,"ids":[id]}))?;
                }
                _ => (),
            }
            return Ok(());
        }
        if let Some(join) = self.joins.get(room).filter(|j| j.link == link) {
            match kind {
                "gredeemed" if join.grant.is_none() => {
                    let grant = &msg["ev"];
                    if msg["ok"] != true
                        || grant["ev"]["t"] != "add"
                        || grant["c"]["to"] != self.device.ik.id()
                    {
                        self.joins.remove(room);
                        return Ok(());
                    }
                    let id = event2::wire_checks(grant, Some(room), None, true)
                        .map_err(|_| Error::Peer)?
                        .id;
                    self.joins.get_mut(room).ok_or(Error::Peer)?.grant = Some(id);
                    return self.write(link, json!({"t":"grlink","rooms":[room]}));
                }
                "sevents"
                    if join.grant.is_some()
                        && join.confirming.is_none()
                        && join.rid > 0
                        && msg["rid"] == join.rid =>
                {
                    let grant = join.grant.clone().ok_or(Error::Peer)?;
                    let events = msg["evs"]
                        .as_array()
                        .filter(|items| !items.is_empty() && items.len() <= 64)
                        .ok_or(Error::Peer)?;
                    let n = self.length;
                    for wire in events {
                        if wire["ev"]["L"] != "a" {
                            return Err(Error::Peer);
                        }
                        self.admit(room, wire, false, false).await?;
                    }
                    if !self.rooms[room].known(&grant) {
                        if self.length == n {
                            return Err(Error::Peer);
                        }
                        return self.want(room);
                    }
                    let remote = self.pipes[&link].session.remote().ok_or(Error::Peer)?;
                    if !self.rooms[room].member(&remote.ik, &remote.dk) {
                        return Err(Error::Peer);
                    }
                    let wire = self.rooms[room]
                        .sign(&self.device, "join", &json!({}))
                        .await?;
                    let (id, _) = self.admit(room, &wire, true, false).await?;
                    if !self.rooms[room].active() {
                        return Err(Error::Peer);
                    }
                    self.joins.get_mut(room).ok_or(Error::Peer)?.confirming = Some(id);
                    return self.write(link, json!({"t":"spush","room":room,"ev":wire}));
                }
                "sack"
                    if join
                        .confirming
                        .as_ref()
                        .is_some_and(|id| strings(&msg["ids"]).any(|ack| ack == id)) =>
                {
                    let join = self.joins.remove(room).ok_or(Error::Peer)?;
                    let _ = join.answer.send(Ok(self.rooms[room].info.clone()));
                    return Ok(());
                }
                _ => (),
            }
        }
        if kind == "spush" && self.approved(link, room) {
            let (id, _) = self.admit(room, &msg["ev"], false, true).await?;
            self.write(link, json!({"t":"sack","room":room,"ids":[id]}))?;
        }
        Ok(())
    }
}
