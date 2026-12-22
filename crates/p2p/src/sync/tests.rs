use super::heads::{Announce, Frontier, Heads, Received};
use super::{Events, Limits, Link, gossip};
use crate::host::{Channel, Clock, Host, LinkInput, Links, Signal};
use crate::proto::bytes::b64u;
use crate::sim::{Sim, SimHost};

fn link() -> Link {
    Link::new(Limits {
        requests: 2,
        response_bytes: 1024,
        want_limit: 4,
        get_ids: 3,
        from_max: 4,
        heads_max: 8,
        heads_answer_ms: 1000.0,
        horizon: 5,
        pull_links: 2,
        ranges_heads: 3,
        push_events: 2,
        push_bytes: 100,
        push_queue_events: 3,
        push_queue_bytes: 200,
    })
}

fn ids(n: usize) -> Vec<String> {
    (0..n)
        .map(|i| b64u(&rchat_crypto::hash::sha256(i.to_string().as_bytes())))
        .collect()
}

fn frontier(n: usize) -> Frontier {
    Frontier {
        heads: ids(n),
        state: ids(2),
    }
}

fn messages(host: &SimHost) -> Vec<Heads> {
    host.inputs()
        .into_iter()
        .map(|e| {
            let LinkInput::Data { frames, .. } = e else {
                panic!("expected data")
            };
            serde_json::from_slice(&frames[0]).unwrap()
        })
        .collect()
}

#[test]
fn five_identities_recover_after_lost_and_reordered_announcements() {
    let sim = Sim::new(42_000);
    let hosts: Vec<_> = (0..5).map(|i| sim.host(&i.to_string())).collect();
    for (i, pair) in hosts.windows(2).enumerate() {
        let (a, b) = (pair[0].clone(), pair[1].clone());
        hosts[i].spawn(async move {
            let (from, to) = (i.to_string(), (i + 1).to_string());
            b.listen(&to).await.unwrap();
            let near = a.dial(&from, &to, Channel::Session).await.unwrap();
            let LinkInput::Opened { link: far, .. } = b.inputs().remove(0) else {
                panic!("no link")
            };
            let (mut out, mut recv) = (link(), link());
            let now = a.now_ms() as f64;
            let options = || Announce {
                state: true,
                rs: true,
                ..Default::default()
            };
            let hello = recv.heads.announce(Frontier::default(), 8, options());
            assert_eq!(out.receive(hello, now), Received::Current);
            for n in 3..=6 {
                let msg = out.heads.announce(frontier(n), 8, options());
                a.send(near, serde_json::to_vec(&msg).unwrap()).unwrap();
            }
            let mut incoming = messages(&b);
            assert_eq!(recv.receive(incoming.remove(0), now), Received::Current);
            // The first delta is lost. Deliver the third before the second.
            let lost = incoming.remove(0);
            assert_eq!(lost.ha.len(), 1);
            for delta in incoming.into_iter().rev() {
                assert_eq!(recv.receive(delta, now), Received::Ask);
                assert_eq!(recv.heads.peer, frontier(3));
            }
            let ask = recv.heads.announce(
                Frontier::default(),
                8,
                Announce {
                    ask: true,
                    ..options()
                },
            );
            b.send(far, serde_json::to_vec(&ask).unwrap()).unwrap();
            let ask = messages(&a).remove(0);
            assert_eq!(out.receive(ask.clone(), now), Received::Answer);
            assert_eq!(out.receive(ask, now + 10.0), Received::Current);
            let full = out.heads.announce(
                frontier(6),
                8,
                Announce {
                    whole: true,
                    ..options()
                },
            );
            assert!(full.heads.is_some());
            a.send(near, serde_json::to_vec(&full).unwrap()).unwrap();
            assert_eq!(recv.receive(messages(&b).remove(0), now), Received::Current);
            assert_eq!(recv.heads.peer, frontier(6));

            let ticket = recv
                .begin(recv.heads.peer.heads[3..].to_vec(), false, 0)
                .unwrap();
            let want = recv.want(ticket.rid, ids(3), vec![]).unwrap();
            assert_eq!(want.from, ids(6)[3..]);
            assert_eq!(
                recv.events(ticket.rid, 3, 80, false, false),
                Events::History
            );
            recv.pulls.finish(ticket.rid, Some(3));
            assert!(!recv.pulls.pulling());
        });
        sim.advance(500);
    }
}

