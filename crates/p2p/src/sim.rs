//! Hosts for tests: several identities in one thread, on a clock the test moves, with fixed
//! randomness and links held in memory. Nothing here waits on the machine, so a run gives the
//! same result every time.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};

use rchat_crypto::aead::{self, Aead};

use crate::host::{
    Channel, Clock, Eval, Host, LinkId, LinkInput, Links, Local, Media, Net, Signal, Timers, Vault,
};
use crate::proto::rng::FixedRng;
use crate::store::memory::Memory;

type Task = Pin<Box<dyn Future<Output = ()>>>;

struct Woken {
    task: usize,
    ready: Arc<Mutex<VecDeque<usize>>>,
}

impl Wake for Woken {
    fn wake(self: Arc<Self>) {
        self.ready.lock().expect("ready queue").push_back(self.task);
    }
}

#[derive(Default)]
struct Slept {
    done: Cell<bool>,
    waker: RefCell<Option<Waker>>,
}

struct Sleep(Rc<Slept>);

impl Future for Sleep {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        match self.0.done.get() {
            true => Poll::Ready(()),
            false => {
                *self.0.waker.borrow_mut() = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }
}

struct End {
    host: usize,
    link: LinkId,
}

struct Pipe {
    ends: [End; 2],
    cut: bool,
}

#[derive(Default)]
struct World {
    start: u64,
    now: Cell<u64>,
    seq: Cell<u64>,
    timers: RefCell<BTreeMap<(u64, u64), Rc<Slept>>>,
    tasks: RefCell<Vec<Option<Task>>>,
    spawned: RefCell<Vec<Task>>,
    ready: Arc<Mutex<VecDeque<usize>>>,
    inboxes: RefCell<Vec<VecDeque<LinkInput>>>,
    listening: RefCell<BTreeMap<String, usize>>,
    pipes: RefCell<Vec<Pipe>>,
    links: Cell<u64>,
}

impl World {
    fn next(&self) -> u64 {
        let n = self.seq.get();
        self.seq.set(n + 1);
        n
    }

    fn other(&self, host: usize, link: LinkId) -> Option<(usize, LinkId)> {
        self.pipes.borrow().iter().find_map(|p| {
            let at = p
                .ends
                .iter()
                .position(|e| e.host == host && e.link == link)?;
            let far = &p.ends[1 - at];
            (!p.cut).then_some((far.host, far.link))
        })
    }

    fn push(&self, host: usize, input: LinkInput) {
        self.inboxes.borrow_mut()[host].push_back(input);
    }
}

/// The world of a test: its clock, its tasks and the links between its hosts.
#[derive(Clone)]
pub struct Sim(Rc<World>);

impl Sim {
    /// A world whose clock reads `start_ms`.
    pub fn new(start_ms: u64) -> Sim {
        let world = World {
            start: start_ms,
            ..World::default()
        };
        world.now.set(start_ms);
        Sim(Rc::new(world))
    }

    /// A host named `name`: its randomness is the fixed source of that name.
    pub fn host(&self, name: &str) -> SimHost {
        let mut inboxes = self.0.inboxes.borrow_mut();
        inboxes.push(VecDeque::new());
        SimHost {
            world: self.0.clone(),
            id: inboxes.len() - 1,
            rng: Rc::new(FixedRng::new(name)),
            keys: Rc::new(RefCell::new(BTreeMap::new())),
            store: Rc::new(Memory::default()),
            rooms: Rc::default(),
        }
    }

    pub fn now_ms(&self) -> u64 {
        self.0.now.get()
    }

    /// Runs every task until none can go on without time passing.
    pub fn settle(&self) {
        loop {
            let fresh: Vec<Task> = std::mem::take(&mut *self.0.spawned.borrow_mut());
            for task in fresh {
                let mut tasks = self.0.tasks.borrow_mut();
                tasks.push(Some(task));
                let id = tasks.len() - 1;
                self.0.ready.lock().expect("ready queue").push_back(id);
            }
            let Some(id) = self.0.ready.lock().expect("ready queue").pop_front() else {
                if self.0.spawned.borrow().is_empty() {
                    return;
                }
                continue;
            };
            let Some(mut task) = self.0.tasks.borrow_mut()[id].take() else {
                continue;
            };
            let waker = Waker::from(Arc::new(Woken {
                task: id,
                ready: self.0.ready.clone(),
            }));
            if task
                .as_mut()
                .poll(&mut Context::from_waker(&waker))
                .is_pending()
            {
                self.0.tasks.borrow_mut()[id] = Some(task);
            }
        }
    }

