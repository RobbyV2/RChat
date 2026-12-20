use super::*;
use dag::{Arrival, Frontier, Head, Insertion, Walk};
use serde_json::json;
use std::collections::BTreeSet;

#[test]
fn late_parent_cannot_become_a_head_and_backfill_keeps_the_latest_gaps() {
    let frontier = Frontier {
        heads: vec![Head {
            id: "C".into(),
            depth: 3,
        }],
        missing: vec!["A".into(), "B".into()],
    };
    let event = Arrival {
        id: "B".into(),
        depth: 2,
        prev: vec!["Y".into(), "Z".into()],
        known: BTreeSet::new(),
        has_child: true,
        max_heads: 1,
        max_missing: 2,
        acl: false,
    };
    let next = frontier.insert(event);
    assert_eq!(next.missing, ["Y", "Z"]);
    assert_eq!(next.heads[0].id, "C");
}

#[test]
fn depth_follows_known_parents_and_a_local_send_clamps_future_times() {
    let insertion = |depth, count| {
        serde_json::from_value::<Insertion>(json!({
            "id":"A", "depth":depth, "parentCount":count, "parents":[{"depth":4,"effTs":200}],
            "sent":1, "received":100, "own":true
        }))
        .unwrap()
        .position()
    };
    assert_eq!(insertion(5, 1).unwrap().eff_ts, 100);
    assert!(insertion(6, 1).is_none());
    assert!(insertion(6, 2).is_some());
    assert!(insertion(4, 2).is_none());
    assert!(insertion(1_i64 << 39, 2).is_none());
}

#[test]
fn walk_crosses_a_purged_header_without_paying_for_the_body() {
    let mut walk = Walk::new(vec!["C".into()], BTreeSet::new(), None, 3, 2, 6);
    for (depth, id, parents, size) in [
        (2, "C", vec!["B".into()], Some(4)),
        (1, "B", vec!["A".into()], None),
        (0, "A", vec![], Some(2)),
    ] {
        assert_eq!(walk.request().as_deref(), Some(id));
        walk.visit(
            Head {
                depth,
                id: id.into(),
            },
            parents,
            size,
        );
    }
    assert_eq!(walk.request(), None);
    assert_eq!(walk.finish(), (vec!["A".into(), "C".into()], false));
}

#[test]
fn the_author_with_the_most_bytes_is_first_and_our_own_records_are_last() {
    let keys = ["held\na\nme", "held\na\nb", "held\nb\nc", "held\nb\nb"]
        .map(str::to_owned)
        .to_vec();
    let bytes = [200, 8, 20, 15].map(|n| json!(n)).to_vec();
    assert_eq!(
        dag::eviction_order(keys, bytes, "me"),
        [
            ("b".into(), "b".into()),
            ("a".into(), "b".into()),
            ("b".into(), "c".into()),
            ("a".into(), "me".into())
        ]
    );
}

#[test]
fn edits_and_duplicate_rows_cannot_buy_more_index_words() {
    let rows = vec![
        vec!["one".into(), "one".into()],
        vec!["two".into(), "three".into()],
    ];
    assert_eq!(
        search::planned(rows, BTreeSet::from(["last".into()]), 2),
        ["one"]
    );
    assert_eq!(search::row_bytes("r", "日本", "id", "x"), 26);
}

#[test]
fn old_share_buckets_are_dropped_and_new_receipts_accumulate() {
    let rows = shares::live(
        &json!([[2, 1, 1], [3, 2, 20], [4, -1, 0], null]),
        4.,
        1.,
        2.,
    );
    assert_eq!(shares::total(&rows), (2., 20.));
    assert!(shares::within(&rows, 10., 0.5, 6., 60.));
    let rows = shares::add(rows, 4., 10., 1.);
    assert!(!shares::within(&rows, 0., 0.5, 6., 60.));
}

#[test]
fn earlier_deadlines_and_existing_inbox_rows_win() {
    assert_eq!(expires_ms(300., 100., 300.), Some(300_100.));
    assert_eq!(expires_ms(0., 0., 1.), None);
    assert_eq!(shorten(Some(10.), Some(20.)), None);
    assert_eq!(
        inbox::keep(
            &[("A".into(), 1.), ("B".into(), 2.), ("A".into(), 3.)],
            1,
            3.,
            2.,
            2
        ),
        [1, 0]
    );
}

#[test]
fn eviction_skips_purges_and_waits_for_older_or_delivered_bodies() {
    let mut scan = dag::Eviction::new(false, 10., 3, 5, 30., 100.);
    for (id, kind, back, delivered) in [
        ("A", "purge", None, true),
        ("B", "msg", Some(0), false),
        ("C", "msg", Some(90), true),
        ("D", "msg", None, true),
    ] {
        assert!(scan.more());
        let body = serde_json::from_value(
            json!({"id":id,"sortKey":id,"type":kind,"layer":"c","back":back}),
        )
        .unwrap();
        if scan.consider(&body) && delivered {
            scan.take(body, 10.)
        }
    }
    assert!(!scan.more());
    let victims = scan.finish();
    assert_eq!(victims.ids, ["D"]);
    assert_eq!(victims.late, ["C"]);
    assert_eq!(victims.from.as_deref(), Some("B"));
    assert_eq!(victims.seen, 4);
    let expired = dag::removal("expire", true, true, true);
    assert!(expired.expire);
    assert!(!expired.rewrite && !expired.retain_files && !expired.counted);
}

#[test]
fn marking_a_ping_checks_the_actor_and_the_latest_read_position() {
    let row = json!({"id":"P","room":"dm","actor":"A","seq":4});
    let mark = |actor: &str, seq: u64| {
        inbox::markable(
            vec![serde_json::from_value(row.clone()).unwrap()],
            vec![serde_json::from_value(row.clone()).unwrap()],
            serde_json::from_value(json!({"dm":{"peer":actor,"seq":seq}})).unwrap(),
        )
    };
    assert_eq!(mark("A", 3), ["P"]);
    assert!(mark("A", 4).is_empty());
    assert!(mark("B", 3).is_empty());
}

#[test]
fn exact_fit_can_be_written_but_leaves_the_room_full() {
    let limit = dag::Budget {
        counts: [1., 2.],
        bytes: [7., 10.],
        events: [2., 4.],
        space: [7., 20.],
    };
    assert_eq!(limit.full(None), Some("bytes"));
    assert_eq!(limit.full(Some(0.)), None);
    assert_eq!(limit.full(Some(1.)), Some("bytes"));
}
