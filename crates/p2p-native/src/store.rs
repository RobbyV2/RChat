//! One redb file per identity. Table and index names and all upgrades belong to the core.
use crate::{blocking, local};
use rchat_p2p::host::Local;
use rchat_p2p::store::{Address, Key, Record, SCHEMA, Scan, Step, Store, Table, Write};
use redb::{
    Database, MultimapTableDefinition, ReadTransaction, ReadableDatabase, ReadableMultimapTable,
    ReadableTable, TableDefinition, WriteTransaction,
};
use std::collections::BTreeMap;
use std::ops::Bound;
use std::path::Path;
use std::sync::Arc;
use tokio::sync::Mutex;

const VERSION: TableDefinition<&str, u32> = TableDefinition::new("__schema");
type Rows = TableDefinition<'static, &'static [u8], &'static [u8]>;
type Index<'a> = MultimapTableDefinition<'a, &'static [u8], &'static [u8]>;

#[derive(Clone)]
pub struct RedbStore {
    db: Arc<Database>,
    writer: Arc<Mutex<()>>,
}

impl RedbStore {
    pub async fn open(file: impl AsRef<Path>) -> Result<Self, Local> {
        Self::open_file(file.as_ref(), true).await
    }

    pub(crate) async fn open_file(file: &Path, create: bool) -> Result<Self, Local> {
        let file = file.to_owned();
        blocking(move || {
            let db = if create {
                Database::create(file)
            } else {
                Database::open(file)
            }
            .map_err(local)?;
            upgrade(&db, SCHEMA)?;
            Ok(Self {
                db: Arc::new(db),
                writer: Arc::default(),
            })
        })
        .await
    }
}

fn record(table: Table, key: &[u8], value: &[u8]) -> Result<Record, Local> {
    let key = Key::from_ordered(key).ok_or_else(|| Local::new("corrupt primary key"))?;
    Record::new(table, key, serde_json::from_slice(value).map_err(local)?)
}

fn lookup(
    rows: &impl ReadableTable<&'static [u8], &'static [u8]>,
    table: Table,
    key: &[u8],
) -> Result<Option<Record>, Local> {
    rows.get(key)
        .map_err(local)?
        .map(|v| record(table, key, v.value()))
        .transpose()
}

fn upgrade(db: &Database, schema: &[&[Step]]) -> Result<(), Local> {
    let tx = db.begin_write().map_err(local)?;
    {
        let mut header = tx.open_table(VERSION).map_err(local)?;
        let version = header
            .get("version")
            .map_err(local)?
            .map_or(0, |v| v.value() as usize);
        let missing = schema
            .get(version..)
            .ok_or_else(|| Local::new("newer P2P store version"))?;
        if missing.is_empty() {
            return Ok(());
        }
        for &step in missing.iter().copied().flatten() {
            match step {
                Step::Create(table, _) => {
                    tx.open_table(Rows::new(table.name())).map_err(local)?;
                }
                Step::Index(table, name, _) | Step::Multi(table, name, _) => {
                    let rows = tx.open_table(Rows::new(table.name())).map_err(local)?;
                    let mut index = tx
                        .open_multimap_table(Index::new(&format!("{}/{name}", table.name())))
                        .map_err(local)?;
                    for item in rows.iter().map_err(local)? {
                        let (key, value) = item.map_err(local)?;
                        let row = record(table, key.value(), value.value())?;
                        for field in row.index_keys(name)? {
                            index
                                .insert(field.ordered()?.as_slice(), key.value())
                                .map_err(local)?;
                        }
                    }
                }
                Step::RebuildSearch => {
                    let marker = step.json();
                    let key = Key::read(&marker["key"])
                        .ok_or_else(|| Local::new("missing search marker"))?;
                    let mut meta = tx
                        .open_table(Rows::new(Table::Meta.name()))
                        .map_err(local)?;
                    let value = serde_json::to_vec(&marker["value"]).map_err(local)?;
                    meta.insert(key.ordered()?.as_slice(), value.as_slice())
                        .map_err(local)?;
                }
            }
        }
        header
            .insert("version", schema.len() as u32)
            .map_err(local)?;
    }
    tx.commit().map_err(local)
}

fn next<I: DoubleEndedIterator>(iter: &mut I, reverse: bool) -> Option<I::Item> {
    if reverse {
        iter.next_back()
    } else {
        iter.next()
    }
}

