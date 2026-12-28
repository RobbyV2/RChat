use super::*;
use rchat_p2p::{
    host::{Channel, Rng},
    proto::keys::{self, KeyPair},
};
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Rc,
};
use tokio::time::advance;

#[derive(Clone, Default)]
struct TestLinks {
    frames: Rc<RefCell<VecDeque<Vec<u8>>>>,
    closed: Rc<Cell<bool>>,
}

impl Links for TestLinks {
    fn dial(
        &self,
        _: &str,
        _: &str,
        _: Channel,
    ) -> impl Future<Output = Result<LinkId, Local>> + 'static {
        std::future::ready(Err(Local::new("unexpected dial")))
    }
    fn send(&self, _: LinkId, data: Vec<u8>) -> Result<(), Local> {
        if self.closed.get() {
            return Err(Local::new("closed"));
        }
        self.frames.borrow_mut().push_back(data);
        Ok(())
    }
    fn buffered(&self, _: LinkId) -> usize {
        self.frames.borrow().iter().map(Vec::len).sum()
    }
    fn close(&self, _: LinkId) {
        self.closed.set(true)
    }
}

fn me(seed: u8) -> Me {
    let ik = KeyPair::from_seed([seed; 32]);
    let dk = KeyPair::from_seed([seed + 1; 32]);
    Me {
        peer: keys::peer_id(&dk.pk),
        cert: keys::sign_cert(&ik, &dk.pk, 1, "test").unwrap(),
        hybrid: Some((keys::upgrade_statement(&ik.sk), keys::sign_hcert(&ik, &dk))),
        dk,
    }
}

type TestSession = Session<TestLinks>;
fn pair() -> (TestSession, TestSession) {
    let a = me(2);
    let b = me(4);
    let other = a.peer.clone();
    let start = |role, me, peer: &str| {
        Session::start(
            TestLinks::default(),
            LinkId(0),
            role,
            me,
            peer,
            2,
            limits::registry().local([]),
        )
        .unwrap()
    };
    (
        start(Role::Initiator, a, &b.peer),
        start(Role::Responder, b, &other),
    )
}

async fn deliver(from: &TestSession, to: &mut TestSession) -> Option<Incoming> {
    let mut last = None;
    loop {
        let Some(frame) = from.links.frames.borrow_mut().pop_front() else {
            break;
        };
        let message = to
            .receive(&frame, |_, version| {
                assert_eq!(version, 2);
                Some(json!({"t":"hello","v":1,"rel":"mutual","certs":[],"revs":[]}))
            })
            .await
            .unwrap();
        if message.is_some() {
            last = message;
        }
    }
    last
}

async fn connected() -> (TestSession, TestSession) {
    let (mut a, mut b) = pair();
    deliver(&a, &mut b).await;
    deliver(&b, &mut a).await;
    let Some(Incoming::Hello { checked, .. }) = deliver(&a, &mut b).await else {
        panic!("missing hello")
    };
    assert_eq!(checked["rel"], "mutual");
    assert!(matches!(
        deliver(&b, &mut a).await,
        Some(Incoming::Hello { .. })
    ));
    assert!(a.bulk_keys(0).is_none());
    assert!(a.send(&json!({"t":"push"})).is_err());
    a.accept_hello().unwrap();
    b.accept_hello().unwrap();
    (a, b)
}

#[tokio::test]
async fn a_hybrid_session_reassembles_messages_and_rotates_its_bulk_keys() {
    let (mut a, mut b) = connected().await;
    assert_eq!(a.bulk_keys(0).unwrap().0, b.bulk_keys(0).unwrap().1);
    a.rekey().unwrap();
    deliver(&a, &mut b).await;
    deliver(&b, &mut a).await;
    deliver(&a, &mut b).await;
    assert_eq!(a.epoch(), Some(1));
    assert_eq!(a.bulk_keys(1).unwrap().0, b.bulk_keys(1).unwrap().1);
    assert_ne!(a.bulk_keys(1), a.bulk_keys(0));
    assert!(a.format() == Format::Protobuf && b.format() == Format::Protobuf);
    let msg = json!({"t":"push","room":"room","ev":{"ev":{"v":1},"c":{"body":"x".repeat(70000)},"sig":b64u(&[3;64])}});
    a.send(&msg).unwrap();
    assert!(a.links.frames.borrow().len() > 1);
    assert!(matches!(deliver(&a,&mut b).await,Some(Incoming::Message(m)) if m==msg));
    b.send(&json!({"t":"ack","room":"room","ids":[]})).unwrap();
    assert!(matches!(deliver(&b,&mut a).await,Some(Incoming::Message(m)) if m["t"]=="ack"));
}

