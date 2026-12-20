//! The simulation's IndexedDB-shaped store. Secondary indexes are computed from the rows.
use super::{Address, Record, Scan, Store, Write};
use crate::host::Local;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ops::RangeBounds;

#[derive(Default)]
pub struct Memory(RefCell<BTreeMap<Address, Record>>);

impl Store for Memory {
    async fn read(&self, key: Address) -> Result<Option<Record>, Local> {
        Ok(self.0.borrow().get(&key).cloned())
    }

    async fn scan(&self, q: Scan) -> Result<Vec<Record>, Local> {
        if let Some(index) = q.index.as_deref()
            && q.table.index(index).is_none()
        {
            return Err(Local::new("no such index"));
        }
        let rows = self.0.borrow();
        let mut selected = Vec::new();
        for row in rows.values().filter(|row| row.table == q.table) {
            let keys = match q.index.as_deref() {
                Some(index) => row.index_keys(index)?,
                None => vec![row.key.clone()],
            };
            for key in keys {
                if q.range.contains(&key) {
                    selected.push((key, &row.key, row));
                }
            }
        }
        selected.sort_by(|a, b| (&a.0, a.1).cmp(&(&b.0, b.1)));
        if q.reverse {
            selected.reverse();
        }
        Ok(selected
            .into_iter()
            .take(q.limit)
            .map(|(_, _, row)| row.clone())
            .collect())
    }

    async fn atomic<T>(
        &self,
        reads: Vec<Address>,
        compute: impl FnOnce(Vec<Option<Record>>) -> Result<(T, Vec<Write>), Local>,
    ) -> Result<T, Local> {
        let mut db = self.0.borrow_mut();
        let (out, changes) = compute(reads.iter().map(|key| db.get(key).cloned()).collect())?;
        for change in changes {
            match change {
                Write::Put(row) => {
                    db.insert((row.table, row.key.clone()), row);
                }
                Write::Delete(key) => {
                    db.remove(&key);
                }
            }
        }
        Ok(out)
    }
}
