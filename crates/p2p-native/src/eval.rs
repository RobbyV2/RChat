//! Each thread owns its rooms for their entire lifetime. No Rc or borrowed engine state
//! crosses threads. Bounded queues keep a restore from flooding the identity's executor.
use crate::local;
use rchat_p2p::{
    acl::{js, limits::EvalLimits, room_host::Rooms},
    host::{Eval, Local},
    proto::limits,
};
use serde_json::Value;
use std::{
    hash::{BuildHasher, RandomState},
    thread,
};
use tokio::sync::{RwLock, mpsc, oneshot};

type Job = Box<dyn FnOnce(&mut Rooms) + Send>;

pub struct EvalPool {
    workers: Vec<mpsc::Sender<Job>>,
    assignment: RandomState,
    order: RwLock<()>,
}

impl EvalPool {
    pub fn new(limits: &limits::Local) -> Result<Self, Local> {
        let limits = EvalLimits::of(limits);
        let mut workers = Vec::new();
        for index in 0..limits.acl.workers {
            let (tx, mut rx) = mpsc::channel::<Job>(32);
            thread::Builder::new()
                .name(format!("p2p-acl-{index}"))
                .spawn(move || {
                    let mut rooms = Rooms::default();
                    rooms.set_local(limits);
                    while let Some(job) = rx.blocking_recv() {
                        job(&mut rooms);
                    }
                })
                .map_err(local)?;
            workers.push(tx);
        }
        Ok(Self {
            workers,
            assignment: RandomState::new(),
            order: RwLock::new(()),
        })
    }

    fn worker(&self, room: &str) -> usize {
        self.assignment.hash_one(room) as usize % self.workers.len()
    }

    async fn request<T: Send + 'static>(
        &self,
        index: usize,
        run: impl FnOnce(&mut Rooms) -> Result<T, Local> + Send + 'static,
    ) -> Result<T, Local> {
        let (tx, rx) = oneshot::channel();
        let stopped = || Local::new("P2P evaluator stopped");
        self.workers[index]
            .send(Box::new(move |rooms| {
                let _ = tx.send(run(rooms));
            }))
            .await
            .map_err(|_| stopped())?;
        rx.await.map_err(|_| stopped())?
    }

    /// Compute the widget projection in the same worker as the ACL state.
    #[cfg(feature = "widget-bridge")]
    pub async fn bridge_view(
        &self,
        room: &str,
        me: &str,
        limits: limits::Local,
    ) -> Result<Option<rchat_p2p::bridge::View>, Local> {
        let _guard = self.order.read().await;
        let room = room.to_owned();
        let me = me.to_owned();
        self.request(self.worker(&room), move |rooms| {
            Ok(rooms
                .rooms
                .get_mut(&*room)
                .and_then(|room| rchat_p2p::bridge::View::evaluated(room, &me, &limits)))
        })
        .await
    }

    /// When an upgrade moves a room to a different worker, first ask its predecessor
    /// for the actions left behind, then evaluate those actions in the new room.
    async fn reapply(&self, source: usize, target: usize, request: Value) -> Result<Value, Local> {
        let _guard = self.order.write().await;
        let old = request.clone();
        let outside = self
            .request(source, move |rooms| {
                let from = &old["from"];
                let Some(previous) = from["room"].as_str().and_then(|id| rooms.rooms.get(id))
                else {
                    return Ok(vec![]);
                };
                let Some(up) = from["up"].as_str() else {
                    return Ok(vec![]);
                };
                let me = old["me"]
                    .as_str()
                    .ok_or_else(|| Local::new("request field me"))?;
                let exclude: Vec<_> = old["exclude"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|s| s.as_str().map(js::id))
                    .collect();
                Ok(previous.outside(me, up, &exclude))
            })
            .await?;
        self.request(target, move |rooms| {
            let mut reply = rooms.run(&request).map_err(Local::new)?;
            if let (Some(own), Some(current), Some(me)) = (
                reply.as_array_mut(),
                request["room"].as_str().and_then(|id| rooms.rooms.get(id)),
                request["me"].as_str(),
            ) {
                own.extend(current.admissible(me, &outside));
            }
            Ok(reply)
        })
        .await
    }
}

impl Eval for EvalPool {
    async fn run(&self, request: Value) -> Result<Value, Local> {
        if request["op"] == "local" {
            let _guard = self.order.write().await;
            for worker in 0..self.workers.len() {
                let local = request.clone();
                self.request(worker, move |rooms| rooms.run(&local).map_err(Local::new))
                    .await?;
            }
            return Ok(Value::Null);
        }
        let target = self.worker(request["room"].as_str().unwrap_or_default());
        if request["op"] == "reapply"
            && let Some(previous) = request["from"]["room"].as_str()
            && self.worker(previous) != target
        {
            return self.reapply(self.worker(previous), target, request).await;
        }
        let _guard = self.order.read().await;
        self.request(target, move |rooms| rooms.run(&request).map_err(Local::new))
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rchat_p2p::sim::Sim;
    use serde_json::json;

    #[tokio::test]
    async fn recorded_browser_requests_match_the_simulator_across_workers() {
        let file: Value =
            serde_json::from_str(include_str!("../../../assets/p2p/rooms.json")).unwrap();
        let limits = limits::registry().local([("acl.workers", 2.)]);
        for session in file["sessions"].as_array().unwrap() {
            let pool = EvalPool::new(&limits).unwrap();
            let sim = Sim::new(0).host("reference");
            for pair in session["requests"].as_array().unwrap() {
                let request = &pair[0];
                let want = sim.run(request.clone()).await.unwrap();
                let got = pool.run(request.clone()).await.unwrap();
                assert_eq!(got, want, "{} {}", session["suite"], request["op"]);
            }
        }
    }

    #[tokio::test]
    async fn workers_are_distinct_keep_rooms_and_receive_local_limits() {
        let limits = limits::registry().local([("acl.workers", 2.)]);
        let pool = EvalPool::new(&limits).unwrap();
        let mut threads = vec![thread::current().id()];
        pool.run(json!({"op":"local","local":{"acl":{"workers":3}}}))
            .await
            .unwrap();
        for worker in 0..2 {
            let thread = pool
                .request(worker, |rooms| {
                    assert_eq!(rooms.opts.local.unwrap().acl.workers, 3);
                    Ok(thread::current().id())
                })
                .await
                .unwrap();
            assert!(!threads.contains(&thread));
            threads.push(thread);
        }
        assert!(pool.run(json!({"op":"bad"})).await.is_err());
        pool.run(json!({"op":"load","room":"a","acl":[]}))
            .await
            .unwrap();
        let sets = json!({"op":"sets","room":"a"});
        assert!(pool.run(sets.clone()).await.unwrap().is_object());
        pool.run(json!({"op":"drop","room":"a"})).await.unwrap();
        assert!(pool.run(sets).await.unwrap().is_null());
    }
}
