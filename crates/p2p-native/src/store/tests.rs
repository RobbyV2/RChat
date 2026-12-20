use super::*;
use rchat_p2p::store::memory::Memory;
use serde_json::{Value, json};
use std::ops::Bound::{Excluded, Included, Unbounded};
use tempfile::tempdir;

#[tokio::test]
async fn recorded_browser_stores_and_every_index_match_memory_after_reopen() {
    let doc: Value =
        serde_json::from_str(include_str!("../../../../assets/p2p/records.json")).unwrap();
    for owner in doc["members"].as_object().unwrap().values() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("p2p.redb");
        let memory = Memory::default();
        let db = RedbStore::open(&file).await.unwrap();
        let load = || {
            let mut changes = Vec::new();
            for (name, rows) in owner["stores"].as_object().unwrap() {
                let table = Table::named(name).unwrap();
                for row in rows.as_array().unwrap() {
                    let key = Key::read(&row["key"]).unwrap();
                    changes.push(Write::Put(
                        Record::new(table, key, row["value"].clone()).unwrap(),
                    ));
                }
            }
            changes
        };
        memory.write(load()).await.unwrap();
        db.write(load()).await.unwrap();
        drop(db);
        let db = RedbStore::open(file).await.unwrap();
        for &table in Table::ALL {
            let indexes = doc["layout"][table.name()]["indexes"].as_object().unwrap();
            for index in std::iter::once(None).chain(indexes.keys().cloned().map(Some)) {
                let mut q = Scan::all(table);
                q.index = index;
                for reverse in [false, true] {
                    q.reverse = reverse;
                    assert_eq!(
                        db.scan(q.clone()).await.unwrap(),
                        memory.scan(q.clone()).await.unwrap(),
                        "{q:?}"
                    );
                }
            }
        }
    }
}

fn event(id: &str, file: &str) -> Record {
    Record::new(
        Table::Events,
        Key::text(id),
        json!({
            "id": id, "room": "r", "files": [file, file, null, "z"], "unknown": { "v": 42 },
        }),
    )
    .unwrap()
}

#[tokio::test]
async fn replace_and_delete_update_multi_entry_indexes_and_reverse_ties() {
    let dir = tempdir().unwrap();
    let db = RedbStore::open(dir.path().join("p2p.redb")).await.unwrap();
    db.write(vec![
        Write::Put(event("a", "old")),
        Write::Put(event("a", "x")),
        Write::Put(event("b", "x")),
        Write::Put(event("c", "x")),
        Write::Delete((Table::Events, Key::text("b"))),
    ])
    .await
    .unwrap();
    let mut q = Scan::all(Table::Events);
    q.index = Some("file".into());
    q.range = (Unbounded, Excluded(Key::text("z")));
    assert_eq!(
        db.scan(q.clone()).await.unwrap(),
        [event("a", "x"), event("c", "x")]
    );
    q.reverse = true;
    q.limit = 1;
    assert_eq!(db.scan(q.clone()).await.unwrap(), [event("c", "x")]);
    q.index = None;
    q.range = (Included(Key::text("a")), Excluded(Key::text("c")));
    assert_eq!(db.scan(q.clone()).await.unwrap(), [event("a", "x")]);
    q.limit = 0;
    assert!(db.scan(q.clone()).await.unwrap().is_empty());
    q.index = Some("no-index".into());
    assert!(db.scan(q).await.is_err());
}

#[tokio::test]
async fn concurrent_writes_are_serial_and_failed_compute_aborts() {
    let dir = tempdir().unwrap();
    let db = RedbStore::open(dir.path().join("p2p.redb")).await.unwrap();
    let key = (Table::Meta, Key::text("counter"));
    let missing = (Table::Meta, Key::text("absent"));
    let increment = || {
        db.atomic(vec![missing.clone(), key.clone(), key.clone()], |found| {
            assert!(found[0].is_none());
            assert_eq!(found[1], found[2]);
            let old = found[1].as_ref().map_or(0, |r| r.value().as_u64().unwrap());
            Ok((
                old,
                vec![Write::Put(Record::new(
                    key.0,
                    key.1.clone(),
                    json!(old + 1),
                )?)],
            ))
        })
    };
    let (a, b, c) = tokio::join!(increment(), increment(), increment());
    let mut seen = [a.unwrap(), b.unwrap(), c.unwrap()];
    seen.sort();
    assert_eq!(seen, [0, 1, 2]);
    let fail: Result<(), _> = db
        .atomic(vec![key.clone()], |_| Err(Local::new("abort")))
        .await;
    assert_eq!(fail, Err(Local::new("abort")));
    assert_eq!(increment().await.unwrap(), 3);
    // Fail during the write phase, after touching another key in the transaction.
    let deep = (0..129).fold(Key::text("k"), |nested, _| Key::array(vec![nested]));
    let failed = db
        .write(vec![
            Write::Delete(key.clone()),
            Write::Put(Record::new(Table::Meta, deep, json!(0)).unwrap()),
        ])
        .await;
    assert!(failed.is_err());
    assert_eq!(increment().await.unwrap(), 4);
}

#[tokio::test]
async fn missed_versions_backfill_indexes_and_newer_versions_are_refused() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("p2p.redb");
    let previous = Database::create(&file).unwrap();
    upgrade(&previous, &SCHEMA[..2]).unwrap();
    let tx = previous.begin_write().unwrap();
    let old = event("existing", "file");
    tx.open_table(Rows::new(Table::Events.name()))
        .unwrap()
        .insert(
            old.key().ordered().unwrap().as_slice(),
            serde_json::to_vec(old.value()).unwrap().as_slice(),
        )
        .unwrap();
    tx.commit().unwrap();
    drop(previous);

    let db = RedbStore::open(&file).await.unwrap();
    let mut q = Scan::all(Table::Events);
    q.index = Some("file".into());
    q.range = (Included(Key::text("file")), Included(Key::text("file")));
    assert_eq!(db.scan(q).await.unwrap(), [old]);
    let meta = db
        .read((Table::Meta, Key::text("search")))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(meta.value(), &json!({"v":1, "done":false, "at":""}));
    let tx = db.db.begin_write().unwrap();
    tx.open_table(VERSION)
        .unwrap()
        .insert("version", SCHEMA.len() as u32 + 1)
        .unwrap();
    tx.commit().unwrap();
    drop(db);
    assert!(RedbStore::open(&file).await.is_err());
}
