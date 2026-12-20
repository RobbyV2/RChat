use super::*;
use crate::host::Host;
use crate::sim::Sim;
use serde_json::json;
use std::ops::Bound::{Excluded, Included};

fn records() -> Value {
    serde_json::from_str(include_str!("../../../../assets/p2p/records.json")).unwrap()
}

#[test]
fn versions_recreate_the_recorded_v11_layout() {
    let doc = records();
    assert_eq!(doc["db_version"], SCHEMA.len());
    let mut layout = json!({});
    for version in upgrades() {
        for step in version {
            if let Some(name) = step["create"].as_str() {
                assert!(layout.get(name).is_none());
                layout[name] =
                    json!({"key_path": step["path"], "auto_increment": false, "indexes": {}});
            } else if let Some(name) = step["index"].as_str() {
                let table = step["table"].as_str().unwrap();
                let indexes = &mut layout[table]["indexes"];
                assert!(indexes.is_object() && indexes.get(name).is_none());
                indexes[name] = json!({"key_path": step["path"], "unique": false, "multi_entry": step["multi"]});
            } else {
                assert_eq!(step["value"], json!({"v":1,"done":false,"at":""}));
            }
        }
    }
    assert_eq!(layout, doc["layout"]);
    assert_eq!(Table::ALL.len(), layout.as_object().unwrap().len());
}

#[test]
fn all_stored_rows_round_trip_with_tagged_values_and_unknown_fields() {
    let doc = records();
    let sim = Sim::new(1);
    let host = sim.host("A");
    host.clone().spawn(async move {
        for owner in doc["members"].as_object().unwrap().values() {
            let db = memory::Memory::default();
            let values = owner["stores"].as_object().unwrap();
            for (name, rows) in values {
                let table = Table::named(name).unwrap();
                for row in rows.as_array().unwrap() {
                    let key = Key::read(&row["key"]).unwrap();
                    let r = Record::new(table, key, row["value"].clone()).unwrap();
                    db.write(vec![Write::Put(r)]).await.unwrap();
                }
                let read = db.scan(Scan::all(table)).await.unwrap();
                let original = rows.as_array().unwrap();
                assert_eq!(read.len(), original.len());
                for (r, row) in read.iter().zip(original) {
                    assert_eq!(r.table(), table);
                    assert_eq!(r.key(), &Key::read(&row["key"]).unwrap());
                    assert_eq!(r.value(), &row["value"]);
                }
            }
        }
        let dropped = Record::new(
            Table::Dropped,
            Key::text("d"),
            json!({"id":"d","room":"r","extra":true}),
        )
        .unwrap();
        host.store()
            .write(vec![Write::Put(dropped.clone())])
            .await
            .unwrap();
        assert_eq!(
            host.store()
                .read((Table::Dropped, Key::text("d")))
                .await
                .unwrap(),
            Some(dropped)
        );
    });
    sim.settle();
}

#[test]
fn idb_key_order_uses_utf16_and_distinguishes_binary_from_array_keys() {
    let ordered = [
        Key::number(f64::NEG_INFINITY).unwrap(),
        Key::number(-1.25).unwrap(),
        Key::number(0.0).unwrap(),
        Key::number(0.25).unwrap(),
        Key::number(f64::INFINITY).unwrap(),
        Key::text(""),
        Key::text("r"),
        Key::text("r𐀀"),
        Key::text("r\u{e000}"),
        Key::text("r\u{ffff}"),
        Key::bytes(vec![]),
        Key::bytes(vec![0, 1]),
        Key::bytes(vec![1]),
        Key::array(vec![]),
        Key::array(vec![Key::text("a")]),
        Key::array(vec![Key::text("a"), Key::number(-1.).unwrap()]),
    ];
    assert!(ordered.windows(2).all(|p| p[0] < p[1]));
    assert_eq!(Key::number(-0.0), Key::number(0.0));
    assert!(Key::number(f64::NAN).is_none());
    assert!(Key::read(&json!([1, null])).is_none());
}

