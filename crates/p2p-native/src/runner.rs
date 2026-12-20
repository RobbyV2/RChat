//! Each identity lives on its own current-thread runtime. A caller sends a factory to that
//! thread. Only the final result crosses back, so core futures and spawned tasks can use Rc.
use crate::{EvalPool, FileVault, IdentityStorage, RedbStore, local};
use rchat_p2p::{
    host::{Clock, Host, Links, Local, Media, Net, Signal, Timers},
    proto::{limits, rng::SystemRng},
};
use std::{
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{runtime::Builder, sync::oneshot, task::LocalSet, time::Instant};

/// Dropping the caller's future cancels the identity and its local tasks.
pub async fn run_identity<T, F>(start: impl FnOnce() -> F + Send + 'static) -> Result<T, Local>
where
    F: Future<Output = Result<T, Local>> + 'static,
    T: Send + 'static,
{
    let (mut tx, rx) = oneshot::channel();
    thread::Builder::new()
        .name("p2p-identity".into())
        .spawn(move || {
            let runtime = match Builder::new_current_thread().enable_all().build() {
                Ok(runtime) => runtime,
                Err(e) => {
                    let _ = tx.send(Err(local(e)));
                    return;
                }
            };
            let result = LocalSet::new().block_on(&runtime, async {
                tokio::select! {
                    biased;
                    _ = tx.closed() => None,
                    result = async { start().await } => Some(result),
                }
            });
            drop(runtime);
            if let Some(result) = result {
                let _ = tx.send(result);
            }
        })
        .map_err(local)?;
    rx.await
        .map_err(|_| Local::new("P2P identity thread stopped"))?
}

/// Both the PeerJS client and the bridge pipe provide the same transport interface.
pub struct NativeHost<T, N> {
    storage: IdentityStorage,
    transport: T,
    net: N,
    eval: EvalPool,
    start: Instant,
    rng: SystemRng,
}

impl<T, N> NativeHost<T, N> {
    pub fn new(
        storage: IdentityStorage,
        transport: T,
        net: N,
        limits: &limits::Local,
    ) -> Result<Self, Local> {
        Ok(Self {
            storage,
            transport,
            net,
            eval: EvalPool::new(limits)?,
            start: Instant::now(),
            rng: SystemRng,
        })
    }
    pub fn storage(&self) -> &IdentityStorage {
        &self.storage
    }
}

impl<T, N> Media for NativeHost<T, N> {
    fn supported(&self) -> bool {
        false
    }
}

impl<T, N> Timers for NativeHost<T, N> {
    fn sleep(&self, ms: u64) -> impl Future<Output = ()> + 'static {
        tokio::time::sleep(Duration::from_millis(ms))
    }
}

impl<T, N> Clock for NativeHost<T, N> {
    fn now_ms(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64
    }
    fn elapsed_ms(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }
}

impl<T: Links + Signal + 'static, N: Net + 'static> Host for NativeHost<T, N> {
    type Store = RedbStore;
    type Vault = FileVault;
    type Links = T;
    type Signal = T;
    type Net = N;
    type Eval = EvalPool;
    type Media = Self;
    type Clock = Self;
    type Timers = Self;
    type Rng = SystemRng;

    fn store(&self) -> &Self::Store {
        &self.storage.store
    }
    fn vault(&self) -> &Self::Vault {
        &self.storage.vault
    }
    fn links(&self) -> &T {
        &self.transport
    }
    fn signal(&self) -> &T {
        &self.transport
    }
    fn net(&self) -> &N {
        &self.net
    }
    fn eval(&self) -> &EvalPool {
        &self.eval
    }
    fn media(&self) -> &Self {
        self
    }
    fn clock(&self) -> &Self {
        self
    }
    fn timers(&self) -> &Self {
        self
    }
    fn rng(&self) -> &SystemRng {
        &self.rng
    }
    fn spawn(&self, task: impl Future<Output = ()> + 'static) {
        tokio::task::spawn_local(task);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rchat_p2p::{
        host::{Channel, Eval, LinkInput, Store},
        sim::Sim,
        store::{Key, Record, Table, Write, sealed},
    };
    use serde_json::json;
    use std::rc::Rc;
    use tempfile::tempdir;

    #[tokio::test]
    async fn local_identity_uses_real_storage_and_simulated_links_on_one_thread() {
        let dir = tempdir().unwrap();
        let slot = dir.path().join("alice");
        let open = slot.clone();
        let caller = thread::current().id();
        run_identity(move || async move {
            let core = thread::current().id();
            assert_ne!(core, caller);
            let sim = Sim::new(0);
            let a = sim.host("alice");
            let b = sim.host("bob");
            let storage = IdentityStorage::create(slot).await?;
            let limits = limits::registry().local([("acl.workers", 1.)]);
            let host = Rc::new(NativeHost::new(storage, a.clone(), a, &limits)?);
            assert!(!host.media().supported());
            host.signal().listen("alice").await?;
            b.listen("bob").await?;
            let (send, done) = oneshot::channel();
            let child = host.clone();
            host.spawn(async move {
                let id = child
                    .links()
                    .dial("alice", "bob", Channel::Session)
                    .await
                    .unwrap();
                child.links().send(id, vec![1, 2]).unwrap();
                let bytes = sealed::seal(child.vault(), child.rng(), "meta", "saved", "", vec![5])
                    .await
                    .unwrap();
                let row = Record::new(Table::Meta, Key::text("saved"), json!(bytes)).unwrap();
                child.store().write(vec![Write::Put(row)]).await.unwrap();
                child
                    .eval()
                    .run(json!({"op":"load","room":"r","acl":[]}))
                    .await
                    .unwrap();
                send.send(thread::current().id()).unwrap();
            });
            assert_eq!(done.await.unwrap(), core);
            assert!(matches!(b.inputs().as_slice(), [
                LinkInput::Opened {peer, channel: Channel::Session, ..},
                LinkInput::Data {frames, ..}
            ] if peer == "alice" && frames == &[vec![1,2]]));
            Ok(())
        })
        .await
        .unwrap();
        let data = IdentityStorage::open(open).await.unwrap();
        let row = data
            .store
            .read((Table::Meta, Key::text("saved")))
            .await
            .unwrap()
            .unwrap();
        let wire: Vec<u8> = serde_json::from_value(row.value().clone()).unwrap();
        assert_eq!(
            sealed::open(&data.vault, "meta", "saved", "", &wire)
                .await
                .unwrap(),
            Some(vec![5])
        );
    }

    #[tokio::test(start_paused = true)]
    async fn elapsed_and_sleeps_use_the_same_tokio_clock() {
        let dir = tempdir().unwrap();
        let data = IdentityStorage::create(dir.path().join("slot"))
            .await
            .unwrap();
        let host = NativeHost::new(data, (), (), &limits::registry().local([])).unwrap();
        assert!(host.now_ms() > 0);
        let start = host.elapsed_ms();
        host.sleep(20_000).await;
        assert!((20_000..=20_001).contains(&(host.elapsed_ms() - start)));
    }

    #[tokio::test]
    async fn dropping_the_caller_releases_pending_local_tasks() {
        let (ready, started) = oneshot::channel();
        let (held, released) = oneshot::channel::<()>();
        let caller = tokio::spawn(run_identity(move || async move {
            tokio::task::spawn_local(async move {
                ready.send(()).unwrap();
                std::future::pending::<()>().await;
                drop(held);
            });
            std::future::pending::<Result<(), Local>>().await
        }));
        started.await.unwrap();
        caller.abort();
        assert!(
            tokio::time::timeout(Duration::from_secs(5), released)
                .await
                .unwrap()
                .is_err()
        );
    }
}