#[test]
fn a_filter_miss_retries_exactly_and_releases_credit_only_after_the_write() {
    let mut l = link();
    l.heads.hf = true;
    let root = ids(1);
    let first = l.begin(root.clone(), false, 0).unwrap().rid;
    let want = l.want(first, ids(6), vec![]).unwrap();
    assert_eq!(want.have.len(), 1);
    l.heads.peer = frontier(6);
    let expanded = l
        .expand(root.clone(), vec![], want.hf.as_ref().unwrap(), false)
        .unwrap();
    assert_eq!(expanded, ids(6)[1..]);
    assert_eq!(l.events(first, 5, 20, false, false), Events::Unentitled);
    assert_eq!(l.events(first, 4, 6000, false, false), Events::Volume);
    assert_eq!(l.events(first, 4, 600, false, false), Events::History);
    assert_eq!(l.events(first, 4, 600, false, false), Events::Unentitled);
    assert!(l.begin(root.clone(), false, 0).is_none());
    l.pulls.finish(first, Some(0));
    assert_eq!(l.pulls.pulled, 0);
    let next = l.begin(root.clone(), false, 0).unwrap().rid;
    let want = l.want(next, ids(6), vec![]).unwrap();
    assert!(want.hf.is_none());
    assert_eq!(want.have, ids(4));
    assert_eq!(l.events(next, 0, 2, false, false), Events::History);
    l.pulls.finish(next, Some(0));
    assert!(l.begin(root.clone(), false, 0).is_none());
    l.pulls.later.insert(root[0].clone());
    l.pulls.retry(Some(root.clone()));
    assert!(l.begin(root, false, 0).is_some());
}

#[test]
fn state_and_history_have_separate_pacing_and_horizons() {
    let mut l = link();
    let id = ids(1);
    let rid = l.begin(id.clone(), false, 0).unwrap().rid;
    assert_eq!(l.events(rid, 4, 60, true, false), Events::History);
    l.pulls.finish(rid, Some(4));
    let rid = l.begin(id.clone(), false, 0).unwrap().rid;
    assert_eq!(l.want(rid, vec![], vec![]).unwrap().limit, 1);
    assert_eq!(l.events(rid, 1, 25, true, false), Events::History);
    l.pulls.finish(rid, Some(1));
    assert!(l.at_horizon());
    assert!(l.begin(id.clone(), false, 0).is_none());
    assert!(l.begin(id.clone(), true, 2).is_none());
    let state = l.begin(id, true, 1).unwrap().rid;
    let w = l.want(state, ids(2), ids(4)).unwrap();
    assert_eq!(w.have.len(), 4);
    assert_eq!(w.limit, 4);
    assert!(w.state);
    assert_eq!(l.events(state, 4, 901, false, false), Events::State);
    l.pulls.finish(state, Some(4));
    assert_eq!(l.pulls.pulled, 5);
}

#[test]
fn questions_and_gets_share_request_ids_with_one_range_in_flight() {
    let (mut a, mut b) = (link(), link());
    a.heads.rs = true;
    assert!(a.reconcile(0.0, 10));
    assert!(a.start(0.0, ids(126)));
    let mut last = 0;
    while let Some((rid, q)) = a.question() {
        assert!(a.question().is_none());
        let mine = (!b.ranges.fresh(0.0)).then(|| ids(135));
        let answer = b.ranges.answer(0.0, mine, &q).unwrap();
        assert!(!a.ranges.take(rid + 1, &answer));
        assert!(a.ranges.take(rid, &answer));
        assert!(!a.ranges.take(rid, &answer));
        last = rid;
    }
    assert!(!a.reconcile(30_000.0, 10));
    assert!(a.reconcile(30_001.0, 10));
    let mut found = Vec::new();
    while let Some(get) = a.fetch_need(vec![]) {
        assert!(get.rid > last);
        assert_eq!(get.ids.len(), 3);
        assert!(a.fetch_need(vec![]).is_none());
        found.extend(get.ids);
        assert_eq!(a.events(get.rid, 3, 250, false, false), Events::History);
        a.pulls.finish(get.rid, Some(3));
        last = get.rid;
    }
    let mut missing = ids(135).split_off(126);
    missing.sort();
    assert_eq!(found, missing);
}