    /// Moves the clock on by `ms`, running what comes due on the way, in order, each with the
    /// clock at its own time.
    pub fn advance(&self, ms: u64) {
        let end = self.0.now.get() + ms;
        self.settle();
        loop {
            let due = self
                .0
                .timers
                .borrow()
                .keys()
                .next()
                .copied()
                .filter(|(at, _)| *at <= end);
            let Some(key) = due else { break };
            let slept = self
                .0
                .timers
                .borrow_mut()
                .remove(&key)
                .expect("a due timer");
            self.0.now.set(key.0.max(self.0.now.get()));
            slept.done.set(true);
            if let Some(waker) = slept.waker.borrow_mut().take() {
                waker.wake();
            }
            self.settle();
        }
        self.0.now.set(end);
        self.settle();
    }

    /// Nothing sent over the link from here on arrives, and neither side hears it close.
    pub fn cut(&self, host: &SimHost, link: LinkId) {
        for pipe in self.0.pipes.borrow_mut().iter_mut() {
            if pipe
                .ends
                .iter()
                .any(|e| e.host == host.id && e.link == link)
            {
                pipe.cut = true;
            }
        }
    }
}

/// One host of a [`Sim`].
#[derive(Clone)]
pub struct SimHost {
    world: Rc<World>,
    id: usize,
    rng: Rc<FixedRng>,
    keys: Rc<RefCell<BTreeMap<u32, [u8; 32]>>>,
    store: Rc<Memory>,
    rooms: Rc<RefCell<crate::acl::room_host::Rooms>>,
}

impl SimHost {
    /// What happened on this host's links since the last call, in order.
    pub fn inputs(&self) -> Vec<LinkInput> {
        self.world.inboxes.borrow_mut()[self.id].drain(..).collect()
    }

    /// The random bytes drawn here since the last call.
    pub fn drawn(&self) -> Vec<Vec<u8>> {
        self.rng.taken()
    }
}

impl Clock for SimHost {
    fn now_ms(&self) -> u64 {
        self.world.now.get()
    }

    fn elapsed_ms(&self) -> u64 {
        self.world.now.get() - self.world.start
    }
}

impl Timers for SimHost {
    fn sleep(&self, ms: u64) -> impl Future<Output = ()> + 'static {
        let slept = Rc::new(Slept::default());
        let at = self.world.now.get() + ms;
        let seq = self.world.next();
        self.world
            .timers
            .borrow_mut()
            .insert((at, seq), slept.clone());
        Sleep(slept)
    }
}

impl Links for SimHost {
    fn dial(
        &self,
        from: &str,
        to: &str,
        channel: Channel,
    ) -> impl Future<Output = Result<LinkId, Local>> + 'static {
        let world = self.world.clone();
        let (host, from, to) = (self.id, from.to_string(), to.to_string());
        async move {
            let far = *world
                .listening
                .borrow()
                .get(&to)
                .ok_or_else(|| Local::new("peer-unavailable"))?;
            let id = || {
                let n = world.links.get() + 1;
                world.links.set(n);
                LinkId(n)
            };
            let (near, there) = (id(), id());
            world.pipes.borrow_mut().push(Pipe {
                ends: [
                    End { host, link: near },
                    End {
                        host: far,
                        link: there,
                    },
                ],
                cut: false,
            });
            world.push(
                far,
                LinkInput::Opened {
                    link: there,
                    peer: from,
                    channel,
                },
            );
            Ok(near)
        }
    }

    fn send(&self, link: LinkId, bytes: Vec<u8>) -> Result<(), Local> {
        let open = self
            .world
            .pipes
            .borrow()
            .iter()
            .any(|p| p.ends.iter().any(|e| e.host == self.id && e.link == link));
        if !open {
            return Err(Local::new("closed"));
        }
        if let Some((host, link)) = self.world.other(self.id, link) {
            self.world.push(
                host,
                LinkInput::Data {
                    link,
                    frames: vec![bytes],
                },
            );
        }
        Ok(())
    }

    fn buffered(&self, _link: LinkId) -> usize {
        0
    }

    fn close(&self, link: LinkId) {
        if let Some((host, far)) = self.world.other(self.id, link) {
            self.world.push(host, LinkInput::Closed { link: far });
        }
        self.world
            .pipes
            .borrow_mut()
            .retain(|p| !p.ends.iter().any(|e| e.host == self.id && e.link == link));
    }
}