fn scan(tx: ReadTransaction, q: Scan) -> Result<Vec<Record>, Local> {
    let rows = tx.open_table(Rows::new(q.table.name())).map_err(local)?;
    fn endpoint(bound: Bound<Key>) -> Result<Bound<Vec<u8>>, Local> {
        Ok(match bound {
            Bound::Included(k) => Bound::Included(k.ordered()?),
            Bound::Excluded(k) => Bound::Excluded(k.ordered()?),
            Bound::Unbounded => Bound::Unbounded,
        })
    }
    let lo = endpoint(q.range.0)?;
    let hi = endpoint(q.range.1)?;
    let range = (
        lo.as_ref().map(Vec::as_slice),
        hi.as_ref().map(Vec::as_slice),
    );
    let mut out = Vec::new();
    if let Some(name) = q.index {
        q.table
            .index(&name)
            .ok_or_else(|| Local::new("no such index"))?;
        let index = tx
            .open_multimap_table(Index::new(&format!("{}/{name}", q.table.name())))
            .map_err(local)?;
        let mut entries = index.range(range).map_err(local)?;
        while out.len() < q.limit {
            let Some(entry) = next(&mut entries, q.reverse) else {
                break;
            };
            let (_, mut ids) = entry.map_err(local)?;
            // Ties sort by primary key in the same direction as the index cursor.
            while out.len() < q.limit {
                let Some(id) = next(&mut ids, q.reverse) else {
                    break;
                };
                let row = lookup(&rows, q.table, id.map_err(local)?.value())?
                    .ok_or_else(|| Local::new("missing indexed P2P record"))?;
                out.push(row);
            }
        }
    } else {
        let mut entries = rows.range(range).map_err(local)?;
        while out.len() < q.limit {
            let Some(entry) = next(&mut entries, q.reverse) else {
                break;
            };
            let (key, value) = entry.map_err(local)?;
            out.push(record(q.table, key.value(), value.value())?);
        }
    }
    Ok(out)
}

fn apply(tx: &WriteTransaction, changes: Vec<Write>) -> Result<(), Local> {
    // Keep handles open for a bulk import. Preserve the order of repeated changes to a row.
    let mut batches = BTreeMap::new();
    for change in changes {
        let table = match &change {
            Write::Put(row) => row.table(),
            Write::Delete((table, _)) => *table,
        };
        batches.entry(table).or_insert_with(Vec::new).push(change);
    }
    for (table, batch) in batches {
        let mut rows = tx.open_table(Rows::new(table.name())).map_err(local)?;
        let mut indexes = Vec::new();
        for &step in SCHEMA.iter().copied().flatten() {
            if let Step::Index(t, name, _) | Step::Multi(t, name, _) = step
                && t == table
            {
                let index = tx
                    .open_multimap_table(Index::new(&format!("{}/{name}", table.name())))
                    .map_err(local)?;
                indexes.push((name, index));
            }
        }
        for change in batch {
            let (key, new) = match change {
                Write::Put(row) => (row.key().ordered()?, Some(row)),
                Write::Delete((_, key)) => (key.ordered()?, None),
            };
            let key = key.as_slice();
            let old = if let Some(row) = &new {
                let value = serde_json::to_vec(row.value()).map_err(local)?;
                rows.insert(key, value.as_slice()).map_err(local)?
            } else {
                rows.remove(key).map_err(local)?
            };
            let old = old.map(|v| record(table, key, v.value())).transpose()?;
            for (name, index) in &mut indexes {
                let before = old
                    .as_ref()
                    .map(|r| r.index_keys(name))
                    .transpose()?
                    .unwrap_or_default();
                let after = new
                    .as_ref()
                    .map(|r| r.index_keys(name))
                    .transpose()?
                    .unwrap_or_default();
                if before == after {
                    continue;
                }
                for field in before {
                    index
                        .remove(field.ordered()?.as_slice(), key)
                        .map_err(local)?;
                }
                for field in after {
                    index
                        .insert(field.ordered()?.as_slice(), key)
                        .map_err(local)?;
                }
            }
        }
    }
    Ok(())
}

impl Store for RedbStore {
    async fn read(&self, (table, key): Address) -> Result<Option<Record>, Local> {
        let db = self.db.clone();
        blocking(move || {
            let tx = db.begin_read().map_err(local)?;
            let rows = tx.open_table(Rows::new(table.name())).map_err(local)?;
            lookup(&rows, table, &key.ordered()?)
        })
        .await
    }

    async fn scan(&self, query: Scan) -> Result<Vec<Record>, Local> {
        let db = self.db.clone();
        blocking(move || scan(db.begin_read().map_err(local)?, query)).await
    }

    async fn atomic<T>(
        &self,
        reads: Vec<Address>,
        compute: impl FnOnce(Vec<Option<Record>>) -> Result<(T, Vec<Write>), Local>,
    ) -> Result<T, Local> {
        // A queued writer must never occupy a blocking thread that the current writer
        // needs to commit. Keep the permit with the transaction even on cancellation.
        let permit = self.writer.clone().lock_owned().await;
        let db = self.db.clone();
        let (tx, found, permit) = blocking(move || {
            let tx = db.begin_write().map_err(local)?;
            let mut found = Vec::with_capacity(reads.len());
            for (table, key) in reads {
                let rows = tx.open_table(Rows::new(table.name())).map_err(local)?;
                found.push(lookup(&rows, table, &key.ordered()?)?);
            }
            Ok((tx, found, permit))
        })
        .await?;
        // The core and this closure can be !Send. Only move the I/O to the blocking pool.
        let (out, changes) = compute(found)?;
        blocking(move || {
            let _permit = permit;
            apply(&tx, changes)?;
            tx.commit().map_err(local)
        })
        .await?;
        Ok(out)
    }
}

#[cfg(test)]
mod tests;