#[tokio::test]
async fn refusal_closes_before_our_hello_or_application_data() {
    let (mut a, mut b) = pair();
    deliver(&a, &mut b).await;
    let frame = b.links.frames.borrow_mut().pop_front().unwrap();
    assert!(a.receive(&frame, |_, _| None).await.is_err());
    assert!(a.links.closed.get());
    assert!(a.links.frames.borrow().is_empty());
    assert!(a.remote().is_none());
}

#[tokio::test(start_paused = true)]
async fn watchdog_covers_handshake_open_session_and_rekey() {
    let (mut a, _) = pair();
    advance(Duration::from_secs(11)).await;
    assert!(a.tick().is_err());
    assert!(a.wake().is_none());
    let (mut a, mut b) = connected().await;
    advance(Duration::from_secs(21)).await;
    a.tick().unwrap();
    assert_eq!(a.links.frames.borrow().len(), 1);
    deliver(&a, &mut b).await;
    assert_eq!(b.links.frames.borrow().len(), 2);
    deliver(&b, &mut a).await;
    a.rekey().unwrap();
    advance(Duration::from_secs(11)).await;
    assert!(a.tick().is_err());
    assert!(a.links.closed.get());
    advance(Duration::from_secs(60)).await;
    assert!(b.tick().is_err());
}

#[tokio::test]
async fn a_paused_file_rechecks_access_before_the_next_frame() {
    use rchat_p2p::files::bulk::{self, Incoming};
    let (client, server) = connected().await;
    let dir = tempfile::tempdir().unwrap();
    let storage = crate::IdentityStorage::create(dir.path().join("identity"))
        .await
        .unwrap();
    let file = storage.stage_file(vec![0x71; 1024 * 1024]).await.unwrap();
    let allowed = |h: &str| (h == file.root()).then_some(&file);
    assert!(server.holder(LinkId(1), "another-peer").is_err());
    let mut holder = server.holder(LinkId(1), &me(2).peer).unwrap();
    let mut bulk = bulk::Link::new(true, SystemRng.bytes());
    let start = bulk.start(0).unwrap();
    holder
        .receive(&server, &start, &storage, allowed)
        .await
        .unwrap();
    let pop = || server.links.frames.borrow_mut().pop_front();
    let epoch = bulk.handshake(&pop().unwrap()).unwrap();
    let (send, recv) = client.bulk_keys(epoch).unwrap();
    bulk.install(&send, &recv).unwrap();
    let get = json!({"t":"blob_get","h":file.root(),"block":0});
    for frame in bulk
        .message(&client.format().encode(&get).unwrap())
        .unwrap()
    {
        holder
            .receive(&server, &frame, &storage, allowed)
            .await
            .unwrap();
    }
    let mut received = 0;
    while let Some(frame) = pop() {
        let Incoming::Block {
            hash,
            index,
            offset,
            bytes,
        } = bulk.receive(&frame)
        else {
            panic!("expected block")
        };
        assert_eq!(hash, file.root());
        assert_eq!(index, 0);
        assert_eq!(offset as usize, received);
        assert!(bytes.iter().all(|&byte| byte == 0x71));
        received += bytes.len();
    }
    assert!(received > 0 && received < file.size() as usize);
    holder.pump(&server, &storage, |_| None).await.unwrap();
    let Incoming::Message(reply) = bulk.receive(&pop().unwrap()) else {
        panic!("expected refusal")
    };
    assert_eq!(
        client.format().decode(&reply).unwrap().unwrap()["t"],
        "blob_no"
    );
    holder.pump(&server, &storage, allowed).await.unwrap();
    assert!(pop().is_none());
}