impl Signal for SimHost {
    fn listen(&self, id: &str) -> impl Future<Output = Result<(), Local>> + 'static {
        let mut listening = self.world.listening.borrow_mut();
        let taken = listening.get(id).is_some_and(|host| *host != self.id);
        if !taken {
            listening.insert(id.to_string(), self.id);
        }
        async move {
            match taken {
                true => Err(Local::new("unavailable-id")),
                false => Ok(()),
            }
        }
    }

    fn unlisten(&self, id: &str) {
        let mut listening = self.world.listening.borrow_mut();
        if listening.get(id) == Some(&self.id) {
            listening.remove(id);
        }
    }
}

impl Vault for SimHost {
    fn current(&self) -> impl Future<Output = Result<u32, Local>> + 'static {
        let mut keys = self.keys.borrow_mut();
        let id = match keys.keys().next_back() {
            Some(id) => *id,
            None => {
                keys.insert(1, crate::host::Rng::bytes(&*self.rng));
                1
            }
        };
        async move { Ok(id) }
    }

    fn seal(
        &self,
        key_id: u32,
        nonce: [u8; 12],
        aad: Vec<u8>,
        plain: Vec<u8>,
    ) -> impl Future<Output = Result<Vec<u8>, Local>> + 'static {
        let key = self.keys.borrow().get(&key_id).copied();
        async move {
            let key = key.ok_or_else(|| Local::new("no such device key"))?;
            aead::seal(Aead::Aes256Gcm, &key, &nonce, &aad, &plain)
                .map_err(|_| Local::new("the device key did not seal"))
        }
    }

    fn open(
        &self,
        key_id: u32,
        nonce: [u8; 12],
        aad: Vec<u8>,
        sealed: Vec<u8>,
    ) -> impl Future<Output = Result<Option<Vec<u8>>, Local>> + 'static {
        let key = self.keys.borrow().get(&key_id).copied();
        async move {
            Ok(key.and_then(|key| aead::open(Aead::Aes256Gcm, &key, &nonce, &aad, &sealed).ok()))
        }
    }
}

impl Net for SimHost {}
impl Eval for SimHost {
    async fn run(&self, request: serde_json::Value) -> Result<serde_json::Value, Local> {
        self.rooms.borrow_mut().run(&request).map_err(Local::new)
    }
}
impl Media for SimHost {
    fn supported(&self) -> bool {
        false
    }
}

impl Host for SimHost {
    type Store = Memory;
    type Vault = SimHost;
    type Links = SimHost;
    type Signal = SimHost;
    type Net = SimHost;
    type Eval = SimHost;
    type Media = SimHost;
    type Clock = SimHost;
    type Timers = SimHost;
    type Rng = FixedRng;