#[test]
fn serving_push_and_checkpoint_credits_are_independent() {
    let mut l = link();
    assert!(l.serve() && l.serve() && !l.serve());
    l.served();
    assert!(l.serve());
    assert!(l.push("first".into(), 120));
    assert!(!l.push("second".into(), 10));
    l.ack(&["unrelated".to_owned()]);
    assert_eq!(l.in_flight.len(), 1);
    l.ack(&["first".to_owned()]);
    assert!(l.push("second".into(), 10));
    assert!(l.push("third".into(), 90));
    assert!(!l.push("fourth".into(), 1));
    assert!(l.enqueue(150) && !l.enqueue(51) && l.enqueue(50));
    l.processed(150);
    assert!(l.enqueue(1) && l.enqueue(1) && !l.enqueue(1));
    assert!(!l.checkpoint.late());
    l.checkpoint.ask(3);
    assert_eq!(l.checkpoint.at, Some(3));
    l.checkpoint.at = None;
    assert!(l.checkpoint.late());
    assert!(l.checkpoint.serve(1) && l.checkpoint.serve(1) && !l.checkpoint.serve(1));
}

#[test]
fn dials_count_towards_the_budget_and_relays_are_per_session_and_one_hop() {
    let mut g = gossip::Overlay::new(gossip::Limits {
        prefer_ms: 100.0,
        prefer_max: 1,
        ask_ms: 500.0,
        busy_ms: 1000.0,
        typing_ms: 5000.0,
        typing_relay_ms: 1000.0,
        typing_per_sec: 1,
    });
    g.prefer("r", "new".into(), 0.0);
    let room = g.room("r");
    room.outgoing("out", true);
    room.ask("pending".into(), 100.0);
    assert_eq!(room.need(50.0, 8, 4, 2, 1), 1);
    assert_eq!(room.need(100.0, 8, 4, 2, 1), 2);
    assert!(room.keeps("new", 0.0, false, 100.0));
    assert!(room.keeps("needed", 0.0, true, 100.0));
    assert!(!room.keeps("needed", 100.0, true, 100.0));
    let links = vec![
        ("out".into(), false),
        ("new".into(), true),
        ("in".into(), false),
    ];
    assert_eq!(
        room.victims(&["in".into(), "out".into()], &links, 3),
        [2, 0]
    );
    assert!(g.allow(1, 500.0, true));
    assert!(!g.allow(1, 600.0, true));
    assert!(g.allow(1, 700.0, false));
    assert!(g.allow(2, 800.0, true));
    assert!(g.allow(1, 1000.0, true));
    assert!(!g.relay("typing", 0.0, true, true, false));
    assert!(g.relay("typing", 0.0, true, true, true));
    assert!(!g.relay("typing", 999.0, true, false, true));
    assert!(g.relay("typing", 1000.0, true, false, true));
    assert!(g.relay("typing", 1100.0, false, true, true));
    assert!(!g.relay("typing", 1200.0, false, true, true));
}

#[test]
fn bulk_history_shares_credits_and_only_raises_its_own_limits() {
    let mut l = link();
    l.limits.requests = 4;
    let bulk = l.begin_bulk(ids(1), 5_000).unwrap();
    let want = l.want(bulk.rid, vec![], vec![]).unwrap();
    assert!(want.bulk);
    assert_eq!(want.limit, 2_000);
    assert!(l.begin_bulk(ids(1), 1).is_none());
    let gets: Vec<_> = ids(3)
        .into_iter()
        .map(|id| l.get(vec![id]).unwrap())
        .collect();
    assert!(l.get(vec!["extra".into()]).is_none());
    assert_eq!(l.events(gets[0].rid, 1, 6000, false, false), Events::Volume);
    assert_eq!(
        l.events(bulk.rid, 2001, 123, false, false),
        Events::Unentitled
    );
    assert_eq!(
        l.events(bulk.rid, 2000, 960 * 1024 + 1, false, false),
        Events::Volume
    );
    assert_eq!(
        l.events(bulk.rid, 2000, 960 * 1024, false, false),
        Events::History
    );
    assert!(l.get(vec!["extra".into()]).is_none());
    l.pulls.finish(bulk.rid, Some(2000));
    assert!(l.get(vec!["extra".into()]).is_some());
}
