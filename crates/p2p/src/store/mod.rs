//! An identity's records and indexes. The JSON encoding used by the vectors tags binary data
//! and blob handles. Keep the whole value, including unknown and absent fields, on every read.

mod order;
mod schema;
pub use schema::{SCHEMA, Step, upgrades};
#[cfg(any(test, feature = "sim"))]
pub mod memory;
pub mod sealed;

use crate::host::Local;
use crate::proto::bytes::from_b64u;
use serde_json::Value;
use std::future::Future;
use std::ops::Bound;

macro_rules! tables {
    ($($table:ident => $name:literal),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
        pub enum Table { $($table),+ }
        impl Table {
            pub const ALL: &[Self] = &[$(Self::$table),+];
            pub fn name(self) -> &'static str {
                match self { $(Self::$table => $name),+ }
            }
            pub fn named(s: &str) -> Option<Self> {
                match s { $($name => Some(Self::$table),)+ _ => None }
            }
        }
    };
}

tables!(
    Identity => "self", Contacts => "contacts", Meta => "meta", Rooms => "rooms",
    Events => "events", Children => "children", Outbox => "outbox", Blobs => "blobs",
    BlobParts => "blob_parts", BlobHashes => "blob_hashes", Idents => "idents",
    Codes => "codes", Dropped => "dropped", Search => "search", Scheduled => "scheduled",
    Reports => "reports", Kept => "kept",
    LetterObjects => "letters_objects", LetterBox => "letters_box",
    LetterThreads => "letters_threads", LetterOutbox => "letters_outbox",
);

/// IDB key order, including lexicographic UTF-16 string order and array prefix order.
/// The P2P format has no Date keys. NaN is never a key. Both zero representations compare equal.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Key(Part);

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum Part {
    Number(u64),
    Text(Vec<u16>),
    Bytes(Vec<u8>),
    Array(Vec<Key>),
}

impl Key {
    pub fn number(n: f64) -> Option<Self> {
        const SIGN: u64 = 1 << 63;
        if n.is_nan() {
            return None;
        }
        let bits = if n == 0.0 { 0 } else { n.to_bits() };
        Some(Self(Part::Number(if bits & SIGN == 0 {
            bits ^ SIGN
        } else {
            !bits
        })))
    }

    pub fn text(s: &str) -> Self {
        Self(Part::Text(s.encode_utf16().collect()))
    }
    pub fn bytes(bytes: Vec<u8>) -> Self {
        Self(Part::Bytes(bytes))
    }
    pub fn array(keys: Vec<Self>) -> Self {
        Self(Part::Array(keys))
    }

    pub fn read(value: &Value) -> Option<Self> {
        match value {
            Value::Number(n) => Self::number(n.as_f64()?),
            Value::String(s) => Some(Self::text(s)),
            Value::Array(keys) => Some(Self::array(
                keys.iter().map(Self::read).collect::<Option<_>>()?,
            )),
            Value::Object(o) => Some(Self::bytes(from_b64u(o.get("$bytes")?.as_str()?)?)),
            _ => None,
        }
    }

    fn extract(row: &Value, path: &[&str]) -> Option<Self> {
        match path {
            [] => None,
            [field] => Self::read(&row[*field]),
            _ => Some(Self::array(
                path.iter()
                    .map(|f| Self::read(&row[*f]))
                    .collect::<Option<_>>()?,
            )),
        }
    }
}

/// A stored record. The declared key must match the fields of an inline-key store.
/// Search and metadata records carry their key separately.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Record {
    table: Table,
    key: Key,
    value: Value,
}

impl Record {
    pub fn new(table: Table, key: Key, value: Value) -> Result<Self, Local> {
        let path = table.path();
        if !path.is_empty() && Key::extract(&value, path).as_ref() != Some(&key) {
            return Err(Local::new("record key mismatch"));
        }
        Ok(Self { table, key, value })
    }
    pub fn key(&self) -> &Key {
        &self.key
    }
    pub fn table(&self) -> Table {
        self.table
    }
    pub fn value(&self) -> &Value {
        &self.value
    }

    /// A missing or invalid key path contributes no index entry. A multi-entry index
    /// contributes an entry for each distinct valid element of an array.
    pub fn index_keys(&self, name: &str) -> Result<Vec<Key>, Local> {
        match self.table.index(name) {
            Some(Step::Index(_, _, path)) => {
                Ok(Key::extract(&self.value, path).into_iter().collect())
            }
            Some(Step::Multi(_, _, field)) => {
                let value = &self.value[*field];
                let mut keys = match value {
                    Value::Array(items) => items.iter().filter_map(Key::read).collect::<Vec<_>>(),
                    _ => Key::read(value).into_iter().collect(),
                };
                keys.sort();
                keys.dedup();
                Ok(keys)
            }
            _ => Err(Local::new("no such index")),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Scan {
    pub table: Table,
    pub index: Option<String>,
    pub range: (Bound<Key>, Bound<Key>),
    pub reverse: bool,
    pub limit: usize,
}

impl Scan {
    pub fn all(table: Table) -> Self {
        Self {
            table,
            index: None,
            range: (Bound::Unbounded, Bound::Unbounded),
            reverse: false,
            limit: usize::MAX,
        }
    }
}

pub type Address = (Table, Key);

pub enum Write {
    Put(Record),
    Delete(Address),
}

/// The read set arrives in request order, with absent rows as None. Compute runs synchronously
/// in the request callback. Only the host awaits I/O inside the transaction.
pub trait Store {
    fn read(&self, key: Address) -> impl Future<Output = Result<Option<Record>, Local>>;
    fn scan(&self, query: Scan) -> impl Future<Output = Result<Vec<Record>, Local>>;
    fn atomic<T>(
        &self,
        reads: Vec<Address>,
        compute: impl FnOnce(Vec<Option<Record>>) -> Result<(T, Vec<Write>), Local>,
    ) -> impl Future<Output = Result<T, Local>>;
    fn write(&self, changes: Vec<Write>) -> impl Future<Output = Result<(), Local>> {
        self.atomic(Vec::new(), |_| Ok(((), changes)))
    }
}

#[cfg(test)]
mod tests;