    fn store(&self) -> &Memory {
        &self.store
    }
    fn vault(&self) -> &SimHost {
        self
    }
    fn links(&self) -> &SimHost {
        self
    }
    fn signal(&self) -> &SimHost {
        self
    }
    fn net(&self) -> &SimHost {
        self
    }
    fn eval(&self) -> &SimHost {
        self
    }
    fn media(&self) -> &SimHost {
        self
    }
    fn clock(&self) -> &SimHost {
        self
    }
    fn timers(&self) -> &SimHost {
        self
    }
    fn rng(&self) -> &FixedRng {
        &self.rng
    }
    fn spawn(&self, task: impl Future<Output = ()> + 'static) {
        self.world.spawned.borrow_mut().push(Box::pin(task));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::Rng;

    fn note(log: &Rc<RefCell<Vec<String>>>, what: impl Into<String>) {
        log.borrow_mut().push(what.into());
    }

    #[test]
    fn sleeps_end_in_order_with_the_clock_at_their_own_time() {
        let sim = Sim::new(1_000);
        let host = sim.host("a");
        let log = Rc::new(RefCell::new(Vec::new()));
        for ms in [300u64, 100, 200] {
            let (h, log) = (host.clone(), log.clone());
            host.spawn(async move {
                h.sleep(ms).await;
                note(&log, format!("{ms} at {}", h.now_ms()));
                h.sleep(ms).await;
                note(&log, format!("{ms} again at {}", h.now_ms()));
            });
        }
        sim.settle();
        assert!(log.borrow().is_empty());
        sim.advance(250);
        assert_eq!(
            *log.borrow(),
            ["100 at 1100", "200 at 1200", "100 again at 1200"]
        );
        assert_eq!((sim.now_ms(), host.elapsed_ms()), (1_250, 250));
        sim.advance(1_000);
        assert_eq!(
            log.borrow()[3..],
            ["300 at 1300", "200 again at 1400", "300 again at 1600"]
        );
    }

    #[test]
    fn a_task_can_spawn_another() {
        let sim = Sim::new(0);
        let host = sim.host("a");
        let log = Rc::new(RefCell::new(Vec::new()));
        let (h, l) = (host.clone(), log.clone());
        host.spawn(async move {
            let (inner, l2) = (h.clone(), l.clone());
            h.spawn(async move {
                inner.sleep(5).await;
                note(&l2, "inner");
            });
            note(&l, "outer");
        });
        sim.advance(5);
        assert_eq!(*log.borrow(), ["outer", "inner"]);
    }

    #[test]
    fn links_carry_frames_in_order_and_say_when_they_close() {
        let sim = Sim::new(0);
        let (a, b) = (sim.host("a"), sim.host("b"));
        let dialed = Rc::new(RefCell::new(None));
        let (ha, hb, out) = (a.clone(), b.clone(), dialed.clone());
        a.spawn(async move {
            assert_eq!(
                ha.dial("id-a", "id-b", Channel::Session).await,
                Err(Local::new("peer-unavailable"))
            );
            hb.listen("id-b").await.unwrap();
            assert_eq!(ha.listen("id-b").await, Err(Local::new("unavailable-id")));
            *out.borrow_mut() = Some(ha.dial("id-a", "id-b", Channel::Session).await.unwrap());
        });
        sim.settle();
        let near = dialed.borrow().expect("dialed");
        let opened = b.inputs();
        let [
            LinkInput::Opened {
                link: far,
                peer,
                channel,
            },
        ] = &opened[..]
        else {
            panic!("{opened:?}")
        };
        assert_eq!((peer.as_str(), *channel), ("id-a", Channel::Session));
        a.send(near, vec![1]).unwrap();
        a.send(near, vec![2, 3]).unwrap();
        b.send(*far, vec![4]).unwrap();
        assert_eq!(
            b.inputs(),
            [
                LinkInput::Data {
                    link: *far,
                    frames: vec![vec![1]]
                },
                LinkInput::Data {
                    link: *far,
                    frames: vec![vec![2, 3]]
                },
            ]
        );
        assert_eq!(
            a.inputs(),
            [LinkInput::Data {
                link: near,
                frames: vec![vec![4]]
            }]
        );
        b.close(*far);
        assert_eq!(a.inputs(), [LinkInput::Closed { link: near }]);
        assert_eq!(b.send(*far, vec![5]), Err(Local::new("closed")));
    }

    #[test]
    fn a_cut_link_loses_what_is_sent_and_stays_silent() {
        let sim = Sim::new(0);
        let (a, b) = (sim.host("a"), sim.host("b"));
        let dialed = Rc::new(RefCell::new(None));
        let (ha, hb, out) = (a.clone(), b.clone(), dialed.clone());
        a.spawn(async move {
            hb.listen("id-b").await.unwrap();
            *out.borrow_mut() = Some(ha.dial("id-a", "id-b", Channel::Bulk).await.unwrap());
        });
        sim.settle();
        let near = dialed.borrow().expect("dialed");
        b.inputs();
        sim.cut(&a, near);
        a.send(near, vec![1]).unwrap();
        a.close(near);
        assert!(b.inputs().is_empty());
    }

    #[test]
    fn the_vault_opens_what_it_sealed_and_nothing_else() {
        let sim = Sim::new(0);
        let host = sim.host("a");
        let done = Rc::new(Cell::new(false));
        let (h, d) = (host.clone(), done.clone());
        host.spawn(async move {
            let id = h.current().await.unwrap();
            assert_eq!(h.current().await.unwrap(), id);
            let sealed = h
                .seal(id, [7; 12], b"aad".to_vec(), b"plain".to_vec())
                .await
                .unwrap();
            assert_eq!(sealed.len(), 5 + 16);
            let open = |aad: &[u8], key: u32| h.open(key, [7; 12], aad.to_vec(), sealed.clone());
            assert_eq!(open(b"aad", id).await.unwrap(), Some(b"plain".to_vec()));
            assert_eq!(open(b"other", id).await.unwrap(), None);
            assert_eq!(open(b"aad", id + 1).await.unwrap(), None);
            assert!(h.seal(id + 1, [7; 12], vec![], vec![]).await.is_err());
            d.set(true);
        });
        sim.settle();
        assert!(done.get());
    }

    #[test]
    fn each_host_draws_its_own_fixed_bytes() {
        let sim = Sim::new(0);
        let (a, b) = (sim.host("a"), sim.host("b"));
        let first: [u8; 8] = a.rng().bytes();
        assert_ne!(first, b.rng().bytes::<8>());
        assert_eq!(first, Sim::new(9).host("a").rng().bytes::<8>());
        assert_eq!(a.drawn(), [first.to_vec()]);
    }
}