#[test]
fn read_sets_are_atomic_and_indexes_break_ties_by_primary_key() {
    let sim = Sim::new(1);
    let h = sim.host("B");
    h.clone().spawn(async move {
        let db = h.store();
        let event = |id: &str| {
            Record::new(
                Table::Events,
                Key::text(id),
                json!({"id":id,"room":"r","seq":1,"atts":["a","a",null,"b"]}),
            )
            .unwrap()
        };
        assert!(Record::new(Table::Events, Key::text("bad"), json!({"id":"good"})).is_err());
        let key = (Table::Events, Key::text("a"));
        db.write(vec![Write::Put(event("a"))]).await.unwrap();
        db.atomic(
            vec![key.clone(), (Table::Events, Key::text("b"))],
            |found| {
                assert_eq!(found, [Some(event("a")), None]);
                Ok(((), vec![Write::Put(event("b"))]))
            },
        )
        .await
        .unwrap();
        let failed: Result<(), _> = db
            .atomic(vec![key.clone()], |_| Err(Local::new("stop")))
            .await;
        assert!(failed.is_err());
        let mut scan = Scan::all(Table::Events);
        scan.index = Some("att".into());
        scan.range = (Included(Key::text("a")), Excluded(Key::text("b")));
        assert_eq!(
            db.scan(scan.clone()).await.unwrap(),
            [event("a"), event("b")]
        );
        scan.index = Some("room_seq".into());
        scan.range = (Bound::Unbounded, Bound::Unbounded);
        scan.reverse = true;
        scan.limit = 1;
        assert_eq!(db.scan(scan).await.unwrap(), [event("b")]);
        db.write(vec![Write::Delete(key.clone())]).await.unwrap();
        assert!(db.read(key).await.unwrap().is_none());
    });
    sim.settle();
}

#[test]
fn the_vault_binds_each_device_record_to_its_row_and_room() {
    let sim = Sim::new(1);
    let h = sim.host("C");
    h.clone().spawn(async move {
        let bytes = sealed::seal(h.vault(), h.rng(), "events", "k", "r", vec![4, 9])
            .await
            .unwrap();
        assert_eq!(&bytes[..2], &[0x52, 2]);
        for (store, key, room, ok) in [
            ("events", "k", "r", true),
            ("events", "k", "s", false),
            ("events", "x", "r", false),
            ("meta", "k", "r", false),
        ] {
            assert_eq!(
                sealed::open(h.vault(), store, key, room, &bytes)
                    .await
                    .unwrap(),
                ok.then_some(vec![4, 9])
            );
        }
    });
    sim.settle();
}

#[test]
fn all_keyed_prefixes_are_the_recorded_search_rows() {
    let v: Value =
        serde_json::from_str(include_str!("../../../../assets/p2p/search.json")).unwrap();
    let keyed = &v["keyed"];
    let key = from_b64u(keyed["key"].as_str().unwrap()).unwrap();
    let room = keyed["room"].as_str().unwrap();
    for row in keyed["rows"].as_array().unwrap() {
        let word = row["word"].as_str().unwrap();
        assert_eq!(sealed::search_row(&key, 3, room, word), row["row"]);
        assert_eq!(
            json!(sealed::search_rows(&key, 3, room, word, 2)),
            row["rows"]
        );
        assert_eq!(
            json!(sealed::search_rows(&key, 1, room, word, 1)),
            row["rows_exact_1"]
        );
    }
    assert_eq!(sealed::search_rows(&key, 3, "r", "a𐀀a", 2).len(), 2);
}

#[test]
fn switch_changes_preserve_sealed_rows_and_control_file_lookups() {
    let mut policy = sealed::Policy::new(false, vec!["other".into(), "room".into()]);
    assert!(policy.writes_sealed("room", true, false));
    assert!(!policy.writes_sealed("room", false, true));
    assert_eq!(policy.file_sealed(true, Some("room")), Some(true));
    policy.set_room("room", false);
    assert!(!policy.writes_sealed("room", true, false));
    assert!(policy.writes_sealed("room", true, true));
    assert_eq!(policy.file_sealed(true, Some("room")), None);
    assert_eq!(policy.file_sealed(true, None), None);
    policy.set_room("other", false);
    assert_eq!(policy.file_sealed(true, None), Some(false));
    policy.set_all(true);
    assert!(policy.writes_sealed("room", true, false));
    assert_eq!(policy.file_sealed(true, None), Some(true));
    assert_eq!(policy.file_sealed(false, None), Some(false));
    assert_eq!(sealed::part_key("hash", 42), "hash/42");
}

#[test]
fn sealing_and_rekeying_resume_in_order_across_all_phases() {
    use sealed::Job::*;
    for (job, phases) in [
        (Earlier, &["events", "search", "files", "done"][..]),
        (
            Rekey,
            &["renew", "events", "search", "parts", "inbox", "done"][..],
        ),
    ] {
        for pair in phases.windows(2) {
            assert_eq!(job.phase(pair[0], false), Some(pair[0]));
            assert_eq!(job.phase(pair[0], true), Some(pair[1]));
        }
        assert_eq!(job.phase("done", true), Some("done"));
    }
    assert_eq!(Earlier.phase("unknown", false), Some("events"));
    assert_eq!(Rekey.phase("unknown", false), None);
}
